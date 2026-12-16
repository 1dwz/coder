//! 子代理模块的判据：上限、深度、认领 exactly-once、有界等待、回注形态。
//!
//! 取向（见 `.coder/memory/验证方法与工作区卫生.md`）：每条用例都先手算
//! 「改坏之后输出在哪个输入上不同」，算不出差异的断言不写。
//!
//! 分片（2026-12）：用例数超过 40 后按关心点切分（`.coder/rules/测试准入与淘汰.md`），
//! 只搬位置、断言一行未改 —— 切分前后都是 45 条。共用夹具与 import 住本文件。

use serde_json::json;

use crate::platform::state::SharedState;
use crate::test_support;

// 分片在 `subagent::tests::*`，而用例正文写的是 `super::request` 这种指向
// `subagent` 的路径（切分前它们就住在这一层）。这里把父模块的名字拉进来，
// `super::` 才仍然解析到它们 —— 否则每一行都要改，那就不是「只搬位置」了。
// 三个分片文件名故意避开 `wait` / `list` / `transcript`：那是 `subagent` 里的函数名，
// 同名 `mod` 会把导入的名字遮住。
use super::*;

/// 造一个父会话（返回 `(state, 父会话 id, 临时目录)`）。
fn with_parent(tag: &str) -> (SharedState, String, std::path::PathBuf) {
    let (state, dir) = test_support::state(tag);
    let parent = state
        .db
        .create_session(&dir.to_string_lossy())
        .expect("建父会话失败");
    (state, parent.id, dir)
}

/// 手工造一个「正在跑」的子代理（不启动执行器，`pending` 即算活跃）。
fn seed_active_child(state: &SharedState, parent: &str, name: &str) -> (String, String) {
    let cwd = state
        .db
        .get_session(parent)
        .unwrap()
        .expect("父会话应存在")
        .cwd;
    let child = state
        .db
        .create_subagent_session(parent, &cwd, name)
        .expect("建子会话失败");
    let run = state
        .runs
        .create_with_images(&child.id, "子任务正文", None)
        .expect("建子任务失败");
    (child.id, run.id)
}

// 按关心点分片（测试文件用例数超过 40 就切，见 `.coder/rules/测试准入与淘汰.md`）。
// 只搬位置，断言一行未改；判据是切分前后 `test result: ok. N passed` 的 N 逐字相等。

mod deliver;
mod dispatch;
mod gates;
mod name;
mod reading;
mod roster;
mod waiting;
