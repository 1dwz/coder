//! 本会话「上下文里的文件」（相对工作区、正斜杠），供规则 `globs` 判定。
//!
//! 为什么单独一个顶层模块：这条判据有两个消费者——`agent`（真跑的 system 装配）与
//! `polish`（优化指令看到的规则集必须与真跑同一批）。它原来住在 `agent` 里，于是
//! `polish -> agent` 这条边成立；而 `agent -> title -> polish` 早就存在，两条一合就是
//! 一个环（2026-12 被 `archAcyclic.test.mjs` 抓到）。
//!
//! 判据本身**一字未改**（含「取不到就返回空」的宽容口径）。

use crate::platform::state::AppState;

/// 本会话内「上下文里的文件」（相对工作区、正斜杠），供规则 `globs` 判定。
///
/// 取不到（DB 故障）就返回空：规则段退化为「只列介绍行」，而不是整个 system 装配失败
/// ——规则是附加指引，不该让一轮对话跑不起来。
pub fn touched_paths(state: &AppState, session_id: &str, cwd: &str) -> Vec<String> {
    match state.db.tool_touched_paths(session_id) {
        Ok(raw) => raw
            .iter()
            .filter_map(|p| crate::prompt::rules::rel_path(cwd, p))
            .collect(),
        Err(e) => {
            tracing::warn!("读取工具访问过的文件失败（规则 globs 本轮不命中）: {e:#}");
            Vec::new()
        }
    }
}
