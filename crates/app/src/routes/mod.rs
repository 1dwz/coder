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
use crate::db::resolve_message_kind;
use crate::state::SharedState;

/// 子代理类型定义读写端点（列表 / 详情 / 新建与编辑 / 删除），从本文件抽出：
/// 与 [`modes_admin`] 同构的**配置管理面**（用户此前只能手写 `.coder/agents/*.md`）。
mod agents_admin;
/// MCP / 插件管理端点（从本文件抽出，见其模块文档）。
mod mcp_plugins;
/// 模式定义读写端点（列表 / 详情 / 新建与编辑 / 删除），从本文件抽出：
/// 这组端点是**配置管理面**，与对话/任务主链路无关（同 [`mcp_plugins`] 的划分理由）。
mod modes_admin;
#[cfg(test)]
pub(crate) use modes_admin::mode_json_for_test;
mod runs;
mod tasks;
mod tool_registry;

/// 终态事件 JSON 的唯一构造实现位于 [`runs`]（DB 终态摘要需与其同构，故对外重导出）。
pub(crate) use runs::terminal_payload_json;

/// 主路由（State = SharedState）：由 main.rs 在 merge 完 autopilot::router() 后统一 with_state。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/", get(assets))
        .route("/*path", get(assets))
        .route("/api/health", get(health))
        // 局域网鉴权入口：`/api/auth` 是 gate 中间件唯一放行的 /api 路径（见 `crate::auth`）
        .route("/api/auth", post(crate::auth::login))
        .route("/api/auth/rotate", post(crate::auth::rotate))
        .route("/api/session", post(create_session))
        .route("/api/sessions", get(list_sessions))
        .route(
            "/api/sessions/:id",
            get(get_session_dto).delete(delete_session),
        )
        .route("/api/sessions/:id/model", post(set_session_model))
        .route("/api/sessions/:id/rename", post(rename_session))
        .route("/api/pins", get(list_pins))
        .route("/api/pins/toggle", post(toggle_pin))
        .route("/api/workspaces/names", get(list_workspace_names))
        .route("/api/workspaces/rename", post(rename_workspace))
        .route("/api/sessions/:id/messages", get(list_messages))
        .route("/api/sessions/:id/tokens", get(session_tokens))
        // 手动压缩上下文（与自动压缩同一条摘要与落库链路）；预览与执行共用一个路径，
        // 分开两种方法而不是靠 query 开关：两者副作用不同（一个只读、一个改库）。
        .route(
            "/api/sessions/:id/compact",
            get(compact_preview).post(compact_now),
        )
        .route(
            "/api/sessions/:id/active-run",
            get(runs::session_active_run),
        )
        .route(
            "/api/sessions/:id/last-changes",
            get(runs::session_last_changes),
        )
        .route("/api/chat", post(chat))
        .route("/api/runs/:id/events", get(runs::run_events))
        .route("/api/runs/:id/status", get(runs::run_status))
        .route("/api/runs/:id/cancel", post(runs::cancel_run))
        .route("/api/runs/:id/retry", post(runs::retry_run))
        .route("/api/runs/:id/changes", get(runs::run_changes))
        .route("/api/runs/:id/undo", post(runs::undo_run))
        .route("/api/runs/:id/input", post(runs::input_to_run))
        // 回答 ask_user_question（唤醒阻塞中的工具调用）；只能投给**该 run** 挂起的提问
        .route("/api/runs/:id/answer", post(runs::answer_run))
        .route("/api/runs", get(runs::list_runs))
        .route(
            "/api/sessions/:id/queue",
            get(runs::list_queue).post(runs::queue_run),
        )
        .route(
            "/api/sessions/:id/queue/:qid",
            delete(runs::remove_queue).patch(runs::update_queue),
        )
        .route("/api/tasks", get(tasks::list_tasks))
        .route("/api/tasks/:id/cancel", post(tasks::cancel_task))
        .route("/api/settings", get(get_settings).put(put_settings))
        // 模型目录（models.dev）：候选查询 + 手动刷新。缓存与刷新由
        // `main.rs::spawn_maintenance` 维护，这两个端点只读/触发一次拉取。
        .route("/api/model-catalog", get(model_catalog_search))
        .route("/api/model-catalog/reload", post(model_catalog_reload))
        .route(
            "/api/tools",
            get(list_tools)
                .post(tool_registry::add_tool)
                .delete(tool_registry::remove_tool),
        )
        // 模式系统（多模式 + 会话前选择 + 会话后锁定）。
        // `/api/presets` 保留为兼容别名：老前端/外部调用方仍能拉到同一份清单。
        .route("/api/modes", get(list_modes))
        .route("/api/presets", get(list_modes))
        // 单个模式的完整定义 / 新建与编辑 / 删除（写 `<cwd>/.coder/modes/<name>.md`）。
        .route(
            "/api/modes/:name",
            get(modes_admin::get_mode)
                .put(modes_admin::put_mode)
                .delete(modes_admin::delete_mode),
        )
        // 生效工具预览（只读）：该模式下**实际会下发**哪些工具、被哪一层拦下。
        // 判据与真实下发完全同源（`agent::assemble_tool_defs` + `Pipeline::check`），
        // 因此它不会与真实行为分叉；`cwd` / `session_id` 二选一。
        .route(
            "/api/modes/:name/effective",
            get(modes_admin::mode_effective),
        )
        // 指令预览（只读）：某模式 / 子代理类型最终下发的 system 全文（与真实运行同源）。
        .route("/api/prompt/preview", get(modes_admin::prompt_preview))
        .route("/api/mcp/servers", get(mcp_plugins::list_mcp_servers))
        .route("/api/mcp/reload", post(mcp_plugins::mcp_reload))
        .route(
            "/api/mcp/servers/:name/reconnect",
            post(mcp_plugins::mcp_reconnect),
        )
        .route("/api/mcp/servers/:name/stop", post(mcp_plugins::mcp_stop))
        .route(
            "/api/mcp/servers/:name/enabled",
            post(mcp_plugins::mcp_set_enabled),
        )
        .route(
            "/api/plugins/servers",
            get(mcp_plugins::list_plugins).post(mcp_plugins::plugin_upsert),
        )
        .route("/api/plugins/reload", post(mcp_plugins::plugin_reload))
        .route(
            "/api/plugins/servers/:name",
            delete(mcp_plugins::plugin_remove),
        )
        .route(
            "/api/plugins/servers/:name/reconnect",
            post(mcp_plugins::plugin_reconnect),
        )
        .route(
            "/api/plugins/servers/:name/stop",
            post(mcp_plugins::plugin_stop),
        )
        .route(
            "/api/plugins/servers/:name/enabled",
            post(mcp_plugins::plugin_set_enabled),
        )
        .route("/api/skills", get(list_skills))
        // 命令（人机双入口的流程指引）：内置 + 全局 + 项目级三层层叠。
        // 人侧给输入区的 `/` 补全，模型侧给 `use_command` 的清单——同一份数据，不另写一份。
        .route("/api/commands", get(list_commands))
        .route("/api/files", get(list_files))
        .route("/api/rules", get(list_rules))
        // 子代理类型：清单（含指令正文）+ 单类型详情 + 增删改。
        // 清单从此由 `agents_admin` 提供（字段是原 `list_agents` 的**超集**，
        // 只读消费点不受影响，另加了 `origin` / `instructions` / `file`）。
        .route("/api/agents", get(agents_admin::list_agents))
        .route(
            "/api/agents/:name",
            get(agents_admin::get_agent)
                .put(agents_admin::put_agent)
                .delete(agents_admin::delete_agent),
        )
        // 子代理类型的生效预览（只读）：派给它一个任务时它实际能调用哪些工具。
        // 与模式预览分开是因为**入参不同**——子代理跑在 `default`（父模式不传染）、
        // 限深 1（不派生子代理），见 `agents_admin::agent_effective`。
        .route(
            "/api/agents/:name/effective",
            get(agents_admin::agent_effective),
        )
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
        // 目录刚在校验里确认过，因此这里是 `true`——用同一构造函数保证载荷同形。
        Ok(s) => Json(session_dto(&s, true)).into_response(),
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
    let queued_counts = match state.db.queued_counts() {
        Ok(m) => m,
        Err(e) => return server_err(e),
    };
    match state.db.list_sessions_with_runs(!q.include_subagents) {
        Ok(rows) => {
            // 工作区目录存在性：按归一路径**去重后**各判一次。几十条会话通常只落在少数几个
            // 工作区，逐个 stat 是白费；而同一工作区的多条会话必须给出**同一答案**。
            let mut dirs = CwdDirs::default();
            let dtos: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(s, brief)| {
                    let model = session_models.get(&s.id);
                    let queued = queued_counts.get(&s.id).copied().unwrap_or(0);
                    let exists = dirs.get(&s.cwd);
                    serde_json::json!({
                        "id": s.id,
                        "cwd": s.cwd,
                        "cwd_exists": exists,
                        "title": s.title,
                        // 模式锁定信息：前端据此在会话列表/聊天区标注「本会话已锁定为 X」。
                        // `mode = null` 既可能是「尚未提交过」，也可能是「锁定为默认全能力」——
                        // 区分二者的判据是「该会话有没有消息」。
                        "mode": s.mode,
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

/// 单会话的读取 / **存在性探针**（`GET /api/sessions/:id`）。
///
/// 存在的理由：前端轮询到「当前打开的会话不在列表里」时，需要区分三种情况
/// ——「它在别处被删了」「它刚创建还没来得及进这一轮列表」「它在 500 行上限之外」。
/// 光靠列表回答不了，必须有逐个问的能力。
///
/// 状态码严格分流（同本模块其它会话端点）：不存在 **404**、DB 故障 **500**。
/// 把 500 塌成 404 会让前端在「后端失联」时误判成「会话被删」，然后清掉用户正在看的视图。
///
/// 载荷与列表行**同形**（含 `cwd_exists`）：前端在这条路径上也会复用它来刷新当前会话，
/// 两处字段不一致会让界面在刷新前后显示不同的只读状态。
async fn get_session_dto(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.get_session(&id) {
        Ok(Some(s)) => {
            let exists = crate::workspaces::dir_exists(&s.cwd);
            Json(session_dto(&s, exists)).into_response()
        }
        Ok(None) => session_not_found(),
        Err(e) => server_err(e),
    }
}

/// 会话 DTO：`Session` 的全部字段 + **工作区目录是否仍在**。
///
/// 为什么把「目录还在不在」放在会话 DTO 里：工作区目录被删除后该会话必然是只读的
/// （判据见 [`crate::run_mode::RunMode::effective`]），而界面要在**不打开任务**的情况下
/// 也能如实标注它（侧栏角标、聊天区常驻提示、设置页工具分区）。前端判断不了——
/// 路径是**服务器**上的路径，浏览器无从 stat。
pub(super) fn session_dto(s: &crate::db::Session, cwd_exists: bool) -> serde_json::Value {
    serde_json::json!({
        "id": s.id,
        "cwd": s.cwd,
        "cwd_exists": cwd_exists,
        "title": s.title,
        // 模式锁定信息（会话级）：`mode = None` = 尚未提交过（仍可选）/ 锁定为默认全能力。
        // 两义靠「本会话有没有消息」区分，故不下发额外的可选项开关字段：
        // 模式系统对任何工作区都可用（身份文件不再禁用模式，见 `crate::modes` 模块文档）。
        "mode": s.mode,
        "created_at": s.created_at,
        "updated_at": s.updated_at,
    })
}

/// 工作区目录存在性缓存（键为归一路径）。
///
/// 只用于「一次请求内不要重复 stat 同一个工作区」：不跨请求存活，因而没有失效问题，
/// 也不会随运行时间增长（符合 7x24 的有界性要求——它不是注册表，随请求一起结束）。
#[derive(Default)]
struct CwdDirs {
    seen: std::collections::HashMap<String, bool>,
}

impl CwdDirs {
    fn get(&mut self, cwd: &str) -> bool {
        let key = crate::paths::normalize_workspace_path(cwd);
        *self
            .seen
            .entry(key)
            .or_insert_with(|| crate::workspaces::dir_exists(cwd))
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
    match state.db.get_session(&id) {
        Ok(Some(_)) => {}
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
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

#[derive(Deserialize)]
struct SessionRenameReq {
    /// 新标题。服务端会折叠空白并按字符截断；归一后为空则 400。
    title: String,
}

/// 手动重命名会话标题。返回 `{ ok, title }`（`title` 是**归一化后实际入库**的值）。
///
/// 与自动标题生成的关系：`title::is_default_title` 用「标题 == 工作目录 basename」判定
/// 「还没被改过」，所以手动改名后自动生成不会再覆盖它（见 `title.rs` 模块头）。
/// 反过来，把标题改成恰好等于目录名会被视为「仍是默认值」——这是该判据固有的歧义，
/// 代价只是可能被重新生成一次，不值得为此加一列标志位。
async fn rename_session(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SessionRenameReq>,
) -> Response {
    match state.db.get_session(&id) {
        Ok(Some(_)) => {}
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    }
    let title = crate::title::normalize_manual_title(&req.title);
    if title.is_empty() {
        return bad_request("标题不能为空");
    }
    match state.db.rename_session(&id, &title) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "title": title })).into_response(),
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
/// 只改显示名，不动真实路径——cwd 仍按原目录参与寻址（它不是沙箱，见 `tools/fs` 与文档 §1.5）。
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
    // 先终止该会话的后台任务，再取消它的 run，最后删库。
    //
    // **顺序理由**：① 杀进程树是最慢的一步（要遍历子进程），放在最前可以尽早开始；
    // ② 若反过来先删库，`kill` 触发的终态回调会去查一个已不存在的会话——那与
    //   「任务启动时就没有会话」不可区分，排障时看不出真相；
    // ③ 杀掉时若会话恰好还在，终态回调可能往它写一条消息——无害，紧接着的级联删除会清掉。
    //
    // 不按会话过滤的旧行为会直接杀光全部后台任务（包括别的会话正在跑的）——
    // 那正是用户会立刻察觉的误伤，故本步骤必须带 `id`。
    let killed = state.tools.kill_background_tasks_of_session(&id);
    if killed > 0 {
        tracing::info!(session = %id, count = killed, "已随会话删除终止其后台任务");
    }
    // 取消该会话所有活跃任务（协作式信号），再删库（任务若仍在跑，其后续事件成为孤儿记录，可接受）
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
///
/// 路由层**所有**布尔查询参数共用这一个实现：`?include_subagents=1` 这类写法太自然
/// （curl/shell 里到处是 1/0），而 axum 默认的 `bool` 反序列化只认 `true`/`false`，
/// 直接把整条列表请求顶成 400。此前 `include_superseded` 已因同样的抱怨放宽过，
/// 两处口径不同就是「文档没写清」之外的第二个坑。
pub(super) fn de_bool_or_int<'de, D>(d: D) -> Result<bool, D::Error>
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
    //
    // **会话仍有活跃任务时绝对不能补**：未返回的 tool 是进行中，不是中断。
    // 实测（2026-09-21）：进程一直活着，`spawn_subagent` 跑了 11 分钟尚未返回，
    // GET /messages 把三条进行中的调用写成「进程重启/看门狗重启」，随后真结果入库
    // 变成同一 call_id 两行，自愈留下假失败、丢掉真结果——用户看到的就是「任务中断了」。
    let active = match state.db.session_has_active_run(&id) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(session = %id, "查询活跃任务失败，跳过中断缺口落盘: {e:#}");
            true
        }
    };
    if !active {
        if let Err(e) = state
            .db
            .backfill_dangling_tool_results(&id, "上次任务中断（进程重启/看门狗重启）")
        {
            tracing::warn!(session = %id, "list_messages 触发中断缺口落盘失败: {e:#}");
        }
    }
    match state
        .db
        .list_messages_filtered(&id, query.include_superseded)
    {
        Ok(m) => Json(serde_json::json!({
            "messages": m,
            // 已提交但尚未落成消息的补入输入（见 `Db::list_pending_run_inputs_for_session`）。
            // 不带上它们，用户在「输入已提交、轮边界未到」这段窗口里刷新页面就会看到纠偏内容凭空消失。
            "pending_inputs": pending_run_inputs_json(&state, &id),
        }))
        .into_response(),
        Err(e) => server_err(e),
    }
}

/// 会话待生效补入输入 → 前端可直接渲染的气泡形态。
///
/// 失败时**返回空数组而不是报错**：这是附加信息，读不到不该连累历史重建
/// （历史消息本身是主载荷，缺了它会整块空白）。
fn pending_run_inputs_json(state: &SharedState, session_id: &str) -> Vec<serde_json::Value> {
    let rows = match state.db.list_pending_run_inputs_for_session(session_id) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(session = %session_id, "读取待生效补入输入失败: {e:#}");
            return Vec::new();
        }
    };
    rows.iter()
        .map(|i| {
            serde_json::json!({
                // 负 id 是刻意的：`run_inputs.id` 与 `messages.id` 是两张表的独立自增，
                // 直接透出会与某条真实消息撞 key（前端列表 key 冲突 → React 迁移 DOM → 闪屏）。
                // 以 `-id` 表达「尚未成为消息的临时行」，天然不会与任何真实消息 id 相同。
                "id": -i.id,
                "role": "user",
                "content": i.content,
                "images": i.images,
                // kind 必须透出条目自带的那一份（后台任务回注 = `background_task`）。
                // 旧实现在这里硬编码 `input`，于是「已提交、轮边界未到」这段窗口里 F5 拿到的
                // 是「⏳ 待生效」插入气泡，而它落成消息后又变成卡片——同一条内容两种身份。
                // 回落判据与另两条落库路径共用 [`resolve_message_kind`]（NULL → `input`）。
                "kind": resolve_message_kind(i.kind.as_deref()),
                // 已提交、待生效：前端据此显示「待生效」而非「执行中插入」。
                "pending": true,
                "created_at": i.created_at,
            })
        })
        .collect()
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
struct ChatReq {
    session_id: String,
    content: String,
    /// 可选：随消息提交的图片（粘贴/拖拽的 PNG 等）。
    /// 每项 `{ mime, data }`，data 为 base64（不含 data URL 前缀）。
    #[serde(default)]
    images: Vec<crate::llm::ImagePart>,
    /// 可选：运行模式。省略 = 默认全能力；`plan` = 只读（写类工具不下发也不执行）。
    /// 非法值被拒绝而不是降级，见 `RunMode::parse_requested`。
    #[serde(default)]
    mode: Option<String>,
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
/// 长期目标（`POST /api/sessions/:id/goal`）**同样走这里**：它一旦接受图片，
/// 就成了第四条图片入口——不共用上限的话，目标首轮可以塞进任意大的一批图。
/// 错误用 `Box<Response>` 规避 clippy 的 large-err-variant 告警（axum Response 较大）。
#[allow(clippy::result_large_err)]
pub(crate) fn validate_input(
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
    let session = match state.db.get_session(&req.session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    // 模式解析：**先过请求侧严格校验（含「工作区有身份文件即禁用」），再过会话级锁定**。
    //
    // 顺序不可颠倒：先看锁定会让「身份文件已禁用模式」的会话在提交时被会话锁定值静默接管，
    // 而用户压根没选过模式。
    let requested =
        match crate::run_mode::RunMode::parse_requested(&session.cwd, req.mode.as_deref()) {
            Ok(m) => m,
            // 非法 mode / 模式系统被禁用 是**调用方的输入错误** → 400；绝不能静默按默认模式跑：
            // 客户端以为要的是受限模式，实际却拿到一个能直接改文件的全能力任务。
            Err(e) => return bad_request(e),
        };
    // 会话级锁定：**首个任务定死模式**，此后所有轮次都用它。
    // `locked=false` → 尚未锁定（`None`，本轮写入锁定值）；`locked=true` → 锁定为 `value`
    //（`value=None` 表示锁定为默认全能力）。
    //
    // ⚠ 不能写成 `Some(if locked { value } else { None })`——那会把「未锁定」错当成
    // 「已锁定为默认全能力」，于是任何带具体模式的**首个**任务都会被 409 拒。
    let locked = match state.db.session_mode_lock(&req.session_id) {
        Ok(Some((true, value))) => Some(value),
        Ok(Some((false, _))) => None,
        Ok(None) => None,
        Err(e) => return server_err(e),
    };
    let resolved = match crate::modes::resolve_with_lock(requested.as_db(), locked) {
        Ok(r) => r,
        // 已锁定的会话收到不同的显式模式 → 409（不可在会话中途改模式）。
        Err(e) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response()
        }
    };
    // 首次提交：把会话锁定模式写库（原子，`mode_locked=0` 才写）。
    if let Some(value) = &resolved.lock_to {
        if let Err(e) = state
            .db
            .lock_session_mode(&req.session_id, value.as_deref())
        {
            return server_err(e);
        }
    }
    let run = match state.runs.create_with_mode(
        &req.session_id,
        &req.content,
        resolved.effective.as_deref(),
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
    /// 子代理模型配置（子代理默认 + 按类型覆盖）。空串 = 跟随上一层。
    #[serde(default)]
    subagent_models: crate::subagent_models::SubagentModels,
    /// **各用途的解析结果**（默认模型/子代理默认/每个子代理类型）：界面据此显示
    /// 「这个用途实际在用哪个模型、值来自哪一层、哪条绑定失效了」。
    ///
    /// 为什么由后端算而不是前端推：解析链只有一处实现（`settings::resolve_model`），
    /// 前端再算一遍就一定会与执行期用到的模型分叉——那是本功能最坏的失效形态。
    #[serde(default)]
    model_purposes: Vec<PurposeView>,
    /// 模型名 → 引用它的用途描述（界面用来提示「删这个会影响谁」）。
    #[serde(default)]
    model_references: std::collections::BTreeMap<String, Vec<String>>,
    /// 思考等级的**可选项与预算映射**（前端不再硬编码这张表，改数值只需改一处）。
    #[serde(default)]
    thinking: ThinkingOptions,
    /// 是否监听局域网（0.0.0.0）供同网段设备访问；保存后**立即生效**（无需重启，见 `spawn_lan_supervisor`）。
    #[serde(default)]
    lan_enabled: bool,
    /// 开启局域网时本机供设备访问的地址列表（如 `["http://192.168.1.5:7610"]`）。
    #[serde(default)]
    lan_urls: Vec<String>,
    /// 局域网访问口令（非回环来源必须出示；见 `crate::auth`）。
    /// 进程启动时保证已生成。能读到本响应说明已通过鉴权（或来自本机回环），
    /// 因此回显它是安全的——设置页需要把它显示出来才能复制给其它设备。
    #[serde(default)]
    lan_token: String,
    /// 普通对话里 `ask_user_question` 的等待上限（秒）。超时即作废本次提问、由模型自行决策。
    #[serde(default)]
    ask_timeout_secs: u64,
    /// 长期目标（goal）轮的轮数上限。
    #[serde(default)]
    goal_max_turns: u32,
    /// 因配额耗尽暂停后恢复时**追加**的轮数（回显**生效值**：未单独设置时等于
    /// `goal_max_turns`，与 `goal_max_turns` 的「读生效值」同口径）。
    #[serde(default)]
    goal_resume_turns: u32,
    /// 长期目标轮里 `ask_user_question` 的等待上限（秒，无人值守应远小于普通对话）。
    #[serde(default)]
    goal_ask_timeout_secs: u64,
    /// 长期目标的 token 预算（0 = 不设限；正数上限 `goal::TOKEN_BUDGET_LIMIT`）。
    #[serde(default)]
    goal_token_budget: i64,
    /// 全进程同时执行的子代理上限（读自实际生效的闸门，不是读设置原值——
    /// 设置可能被手改成 200 而闸门已钳到 64，界面必须显示**真正生效**的那个数）。
    #[serde(default)]
    subagent_max_concurrency: usize,
    /// 写路径限制档位（`off` / `workspace`，缺省 `off`）。只约束 `write_file` / `edit_file`
    /// 的**写入目标**；`read_file` / `list_dir` / `run_command` 不受它约束。
    #[serde(default)]
    write_sandbox: String,
}

/// 一个「模型用途」的视图行。
#[derive(serde::Serialize)]
struct PurposeView {
    /// `chat`（主对话） / `subagent`（子代理默认） / `subagent_type`（某类型）
    kind: String,
    /// 类型行的类型名（其它为空）
    #[serde(skip_serializing_if = "String::is_empty")]
    agent_type: String,
    /// 用户为该用途**显式绑定**的模型名（空 = 跟随上一层）
    bound: String,
    /// 实际生效的模型名（空 = 当前无可用模型）
    effective: String,
    /// 该用途是否被**显式绑定**（空 = 跟随上一层；界面据此显示「跟随默认」而非一个空下拉）
    configured: bool,
    /// 生效值来自哪一层（`settings::ModelSource` 的 snake_case 名）
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<crate::settings::ModelSource>,
    /// 该用途链条上被跳过的绑定（已删 / 已停用）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    problems: Vec<String>,
}

/// 思考配置的可选项与当前状态（前端据此渲染下拉与徽标，不再自己维护一张表）。
#[derive(serde::Serialize)]
struct ThinkingOptions {
    /// 等级（从低到高）。`off` 是最低那一档 —— 「不指定等级」是**另一个**语义
    /// （不发送任何思考参数），由前端单独给一项空值。
    levels: Vec<&'static str>,
    /// 思考参数的发送格式（含 `auto`）。
    formats: Vec<&'static str>,
    /// `reasoning_effort` 三态（`auto` / `on` / `off`）。
    effort_modes: &'static [&'static str],
    /// 思考参数被上游 4xx 拒绝、已自动降级的模型名。
    ///
    /// 降级是静默的（任务照常成功），不展示出来用户就永远不会知道
    /// 自己设的等级其实一个字段都没发出去 —— 「失效必须可见」。
    degraded: Vec<String>,
}

impl ThinkingOptions {
    fn current() -> Self {
        Self {
            levels: crate::thinking::level_names(),
            formats: crate::thinking::format_names(),
            effort_modes: crate::thinking::EFFORT_MODES,
            degraded: crate::llm::thinking_rejected_models(),
        }
    }
}

/// 组装各用途的解析视图。`cwd` 为空时只列内置子代理类型（自定义类型要读工作区）。
fn purpose_views(state: &SharedState, cwd: Option<&str>) -> Vec<PurposeView> {
    let db = &state.db;
    let sub = crate::subagent_models::load(db);
    let chat =
        crate::settings::resolve_model(db, crate::settings::Purpose::Chat { session_id: None });
    let mut out = vec![PurposeView {
        kind: "chat".into(),
        agent_type: String::new(),
        bound: crate::settings::default_model_name(db),
        effective: chat
            .model
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_default(),
        source: chat.source,
        problems: chat.problems,
        configured: !crate::settings::default_model_name(db).is_empty(),
    }];

    // 子代理默认：生效值 = 它自己（若可用），否则回落默认模型。
    //
    // 这里用「子代理默认」自己的解析结果而不是「某类型的解析结果」：类型行会叠加
    // 类型专属与父会话覆盖，展示「子代理默认这一层到底指向谁」必须剥掉那些覆盖。
    // `agent_type` 故意给一个不可能存在的名字（含 NUL），使类型专属那一层必然不命中。
    let sub_default = crate::settings::resolve_model(
        db,
        crate::settings::Purpose::Subagent {
            agent_type: "\u{0}不存在的类型\u{0}",
            parent_session_id: "",
        },
    );
    out.push(PurposeView {
        kind: "subagent".into(),
        agent_type: String::new(),
        bound: sub.default.clone(),
        effective: sub_default
            .model
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_default(),
        source: sub_default.source,
        problems: sub_default.problems,
        // 整份配置为空（子代理默认与所有类型都没绑）时，界面要能显示「未配置」
        // 而不是「绑定为空」的歧义态。
        configured: !sub.is_empty(),
    });

    // 类型行：只列**真正存在**的类型（定义文件被移除后不再出现在界面上，
    // 但它的旧绑定仍留在文件里——`subagent_models::load` 不主动删，避免用户临时移走文件就丢配置）。
    let types: Vec<String> = match cwd {
        Some(cwd) => crate::agents::collect(cwd)
            .into_iter()
            .map(|a| a.name)
            .collect(),
        None => crate::agents::builtins()
            .into_iter()
            .map(|a| a.name)
            .collect(),
    };
    for t in types {
        // 父会话传空串：展示的是「没有任何父会话覆盖时」的生效值；
        // 真实执行时若父会话显式指定了模型，子代理会跟随（界面在这一行下方说明）。
        let r = crate::settings::resolve_model(
            db,
            crate::settings::Purpose::Subagent {
                agent_type: &t,
                parent_session_id: "",
            },
        );
        out.push(PurposeView {
            kind: "subagent_type".into(),
            agent_type: t.clone(),
            bound: sub.type_model(&t).to_string(),
            effective: r.model.as_ref().map(|m| m.name.clone()).unwrap_or_default(),
            source: r.source,
            problems: r.problems,
            configured: !sub.type_model(&t).is_empty(),
        });
    }
    out
}

#[derive(Deserialize)]
pub(super) struct SettingsQuery {
    /// 可选工作区：给出时才能列出该工作区的**自定义**子代理类型。
    cwd: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct CatalogQuery {
    /// 查询词（模型 id 或它的一部分）。空 = 返回空表（不返回全量）。
    q: Option<String>,
    /// 返回条数（缺省 20，上限 `model_catalog::MAX_SEARCH_LIMIT`）。
    limit: Option<usize>,
}

/// 模型目录候选查询（`GET /api/model-catalog?q=glm-5.3`）。
///
/// 供设置页「自动填充」使用：用户输入 Model ID 时列出目录里的匹配项及其参数。
/// **只读**，不触发任何网络请求——数据来自常驻维护任务维护的本地缓存。
async fn model_catalog_search(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<CatalogQuery>,
) -> Response {
    let query = q.q.unwrap_or_default();
    let limit = q
        .limit
        .unwrap_or(crate::model_catalog::DEFAULT_SEARCH_LIMIT);
    let Some(snap) = state.catalog.snapshot() else {
        // 还没有任何目录（首次启动且尚未拉取成功）。**如实报出**而不是空表：
        // 前端据此显示「目录还没就绪」，而不是让用户以为「上游没有这个模型」。
        return Json(serde_json::json!({
            "ready": false,
            "updated_at": serde_json::Value::Null,
            "age_secs": serde_json::Value::Null,
            "results": [],
        }))
        .into_response();
    };
    let results = crate::model_catalog::search(&snap, &query, limit);
    Json(serde_json::json!({
        "ready": true,
        "updated_at": snap.updated_at,
        "age_secs": snap.age_secs(),
        "results": results,
    }))
    .into_response()
}

/// 手动刷新模型目录（`POST /api/model-catalog/reload`）。
///
/// 与 `POST /api/mcp/reload` 同口径：不必等下一轮维护。失败返回 500 并保留现有缓存。
async fn model_catalog_reload(State(state): State<SharedState>) -> Response {
    match crate::model_catalog::refresh(&state).await {
        Ok(n) => Json(serde_json::json!({
            "ok": true,
            "models": n,
            "updated_at": state.catalog.snapshot().map(|s| s.updated_at),
        }))
        .into_response(),
        Err(e) => server_err(e.context("刷新模型目录失败（已保留现有缓存）")),
    }
}

async fn get_settings(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<SettingsQuery>,
) -> Response {
    let get = |k: &str| -> Result<String, anyhow::Error> {
        Ok(state.db.get_setting(k)?.unwrap_or_default())
    };
    let lan_enabled = match get("lan_enabled") {
        Ok(v) => v == "1",
        Err(e) => return server_err(e),
    };
    let lan_token = match get(crate::auth::TOKEN_KEY) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let skills_dir = match state.db.get_setting("skills_dir") {
        Ok(Some(v)) => v,
        Ok(None) => crate::skills::resolve_dir(&state.db)
            .to_string_lossy()
            .into_owned(),
        Err(e) => return server_err(e),
    };
    let llm_active = match get("llm_active") {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    // 探测放最后：`lan_urls()` 要起一次 `netstat -rn` 子进程并枚举网卡，而上面任何一次
    // 读库失败都会以 500 收场。先做完所有可能失败的读，再付这笔开销——否则 DB 故障时
    // 每次打开设置页都白跑一个子进程（见 `.coder/rules/7x24服务器标准.md` 的有界性要求）。
    let lan_urls = if lan_enabled { lan_urls() } else { Vec::new() };
    let agent_types: Vec<String> = purpose_views(&state, q.cwd.as_deref())
        .into_iter()
        .filter(|v| v.kind == "subagent_type")
        .map(|v| v.agent_type)
        .collect();
    Json(SettingsDto {
        skills_dir,
        llm_models: crate::settings::load_models(&state.db),
        llm_active,
        subagent_models: crate::subagent_models::load(&state.db),
        model_purposes: purpose_views(&state, q.cwd.as_deref()),
        model_references: crate::settings::references(&state.db, &agent_types),
        thinking: ThinkingOptions::current(),
        lan_enabled,
        lan_urls,
        lan_token,
        ask_timeout_secs: crate::goal::setting_ask_timeout(&state.db),
        goal_max_turns: crate::goal::max_turns_setting(&state.db),
        goal_resume_turns: crate::goal::resume_turns_setting(&state.db),
        goal_ask_timeout_secs: crate::goal::setting_goal_ask_timeout(&state.db),
        goal_token_budget: crate::goal::token_budget_setting(&state.db),
        // 报**闸门实际生效值**（不是设置原值）：手改成 200 时闸门已钳到 64，
        // 界面显示原值会让人以为 200 生效了。
        subagent_max_concurrency: crate::subagent::global_gate_stats().0,
        // 同样报**归一后的生效值**：手写成 `WORKSPACE` / 乱写时工具侧按 off 跑，
        // 界面若原样回显那个串，用户会以为限制开着。
        write_sandbox: crate::tools::sandbox::setting(&state.db)
            .as_str()
            .to_string(),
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
    let port = crate::server_port();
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

/// 上下文压缩预览（`GET /api/sessions/:id/compact`）：这次点下去大概是什么情况。
///
/// 只估算不写库，因此不拒绝「有活跃任务」——前端需要它来把按钮说准（已到/未到阈值、
/// 大概多少 token），而活跃判定已经包含在响应里。
async fn compact_preview(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match crate::agent::manual_compact_preview(&state, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => not_found_or_server(&e),
    }
}

/// 手动压缩上下文（`POST /api/sessions/:id/compact`）。
///
/// 返回 `{compacted, dropped_count, tokens_before, tokens_after, summary_id, reason}`。
/// 三种结果必须分得清，否则界面会「什么都没变但弹一个成功」：
/// - `compacted=true` → 真的写了检查点；
/// - `compacted=false` → 没改任何库，附人话 `reason`（内容太少 / 压不动）；
/// - HTTP 错误 → 有任务在跑、未配置模型、摘要调用或落库失败（历史未被改动）。
async fn compact_now(State(state): State<SharedState>, AxumPath(id): AxumPath<String>) -> Response {
    match crate::agent::manual_compact(&state, &id).await {
        Ok(r) => Json(serde_json::json!({
            "compacted": r.compacted,
            "dropped_count": r.dropped_count,
            "tokens_before": r.tokens_before,
            "tokens_after": r.tokens_after,
            "summary_id": r.summary_id,
            "reason": r.reason,
        }))
        .into_response(),
        Err(e) => not_found_or_server(&e),
    }
}

/// 把「会话不存在」这类**客户端可修正**的失败报 404/400，其余归 500。
///
/// 手动压缩的失败原因全是一句话人话（“该会话有任务正在执行…”、“未配置可用的模型…”），
/// 必须直接回给客户端显示；而 `server_err` 会把它抹成「服务端内部错误」，
/// 用户就再也看不到“等任务结束再压缩”这句话。
fn not_found_or_server(e: &anyhow::Error) -> Response {
    let msg = e.to_string();
    if msg.contains("会话不存在") {
        return session_not_found();
    }
    error_response(StatusCode::BAD_REQUEST, msg)
}

#[derive(Deserialize)]
struct SettingsPut {
    skills_dir: Option<String>,
    llm_models: Option<Vec<crate::settings::ModelCfg>>,
    llm_active: Option<String>,
    /// 子代理模型配置（整份覆盖）。
    ///
    /// **省略它 = 不动这一项**（与 `skills_dir` 同口径）；要清空就显式传空对象。
    /// 这与 MCP 轴那边的「整份覆盖、省略即默认」不同，因为这里是同一份设置对象里的
    /// 一个并列字段，不是开关型语义。
    #[serde(default)]
    subagent_models: Option<crate::subagent_models::SubagentModels>,
    /// 局域网监听开关（保存后立即生效，无需重启）
    #[serde(default)]
    lan_enabled: Option<bool>,
    /// 普通对话提问超时（秒，1..；范围钳制在 `goal::ASK_TIMEOUT_MIN_SECS..=MAX`）。
    #[serde(default)]
    ask_timeout_secs: Option<u64>,
    /// 长期目标轮数上限（1..；钳制在 `1..=goal::MAX_TURNS_LIMIT`）。
    #[serde(default)]
    goal_max_turns: Option<u32>,
    /// 配额耗尽暂停后恢复时追加的轮数（钳制在 `1..=goal::MAX_TURNS_LIMIT`）。
    #[serde(default)]
    goal_resume_turns: Option<u32>,
    /// 长期目标轮提问超时（秒）。
    #[serde(default)]
    goal_ask_timeout_secs: Option<u64>,
    /// 长期目标 token 预算（0 = 不设限；负数按 0 处理）。
    #[serde(default)]
    goal_token_budget: Option<i64>,
    /// 全进程同时执行的子代理上限（钳制在 `subagent::GLOBAL_CONCURRENCY_MIN..=GLOBAL_CONCURRENCY_LIMIT`）。
    ///
    /// 保存后**立即生效**（不必重启）：与 `lan_enabled` 同口径——它是运行时闸门，
    /// 而不是只在启动读一次的配置。
    #[serde(default)]
    subagent_max_concurrency: Option<usize>,
    /// 写路径限制档位：`off`（缺省）| `workspace`。**只约束写**（`write_file` / `edit_file`）。
    ///
    /// 写入后立刻在下一工具轮生效（`execute_tool_round` 每轮读一次设置）。未知取值按
    /// `sandbox::WriteSandbox::parse` 归一（回落 `off`），不 400 拒收——与其它设置同口径。
    #[serde(default)]
    write_sandbox: Option<String>,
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
            // 用户改了模型配置 → 清掉这些模型的「思考参数被上游拒绝」记忆，
            // 重新给一次机会（否则改了格式/等级，降级记忆还在，新配置永远不会被尝试）。
            for m in models {
                crate::llm::forget_thinking_rejection(&m.name);
            }
        } else if let Some(active) = &req.llm_active {
            // 仅切换当前模型
            state.db.set_setting("llm_active", active)?;
        }
        // 子代理模型：只写不改模型库，因此与上面的分支互不影响。
        // 保存不做「模型名必须存在」的校验：模型可能临时改名，拒绝会让用户
        // 改个名字就存不进去；失效绑定由解析期跳过并在 `model_purposes.problems` 里如实上报。
        if let Some(sub) = &req.subagent_models {
            crate::subagent_models::save(&state.db, sub)?;
        }
        // 提问 / 长期目标设置：全部钳制到合法范围后写库。钳制（而不是 400 拒绝）
        // 与其它设置的宽容口径一致：写错一个数字不该让整份设置存不进去。
        if let Some(secs) = req.ask_timeout_secs {
            let clamped = secs.clamp(
                crate::goal::ASK_TIMEOUT_MIN_SECS,
                crate::goal::ASK_TIMEOUT_MAX_SECS,
            );
            state
                .db
                .set_setting(crate::goal::SETTING_ASK_TIMEOUT, &clamped.to_string())?;
        }
        if let Some(turns) = req.goal_max_turns {
            let clamped = turns.clamp(1, crate::goal::MAX_TURNS_LIMIT);
            state
                .db
                .set_setting(crate::goal::SETTING_MAX_TURNS, &clamped.to_string())?;
        }
        if let Some(turns) = req.goal_resume_turns {
            // 与 `goal_max_turns` 同一钳制口径：续期不是绕过「上限有界」的后门。
            let clamped = turns.clamp(1, crate::goal::MAX_TURNS_LIMIT);
            state
                .db
                .set_setting(crate::goal::SETTING_RESUME_TURNS, &clamped.to_string())?;
        }
        if let Some(secs) = req.goal_ask_timeout_secs {
            let clamped = secs.clamp(
                crate::goal::ASK_TIMEOUT_MIN_SECS,
                crate::goal::ASK_TIMEOUT_MAX_SECS,
            );
            state
                .db
                .set_setting(crate::goal::SETTING_GOAL_ASK_TIMEOUT, &clamped.to_string())?;
        }
        if let Some(budget) = req.goal_token_budget {
            // 0/负数 = 不设限；正数钳到上限（goal::token_budget_setting 读时同口径）。
            let clamped = if budget <= 0 {
                0
            } else {
                budget.min(crate::goal::TOKEN_BUDGET_LIMIT as i64)
            };
            state
                .db
                .set_setting(crate::goal::SETTING_TOKEN_BUDGET, &clamped.to_string())?;
        }
        if let Some(limit) = req.subagent_max_concurrency {
            // 与 `goal::*` 同口径：钳制而非 400 拒绝（写错一个数字不该让整份设置存不进去）。
            // 但这一项**额外**要立刻落到运行中的闸门——它是有界性的执行点，不是纯配置。
            let clamped = limit.clamp(
                crate::subagent::GLOBAL_CONCURRENCY_MIN,
                crate::subagent::GLOBAL_CONCURRENCY_LIMIT,
            );
            state.db.set_setting(
                crate::subagent::SETTING_MAX_CONCURRENCY,
                &clamped.to_string(),
            )?;
            crate::subagent::set_global_limit(clamped);
        }
        if let Some(raw) = &req.write_sandbox {
            // 归一后落库（而不是原样存）：库里只该有两种取值，否则「手动改成 WORKSPACE
            // 看起来像开着、实际按 off 跑」这种半生效状态会一直在。
            let mode = crate::tools::sandbox::WriteSandbox::parse(raw);
            state
                .db
                .set_setting(crate::tools::sandbox::SETTING_KEY, mode.as_str())?;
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

/// 可用命令清单（供输入区 `/` 补全与排查用）。
///
/// **不按模式过滤**：本端点回答「这台机器上有哪些命令定义」（人侧补全需要全量，
/// 与 `/api/skills` 同一取向）；「本轮哪些命令真的可用」由模型侧的首轮上下文段给出，
/// 它已经过了 `external` 闸门（见 `commands::available`）。两端各按自己的用途给数据，
/// 而不是让一个端点同时回答两个问题。
///
/// 每项带 `when`（触发条件）——它同时是「模型为何能主动路由」的依据，界面上也可展示。
async fn list_commands(AxumQuery(q): AxumQuery<RulesQuery>) -> Response {
    let cwd = q.cwd.trim();
    Json(serde_json::json!({
        "global_dir": crate::commands::global_dir().to_string_lossy().replace('\\', "/"),
        "project_dir": crate::commands::project_dir(cwd)
            .map(|p| p.to_string_lossy().replace('\\', "/")),
        "commands": crate::commands::collect(cwd),
    }))
    .into_response()
}

/// 全部**对外提供**的模式（模式系统）：名称 / 说明 / 是否只读 / 工具 roster（`tools=null` 表示全量）/
/// 是否会话锁定 / 是否加载外部扩展 / 专属系统指令是否存在 / 派出的子代理跑在哪个模式 /
/// 定义来源（`source` / `file`）。
///
/// 内部模式（`plan`，宿主的只读回退）**不在这里**（[`crate::modes::selectable`]）：
/// 它由「工作区目录不存在 ⇒ 强制只读」使用，提交它会 400。
///
/// 这是模式系统的**外部枚举面**：黑盒验收靠它确认各模式存在且 roster 与声明一致，
/// 而不是去读内部结构体。
///
/// **不返回 `prompt` 正文**：专属系统指令是给模型的，界面只要知道「有没有」。
/// 单个模式的完整定义（含正文）走 `GET /api/modes/:name`。
///
/// 响应体构造在 [`modes_admin::modes_payload`]：PUT / DELETE 的成功回执要把**同一份清单**
/// 发回给前端，两处各拼一遍必然漂移（回执里的清单少了字段，前端保存后回填就会丢信息）。
async fn list_modes(AxumQuery(q): AxumQuery<RulesQuery>) -> Response {
    Json(modes_admin::modes_payload(&q.cwd)).into_response()
}

/// 全部工具清单（`GET /api/tools`）：内置 + MCP + 插件，供「工具查看」弹窗按来源分组展示。
///
/// 内置工具经 [`crate::tools::BuiltinTools::status`] 给出；条件性内置工具
/// （use_skill / spawn_subagent / mcp_reconnect / update_plan / finish_task）不在 `status()` 里，
/// 单独补上——否则弹窗会出现「能调用但列表里找不到」的空白。
///
/// 内置条目带 `group`（`tool_catalog::group_of`）：界面据此分组渲染。
///
/// **不再逐条标注 `enabled` / `gated`，也不再有 `policy_source`**：那是项目级工具开关
/// （`.coder/tools.json`）的产物，该机制已整份删除——工具限制现在只在**每个运行模式自己的
/// `tools` 白名单**里（见 `GET /api/modes`）。留着一个永远恒真的“可用”标记比删掉更糟：
/// 它会让人以为还有一个全局开关在起作用。
async fn list_tools(
    State(state): State<SharedState>,
    AxumQuery(_q): AxumQuery<files::RulesQuery>,
) -> Response {
    let (mcp, plugin_tools) = tokio::join!(state.mcp.tool_defs(), state.plugins.tool_defs());
    let mut builtin = state.tools.status();
    // 条件性内置工具也补进清单：它们由 `tool_catalog::append_conditional_defs` 追加，
    // 而 `state.tools.status()` 只含内置注册表里的那些，不补会出现「能写进模式白名单、
    // 清单里却找不到」的空白。
    //
    // **清单必须覆盖 `catalog_names() ∪ protocol_names()`**（白名单校验的合法名集合）：
    // 少一项就意味着「用户可以把它写进白名单，但界面上看不到它存在」。
    // 由 `routes::tests::工具清单覆盖白名单可列出的全部内置名` 钉住。
    //
    // **目标工具（`finish_goal` / `get_goal_status`）刻意不在这里**（2026-10-19 重构）：
    // 它们不参与工具列表控制（不在 `catalog_names()`、写进模式 `tools` 会 400），
    // 只由 `goal_active` 在目标轮注入。列在这里会让设置页多出两个勾选项，
    // 而勾上后在普通对话里永远调不通——不报错。
    for d in [
        crate::skills::tool_def_def(),
        crate::commands::tool_def_def(),
        crate::subagent::tool_def_def(),
        crate::agent::mcp_reconnect_tool_def_def(),
        crate::plan::tool_def_def(),
        crate::finish::tool_def_def(),
    ] {
        if builtin
            .iter()
            .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(d.name.as_str()))
        {
            continue;
        }
        builtin.push(serde_json::json!({ "name": d.name, "description": d.description }));
    }
    // 逐条补上：动态注册标记（前端/黑盒据此区分「内置」与「运行期注册」）与分组。
    for v in builtin.iter_mut() {
        let Some(name) = v.get("name").and_then(|n| n.as_str()).map(str::to_string) else {
            continue;
        };
        let dynamic = state.tools.is_dynamic_tool(&name);
        if let Some(obj) = v.as_object_mut() {
            if dynamic {
                obj.insert("dynamic".into(), serde_json::json!(true));
            }
            // 动态注册工具归「扩展能力」（`group_of` 的兜底分支）；`BuiltinTools::status`
            // 已自带 `group` 的条目以它自己那份为准，避免两处取值打架。
            if !obj.contains_key("group") {
                obj.insert(
                    "group".into(),
                    serde_json::json!(crate::tool_catalog::group_of(&name)),
                );
            }
        }
    }
    let mcp: Vec<serde_json::Value> = mcp
        .into_iter()
        .map(|t| serde_json::json!({ "name": t.name, "description": t.description, "mcp": true }))
        .collect();
    let plugin_tools: Vec<serde_json::Value> = plugin_tools
        .into_iter()
        .map(
            |t| serde_json::json!({ "name": t.name, "description": t.description, "plugin": true }),
        )
        .collect();
    Json(serde_json::json!({
        "builtin": true,
        "tools": builtin,
        "mcp_tools": mcp,
        "plugin_tools": plugin_tools,
        // 动态注册工具名：与内置清单里的 `dynamic:true` 标记配合，便于黑盒/前端区分来源。
        "dynamic_tools": state.tools.dynamic_tool_names(),
    }))
    .into_response()
}

mod files;
pub(crate) use files::cleanup_paste_dir;
pub(super) use files::RulesQuery;
#[cfg(test)]
use files::MAX_PASTE_BYTES;
use files::{
    add_bookmark, list_dirs, list_files, list_rules, new_workspace, pick_workspace,
    remove_bookmark, save_paste,
};
#[cfg(test)]
use files::{is_drive_root, next_available_dir, workspace_suffix, PasteReq};

// ---------- 统一的响应构造 ----------
//
// 这三类响应在 routes.rs 里被重复写了 20+ 次（每次 4 行）（`Json(serde_json::json!(...))`
// + `into_response()`），既占篇幅又容易写漏、写错状态码——例如「会话不存在」有 8 处，
// 其中一处曾误用 400（客户端无法用统一判据处理，见 `.coder/memory/代码质量基线.md`）。
// 收敛为命名函数后，状态码与文案各只有一处定义。

mod respond;
pub(crate) use respond::server_err;
// goal 等独立路由模块（merge 进主路由）共用同一响应出口：状态码口径必须唯一。
use respond::session_not_found;
pub(crate) use respond::{bad_request, error_response};

// ---------- 内嵌前端静态资源 ----------

#[derive(rust_embed::RustEmbed)]
#[folder = "../../frontend/dist"]
struct Assets;

/// 是否落在 API 命名空间下（`/api` 本身也算）。用于把「接口不存在」与
/// 「前端路由刷新」这两类未知路径分开：前者该 404 JSON，后者该回 index.html。
fn is_api_path(path: &str) -> bool {
    path == "api" || path.starts_with("api/")
}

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
        // SPA 回退：未知路径一律回 index.html —— 但 **`/api/*` 不回退**。
        // 接口路径回 HTML 会让「这个接口不存在 / 这个 id 写错了」在客户端看起来像成功：
        // 实测 `GET /api/runs/<不存在>` 返回 200 + `text/html`，只有 JSON 解析才失败，
        // 而调用方拿到的是「解析错误」而不是「找不到」。404 + JSON 才是可用判据。
        None if is_api_path(path) => {
            error_response(StatusCode::NOT_FOUND, format!("接口不存在：/{path}"))
        }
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
