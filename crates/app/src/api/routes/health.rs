//! /api/health（DB 探针失败降级 503）
//!

use super::*;

pub(in crate::api::routes) async fn health(State(state): State<SharedState>) -> Response {
    let snap = crate::api::health::snapshot(&state).await;
    // 半死（DB 探针失败）返回 503，使外部 watchdog 能据此判定「进程活着但不可用」，
    // 而不是像裸 "ok" 那样无法区分健康与僵死。
    let code = if snap["status"] == "ok" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(snap)).into_response()
}
