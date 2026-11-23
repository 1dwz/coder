//! `toast` 模块的单测：**纯数据部分**（正文、标签、开关语义）。
//!
//! 真去弹一条系统通知在自动化里做不到（会真的弹到人脸上、且点击没人点），
//! 所以这里只测「发什么」与「开关怎么读」，发送链路靠部署后的真实点击验收。

use super::*;

fn temp_db(name: &str) -> (crate::db::Db, std::path::PathBuf) {
    let dir = crate::test_support::fresh_temp_dir(name);
    let db = crate::test_support::open_db(&dir);
    (db, dir)
}

#[test]
fn 五种终态各有中文标签且带上会话标题() {
    for (status, label) in [
        ("done", "任务完成"),
        ("error", "任务失败"),
        ("cancelled", "任务已取消"),
        ("interrupted", "任务被中断"),
        ("ask", "需要你作答"),
    ] {
        let m = run_end_message(status, Some("  修复登录  "));
        assert_eq!(m.title, "Coder");
        assert_eq!(
            m.body,
            format!("{label}：修复登录"),
            "会话标题必须去空白后接在状态后面"
        );
        assert_eq!(m.tag, TAG_RUN_END);
    }
}

#[test]
fn 未知状态回落已结束_标题缺失时只说状态() {
    assert_eq!(run_end_message("whatever", None).body, "已结束");
    // 不产出「任务完成：（空）」——那是一句假话，且看起来像缺陷
    assert_eq!(run_end_message("done", None).body, "任务完成");
    assert_eq!(run_end_message("done", Some("   ")).body, "任务完成");
}

#[test]
fn 测试通知用独立tag_不会顶掉真实的收尾通知() {
    let t = test_message();
    assert_eq!(t.tag, TAG_TEST);
    assert_ne!(t.tag, TAG_RUN_END);
    assert!(t.body.contains("测试通知"));
}

#[test]
fn 开关缺省为关_写入只认字面量1() {
    let (db, dir) = temp_db("coder-toast-toggle");
    assert!(!enabled(&db), "缺省必须是关（发通知会打断人）");

    write_enabled(&db, true).unwrap();
    assert_eq!(db.get_setting(ENABLED_KEY).unwrap().as_deref(), Some("1"));
    assert!(enabled(&db));

    // 脏值不算开：只有字面量 1 才算（与前端旧 localStorage 语义一致）
    db.set_setting(ENABLED_KEY, "true").unwrap();
    assert!(!enabled(&db), "脏值必须被读成关，不能凭「非空」就放行");

    write_enabled(&db, false).unwrap();
    assert!(!enabled(&db));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 非windows平台不支持发送() {
    // Windows 上这条只是确认 `supported()` 与 `cfg!` 同源，不会真的发通知。
    assert_eq!(supported(), cfg!(windows));
    #[cfg(not(windows))]
    assert!(
        show(&test_message()).is_err(),
        "非 Windows 不得假装发送成功"
    );
}

#[test]
fn 发送结果进读数_失败原因可追溯() {
    // 直接走 `record`（发送本体是系统调用，自动化里不能真弹）。
    let before = {
        let (db, dir) = temp_db("coder-toast-health");
        let h = health_json(&db);
        let _ = std::fs::remove_dir_all(&dir);
        (
            h["sent_ok"].as_u64().unwrap(),
            h["sent_fail"].as_u64().unwrap(),
        )
    };
    record(false, Some("模拟失败".into()), true);
    let (db, dir) = temp_db("coder-toast-health-2");
    let h = health_json(&db);
    assert_eq!(h["sent_fail"].as_u64().unwrap(), before.1 + 1);
    assert_eq!(h["last_error"], "模拟失败");
    assert_eq!(h["last_foreground"], true);
    // 读数是本进程累计值：只断言单调性，不锁死绝对值（并行用例会各自 +1）
    assert!(h["sent_ok"].as_u64().unwrap() >= before.0);
    let _ = std::fs::remove_dir_all(&dir);
}
