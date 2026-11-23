//! `respond` 模块的单测（从 `respond.rs` 抽出，避免生产代码被测试淹没）。
//!
//! 只测**判定类**函数：`resolve_query_cwd*`。
//! 响应构造（`error_response` / `bad_request` / `server_err`）由端点测试间接覆盖。

use super::*;
use axum::http::StatusCode;

#[test]
fn 读侧双源解析与错误分流() {
    let (state, dir) = crate::test_support::state("respond-read");

    // 显式 cwd 优先（不查会话）
    let q = RulesQuery {
        cwd: "  D:/some/ws  ".into(),
        session_id: String::new(),
    };
    assert_eq!(resolve_query_cwd(&state, &q).unwrap(), "D:/some/ws");
    assert_eq!(resolve_query_cwd_opt(&state, &q).unwrap(), "D:/some/ws");

    // session_id 反查
    let sid = state.db.create_session("D:/from/session").unwrap().id;
    let q = RulesQuery {
        cwd: String::new(),
        session_id: sid,
    };
    assert_eq!(resolve_query_cwd(&state, &q).unwrap(), "D:/from/session");

    // 会话不存在 → 404（两个入口一致：这是真错误，不是「没给来源」）
    let q = RulesQuery {
        cwd: String::new(),
        session_id: "no-such-session".into(),
    };
    assert_eq!(
        resolve_query_cwd(&state, &q).unwrap_err().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        resolve_query_cwd_opt(&state, &q).unwrap_err().status(),
        StatusCode::NOT_FOUND
    );

    // 两源都空：两个入口的唯一差别
    let q = RulesQuery {
        cwd: "   ".into(),
        session_id: String::new(),
    };
    assert_eq!(
        resolve_query_cwd(&state, &q).unwrap_err().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(resolve_query_cwd_opt(&state, &q).unwrap(), "");

    let _ = std::fs::remove_dir_all(&dir);
}
