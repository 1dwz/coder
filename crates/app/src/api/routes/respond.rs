//! 路由层的**请求解析**辅助：`cwd` / `session_id` 双源与 404 口径。
//!
//! 响应构造与错误出口本身住在 [`crate::api::respond`]（`auth` 中间件也要用它，
//! 留在这里会让 `auth → routes` 成环）；本模块只补那部分**认得 `Db` 与 `RulesQuery`**
//! 的逻辑，并重导出公共出口，使既有调用点（`use super::respond::{..}`）不必改形状。

use axum::response::Response;

use crate::platform::state::SharedState;

use super::RulesQuery;

pub(crate) use crate::api::respond::{bad_request, error_response, server_err, session_not_found};

/// 会话存在性校验（三个 goal 端点共用）：不存在 → 404，读库失败 → 500，存在 → `Ok(())`。
///
/// 与 [`crate::api::routes::respond::require_session`] 同一口径（那个给拿 `Response` 直接
/// 返回的 async handler 用，结果在 `Err` 里以便 `?`），两个入口不合并是因为
/// `http_respond` 刻意不认 `Db`。
pub(super) fn assert_session_exists(
    state: &SharedState,
    session_id: &str,
) -> Result<(), Box<Response>> {
    match state.db.get_session(session_id) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(Box::new(session_not_found())),
        Err(e) => Err(Box::new(server_err(e))),
    }
}

/// 解析 `cwd`/`session_id` 双源查询参数（`RulesQuery`）为工作目录。
///
/// 列表端点（`/api/rules` / `/api/skills` / `/api/commands` 等）共用同一语义：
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
/// 用途：那些「没有工作区也有意义」的清单端点。`/api/skills` 如此（`cwd` 为空时
/// 只加载全局那一层），所以设置页在没打开任务时也能列出全局技能。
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

#[cfg(test)]
mod tests;
