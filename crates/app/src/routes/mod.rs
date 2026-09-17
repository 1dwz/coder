//! HTTP 路由：会话/消息/任务/设置/工具/技能 API、任务事件 SSE、内嵌前端静态资源。
//!
//! 任务模型：/api/chat 创建 Run（DB 持久化，pending）后立即返回 202，agent 后台执行；
//! 事件先写 runs::run_events（唯一事实源）再广播，前端经 GET /api/runs/:id/events 先重放后实时订阅。
//! 任务生命周期与 SSE 连接解耦：F5 刷新/切换会话/断网不影响任务，进程重启自动恢复执行。


use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;

use crate::agent;
use crate::state::SharedState;

/// MCP / 插件管理端点（从本文件抽出，见其模块文档）。
mod mcp_plugins;
mod runs;

/// 终态事件 JSON 的唯一构造实现位于 [`runs`]（DB 终态摘要需与其同构，故对外重导出）。
pub(crate) use runs::terminal_payload_json;

/// 主路由（State = SharedState）：由 main.rs 在 merge 完 autopilot::router() 后统一 with_state。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/", get(assets))
        .route("/*path", get(assets))
        .route("/api/health", get(health))
        .route("/api/session", post(create_session))
        .route("/api/sessions", get(list_sessions))
        .route("/api/sessions/:id", delete(delete_session))
        .route("/api/sessions/:id/model", post(set_session_model))
        .route("/api/pins", get(list_pins))
        .route("/api/pins/toggle", post(toggle_pin))
        .route("/api/workspaces/names", get(list_workspace_names))
        .route("/api/workspaces/rename", post(rename_workspace))
        .route("/api/sessions/:id/messages", get(list_messages))
        .route("/api/sessions/:id/tokens", get(session_tokens))
        .route("/api/sessions/:id/active-run", get(runs::session_active_run))
        .route("/api/sessions/:id/goal", get(goal_status).post(goal_command))
        .route("/api/chat", post(chat))
        .route("/api/runs/:id/events", get(runs::run_events))
        .route("/api/runs/:id/status", get(runs::run_status))
        .route("/api/runs/:id/cancel", post(runs::cancel_run))
        .route("/api/runs/:id/input", post(runs::input_to_run))
        .route("/api/sessions/:id/queue", get(runs::list_queue).post(runs::queue_run))
        .route("/api/sessions/:id/queue/:qid", delete(runs::remove_queue))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/tools", get(list_tools))
        .route("/api/mcp/servers", get(mcp_plugins::list_mcp_servers))
        .route("/api/mcp/reload", post(mcp_plugins::mcp_reload))
        .route("/api/mcp/servers/:name/reconnect", post(mcp_plugins::mcp_reconnect))
        .route("/api/mcp/servers/:name/stop", post(mcp_plugins::mcp_stop))
        .route("/api/mcp/servers/:name/enabled", post(mcp_plugins::mcp_set_enabled))
        .route(
            "/api/plugins/servers",
            get(mcp_plugins::list_plugins).post(mcp_plugins::plugin_upsert),
        )
        .route("/api/plugins/reload", post(mcp_plugins::plugin_reload))
        .route("/api/plugins/servers/:name", delete(mcp_plugins::plugin_remove))
        .route(
            "/api/plugins/servers/:name/reconnect",
            post(mcp_plugins::plugin_reconnect),
        )
        .route("/api/plugins/servers/:name/stop", post(mcp_plugins::plugin_stop))
        .route(
            "/api/plugins/servers/:name/enabled",
            post(mcp_plugins::plugin_set_enabled),
        )
        .route("/api/skills", get(list_skills))
        .route("/api/files", get(list_files))
        .route("/api/rules", get(list_rules))
        .route("/api/agents", get(list_agents))
        .route("/api/pick-workspace", post(pick_workspace))
        .route("/api/new-workspace", post(new_workspace))
        .route("/api/dirs", get(list_dirs))
        .route("/api/bookmarks", post(add_bookmark))
        .route("/api/bookmarks/remove", post(remove_bookmark))
        .route("/api/paste", post(save_paste))
}

async fn health(State(state): State<SharedState>) -> Response {
    let snap = crate::health::snapshot(&state).await;
    // 半死（DB 探针失败）返回 503，使外部 watchdog 能据此判定「进程活着但不可用」，
    // 而不是像裸 "ok" 那样无法区分健康与僵死。
    let code = if snap["status"] == "ok" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(snap)).into_response()
}

#[derive(Deserialize)]
struct CreateSessionReq {
    cwd: String,
}

