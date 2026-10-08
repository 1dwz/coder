//! 预设常量与工具呈现方式（对齐 deepseek-harness `agent preset` / `ToolPresentationMode`）。
//!
//! # 与 [`crate::modes`] 的分工（重要）
//!
//! **模式定义的唯一权威是 [`crate::modes`]**：模式的名称、描述、工具 roster、只读性、
//! 专属系统指令与会话锁定都在那里声明（内置 `modes::builtin` + 工作区 `.coder/modes/*.md`）。
//! 本模块只保留两类**被模式引用的原始常量**，避免把它们散落到多个文件：
//!
//! - 名字常量（[`DEFAULT`] / [`MINIMAL`] / [`PLAN`] / [`ORCHESTRATOR`]）：模式表与提示词共用，
//!   改一个名字只改一处；
//! - [`MINIMAL_TOOLS`] / [`PLAN`]：内置模式的 roster 字面值。
//!
//! 历史：本章曾自己维护一张 `Preset` 表与 [`crate::modes`] 并存，两张表必然漂移
//! （改了一处忘了另一处，`runs.mode` 里记的名字在另一张表里查不到）。现已收敛为单一权威。
//!
//! 模式是工具限制的**唯一来源**：`tools` 白名单缺省即不裁剪、`[]` 即全拒，只读模式另剔除写类
//! 与执行类。按**工作区**裁剪的 `.coder/tools.json` 已于 2026-10-08 整份删除，不再存在与之取交集的
//! 第二道门禁。

/// 默认模式名（等价于请求里省略 `mode`）。
pub const DEFAULT: &str = "default";
/// 极简模式名。
pub const MINIMAL: &str = "minimal";
/// 只读模式名。
pub const PLAN: &str = "plan";
/// 编排者模式名。
pub const ORCHESTRATOR: &str = "orchestrator";

/// 极简模式的工具 roster（冻结值）：只有文件读写、列目录与两个协议工具。
///
/// 语义（用户可见契约）：极简 = 只碰本工作区里的文件，**不加载** MCP、插件与技能
/// （该「不加载」由模式的 `external = false` 表达，见 [`crate::modes::Mode::external`]）。
///
/// 协议工具必须**显式列入**：roster 是白名单，不列即不可用，而 `finish_task` 不可用会让
/// 任务永远无法正常收尾。
///
/// 它**不是只读模式**（`read_only = false`）：名单里含 `write_file` / `edit_file`，
/// 能力边界完全由这份白名单给出。
pub const MINIMAL_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "update_plan",
    "finish_task",
];

/// 工具面对模型的呈现方式（对齐 deepseek-harness `ToolPresentationMode`）。
///
/// - `Native`：工具各自作为 `tools[]` 条目下发（coder 现状，也是默认）；
/// - `Ptc`：只下发一个 `run_code` 传输工具，其余工具由程序在传输内子分派。
///
/// **边界（不得过度声称）**：本次只交付**声明与切换点**——`Ptc` 会明确报错
/// （见 [`ToolPresentationMode::is_implemented`] 与 `GET /api/modes` 的 `presentation` 字段），
/// 因为 PTC 需要 run_code 沙箱本体。保留它而不是删掉的理由：呈现方式是模式的**一个维度**，
/// 接口先就位、取值只有一个可用，后续补齐沙箱时不必再改 schema（前端/配置的兼容面不震动）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPresentationMode {
    /// 工具各自作为 `tools[]` 条目下发。
    Native,
    /// 只用 `run_code` 传输（**未实现**，声明它会得到明确报错）。
    ///
    /// 保留而不删的理由：呈现方式是模式的**一个维度**，接口先就位（`GET /api/modes` 已返回
    /// `presentation` 与 `presentation_implemented`），后续补齐沙箱时不必再改 schema。
    /// 现在没有任何构造点——这是**有意**的，不是遗漏。
    #[allow(dead_code)]
    Ptc,
}

impl ToolPresentationMode {
    /// 字面值（`GET /api/modes` 与请求体解析共用）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Ptc => "ptc",
        }
    }

    /// 是否已实现（`Ptc` 尚未）。路由与提示词据此如实拒绝，而不是静默降级成 native。
    pub fn is_implemented(self) -> bool {
        matches!(self, Self::Native)
    }
}

/// 全部合法模式的呈现方式：目前所有内置模式都是 [`ToolPresentationMode::Native`]。
pub fn presentation() -> ToolPresentationMode {
    ToolPresentationMode::Native
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes;

    /// 名字常量必须与 [`modes`] 表里的模式一一对应：常量是「另一份字面值」，
    /// 一旦与表漂移，`runs.mode` 里记的名字就会在某一侧查不到。
    #[test]
    fn 名字常量与模式表一致() {
        let names = modes::names("Z:/__无此工作区__");
        for (c, label) in [
            (DEFAULT, "default"),
            (MINIMAL, "minimal"),
            (PLAN, "plan"),
            (ORCHESTRATOR, "orchestrator"),
        ] {
            assert_eq!(c, label);
            assert!(
                names.iter().any(|n| n == c),
                "常量 {c} 不在模式表 {names:?} 里"
            );
        }
    }

    /// 极简 roster 必须仍是白名单，且与模式表里 `minimal` 实际生效的 roster 一致。
    #[test]
    fn 极简roster与模式表一致() {
        let m = modes::get("Z:/__无此工作区__", MINIMAL).expect("minimal 必须存在");
        let tools = m.tools.as_ref().expect("minimal 必须是白名单");
        assert_eq!(tools, MINIMAL_TOOLS, "常量与模式表漂移");
        assert!(
            !m.read_only,
            "极简靠 roster 限定能力（名单里含写类工具），不是只读模式"
        );
        assert!(!m.external, "极简不加载 MCP / 插件 / 技能");
    }

    #[test]
    fn 呈现方式为native且ptc未实现() {
        assert_eq!(presentation(), ToolPresentationMode::Native);
        assert_eq!(ToolPresentationMode::Native.label(), "native");
        assert!(ToolPresentationMode::Native.is_implemented());
        assert_eq!(ToolPresentationMode::Ptc.label(), "ptc");
        assert!(!ToolPresentationMode::Ptc.is_implemented());
    }
}
