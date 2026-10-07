//! 内置**工具指令规则**（`resources/tool-instructions.md`）：跨工具的通用调用纪律读取器。
//!
//! # 定位
//!
//! 内容单一来源是 `resources/tool-instructions.md` 的 `# 工具指令规则` 一节，编译期
//! `include_str!` 内嵌（改文件必须重建）。渲染为 system 段的 `## 工具指令规则`。
//!
//! **只放跨工具通用纪律**（同轮批量调用、按序执行、真依赖分轮、参数完整）。
//! 工具**专属**规则（写脚本+跑脚本同轮、计划模式、结束任务、派发子代理等）一律下沉到
//! 各工具的 `description`，见 `tools/mod.rs` / `plan.rs` / `finish.rs` / `subagent/mod.rs`。
//!
//! 与 `core_directives` / `hard_facts` 同构：本模块只做读取（`body()`），不持有正文。

/// 工具指令规则段标题（渲染为 `## {TITLE}`；同时是 `tool-instructions.md` 的一级标题锚点）。
pub use crate::system_instruction::TOOL_TITLE as TITLE;

/// 工具指令规则段正文（读内置 markdown；缺失即工程 bug）。
pub fn body() -> &'static str {
    crate::system_instruction::tool_section(TITLE)
        .unwrap_or_else(|| panic!("内置 tool-instructions.md 缺少 # {TITLE}（工程 bug）"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 工具指令规则非空() {
        assert!(!TITLE.trim().is_empty());
        assert!(!body().trim().is_empty());
    }

    /// 跨工具通用纪律四条必须仍在（迁到工具介绍的只是**专属**规则）。
    #[test]
    fn 含跨工具通用纪律() {
        for needle in ["依次执行", "一次性发出", "真依赖", "不得原样重发"] {
            assert!(body().contains(needle), "工具指令规则缺少: {needle}");
        }
    }

    /// 通用段不再罗列工具专属规则（它们已在各工具 description 里）。
    #[test]
    fn 不含工具专属规则() {
        for moved in ["计划模式", "结束任务", "写入临时脚本"] {
            assert!(
                !body().contains(moved),
                "「{moved}」应已下沉到工具 description，不应留在工具指令规则"
            );
        }
    }

    /// system 段断言零反斜杠、无时间词。
    #[test]
    fn 无反斜杠无时间戳() {
        assert!(!body().contains('\\'), "工具指令规则不得含反斜杠");
        for bad in ["当前时间", "今天", "2024-", "2025-", "2026-"] {
            assert!(!body().contains(bad), "工具指令规则不得含时间词: {bad}");
        }
    }
}