async fn create_session(
    State(state): State<SharedState>,
    Json(req): Json<CreateSessionReq>,
) -> Response {
    let cwd = req.cwd.trim().to_string();
    if cwd.is_empty() {
        return bad_request("cwd 不能为空");
    }
    if !std::path::Path::new(&cwd).is_dir() {
        return bad_request(format!("工作目录不存在: {cwd}"));
    }
    match state.db.create_session(&cwd) {
        Ok(s) => Json(s).into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话列表 + 各会话最新任务摘要（侧栏「运行中」标记）。
///
/// 默认**排除子代理子会话**（`include_subagents=false`）——子代理为执行子任务各自 create_session，
/// 若不排除会混入用户任务列表。需要查看时传 `?include_subagents=true`。
async fn list_sessions(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ListSessionsQuery>,
) -> Response {
    // 会话级模型选择集合：DTO 里带上 `model`（未指定为 undefined）→ 前端按会话显示/恢复。
    // 置顶是**工作区级**的（见 GET /api/pins），不再随会话 DTO 下发。
    let session_models = crate::session_models::load(&state.db);
    let queued_counts = state.db.queued_counts().unwrap_or_default();
    match state.db.list_sessions_with_runs(!q.include_subagents) {
        Ok(rows) => {
            let dtos: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(s, brief)| {
                    let model = session_models.get(&s.id);
                    let queued = queued_counts.get(&s.id).copied().unwrap_or(0);
                    serde_json::json!({
                        "id": s.id,
                        "cwd": s.cwd,
                        "title": s.title,
                        "created_at": s.created_at,
                        "updated_at": s.updated_at,
                        "model": model,
                        "active_run": brief,
                        "queued": queued,
                    })
                })
                .collect();
            Json(dtos).into_response()
        }
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
struct SessionModelReq {
    /// 模型名（须存在于 llm_models 的 name）；空串 = 清除该会话的显式指定（回退全局）。
    model: String,
}

/// 设置某会话使用的模型（会话级隔离，互不影响）。返回 `{ ok, model }`。
///
/// 校验：会话必须存在；非空的 model 必须在 llm_models 中（按 name），否则 400
/// （避免会话被指定到一个不存在的模型而无声退回 mock）。空串表示「跟随全局」。
async fn set_session_model(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SessionModelReq>,
) -> Response {
    if state.db.get_session(&id).ok().flatten().is_none() {
        return session_not_found();
    }
    let model = req.model.trim();
    if !model.is_empty() {
        let exists = crate::settings::load_models(&state.db)
            .iter()
            .any(|m| m.name == model);
        if !exists {
            return bad_request(format!("模型不存在: {model}"));
        }
    }
    match crate::session_models::set(&state.db, &id, model) {
        Ok(applied) => Json(serde_json::json!({ "ok": true, "model": applied })).into_response(),
        Err(e) => server_err(e),
    }
}

/// 置顶工作区列表（侧栏「置顶」分组）。返回 `{pins: [cwd...]}`。
///
/// 置顶是**工作区级**的：置顶的工作区即使没有任何会话也应在侧栏常驻，
/// 因此不随会话列表下发，而是单独读取这份 cwd 列表。
async fn list_pins(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({ "pins": crate::pins::load(&state.db) })).into_response()
}

/// 切换工作区置顶状态（侧栏「置顶」分组）。返回 `{pinned, pins}`。
#[derive(Deserialize)]
struct PinToggleReq {
    cwd: String,
}

async fn toggle_pin(State(state): State<SharedState>, Json(req): Json<PinToggleReq>) -> Response {
    let cwd = req.cwd.trim();
    if cwd.is_empty() {
        return bad_request("cwd 不能为空");
    }
    match crate::pins::toggle(&state.db, cwd) {
        Ok((pinned, pins)) => {
            Json(serde_json::json!({ "pinned": pinned, "pins": pins })).into_response()
        }
        Err(e) => server_err(e),
    }
}

/// 工作区别名（侧栏显示名）列表。返回 `{names: [{cwd, name}]}`。
///
/// 与置顶同样是**工作区级**属性：单独读取，不随会话列表下发（工作区可能没有会话）。
/// 前端按路径归一比较把别名应用到「置顶」与「工作区」两处分组标题。
async fn list_workspace_names(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({ "names": crate::workspaces::load(&state.db) })).into_response()
}

#[derive(Deserialize)]
struct WorkspaceRenameReq {
    cwd: String,
    /// 新显示名；去空白后为空 = 清除别名（回落目录名）。
    #[serde(default)]
    name: String,
}

/// 重命名工作区（设置侧栏显示名）。返回 `{names: [...]}`。
///
/// 只改显示名，不动真实路径——工作目录仍是执行隔离边界。
async fn rename_workspace(
    State(state): State<SharedState>,
    Json(req): Json<WorkspaceRenameReq>,
) -> Response {
    let cwd = req.cwd.trim();
    if cwd.is_empty() {
        return bad_request("cwd 不能为空");
    }
    match crate::workspaces::set_name(&state.db, cwd, &req.name) {
        Ok(names) => Json(serde_json::json!({ "names": names })).into_response(),
        Err(e) => server_err(e),
    }
}

async fn delete_session(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    // 先请求取消该会话所有活跃任务（协作式信号），再删库（任务若仍在跑，其后续事件成为孤儿记录，可接受）
    state.runs.cancel_session_runs(&id);
    match state.db.delete_session(&id) {
        Ok(_) => {
            // 置顶按工作区（cwd）保存，不随会话删除而变——无需清理。
            // 同步剔除会话级模型选择残留。失败只告警：主删除已成功，残留行
            // 只是脏数据，不该把整个删除请求判为失败。
            if let Err(e) = crate::session_models::remove(&state.db, &id) {
                tracing::warn!(session = %id, "会话已删除，但会话级模型残留剔除失败: {e:#}");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => server_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct ListSessionsQuery {
    /// 是否把子代理子会话也计入列表（默认 false = 只看用户任务）。
    #[serde(default, deserialize_with = "de_bool_or_int")]
    include_subagents: bool,
}

#[derive(Debug, Deserialize)]
struct MessagesQuery {
    /// UI 默认展示完整历史；传 0/false 可仅取未被压缩取代的上下文历史。
    /// 兼容 `0`/`1`/`true`/`false`（此前只认 true/false，文档承诺的 0/1 会 400）。
    #[serde(default = "default_true", deserialize_with = "de_bool_or_int")]
    include_superseded: bool,
}

fn default_true() -> bool {
    true
}

/// 宽松布尔：`true`/`1`/`yes` → true，`false`/`0`/`no` → false（否则反序列化错误）。
fn de_bool_or_int<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => Err(serde::de::Error::custom(format!(
            "expected true/false or 0/1, got {other:?}"
        ))),
    }
}

async fn list_messages(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    AxumQuery(query): AxumQuery<MessagesQuery>,
) -> Response {
    // 中断缺口落盘：用户重开会话查看历史时，把「assistant 声明了工具调用但无结果」的缺口
    // 补写成显式占位 tool 结果（幂等）。否则用户看到的是「助手说了要做但什么都没发生」，
    // 无法判断是被中断；且缺口只能靠每次重放时重新推断（隐性状态）。
    if let Err(e) = state
        .db
        .backfill_dangling_tool_results(&id, "上次任务中断（进程重启/看门狗重启）")
    {
        tracing::warn!(session = %id, "list_messages 触发中断缺口落盘失败: {e:#}");
    }
    match state
        .db
        .list_messages_filtered(&id, query.include_superseded)
    {
        Ok(m) => Json(m).into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话 token 汇总：主会话合计 + 子代理子会话合计 + 合并总计 + 缓存命中率。
///
/// 顶栏「输入/输出」应为**含子任务的总消耗**：子代理各自在独立子会话里执行，其 usage
/// 不在主会话 messages 中，必须按 `subagent_runs.parent_session_id` 关联求和。
///
/// 缓存命中率 = 缓存读 / 全部输入（缓存读 + 实收 + 缓存写），以**千分比整数**返回，
/// 避免浮点误差；分母为 0 时返回 0（无输入 → 无命中率可言）。
async fn session_tokens(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let main = state.db.message_token_totals(&id);
    let sub = state.db.subagent_token_totals(&id);
    match (main, sub) {
        (Ok(main), Ok(sub)) => {
            let (p0, c0, b0, r0, w0) = main;
            let (p1, c1, b1, r1, w1) = sub;
            let current_prompt = state.db.last_prompt_tokens(&id).unwrap_or(0);
            // 合并总计（主会话 + 子代理子会话）
            let prompt = p0 + p1;
            let completion = c0 + c1;
            let billed = b0 + b1;
            let cache_read = r0 + r1;
            let cache_write = w0 + w1;
            let input_total = cache_read + billed + cache_write;
            let hit_permille = if input_total > 0 {
                cache_read * 1000 / input_total
            } else {
                0
            };
            Json(serde_json::json!({
                // 合并总计（含子代理）：顶栏展示用
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "prompt_tokens_billed": billed,
                "cache_read_tokens": cache_read,
                "cache_write_tokens": cache_write,
                "current_prompt_tokens": current_prompt,
                // 缓存命中率（千分比整数，如 875 = 87.5%）
                "cache_hit_permille": hit_permille,
                // 主会话 / 子代理分开返回：便于前端区分「主任务」与「子任务」消耗
                "main": {
                    "prompt_tokens": p0,
                    "completion_tokens": c0,
                    "prompt_tokens_billed": b0,
                    "cache_read_tokens": r0,
                    "cache_write_tokens": w0,
                },
                "subagent": {
                    "prompt_tokens": p1,
                    "completion_tokens": c1,
                    "prompt_tokens_billed": b1,
                    "cache_read_tokens": r1,
                    "cache_write_tokens": w1,
                },
            }))
            .into_response()
        }
        (Err(e), _) | (_, Err(e)) => server_err(e),
    }
}

#[derive(Deserialize)]
struct GoalReq {
    command: String,
    /// 可选轮次预算（仅 `set` / 新建时生效；缺省用 `goal::DEFAULT_MAX_TURNS`）。
    #[serde(default)]
    max_turns: Option<usize>,
}

/// 读取某会话的持久目标快照（`GET /api/sessions/:id/goal`）。
/// 前端切换会话时据此渲染目标状态条，无需依赖 SSE 重放。
async fn goal_status(
    State(state): State<SharedState>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    if state.db.get_session(&session_id).ok().flatten().is_none() {
        return session_not_found();
    }
    Json(serde_json::json!({
        "ok": true,
        "goal": crate::goal::snapshot(&state.db, &session_id),
    }))
    .into_response()
}

/// 持久目标（Goal）控制入口：`/goal` 家族斜杠命令的服务端实现。
///
/// 语义对齐 Qwen Code：`status`/`pause`/`clear` **不调模型**，`set`/`edit`/`resume`
/// 会在状态落库后**立即发起一次真实 run**。每次状态变化都广播 `goal_state` 事件，
/// 使前端状态条与库内状态同步。
async fn goal_command(
    State(state): State<SharedState>,
    AxumPath(session_id): AxumPath<String>,
    Json(req): Json<GoalReq>,
) -> Response {
    if state.db.get_session(&session_id).ok().flatten().is_none() {
        return session_not_found();
    }
    let command = req.command.trim();
    let current = crate::goal::load(&state.db, &session_id);
    let lower = command.to_ascii_lowercase();
    // 无参数 / status / help：只报告已存状态，不调模型
    if lower.is_empty() || lower == "status" || lower == "help" {
        return goal_response(&state, &session_id, "status").await;
    }
    if lower == "clear" {
        return match crate::goal::clear(&state.db, &session_id) {
            Ok(()) => goal_response(&state, &session_id, "clear").await,
            Err(e) => server_err(e),
        };
    }
    if lower == "pause" {
        let Some(mut goal) = current else {
            return bad_request("当前没有 goal");
        };
        if matches!(goal.status, crate::goal::Status::Active) {
            goal.status = crate::goal::Status::Paused;
            if let Err(e) = crate::goal::save(&state.db, &session_id, &goal) {
                return server_err(e);
            }
        }
        return goal_response(&state, &session_id, "pause").await;
    }
    // resume：恢复后立即开工（先推进一轮预算再发起 run）
    if lower == "resume" || lower == "goal-resume" {
        let Some(mut goal) = current else {
            return bad_request("当前没有 goal");
        };
        if goal.status.is_terminal() {
            // 终态不可恢复（与 Qwen 一致）；clear 后重建
            return (StatusCode::CONFLICT, Json(serde_json::json!({
                "ok": false, "goal": goal, "action": "resume",
                "error": format!("goal 已处于 {} 终态，无法恢复；请 /goal clear 后重建", goal.status.as_str())
            }))).into_response();
        }
        // 从「预算耗尽」恢复：重置预算窗口（与 Qwen「resume 前移已花完的窗口」一致）
        goal.status = crate::goal::Status::Active;
        goal.blocked_streak = 0;
        goal.last_reason.clear();
        goal.handoff = None;
        // 恢复的语义是「再给我一轮预算」：把 used 回退到上限-1，下一次预读能吃到最后一轮
        if goal.budget_exhausted() {
            goal.turns_used = goal.max_turns.saturating_sub(1);
        }
        if let Err(e) = crate::goal::save(&state.db, &session_id, &goal) {
            return server_err(e);
        }
        // 立即发起一次续跑
        return match start_goal_run(&state, &session_id, "resume").await {
            Ok(resp) => resp,
            Err(resp) => resp,
        };
    }
    // edit：修订未完成 goal 的目标文本（随后立即开工）
    let (verb, rest) = match command.split_once(char::is_whitespace) {
        Some((v, r)) => (v.to_ascii_lowercase(), r.trim()),
        None => (lower.clone(), ""),
    };
    if verb == "edit" {
        if rest.is_empty() {
            return bad_request("用法：/goal edit <新的目标描述>");
        }
        let edited = crate::goal::edit(&state.db, &session_id, rest);
        if edited.get("ok") != Some(&serde_json::Value::Bool(true)) {
            return (StatusCode::CONFLICT, Json(edited)).into_response();
        }
        return match start_goal_run(&state, &session_id, "edit").await {
            Ok(resp) => resp,
            Err(resp) => resp,
        };
    }
    // set <obj> / 直接给目标文本：创建或替换 goal 并立即开工
    let objective = if verb == "set" { rest } else { command };
    if objective.is_empty() {
        return bad_request("目标描述不能为空");
    }
    // 已有未完成 goal 时，`set` 语义为**替换**（先清后建），与 Qwen 的 set 一致。
    if current.is_some() {
        if let Err(e) = crate::goal::clear(&state.db, &session_id) {
            return server_err(e);
        }
    }
    let created = crate::goal::create(&state.db, &session_id, objective, req.max_turns);
    if created.get("ok") != Some(&serde_json::Value::Bool(true)) {
        return (StatusCode::CONFLICT, Json(created)).into_response();
    }
    match start_goal_run(&state, &session_id, "create").await {
        Ok(resp) => resp,
        Err(resp) => resp,
    }
}

/// 状态变化后广播 goal 快照并回响应（不调模型）。
async fn goal_response(state: &SharedState, session_id: &str, action: &str) -> Response {
    agent::emit_goal_state(state, session_id);
    Json(serde_json::json!({
        "ok": true,
        "goal": crate::goal::snapshot(&state.db, session_id),
        "action": action,
    }))
    .into_response()
}

/// 按 goal 语义发起一次真实 run（首轮或续跑），并广播最新 goal 快照。
///
/// 首轮用 `initial_prompt`（不计预算），续跑用 `peek_continue_prompt` 预读、
/// **创建成功后才**用 `commit_continuation_turn` 推进预算。
/// 二者都由本模块统一决定，避免调用点各写一套而漏扣预算。
async fn start_goal_run(
    state: &SharedState,
    session_id: &str,
    action: &str,
) -> Result<Response, Response> {
    // 续跑优先（active 时预读提示，**创建成功才扣预算**）；无 active 则是首轮
    let (prompt, is_continuation) = match crate::goal::peek_continue_prompt(&state.db, session_id) {
        Some((p, _)) => (p, true),
        None => {
            let Some(goal) = crate::goal::load(&state.db, session_id) else {
                return Err(bad_request("当前没有 goal"));
            };
            if goal.status.is_terminal() {
                return Err((StatusCode::CONFLICT, Json(serde_json::json!({
                    "ok": false, "goal": crate::goal::snapshot(&state.db, session_id), "action": action,
                    "error": format!("goal 已处于 {} 终态", goal.status.as_str())
                }))).into_response());
            }
            // 预算耗尽 / 非 active：不发起 run，如实回报状态（让用户 resume）
            if goal.status != crate::goal::Status::Active {
                agent::emit_goal_state(state, session_id);
                return Ok(Json(serde_json::json!({
                    "ok": true, "goal": crate::goal::snapshot(&state.db, session_id), "action": action,
                })).into_response());
            }
            (crate::goal::initial_prompt(&goal), false)
        }
    };
    tracing::info!(session = %session_id, continuation = is_continuation, "goal 发起任务");
    match state.runs.create_with_mode(session_id, &prompt, None, None) {
        Ok(run) => {
            // 续跑：**创建成功后才消耗预算**（创建失败不扣，避免目标莫名少一轮）
            if is_continuation {
                crate::goal::commit_continuation_turn(&state.db, session_id);
            }
            let run_id = run.id.clone();
            agent::spawn_run(state.clone(), run_id, true);
            agent::emit_goal_state(state, session_id);
            Ok(Json(serde_json::json!({
                "ok": true,
                "goal": crate::goal::snapshot(&state.db, session_id),
                "run": run,
                "action": action,
            }))
            .into_response())
        }
        Err(e) => Err((StatusCode::CONFLICT, Json(serde_json::json!({
            "error": e.to_string(),
            "goal": crate::goal::snapshot(&state.db, session_id),
            "action": action,
        })))
            .into_response()),
    }
}

#[derive(Deserialize)]
struct ChatReq {
    session_id: String,
    content: String,
    /// 可选：随消息提交的图片（粘贴/拖拽的 PNG 等）。
    /// 每项 `{ mime, data }`，data 为 base64（不含 data URL 前缀）。
    #[serde(default)]
    images: Vec<crate::llm::ImagePart>,
}

/// 单条用户消息的**正文上限**（字节）。
///
/// 原本无上限：`content` 直接连同 base64 图片写进 SQLite，且每次 LLM 请求都带上，
/// 一次超大请求即可显著撑大 DB 与每轮上下文（局域网开启时同网段设备都可发）。
/// 1 MiB 远超正常输入；更大的内容应改用 `/api/paste`（有独立的 5 MiB 上限）或 @引用文件。
const MAX_CHAT_CONTENT_BYTES: usize = 1024 * 1024;
/// 单条消息随附图片的**base64 总字节上限**。单张图片按 data URL 发给模型，且会落库、
/// 并进入后续每轮上下文；不设限时几张超大图即可让每轮请求爆掉窗口。
const MAX_CHAT_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// 校验一条用户输入（正文与图片）：返回错误响应或已序列化的 images JSON。
///
/// `/api/chat`、`/api/runs/:id/input`、`/api/sessions/:id/queue` 共用同一套上限，
/// 避免新入口成为绕过限制的旁路（三处各自复制上限必然漂移）。
/// 错误用 `Box<Response>` 规避 clippy 的 large-err-variant 告警（axum Response 较大）。
#[allow(clippy::result_large_err)]
fn validate_input(
    content: &str,
    images: &[crate::llm::ImagePart],
) -> Result<Option<String>, Response> {
    if content.trim().is_empty() && images.is_empty() {
        return Err(bad_request("内容为空"));
    }
    if content.len() > MAX_CHAT_CONTENT_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({
                "error": format!(
                    "消息内容过大（{} 字节，上限 {} 字节）；长文本请改用大文本粘贴或 @引用文件",
                    content.len(),
                    MAX_CHAT_CONTENT_BYTES
                )
            })),
        )
            .into_response());
    }
    let images_bytes: usize = images.iter().map(|i| i.data.len()).sum();
    if images_bytes > MAX_CHAT_IMAGE_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({
                "error": format!(
                    "图片总大小过大（{images_bytes} 字节，上限 {MAX_CHAT_IMAGE_BYTES} 字节）"
                )
            })),
        )
            .into_response());
    }
    Ok(if images.is_empty() {
        None
    } else {
        serde_json::to_string(images).ok()
    })
}

