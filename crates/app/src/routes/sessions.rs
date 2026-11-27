//! 会话面：创建 / 列表 / DTO / 重命名 / 模型 / 置顶 / 工作区名 / 删除 / 消息 / token
//!

use super::*;
#[derive(Deserialize)]
pub(in crate::routes) struct CreateSessionReq {
    pub(in crate::routes) cwd: String,
}

pub(in crate::routes) async fn create_session(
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
        // 新会话立刻绑定「建会话这一刻」的全局默认角色：之后在设置页改默认值只影响
        // **以后**的新会话；还没开口的会话仍可切换（写的是本条绑定）。
        Ok(s) => {
            let agent = match crate::session_presets::bind_new_session(&state.db, &s.id) {
                Ok(()) => {
                    if let Err(e) = crate::team::runtime::sync_role_binding(&state.db, &s.id) {
                        tracing::warn!(session = %s.id, "新建会话时派生编排标记失败: {e:#}");
                    }
                    crate::session_presets::effective(&state.db, &s.id)
                }
                Err(e) => {
                    tracing::warn!(session = %s.id, "新建会话时绑定角色失败（按全局默认显示）: {e:#}");
                    None
                }
            };
            let agent = agent.unwrap_or_else(|| crate::roles::selected_id(&state.db));
            Json(session_dto(&s, true, None, Some(&agent), false)).into_response()
        }
        Err(e) => server_err(e),
    }
}

