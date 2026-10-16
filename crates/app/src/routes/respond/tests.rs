//! `respond` 模块的单测（从 `respond.rs` 抽出，避免生产代码被测试淹没）。
//!
//! 只测**判定类**函数：`resolve_query_cwd*` 与 `resolve_write_target` / `require_cwd`。
//! 响应构造（`error_response` / `bad_request` / `server_err`）由端点测试间接覆盖。

use super::*;

use std::path::PathBuf;

fn tmp_ws(tag: &str) -> PathBuf {
    crate::test_support::fresh_temp_dir(&format!("respond-{tag}"))
}

// ---------------------------------------------------------------------------
// 写侧作用域解析（两个 admin 模块共用的唯一实现）
// ---------------------------------------------------------------------------

/// 缺省 / 空 / 纯空白 / `"project"` 一律落项目级，且**要求 cwd 存在**；
/// `"global"` 不需要 cwd；未知值必须报错而不是静默降级。
///
/// 反向对照（已实测会红）：
/// - 把 `"" | "project"` 分支改成返回 `Target::Global` → 缺省断言红；
/// - 把 `"global"` 分支改成 `Err` → global 断言红；
/// - 把未知值分支改成 `Ok(Target::Global)` → 未知值断言红。
#[test]
fn 写侧作用域解析与缺省() {
    let dir = tmp_ws("scope");
    let cwd = dir.to_string_lossy().to_string();

    for raw in [None, Some(""), Some("  "), Some("project")] {
        let t = resolve_write_target(raw, Some(&cwd), "测试").unwrap();
        assert_eq!(t, Target::Project(cwd.clone()), "缺省必须落到项目级");
        // 两个对外字面值都在同一个类型上，别混用（`source` 用 workspace，日志/回显用 project）
        assert_eq!(t.source_label(), "workspace");
        assert_eq!(t.scope_label(), "project");
        assert_eq!(t.cwd_for_payload(), cwd);
    }

    // global 不依赖 cwd
    let t = resolve_write_target(Some("global"), None, "测试").unwrap();
    assert_eq!(t, Target::Global);
    assert_eq!(t.source_label(), "global");
    assert_eq!(t.scope_label(), "global");
    assert_eq!(t.cwd_for_payload(), "", "全局层回填清单时不该带 cwd");

    // 未知值报错，且文案必须点名合法取值（否则用户不知道该改什么）
    let e = resolve_write_target(Some("workspace"), Some(&cwd), "测试").unwrap_err();
    assert!(e.contains("scope"), "{e}");
    assert!(e.contains("global"), "应为用户列出合法取值: {e}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 项目级缺 cwd / 目录不存在 → 拒绝，且**不得凭空创建目录**。
///
/// 反向对照：把 `dir_exists` 那道检查删掉，第二条断言即红
/// （拒绝时目录却被创建出来了，表现为「报错但磁盘上多了骨架」）。
#[test]
fn 写侧要求工作区目录真实存在() {
    let gone = "Z:/__coder_respond_tests_不存在的目录__";
    let e = require_cwd(Some(gone)).unwrap_err();
    assert!(e.contains("工作区目录不存在"), "{e}");
    assert!(
        !std::path::Path::new(gone).exists(),
        "拒绝时不得凭空创建目录"
    );

    assert!(require_cwd(None).is_err(), "缺 cwd 必须拒");
    assert!(require_cwd(Some("   ")).is_err(), "纯空白 cwd 必须拒");

    // 存在的目录放行，且结果已 trim
    let dir = tmp_ws("cwd-ok");
    let cwd = dir.to_string_lossy().to_string();
    assert_eq!(require_cwd(Some(&format!("  {cwd}  "))).unwrap(), cwd);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 读侧查询参数解析（两个入口的差别只有「两源都空算不算错」）
// ---------------------------------------------------------------------------

/// `cwd` 优先；`session_id` 反查；会话不存在 = 404（不是 400/200）；
/// 两源都空时：`resolve_query_cwd` 报 400，`resolve_query_cwd_opt` 返回空串。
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