/// 提交任务：创建 run（DB pending）→ 后台执行 → 立即返回 202 {run}。
/// 事件订阅走 GET /api/runs/:id/events（先重放后实时）；
/// **任务生命周期与前端连接解耦**——F5 刷新 / 切换会话 / 断网均不影响后台执行。
async fn chat(State(state): State<SharedState>, Json(req): Json<ChatReq>) -> Response {
    let images_json = match validate_input(&req.content, &req.images) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(_session) = state.db.get_session(&req.session_id).ok().flatten() else {
        return session_not_found();
    };
    let run = match state.runs.create_with_mode(
        &req.session_id,
        &req.content,
        None,
        images_json.as_deref(),
    ) {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({"error": e.to_string()})),
            )
                .into_response()
        }
    };
    // 经由 `agent::spawn_run` 而非裸 spawn：任务 future panic 时能补一次终态收尾，
    // 避免 run 永久停在 running / 活跃 entry 泄漏，把会话永久锁死（见 spawn_run 文档）。
    agent::spawn_run(state.clone(), run.id.clone(), true);
    (StatusCode::ACCEPTED, Json(run)).into_response()
}


#[derive(serde::Serialize)]
struct SettingsDto {
    skills_dir: String,
    llm_models: Vec<crate::settings::ModelCfg>,
    llm_active: String,
    max_iterations: usize,
    /// 是否监听局域网（0.0.0.0）供同网段设备访问；保存后**立即生效**（无需重启，见 `spawn_lan_supervisor`）。
    #[serde(default)]
    lan_enabled: bool,
    /// 开启局域网时本机供设备访问的地址列表（如 `["http://192.168.1.5:7610"]`）。
    #[serde(default)]
    lan_urls: Vec<String>,
}

