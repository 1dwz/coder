//! 路由层统一的响应构造与错误出口。
//!
//! 这三类响应在路由里会出现几十次（`Json(serde_json::json!({"error": ...}))` +
//! `into_response()`）。收敛为命名函数后，**状态码与文案各只有一处定义**——
//! 例如「会话不存在」曾混用 400/404/200 三种，客户端无法用统一判据处理。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::state::SharedState;

use super::RulesQuery;
/// 带 JSON 错误体的响应（统一构造入口）。
/// `pub(crate)`：goal 等独立路由模块（merge 进主路由）也用同一出口，保持状态码口径唯一。
pub(crate) fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": message.into() }))).into_response()
}

/// 「会话不存在」的**唯一**出口：一律 404，不得混用 400/200。
pub(super) fn session_not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, "会话不存在")
}

/// 400 + 自定义文案。
pub(crate) fn bad_request(message: impl Into<String>) -> Response {
    error_response(StatusCode::BAD_REQUEST, message.into())
}

/// 解析 `cwd`/`session_id` 双源查询参数（`RulesQuery`）为工作目录。
///
/// 两个列表端点（`list_agents` / `list_rules`）共用同一语义：
/// 显式 `cwd` 优先 → 否则用 `session_id` 反查会话的 cwd（会话不存在即 404）→
/// 两者都空即 400。
///
/// 返回 `Err(响应)` 时调用方直接 `return` 即可。用 `Box<Response>` 而不直接返回
/// `Response`：axum 的 `Response` 较大，直接放进 `Err` 会触发 clippy 的
/// `result_large_err`（项目要求 clippy 零警告）。
pub(super) fn resolve_query_cwd(
    state: &SharedState,
    q: &RulesQuery,
) -> Result<String, Box<Response>> {
    match resolve_query_source(state, q)? {
        Some(cwd) => Ok(cwd),
        None => Err(Box::new(bad_request("需要 cwd 或 session_id 参数"))),
    }
}

/// 同 [`resolve_query_cwd`]，但**两个来源都空不算错误**——返回空串表示「没有工作区」。
///
/// 用途：那些「没有工作区也有意义」的清单端点。`/api/modes` 一直如此（`cwd` 为空时
/// 只加载内置 + 全局），而 `/api/agents` 原先硬要求 cwd，于是设置页在没打开任务时
/// 整页不可用——用户此刻最想做的（改一份全局定义）本就不需要工作区。
///
/// **`session_id` 非空但会话不存在仍是 404**：那是真错误（客户端拿着一个失效 id），
/// 与「没给来源」是两回事，不能一起放过。
pub(super) fn resolve_query_cwd_opt(
    state: &SharedState,
    q: &RulesQuery,
) -> Result<String, Box<Response>> {
    Ok(resolve_query_source(state, q)?.unwrap_or_default())
}

/// 两个入口共用的**解析主体**（唯一实现）：`cwd` → `session_id` 反查 → `None`。
///
/// `Ok(None)` = 两个来源都空；「空算不算错」由调用方决定——那正是两个入口唯一的差别。
/// 抽出来的理由：这段里藏着两个**必须一致**的口径（会话不存在 = 404、DB 故障 = 5xx），
/// 两份副本各自演进时，最容易分叉的就是错误分流（历史上有过 400/404/200 混用的前科）。
fn resolve_query_source(
    state: &SharedState,
    q: &RulesQuery,
) -> Result<Option<String>, Box<Response>> {
    if !q.cwd.trim().is_empty() {
        return Ok(Some(q.cwd.trim().to_string()));
    }
    if !q.session_id.trim().is_empty() {
        return match state.db.get_session(q.session_id.trim()) {
            Ok(Some(s)) => Ok(Some(s.cwd)),
            Ok(None) => Err(Box::new(session_not_found())),
            Err(e) => Err(Box::new(server_err(e))),
        };
    }
    Ok(None)
}

/// 写请求的**作用域**：一份定义文件的落点（项目级 / 全局层）。
///
/// `cwd` 只有项目级才需要（全局层不依赖工作区），因此把它放进 enum 而不是函数参数：
/// 「全局层要求 cwd」这种不变量由类型表达，写错就编译不过。
///
/// **唯一实现**：`agents_admin` 与 `modes_admin` 原先各持一份完全相同的定义
/// （连 `impl` 的三个方法都逐字相同），按模块文档「两份实现可以各写」办理。
/// 但那条约定**已经失效**：两份的拒绝文案开始漂移（一边用 `AGENTS_DIR` 常量插值、
/// 另一边硬编码 `.coder/modes`），而两边测试都只断言「错误里有 scope 三个字母」
/// ——这类漂移不会变红。`Target` 本身是**纯判定**（不含任何业务字段），
/// 因此收口到一处不会绑住两个模块的演进（对照：`validate_whitelist` 同样是纯判定，已收口）。
///
/// 各自需要的「本层对应哪个枚举」由调用方自己写（`ModeOrigin` / `AgentOrigin`），
/// 本类型不反向依赖任何模块的业务类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    Project(String),
    Global,
}

