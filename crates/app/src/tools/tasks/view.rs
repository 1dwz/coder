//! 后台任务的**渲染层**：把任务状态 / 输出窗口渲染成人读文本。
//!
//! 从 `tasks/mod.rs` 切出来的理由与判据：那边是「任务生命周期」（启动、看门狗、终态、
//! 交付归属），而这里回答的是另一个问题——「给模型看什么、怎么截」。两者改动动因不同：
//! 前者随并发/回收策略变，后者随上限口径与提示文案变。混在一个文件里时，改一句提示
//! 也要读完整份生命周期代码（该文件曾因此越过 1200 行上限）。
//!
//! 切分只改位置与可见性，**语义一行未改**。

use super::{fmt_dur, lock_ok, OutBuf, Task};

/// 单侧输出的预算结果：在 [`crate::tools::limit::Fit`] 之上多一位 `head_lost`。
///
/// `head_lost` 不能塞进 `Fit`：那是「两条预算」的公共抽象，而「缓冲区因上限被裁剪、
/// 开头不可恢复」是**后台任务缓冲**独有的状态（见 [`OutBuf::lines_view`] 的第三返回值）。
pub(super) struct SideFit {
    pub text: String,
    pub truncated: bool,
    pub head_lost: bool,
    pub note: String,
}

/// `background_output` 单侧的**字节**上限。
///
/// 必须远小于 agent 级 `MAX_TOOL_RESULT_BYTES`（512 KiB）：两侧加起来 2×64KB 加上标题
/// 与提示仍在同一量级内，不会触发那句「让该工具把结果写入文件」的通用兜底文案
/// （那个工具没有该能力）。
pub(super) const TASK_VIEW_MAX_BYTES: usize = 64 * 1024;

/// 把一侧输出按「行数 + 字节」两条预算切成该显示的一段。
///
/// 先取行窗口（[`OutBuf::lines_view`]，它顺带剥 ANSI 并给出 `head_lost`），
/// 再交给 [`crate::tools::limit::fit`] 过字节预算——两条判据各自只许一处实现。
///
/// `requested_lines + 1` 的来由：`lines_view` 用「超过 max 才算截断」，
/// 而 `fit` 用「恰好等于上限也算」（「就这么多」与「后面还有」必须可区分，
/// 见 `tools::limit` 模块文档第 2 条）。多要一行才能真正判断后面还有没有。
pub(super) fn fit_side(buf: &OutBuf, mode: &str, requested_lines: usize) -> SideFit {
    let (window, _more, head_lost, total_lines) =
        buf.lines_view(mode, requested_lines.saturating_add(1));
    let slice = if mode == "head" {
        crate::tools::limit::Slice::Head
    } else {
        crate::tools::limit::Slice::Tail
    };
    let f = crate::tools::limit::fit(
        &window,
        requested_lines,
        TASK_VIEW_MAX_BYTES,
        slice,
        Some("max_lines"),
        // 把**真实总量**交给 `fit`：`window` 只有 `requested + 1` 行，照它算出的
        // 「全文 N 行」永远只差 1 行，而后面可能还压着几千行（含那几行 `error:`）。
        Some((total_lines, buf.text.len())),
        // `max_lines` 在调用方被钳到 `MAX_OUTPUT_LINES`：建议超过它的值是一句
        // 必然失败的指令（旧实现在 `max_lines=2000` 时还在建议「调到 4000」）。
        Some(super::MAX_OUTPUT_LINES as usize),
    );
    let note = f.note(if mode == "head" {
        "该侧前若干行"
    } else {
        "该侧尾部若干行"
    });
    SideFit {
        text: f.lines,
        truncated: f.truncated || head_lost,
        head_lost,
        note,
    }
}

/// `background_wait` 回执的正文：状态行 + 尾部若干行输出。
pub(super) fn fmt_task(t: &Task, preview_lines: usize) -> String {
    let inner = lock_ok(&t.inner);
    let dur = inner
        .duration()
        .map(fmt_dur)
        .unwrap_or_else(|| "N/A".into());
    let mut s = format!(
        "任务:     {}\n命令:     {}\n状态:     {}\n退出码:   {}\n耗时:     {}",
        t.id,
        t.command,
        inner.status,
        inner
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "N/A".into()),
        dur
    );
    // 截断标志**不能丢**：这里固定只取尾 `preview_lines` 行，一个跑了几百行的构建/测试
    // 任务，模型看到的是最后 20 行。不说明的话，它会据此判断「任务成功、没有报错」，
    // 而真正的问题（例如顶部的 `error:`）根本不在视野里。`background_output` 会给
    // 「已截断」提示、`finish()` 的注入也带 `output_truncated`——三处口径必须一致。
    let (out, out_trunc, _, _) = inner.stdout.lines_view("tail", preview_lines);
    if !out.trim().is_empty() {
        s += &format!("\n最近输出（尾 {preview_lines} 行）:\n{out}");
    }
    let (err, err_trunc, _, _) = inner.stderr.lines_view("tail", preview_lines);
    if !err.trim().is_empty() {
        s += &format!("\n最近错误:\n{err}");
    }
    if out_trunc || err_trunc {
        s += "\n\n[注意：以上只是**尾部若干行**，前面还有更多输出未显示（可能含报错）。\
              要看完整内容用 background_output（可配 read_mode=head / max_lines）。]";
    }
    s
}

#[cfg(test)]
mod tests;