async fn get_settings(State(state): State<SharedState>) -> Response {
    let get = |k: &str| state.db.get_setting(k).ok().flatten().unwrap_or_default();
    let lan_enabled = get("lan_enabled") == "1";
    let lan_urls = if lan_enabled { lan_urls() } else { Vec::new() };
    Json(SettingsDto {
        skills_dir: state
            .db
            .get_setting("skills_dir")
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                crate::skills::resolve_dir(&state.db)
                    .to_string_lossy()
                    .into_owned()
            }),
        llm_models: crate::settings::load_models(&state.db),
        llm_active: get("llm_active"),
        // 回传**原始**存储值：不限制（未设置 / 非法 / 显式 0）一律回传 0，显式 N 回传 N。
        // 不能用 `max_iterations_opt`——它把「不限制」投影成 `None`，回传后设置页
        // 会把 `null` 与「清空输入框」混为一谈。
        max_iterations: crate::settings::max_iterations_raw(&state.db),
        lan_enabled,
        lan_urls,
    })
    .into_response()
}

/// 探测本机局域网 IPv4 地址列表（供移动设备访问）。
///
/// 主路径：解析 `netstat -rn` 的默认路由（目的 0.0.0.0）对应的**本机接口 IP**。
/// 这是「真正能出局域网」的网卡——物理网卡有默认路由，而 VMware/Hyper-V 等
/// 虚拟网卡没有默认路由，天然被排除。Clash TUN 也有默认路由但地址落在
/// 198.18.0.0/15 fake-ip 保留段，显式排除。
///
/// 兜底：netstat 解析失败时枚举全部 IPv4，按名称/网段特征剔除虚拟网卡。
/// 返回形如 `http://192.168.1.5:7610`。无候选时返回空 Vec。
fn lan_urls() -> Vec<String> {
    let port = server_port();
    let mut ips = default_route_ips();
    if ips.is_empty() {
        ips = fallback_physical_ips();
    }
    let mut out: Vec<String> = ips
        .into_iter()
        .filter(|ip| !is_clash_fake_ip(*ip) && !ip.is_loopback() && !ip.is_unspecified())
        .map(|ip| format!("http://{ip}:{port}"))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// 是否为 Clash/Meta TUN 的 fake-ip 保留段（198.18.0.0/15）：这类地址只在代理
/// 虚拟网卡上出现，局域网设备无法访问。
fn is_clash_fake_ip(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 198 && o[1] & 0xFE == 18
}

fn server_port() -> u16 {
    crate::server_port()
}

/// 解析 `netstat -rn` 中默认路由（`0.0.0.0  0.0.0.0  <网关>  <接口IP>`）的接口 IP。
/// Windows 下物理网卡必有默认路由；虚拟网卡（VMware/Hyper-V）没有。
fn default_route_ips() -> Vec<std::net::Ipv4Addr> {
    let out = match std::process::Command::new("netstat").arg("-rn").output() {
        Ok(o) => o.stdout,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out);
    let mut ips = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // 默认路由行：目的=0.0.0.0 掩码=0.0.0.0 网关=任意 接口IP=本机地址
        if fields.len() >= 5 && fields[0] == "0.0.0.0" && fields[1] == "0.0.0.0" {
            if let Ok(ip) = fields[3].parse::<std::net::Ipv4Addr>() {
                ips.push(ip);
            }
        }
    }
    ips
}

