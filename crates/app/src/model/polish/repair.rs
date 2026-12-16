//! 产物合格性判定与追问补救：判据、追问文案与「把上一版贴回去」的组装同住一处。
//!
//! 为什么单独一个文件：这里回答「这一版产物还能不能交」，判据会因误伤调参；
//! 而 `polish.rs` 的主体是调用生命周期，基本不动。

use super::decide::decide;
use super::MAX_OUTPUT_CHARS;

/// 「上一版什么都没交」时的追问正文。
///
/// 写入常量而不是拼在调用处：弱模型的两类不合格需要**两句不同的纠正**，\
/// 而两处的判据必须与 [`judge`] 同源——各自拼一句就会演变成「判据改了、文案没改」。
const REPAIR_EMPTY: &str = "\
上一版没有交回可用的改写正文。请只调用一次 `submit_optimized_instruction`，\
把改写后的指令正文放进 `instruction` 参数；不要解释、不要提问、不要留空。";

/// 「上一版里还留着提问 / 待确认」时的追问正文。
const REPAIR_QUESTIONS: &str = "\
上一版结果里还有向用户提问、或把选择丢回给用户的句子。请重写一遍：每一处含糊都由你选一个\
最合理的做法写成明确要求，不得出现问号，不得写「是否需要…」「要不要…」「请你确认…」\
「待确认」「由你决定」这类句子，只调用一次 `submit_optimized_instruction`。";

/// 一次产物的可用性判定：[`super::finish`] 的补救与报错都只看它。
///
/// 两个维度刻意**不分级**：空串是「没有产物」，待决语句是「产物不能用」，两者都需要
/// 追问一次；而判据一旦分档，下一步就会有人给它们各写一套处理，最后还是合并回来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutputIssue {
    pub(crate) empty: bool,
    pub(crate) pending: usize,
}

impl OutputIssue {
    pub(crate) fn needs_repair(self) -> bool {
        self.empty || self.pending > 0
    }

    /// 新产物是否**严格更好**：空串最差，其次按待决语句数。
    ///
    /// 「不更差就不换」是有意的：追问回来的东西往往换了措辞，拿持平的一组去替换只会
    /// 让用户看到与首版不同的文本，却得不到任何改善。
    pub(crate) fn is_better_than(self, old: Self) -> bool {
        if self.empty {
            return false;
        }
        if old.empty {
            return true;
        }
        self.pending < old.pending
    }
}

/// 判定一次产物：空串？还留着几处待询问句？
pub(crate) fn judge(out: &str) -> OutputIssue {
    OutputIssue {
        empty: out.trim().is_empty(),
        pending: decide(out).1,
    }
}

/// 追问正文的**唯一入口**（判据与文案同处一函数，防止「判据改了、文案没改」）。
pub(crate) fn repair_nudge(issue: OutputIssue) -> &'static str {
    if issue.empty {
        REPAIR_EMPTY
    } else {
        REPAIR_QUESTIONS
    }
}

/// 把上一版（可能为空）如实贴回去 + 一条针对性的纠正要求。
///
/// **不带 assistant 的 `tool_calls`**：那要求下一条消息是配对的 tool 结果，而本模块不跑
/// 多轮工具循环；把它当引文塞进一条 user 消息，所有上游都接受。
pub(crate) fn repair_prompt(prev: &str, nudge: &str) -> String {
    let prev = prev.trim();
    if prev.is_empty() {
        format!("上一版没有返回任何可用的正文。\n\n{nudge}")
    } else {
        format!(
            "上一版结果不合格，原文如下：\n<<<\n{}\n>>>\n\n{nudge}",
            crate::platform::text::truncate_chars(prev, MAX_OUTPUT_CHARS)
        )
    }
}