/// 会话列表 + 各会话最新任务摘要（侧栏「运行中」标记）。
pub(in crate::routes) async fn list_sessions(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ListSessionsQuery>,
) -> Response {
    // 会话级模型选择集合：DTO 里带上 `model`（未指定为 undefined）→ 前端按会话显示/恢复。
    // 置顶是**工作区级**的（见 GET /api/pins），不再随会话 DTO 下发。
    //
    // 用 `load_checked` 而不是 `load`：读库失败时 `load` 会回落到空表，于是**每个会话**
    // 都被报成「未指定模型」——用户会以为自己设过的选择丢了，进而重新设置一遍。
    // 与下面 `queued_counts` 同一处置：库读不出来就 500，不编造一个看起来正常的列表。
    let session_models = match crate::session_models::load_checked(&state.db) {
        Ok(m) => m,
        Err(e) => return server_err(e),
    };
    let queued_counts = match state.db.queued_counts() {
        Ok(m) => m,
        Err(e) => return server_err(e),
    };
    // 挂起中的提问（进程内注册表，不落库）：按 run id 标注到 `active_run.pending_ask`。
    // 前端只订阅当前会话，其余会话的提问卡永远到不了；没有这个字段就完全看不见。
    let pending_runs = state.tools.ask_registry().pending_run_ids();
    let pending_texts = state.tools.ask_registry().pending_ask_texts();
    let _ = &q;
    match state.db.list_sessions_with_runs() {
        Ok(rows) => {
            // 工作区目录存在性：按归一路径**去重后**各判一次。几十条会话通常只落在少数几个
            // 工作区，逐个 stat 是白费；而同一工作区的多条会话必须给出**同一答案**。
            let mut dirs = CwdDirs::default();
            let dtos: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|(s, mut brief)| {
                    if let Some(b) = brief.as_mut() {
                        b.pending_ask = pending_runs.contains(&b.id);
                        b.pending_ask_text = if b.pending_ask {
                            pending_texts.get(&b.id).cloned()
                        } else {
                            None
                        };
                    }
                    let model = session_models.get(&s.id);
                    let queued = queued_counts.get(&s.id).copied().unwrap_or(0);
                    let exists = dirs.get(&s.cwd);
                    let agent = crate::session_presets::effective(&state.db, &s.id);
                    let locked = locked_of(&state.db, &s.id);
                    serde_json::json!({
                        "id": s.id,
                        "cwd": s.cwd,
                        "cwd_exists": exists,
                        "title": s.title,
                        "created_at": s.created_at,
                        "updated_at": s.updated_at,
                        "model": model,
                        "agent": agent,
                        "role_locked": locked,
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
pub(in crate::routes) async fn get_session_dto(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.get_session(&id) {
        Ok(Some(s)) => {
            let exists = crate::workspaces::dir_exists(&s.cwd);
            // 会话级模型：与**列表接口同一个 DTO**（`list_sessions` 也走这里）。
            // 旧实现只有列表带 `model`，单会话不带——同一个会话在两个端点上形状不同，
            // 任何「先查单会话再显示模型」的消费者（含本次顶栏选择器的探针）都会
            // 读到空值，且 N 无报错。
            let model = crate::session_models::get(&state.db, &s.id);
            let agent = crate::session_presets::effective(&state.db, &s.id);
            let locked = crate::session_presets::is_locked(&state.db, &s.id).unwrap_or(false);
            Json(session_dto(
                &s,
                exists,
                model.as_deref(),
                agent.as_deref(),
                locked,
            ))
            .into_response()
        }
        Ok(None) => session_not_found(),
        Err(e) => server_err(e),
    }
}
/// 会话 DTO：`Session` 的全部字段 + **工作区目录是否仍在** + 会话级模型。
///
/// 为什么把「目录还在不在」放在会话 DTO 里：工作区目录被删除后该会话的写类工具与命令执行
/// 被宿主强制禁用（判据在 [`crate::pipeline::Pipeline`]），而界面要在**不打开任务**的
/// 情况下也能如实标注它（侧栏角标、聊天区常驻提示）。前端判断不了——路径是**服务器**上的
/// 路径，浏览器无从 stat。
///
/// `model`：会话级显式指定的模型名；`None` = 跟随全局默认。
/// **必须与 `list_sessions` 的字段集合一致**——同一个会话在两个端点上形状不同时，
/// 消费者会在一处读到值、另一处读到 undefined，而两边都不报错。
///
/// `agent`：会话绑定的角色 id；`role_locked`：已开始、不可再换。
pub(super) fn session_dto(
    s: &crate::db::Session,
    cwd_exists: bool,
    model: Option<&str>,
    agent: Option<&str>,
    role_locked: bool,
) -> serde_json::Value {
    serde_json::json!({
        "id": s.id,
        "cwd": s.cwd,
        "cwd_exists": cwd_exists,
        "title": s.title,
        "created_at": s.created_at,
        "updated_at": s.updated_at,
        "model": model,
        "agent": agent,
        "role_locked": role_locked,
    })
}

/// 会话角色是否已锁定（列表用）。
///
/// 读库失败时**不编造**：`false` 会让锁住的会话看起来可切（用户点了才吃到 409），
/// `true` 会让所有会话都切不动。两边都错，所以只能当「未知」——前端拿不到锁定态时
/// 仍以后端 409 为最终判据（它才是那个真正拒绝切换的地方）。
fn locked_of(db: &crate::db::Db, session_id: &str) -> Option<bool> {
    match crate::session_presets::is_locked(db, session_id) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!(session = %session_id, "读取会话角色锁定状态失败: {e:#}");
            None
        }
    }
}

/// 工作区目录存在性缓存（键为归一路径）。
///
/// 只用于「一次请求内不要重复 stat 同一个工作区」：不跨请求存活，因而没有失效问题，
/// 也不会随运行时间增长（符合 7x24 的有界性要求——它不是注册表，随请求一起结束）。
#[derive(Default)]
pub(in crate::routes) struct CwdDirs {
    pub(in crate::routes) seen: std::collections::HashMap<String, bool>,
}

impl CwdDirs {
    pub(in crate::routes) fn get(&mut self, cwd: &str) -> bool {
        let key = crate::paths::normalize_workspace_path(cwd);
        *self
            .seen
            .entry(key)
            .or_insert_with(|| crate::workspaces::dir_exists(cwd))
    }
}

#[derive(Deserialize)]
pub(in crate::routes) struct SessionModelReq {
    /// 模型名（须存在于 llm_models 的 name）；空串 = 清除该会话的显式指定（回退全局）。
    pub(in crate::routes) model: String,
}

/// 设置某会话使用的模型（会话级隔离，互不影响）。返回 `{ ok, model }`。
///
/// 校验：会话必须存在；非空的 model 必须在 llm_models 中（按 name），否则 400
/// （避免会话被指定到一个不存在的模型而无声退回 mock）。空串表示「跟随全局」。
pub(in crate::routes) async fn set_session_model(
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
pub(in crate::routes) struct SessionRenameReq {
    /// 新标题。服务端会折叠空白并按字符截断；归一后为空则 400。
    pub(in crate::routes) title: String,
}

/// 手动重命名会话标题。返回 `{ ok, title }`（`title` 是**归一化后实际入库**的值）。
///
/// 与自动标题生成的关系：`title::is_default_title` 用「标题 == 工作目录 basename」判定
/// 「还没被改过」，所以手动改名后自动生成不会再覆盖它（见 `title.rs` 模块头）。
/// 反过来，把标题改成恰好等于目录名会被视为「仍是默认值」——这是该判据固有的歧义，
/// 代价只是可能被重新生成一次，不值得为此加一列标志位。
pub(in crate::routes) async fn rename_session(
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
pub(in crate::routes) async fn list_pins(State(state): State<SharedState>) -> Response {
    match crate::pins::load(&state.db) {
        Ok(pins) => Json(serde_json::json!({ "pins": pins })).into_response(),
        // 读库失败不得回空列表：那在侧栏上看起来就是「置顶全没了」，
        // 而用户无从判断是「真的没了」还是「服务读不到库」。
        Err(e) => server_err(e),
    }
}

/// 切换工作区置顶状态（侧栏「置顶」分组）。返回 `{pinned, pins}`。
#[derive(Deserialize)]
pub(in crate::routes) struct PinToggleReq {
    pub(in crate::routes) cwd: String,
}

pub(in crate::routes) async fn toggle_pin(
    State(state): State<SharedState>,
    Json(req): Json<PinToggleReq>,
) -> Response {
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
pub(in crate::routes) async fn list_workspace_names(State(state): State<SharedState>) -> Response {
    match crate::workspaces::load(&state.db) {
        Ok(names) => Json(serde_json::json!({ "names": names })).into_response(),
        // 同 `list_pins`：读库失败不得伪装成「没有任何别名」。
        Err(e) => server_err(e),
    }
}

#[derive(Deserialize)]
pub(in crate::routes) struct WorkspaceRenameReq {
    pub(in crate::routes) cwd: String,
    /// 新显示名；去空白后为空 = 清除别名（回落目录名）。
    #[serde(default)]
    pub(in crate::routes) name: String,
}

/// 重命名工作区（设置侧栏显示名）。返回 `{names: [...]}`。
///
/// 只改显示名，不动真实路径——cwd 仍按原目录参与寻址（它不是沙箱，见 `tools/fs` 与文档 §1.5）。
pub(in crate::routes) async fn rename_workspace(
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

pub(in crate::routes) async fn delete_session(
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
        Ok(()) => {
            // 置顶按工作区（cwd）保存，不随会话删除而变——无需清理。
            // 同步剔除会话级模型选择与角色绑定的残留。失败只告警：主删除已成功，
            // 残留行只是脏数据，不该把整个删除请求判为失败。
            if let Err(e) = crate::session_models::remove(&state.db, &id) {
                tracing::warn!(session = %id, "会话已删除，但会话级模型残留剔除失败: {e:#}");
            }
            if let Err(e) = crate::session_presets::remove(&state.db, &id) {
                tracing::warn!(session = %id, "会话已删除，但会话级角色绑定残留剔除失败: {e:#}");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => server_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(in crate::routes) struct ListSessionsQuery {}

#[derive(Debug, Deserialize)]
pub(in crate::routes) struct MessagesQuery {
    /// UI 默认展示完整历史；传 0/false 可仅取未被压缩取代的上下文历史。
    /// 兼容 `0`/`1`/`true`/`false`（此前只认 true/false，文档承诺的 0/1 会 400）。
    #[serde(default = "default_true", deserialize_with = "de_bool_or_int")]
    pub(in crate::routes) include_superseded: bool,
}

fn default_true() -> bool {
    true
}

/// 宽松布尔：`true`/`1`/`yes` → true，`false`/`0`/`no` → false（否则反序列化错误）。
///
/// 路由层**所有**布尔查询参数共用这一个实现：`?include_superseded=1` 这类写法太自然
/// （curl/shell 里到处是 1/0），而 axum 默认的 `bool` 反序列化只认 `true`/`false`，
/// 直接把整条列表请求顶成 400。新增布尔查询参数时**必须**接它，否则同类请求会
/// 以「有的参数宽松、有的严格」的形式炸掉，而报错信息只说「不是 true 或 false」。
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

pub(in crate::routes) async fn list_messages(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    AxumQuery(query): AxumQuery<MessagesQuery>,
) -> Response {
    // 中断缺口落盘：用户重开会话查看历史时，把「assistant 声明了工具调用但无结果」的缺口
    // 补写成显式占位 tool 结果（幂等）。否则用户看到的是「助手说了要做但什么都没发生」，
    // 无法判断是被中断；且缺口只能靠每次重放时重新推断（隐性状态）。
    //
    // **会话仍有活跃任务时绝对不能补**：未返回的 tool 是进行中，不是中断。
    // 实测（2026-09-21）：进程一直活着，一个长工具跑了 11 分钟尚未返回，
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
        Ok(m) => {
            // 每行附上**呈现意图**（折叠 / 结论回声 / 展示器键）。这是服务端权威：
            // 判断依据（哪几行属于同一回合、哪条是成功收尾、工具最终叫什么）全在这里，
            // 前端只按声明渲染，不再从内容反推。投影是「当前可见集」的函数，因此必须在
            // 这次读取的**结果**上算，而不是落库时写死（压缩会改变可见集）。
            let messages = match crate::agent::message_view::annotate(&m) {
                Ok(v) => v,
                Err(e) => return server_err(e),
            };
            Json(serde_json::json!({
                "messages": messages,
                // 已提交但尚未落成消息的补入输入（见 `Db::list_pending_run_inputs_for_session`）。
                // 不带上它们，用户在「输入已提交、轮边界未到」这段窗口里刷新页面就会看到纠偏内容凭空消失。
                "pending_inputs": pending_run_inputs_json(&state, &id),
            }))
            .into_response()
        }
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

/// 会话 token 汇总：合计 + 缓存命中率 + 上下文窗口。
///
/// 缓存命中率 = 缓存读 / 全部输入（缓存读 + 实收 + 缓存写），以**千分比整数**返回，
/// 避免浮点误差；分母为 0 时返回 0（无输入 → 无命中率可言）。
///
/// `context_window` 是**当前生效模型**的窗口（底栏「上下文占用 100/200k」用）。
/// 它必须按**会话**解析，不能取全局默认：会话可以单独指定模型，而两个模型的窗口
/// 可能差 5 倍（实测本机配置 200k ~ 1000k），取错会让占用率显示成完全错误的数。
/// 解析口径与手动压缩的 `preview` 完全一致（都走
/// [`crate::settings::active_model_for_session`]），因此「底栏说还剩多少」与
/// 「点压缩时提示多少」不会各说一套。
pub(in crate::routes) async fn session_tokens(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let main = state.db.message_token_totals(&id);
    let current_prompt = state.db.last_prompt_tokens(&id);
    match (main, current_prompt) {
        (Ok(main), Ok(current_prompt)) => {
            let (p0, c0, b0, r0, w0) = main;
            // `current_prompt` 读失败走上面的 `Err` 分支：它会被前端渲染成
            // 「上下文占用 N / M」——压成 0 就是一句**假读数**（用户会以为上下文是空的，
            // 从而判断「还能塞很多」）。同一响应里的另两个读数读失败都是报错，
            // 它没有理由独自降级。
            // 0 = 未知/不限制（与 `context_window > 0` 的全部判据同口径；
            // 前端据此不渲染占用率，而不是显示一个假的 100%）
            let context_window = crate::settings::active_model_for_session(&state.db, Some(&id))
                .map(|m| m.context_window)
                .unwrap_or(0);
            let (prompt, completion, billed, cache_read, cache_write) = (p0, c0, b0, r0, w0);
            let input_total = cache_read + billed + cache_write;
            let hit_permille = if input_total > 0 {
                cache_read * 1000 / input_total
            } else {
                0
            };
            Json(serde_json::json!({
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "prompt_tokens_billed": billed,
                "cache_read_tokens": cache_read,
                "cache_write_tokens": cache_write,
                "current_prompt_tokens": current_prompt,
                // 当前生效模型的上下文窗口（0 = 未知/不限制）
                "context_window": context_window,
                // 缓存命中率（千分比整数，如 875 = 87.5%）
                "cache_hit_permille": hit_permille,
                // 主会话明细（与前四个顶层字段同值；保留它是因为底栏按它取值）
                "main": {
                    "prompt_tokens": p0,
                    "completion_tokens": c0,
                    "prompt_tokens_billed": b0,
                    "cache_read_tokens": r0,
                    "cache_write_tokens": w0,
                },
            }))
            .into_response()
        }
        (Err(e), _) | (_, Err(e)) => server_err(e),
    }
}