/// 兜底：枚举本机全部 IPv4（get_if_addrs），剔除虚拟/代理网卡特征。
fn fallback_physical_ips() -> Vec<std::net::Ipv4Addr> {
    let Ok(ifs) = get_if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    ifs.into_iter()
        .filter_map(|iface| match iface.ip() {
            std::net::IpAddr::V4(v4) => Some((iface.name.to_lowercase(), v4)),
            _ => None,
        })
        .filter(|(name, ip)| {
            !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !is_clash_fake_ip(*ip)
                && ![
                    "vmnet",
                    "virtual",
                    "hyper-v",
                    "vethernet",
                    "bluetooth",
                    "tailscale",
                    "zerotier",
                    "docker",
                    "wsl",
                    "loopback",
                ]
                .iter()
                .any(|k| name.contains(k))
        })
        .map(|(_, ip)| ip)
        .collect()
}

/// 三态反序列化：字段**缺失** → `None`；字段为 `null` → `Some(None)`；字段为值 → `Some(Some(v))`。
///
/// 为什么需要：设置接口是「部分更新」，必须区分「没带这个字段（别动）」与
/// 「显式清空这个字段（恢复默认）」。`Option<usize>` 把两者合并成 None，导致
/// 设置页清空输入框后无法真正回到「未设置」——旧值一直留在库里。
fn double_option<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(de)?))
}

