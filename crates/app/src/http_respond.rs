//! HTTP 响应构造与错误出口（**与路由表无关**的公共部分）。
//!
//! 为什么住在 crate 根而不是 `routes/`：`auth`（中间件）与 `routes`（端点）都要用
//! `server_err`，而 `routes` 也要用 `auth` 的 `gate`。把出口留在 `routes/` 里会让
//! `auth → routes` 成为反向依赖（两者成环）。本模块只依赖 axum 与 tracing。
//!
//! 端点头里的**请求解析**（`cwd` / `session_id` 双源、会话不存在 404）住在
//! `routes::respond`——那部分认得 `Db` 与 `RulesQuery`，不是「与路由无关」的。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

/// 带 JSON 错误体的响应（统一构造入口）。
///
/// `pub(crate)`：各路由模块也用同一出口，保持状态码口径唯一。
pub(crate) fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": message.into() }))).into_response()
}

/// 「会话不存在」的**唯一**出口：一律 404，不得混用 400/200。
pub(crate) fn session_not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, "会话不存在")
}

/// 400 + 自定义文案。
pub(crate) fn bad_request(message: impl Into<String>) -> Response {
    error_response(StatusCode::BAD_REQUEST, message.into())
}

/// 404 + 自定义文案（「某个非会话资源不存在」）。
///
/// 与 [`session_not_found`] 分开：那条的文案是固定的「会话不存在」，而这里的资源
/// 可能是预设、文件、任务——把它们的名字写进文案，用户才知道到底哪个不见了。
pub(crate) fn not_found(message: impl Into<String>) -> Response {
    error_response(StatusCode::NOT_FOUND, message.into())
}

/// 内部错误的统一出口：**详情只进日志，不回客户端**。
///
/// 原始 `e.to_string()` 可能带 DB 路径、锁状态（"数据库连接锁已中毒"）、SQL 片段等
/// 内部信息；在局域网开启（bind 0.0.0.0）时同网段设备可见，属信息泄露。
///
/// # `err_id` 必须出现在**文案里**，不能只放在独立字段
///
/// 它原先只写进 JSON 的 `"id"` 字段，而前端（`api/client.ts`）只展示 `error` 文案、
/// 从不读 `id`——于是这个编号**用户永远看不到**。后果是双向的：用户只看到「服务端内部
/// 错误」而无从描述；运维拿到一句「刚才报错了」也没法在日志里定位（一秒可能有几十条）。
///
/// 现在编号同时出现在两处：文案尾部的 `(错误编号 err-…)` 给人和模型照抄，
/// `"id"` 字段保持不变给机器读。两者同源，不会漂移。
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
        Json(serde_json::json!({
            "error": format!("服务端内部错误（错误编号 {err_id}，可在日志中检索定位）"),
            "id": err_id,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    /// `err_id` 必须出现在**文案里**——只放在 `"id"` 字段等于用户永远看不到。
    ///
    /// 为什么（2026-11-24 实测）：前端 `api/client.ts` 只展示 `error` 文案、从不读 `id`。
    /// 于是用户只看到「服务端内部错误」而无从描述，运维拿到「刚才报错了」也没法在日志里
    /// 定位（一秒可能有几十条）。编号是这条可观测链上唯一的连接点。
    ///
    /// 反向对照：把文案改回 `"服务端内部错误"`（不带编号）→ 本用例红。
    #[tokio::test]
    async fn 服务端错误必须在文案里带上错误编号() {
        let resp = server_err(anyhow::anyhow!("模拟的数据库故障"));
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let msg = v["error"].as_str().expect("响应必须有 error 文案");
        let id = v["id"].as_str().expect("响应必须保留机器可读的 id 字段");

        assert!(msg.contains(id), "文案里必须含错误编号 {id}，实际: {msg}");
        // 详情不得泄露到客户端（DB 路径 / 锁状态 / SQL 片段）。
        assert!(!msg.contains("模拟的数据库故障"), "内部详情只进日志: {msg}");
    }
}
