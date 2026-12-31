//! [`cache_session_id`] 的规范化与派生值形态。
//!
//! 守的是「同一工作区不同写法 → 同一个稳定头；不同工作区 → 不同头；头是合法 HTTP 值」。
//!
//! 反向对照：
//! ① 去掉 `replace('\\', "/")` → `D:\Ws\` 与 `D:/Ws` 得到不同 id，第一条断言红；
//! ② 去掉尾斜杠剥离 → `D:/Ws/` 与 `D:/Ws` 不同，断言红；去掉根路径保护 → `D:/` 与 `D:` 撞车，断言红；
//! ③ 去掉 Windows 小写归一 → `D:\Ws\` 与 `d:/ws` 不同（Windows 上），断言红；
//! ④ 把 `truncate(32)` 改成 `truncate(31)` → 形态断言（总长 39）红。

use super::*;

/// 同一 cwd 的多种写法（斜杠方向 / 大小写 / 尾斜杠 / 首尾空白）必须规范化到同一个 id。
#[test]
fn 同一cwd不同写法得到同一个id() {
    // 斜杠方向、尾斜杠、首尾空白：跨平台都必须归一。
    assert_eq!(
        cache_session_id(r"D:\Ws\"),
        cache_session_id("D:/Ws"),
        "反斜杠 + 尾斜杠必须规范化"
    );
    assert_eq!(
        cache_session_id(" d:/ws/ "),
        cache_session_id("d:/ws"),
        "首尾空白与尾斜杠必须规范化"
    );
    // Windows 路径大小写不敏感（`cfg!(windows)` 分支）：三种写法必须同一个 id。
    #[cfg(windows)]
    {
        let a = cache_session_id(r"D:\Ws\");
        let b = cache_session_id("d:/ws");
        let c = cache_session_id(" d:/ws/ ");
        assert_eq!(a, b, "反斜杠 + 盘符大小写必须规范化到同一个值: {a} vs {b}");
        assert_eq!(b, c, "首尾空白与尾斜杠必须规范化到同一个值: {b} vs {c}");
    }
    // 根路径的尾斜杠是根的一部分：`D:/` 不得被削成 `D:`。
    assert_ne!(
        cache_session_id("D:/"),
        cache_session_id("D:"),
        "根路径不得被削成盘符相对写法"
    );
    assert_ne!(
        cache_session_id("/"),
        cache_session_id(""),
        "unix 根路径不得被削成空串"
    );
}

/// 不同工作区必须得到不同 id，且不能与 DB 会话 id 撞（`polish-` 前缀是结构上的保证）。
#[test]
fn 不同cwd得到不同id() {
    assert_ne!(
        cache_session_id("D:/ws/a"),
        cache_session_id("D:/ws/b"),
        "不同工作区不得共用一个头"
    );
    assert_ne!(
        cache_session_id("/home/a"),
        cache_session_id("/home/ab"),
        "前缀关系不得撞车"
    );
    assert!(cache_session_id("D:/ws/a").starts_with("polish-"));
}

/// 派生值形态：前缀 `polish-`、总长 39、只含 `[0-9a-z-]`（合法 HTTP header 值）。
#[test]
fn 派生id形态是合法的header值() {
    for cwd in [r"D:\Ws\", "d:/ws", "/", "", "C:/中文 路径/x", "C:/a b/c"] {
        let id = cache_session_id(cwd);
        assert!(id.starts_with("polish-"), "前缀必须是 polish-: {id}");
        assert_eq!(id.len(), 39, "总长必须是 7 + 32 = 39: {id}");
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "只允许 [0-9a-z-]: {id}"
        );
    }
}