impl Target {
    /// 日志用的作用域名（`source` 对外字面值的**项目级写法**就是它：`workspace` 是历史字面值）。
    pub(super) fn scope_label(&self) -> &'static str {
        match self {
            Target::Project(_) => "project",
            Target::Global => "global",
        }
    }

    /// 对外 `source` 字面值的**项目级写法**：`workspace`（历史字面值，不改）。
    ///
    /// 注意：本项目里「项目级」有两个对外字面值——`source` 用 `workspace`，
    /// 而日志/scope 回显用 `project`。两者都在本类型上，别混用。
    pub(super) fn source_label(&self) -> &'static str {
        match self {
            Target::Project(_) => "workspace",
            Target::Global => "global",
        }
    }

    /// 回执里回填清单用的 `cwd`：项目级用它；全局写不依赖 cwd
    /// （清单也按空 cwd 生成，仍能列出内置 + 全局定义）。
    pub(super) fn cwd_for_payload(&self) -> String {
        match self {
            Target::Project(cwd) => cwd.clone(),
            Target::Global => String::new(),
        }
    }
}

/// 解析并校验**写请求**的作用域（唯一实现，两个 admin 模块共用）。
///
/// 缺省（`None` / 空串 / 纯空白）= 项目级。未知值一律报错，**不静默降级**——
/// 「以为写进了全局、实际写进了项目级」与「以为写进了项目级、实际污染了全局」
/// 是两种对称的事故。
///
/// `what` 只用于拒绝文案里的描述（如「子代理」/「模式」），
/// 不影响任何判定——两个模块的可用取值与缺省行为必须一致，否则客户端写同一个
/// `scope` 会在两个端点上一个成功一个 400。
pub(super) fn resolve_write_target(
    raw_scope: Option<&str>,
    raw_cwd: Option<&str>,
    what: &str,
) -> Result<Target, String> {
    let scope = raw_scope.unwrap_or("").trim();
    match scope {
        "" | "project" => Ok(Target::Project(require_cwd(raw_cwd)?)),
        "global" => Ok(Target::Global),
        other => Err(format!(
            "未知 scope {other:?}：只允许 \"project\"（写当前工作区的 {what} 定义）或 \
             \"global\"（写全局 <数据目录>/，所有工作区共用）"
        )),
    }
}

/// 归一并校验**项目级**的 `cwd`：空 / 目录不存在 → 文案（由调用方转 400）。
///
/// 只返回文案不返回 `Response`：构造响应是 handler 的事，且 `Result<_, Response>` 的
/// Err 分支太大（clippy `result_large_err`），校验函数会被每个 handler 复制一份响应体。
///
/// **为什么要求目录存在**（与读侧的 [`crate::routes::modes_admin`] 读语义不同）：写侧若放行
/// 不存在的目录，就会在磁盘上凭空造出一份没用的骨架。
pub(super) fn require_cwd(raw: Option<&str>) -> Result<String, String> {
    let cwd = raw.unwrap_or_default().trim().to_string();
    if cwd.is_empty() {
        return Err(
            "cwd 不能为空：项目级定义要指明写哪个工作区；若想写全局请传 scope=global".to_string(),
        );
    }
    if !crate::workspaces::dir_exists(&cwd) {
        return Err(format!(
            "工作区目录不存在或不合法: {cwd}（不能在不存在的工作区里写入定义）"
        ));
    }
    Ok(cwd)
}

#[cfg(test)]
mod tests;

/// 内部错误的统一出口：**详情只进日志，不回客户端**。
///
/// 原始 `e.to_string()` 可能带 DB 路径、锁状态（"数据库连接锁已中毒"）、SQL 片段等
/// 内部信息；在局域网开启（bind 0.0.0.0）时同网段设备可见，属信息泄露。
/// 客户端只需知道「服务端内部错误」，用 err_id 关联日志即可定位。
pub(crate) fn server_err(e: anyhow::Error) -> Response {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let err_id = format!(
        "err-{:x}-{:04x}",
        chrono::Local::now().timestamp_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff
    );
    tracing::error!(err_id = %err_id, "服务端错误: {e:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "服务端内部错误", "id": err_id })),
    )
        .into_response()
}