#[derive(Deserialize)]
struct SettingsPut {
    skills_dir: Option<String>,
    llm_models: Option<Vec<crate::settings::ModelCfg>>,
    llm_active: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    max_iterations: Option<Option<usize>>,
    /// 局域网监听开关（保存后立即生效，无需重启）
    #[serde(default)]
    lan_enabled: Option<bool>,
}

async fn put_settings(State(state): State<SharedState>, Json(req): Json<SettingsPut>) -> Response {
    let put = |k: &str, v: &Option<String>| -> Result<(), anyhow::Error> {
        if let Some(val) = v {
            state.db.set_setting(k, val)?;
        }
        Ok(())
    };
    let result = (|| -> anyhow::Result<()> {
        put("skills_dir", &req.skills_dir)?;
        if let Some(n) = req.max_iterations {
            match n {
                // 显式数字：原样落库（读取端解释：0 = 不限制 / N = 上限 N）。
                // **不得**把 0 改写成别的值——那会让「无限」静默退化。
                Some(n) => state.db.set_setting("max_iterations", &n.to_string())?,
                // 显式 null = 清空该设置 → 回到「未设置」，读取端同样解释为不限制。
                None => {
                    state.db.delete_setting("max_iterations")?;
                }
            }
        }
        if let Some(lan) = req.lan_enabled {
            // 局域网监听开关：写 settings；常驻的 `spawn_lan_supervisor` 会在 ≤2s 内读到并
            // 就地切换监听地址（无需重启）。防火墙规则同在此处同步。
            // 同时同步 Windows 防火墙入站规则（开启即放行端口、关闭即移除），
            // 否则即使已绑 0.0.0.0，局域网设备也会被防火墙拦截。
            state
                .db
                .set_setting("lan_enabled", if lan { "1" } else { "0" })?;
            let port = crate::server_port();
            std::thread::spawn(move || crate::apply_lan_firewall(port, lan));
        }
        if let Some(models) = &req.llm_models {
            let active = req
                .llm_active
                .clone()
                .or_else(|| models.first().map(|m| m.name.clone()))
                .unwrap_or_default();
            crate::settings::save_models(&state.db, models, &active)?;
        } else if let Some(active) = &req.llm_active {
            // 仅切换当前模型
            state.db.set_setting("llm_active", active)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        return server_err(e);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn list_skills(State(state): State<SharedState>) -> Response {
    let dir = crate::skills::resolve_dir(&state.db);
    Json(serde_json::json!({
        "dir": dir.to_string_lossy(),
        "skills": crate::skills::list(&dir),
    }))
    .into_response()
}

/// 子代理类型清单：内置两类 + `.coder/agents/` 与全局自定义。
/// 返回每类的 `name` / `description` / `when_to_use` / `tools` / `builtin`，
/// **不返回指令正文**（正文只在子代理运行时注入）。
async fn list_agents(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    let cwd = match resolve_query_cwd(&state, &q) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    let agents = crate::agents::collect(&cwd);
    let items: Vec<serde_json::Value> = agents
        .iter()
        .map(|a| {
            serde_json::json!({
                "name": a.name,
                "description": a.description,
                "when_to_use": a.when_to_use,
                "tools": a.tools,
                "builtin": a.builtin,
                "source": a.source,
            })
        })
        .collect();
    Json(serde_json::json!({
        "dir": crate::agents::AGENTS_DIR,
        "global_dir": crate::paths::agents_dir().to_string_lossy(),
        "agents": items,
    }))
    .into_response()
}

/// 全部工具清单（`GET /api/tools`）：内置 + MCP + 插件，供「工具查看」弹窗按来源分组展示。
///
/// 内置工具经 [`crate::tools::BuiltinTools::status`] 给出；条件性内置工具
/// （use_skill / spawn_subagent / mcp_reconnect / update_plan）不在 `status()` 里，
/// 单独补上——否则弹窗会出现「能调用但列表里找不到」的空白。
async fn list_tools(State(state): State<SharedState>) -> Response {
    let (mcp, plugin_tools) = tokio::join!(state.mcp.tool_defs(), state.plugins.tool_defs());
    let mut builtin = state.tools.status();
    for d in [
        crate::skills::tool_def_def(),
        crate::subagent::tool_def_def(),
        crate::agent::mcp_reconnect_tool_def_def(),
        crate::plan::tool_def_def(),
    ] {
        if builtin
            .iter()
            .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(d.name.as_str()))
        {
            continue;
        }
        builtin.push(serde_json::json!({ "name": d.name, "description": d.description }));
    }
    let mcp: Vec<serde_json::Value> = mcp
        .into_iter()
        .map(|t| serde_json::json!({ "name": t.name, "description": t.description, "mcp": true }))
        .collect();
    let plugin_tools: Vec<serde_json::Value> = plugin_tools
        .into_iter()
        .map(|t| serde_json::json!({ "name": t.name, "description": t.description, "plugin": true }))
        .collect();
    Json(serde_json::json!({
        "builtin": true,
        "tools": builtin,
        "mcp_tools": mcp,
        "plugin_tools": plugin_tools,
    }))
    .into_response()
}

mod files;
use files::{
    add_bookmark, list_dirs, list_files, list_rules, new_workspace, pick_workspace, remove_bookmark,
    save_paste,
};
pub(crate) use files::cleanup_paste_dir;
#[cfg(test)]
use files::{is_drive_root, next_available_dir, PasteReq};
#[cfg(test)]
use files::MAX_PASTE_BYTES;
pub(super) use files::RulesQuery;

// ---------- 统一的响应构造 ----------
//
// 这三类响应在 routes.rs 里被重复写了 20+ 次（每次 4 行）（`Json(serde_json::json!(...))`
// + `into_response()`），既占篇幅又容易写漏、写错状态码——例如「会话不存在」有 8 处，
// 其中一处曾误用 400（客户端无法用统一判据处理，见 `.coder/memory/代码质量基线.md`）。
// 收敛为命名函数后，状态码与文案各只有一处定义。

mod respond;
pub(crate) use respond::server_err;
use respond::{bad_request, error_response, resolve_query_cwd, session_not_found};

// ---------- 内嵌前端静态资源 ----------

#[derive(rust_embed::RustEmbed)]
#[folder = "../../frontend/dist"]
struct Assets;

async fn assets(uri: Uri) -> Response {
    let raw = uri.path().trim_start_matches('/');
    let path = if raw.is_empty() { "index.html" } else { raw };
    // index.html 不缓存（引用带哈希的 assets）；哈希资源可永久缓存
    let cache = if path == "index.html" || path.ends_with(".html") {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    };
    match Assets::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path)
                .first_or_octet_stream()
                .to_string();
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, cache.to_string()),
                ],
                content.data,
            )
                .into_response()
        }
        // SPA 回退：未知路径一律回 index.html
        None => match Assets::get("index.html") {
            Some(content) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                content.data,
            )
                .into_response(),
            None => (
                StatusCode::NOT_FOUND,
                "前端资源未构建：请先执行 frontend 构建",
            )
                .into_response(),
        },
    }
}

#[cfg(test)]
mod tests;
