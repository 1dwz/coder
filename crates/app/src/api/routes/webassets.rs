//! 静态资源 handler + SPA 兜底 + is_api_path
//!

use super::*;

/// 是否落在 API 命名空间下（`/api` 本身也算）。用于把「接口不存在」与
/// 「前端路由刷新」这两类未知路径分开：前者该 404 JSON，后者该回 index.html。
fn is_api_path(path: &str) -> bool {
    path == "api" || path.starts_with("api/")
}

pub(in crate::api::routes) async fn assets(uri: Uri) -> Response {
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
