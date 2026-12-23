//! 工具输出**落盘逃生舱**：装不下的工具结果写进临时文件，模型按路径 / 行范围回读。
//!
//! # 为什么必须落盘而不是截断（2026-11 实测）
//!
//! 一个 MCP 工具的返回可以一次给 200 KB 以上：它会把上下文一次顶穿，且此后**每一轮**
//! 请求都重复支付这份体积。此前唯一的屏障是 `agent::tool_names::cap_tool_result_text`
//! 的 512 KiB 上限——按字节切掉尾部，然后附一句「让该工具把结果写入文件」（而那个工具
//! 并没有这个能力）。两种失败都很具体：
//!
//! - 512 KiB ≈ 12 万 token，对任何现代上下文窗口都已越线，等于**没有上限**；
//! - 被切掉的那半截**再也拿不回来**——模型不知道丢了什么，只能重新调一次工具。
//!
//! 现在的口径：**超预算的部分不丢，落盘**。工具结果换成「头 2000 行 / 50KB 的摘要 +
//! 一份完整原文的临时文件路径 + 怎么读它」，模型用 `read_file` 的 `start_line/end_line`
//! 分段取。上游 Claude Code / Gemini CLI 都是这套：超限结果落盘、把路径交给模型。
//!
//! # 口径（三条，别收紧也别放宽）
//!
//! - **未超预算一个字节都不动**：绝大多数调用走这条路径，结果与历史逐字节一致。
//! - **落盘是整个结果的原文**，不是被摘要后的那一份：对结构化 JSON 结果只摘 `output`
//!   字段、其余键（`ok` / `error` / `exit_code` / `encoding` …）原样保留——模型据此判断
//!   成败，而判定所需的信息**不得**因为它体积大就被摘掉。
//! - **落盘失败必须如实说**（「只能看到这一段」），不得静默当成没发生：那会让模型
//!   以为手里是全部内容。
//!
//! 回收口径见 [`cleanup_tool_outputs`]：按 mtime 保留 `MAINTENANCE_KEEP_SECS`，
//! 与命令输出落盘（`exec`）共用 `tempfiles::purge_matching_in` 这一份实现。

use std::path::{Path, PathBuf};

/// 单个工具结果进入上下文前的**行数**预算。
pub const MAX_LINES: usize = 2000;

/// 单个工具结果进入上下文前的**字节**预算（50 KiB）。
///
/// 与 `run_command` 的 `exec::MAX_BYTES` 同量级：一条工具结果占掉 50 KB，十轮往返
/// 才 500 KB，仍在任何现代窗口之内。
pub const MAX_BYTES: usize = 50 * 1024;

/// 落盘目录（`%TEMP%\coder-tool-output`）。
///
/// 与命令输出的 `%TEMP%\coder-shell-tool` 分开：两类文件的**生产者与语义都不同**
/// （一个是「这条命令的完整 stdout」，一个是「这次工具调用的完整结果」），
/// 混一个目录会让回收判据必须靠文件名前缀区分，而那正是两个前缀各写一份的开始。
///
/// 目录固定，**不读任何测试专用环境变量**：进程级变量会污染同进程的并行用例
/// （`tools::limit` 等也经 [`write_full`] 落盘）。测试隔离靠 `write_full_in` /
/// `cleanup_in` 的显式目录参数，见 `spill/tests.rs`。
pub fn dir() -> PathBuf {
    std::env::temp_dir().join("coder-tool-output")
}

/// 把完整结果落盘到 [`dir`]，返回绝对路径；失败返回 `None`（调用方必须如实告知）。
///
/// 原子写：裸写在中途被杀（看门狗重启、取消）会留下半截文件，而它**看起来**就是
/// 「这次工具调用的全部结果」——模型会据此相信「后面没有残留错误」。与 `exec::spill`
/// 同一纪律（`text::write_atomic`）。
pub fn write_full(text: &str, tool: &str) -> Option<String> {
    write_full_in(&dir(), text, tool)
}

/// [`write_full`] 的显式目录版本：把完整结果落盘到 `dir`，返回绝对路径；失败返回 `None`。
///
/// 目录由调用方给出：生产走 [`dir`]，测试走每条用例独占的临时子目录。
fn write_full_in(dir: &Path, text: &str, tool: &str) -> Option<String> {
    std::fs::create_dir_all(dir).ok()?;
    // 毫秒时间戳 + 进程内单调序号：同一毫秒内并发截断（并行工具调用）不会互相覆盖。
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!("tool-{ms}-{seq:04}-{}.txt", safe_stem(tool)));
    crate::platform::text::write_atomic(&path, text).ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// 文件名里的工具名净化：只留 ASCII 字母数字与 `_`，其余换成 `_`。
///
/// 工具名来自模型（MCP 全名形如 `mcp__server__tool`），直接拼进路径会撞非法字符
/// （Windows 的 `:` `/` `*`）或超长；这里只求「能看出是哪个工具」，不追求可逆。
fn safe_stem(tool: &str) -> String {
    let s: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if s.is_empty() {
        "tool".to_string()
    } else {
        s
    }
}

/// 清理 [`dir`] 中**修改时间早于** `older_than` 前的 `tool-*.txt`，返回删除数量。
///
/// 与 `exec::cleanup_spill_dir` 共用 `tempfiles::purge_matching_in`：取不到 mtime 就跳过、
/// 单个文件删失败不影响其余（见 `tempfiles` 模块文档的两条口径）。
pub fn cleanup_tool_outputs(older_than: std::time::Duration) -> usize {
    cleanup_in(&dir(), older_than)
}

/// [`cleanup_tool_outputs`] 的显式目录版本：清理 `dir` 中的过期 `tool-*.txt`，返回删除数量。
fn cleanup_in(dir: &Path, older_than: std::time::Duration) -> usize {
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(older_than) else {
        return 0;
    };
    crate::platform::tempfiles::purge_matching_in(
        dir,
        cutoff,
        crate::platform::tempfiles::is_tool_output_file,
    )
}

/// 一个 `stored` 路径是否**真的会被某条回收判据认领**。
///
/// # 为什么需要这个可执行的判据
///
/// 全仓有两条独立的落盘链：命令输出（`%TEMP%\coder-shell-tool\out-*.txt`，由
/// `exec::cleanup_spill_dir` 回收）与工具结果（`%TEMP%\coder-tool-output\tool-*.txt`，
/// 由 [`cleanup_tool_outputs`] 回收）。判据都是「目录 + 文件名前缀」两段匹配。
///
/// 只要有人把某一类文件的**目录**或**前缀**改掉一处，那条回收就再也扫不到它——
/// 表现为磁盘单调增长，而 `/api/health`、界面、日志全都正常。这类错位没有编译期
/// 或行为测试能发现（文件写成功了，读回来也对），只能靠把「同源」写成断言。
///
/// 判据取**最长匹配**：`Path::starts_with` 会按路径分段比较，所以
/// `coder-tool-output-evil\` 不会被误认成 `coder-tool-output\`。
pub fn is_reclaimable(stored: &str) -> bool {
    let p = std::path::Path::new(stored);
    let Some(parent) = p.parent() else {
        return false;
    };
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let in_tool = parent == dir();
    let in_shell = parent == crate::tools::exec::spill_dir();
    (in_tool && crate::platform::tempfiles::is_tool_output_file(name))
        || (in_shell && crate::platform::tempfiles::is_spill_file(name))
}

#[cfg(test)]
mod tests;
