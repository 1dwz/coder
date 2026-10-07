//! 系统段的**硬事实**：不可丢失、不可被外部覆盖的工程事实（读取自 `resources/system-instruction.md`）。
//!
//! # 内容来源
//!
//! 正文单一来源是 `resources/system-instruction.md` 的 `# 工程事实` 一节（编译期
//! `include_str!` 内嵌，改文件必须重建）。本模块只做**读取**（[`body`]），不持有正文。
//!
//! # 为什么单独成模块
//!
//! 系统段的内容按**可变性**分两类，必须分开存放：
//!
//! - **软内容（可替换）**：身份与人格，来自 `# 身份与目标` 一节，
//!   并可被 `<工作区>/.coder/system.md`（优先）、`<工作区>/.pi/system.md`（pi 兼容）或
//!   `<数据目录>/system.md` **整段覆盖**。
//!   它表达「这个智能体是谁」，属可配置项。
//! - **硬事实（不可丢）**：各级配置路径、生效方式差异、各项上限等**运行期客观事实**。
//!   模型缺了它们就会凭猜测操作（例如误以为 `plugins.json` 也会自动热重载、把端口猜成 3000）。
//!   这类内容与身份是不同章节，**不受外部身份覆盖**——因为 `.coder/system.md` / `.pi/system.md` 只能整段替换身份段。
//!
//! 因此本模块的正文**只增不改语义**：它是编译进 exe 的 markdown 切片，任何情况下都会出现在 system 段里。
//!
//! # 维护约定
//!
//! - 改端口、路径、字段名、常量值、命令或 API 端点后，**必须同步改 `resources/system-instruction.md`**。
//! - 这里只放「无论如何都要让模型知道」的事实；能由工具返回的动态信息（时间、目录列表）不放。
//! - 不含反斜杠：`system_prompt.rs::tests::系统指令无反斜杠无时间戳` 断言整个 system 段零反斜杠，
//!   Windows 路径一律写正斜杠。

/// 工程事实段标题（渲染为 `## {TITLE}`；同时是 `system-instruction.md` 的一级标题锚点）。
pub use crate::system_instruction::FACTS_TITLE as TITLE;

/// 工程事实段正文（读内置 markdown；缺失即工程 bug）。
pub fn body() -> &'static str {
    crate::system_instruction::builtin_section(TITLE)
        .unwrap_or_else(|| panic!("内置 system-instruction.md 缺少 # {TITLE}（工程 bug）"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 硬事实段非空且含关键路径() {
        assert!(!TITLE.trim().is_empty());
        assert!(!body().trim().is_empty());
        for needle in [
            "CODER_PROJECT_DIR",
            "CODER_DATA_DIR",
            ".coder/rules/",
            ".coder/memory/",
            ".coder/mcp.json",
            "plugins.json",
            "AGENTS.md",
        ] {
            assert!(body().contains(needle), "硬事实缺少关键路径: {needle}");
        }
    }

    /// 项目级工具开关（`.coder/tools.json`）是**可选收窄**，且只有项目级一层。
    ///
    /// 模型必须知道默认是**不裁剪**（缺文件即全开、写了 `tools` 才是白名单）——否则它会
    /// 拿着「默认只有三个工具」的旧印象拒绝用户的合理要求，或反复去猜边界。
    ///
    /// 反向也钉：已删除的 `POST /api/tools/reload` 与 `scope: global` 不得再出现，
    /// 那是旧子系统的接口，写了模型就会去调一个不存在的路径。
    #[test]
    fn 硬事实描述项目级工具开关() {
        assert!(
            body().contains(".coder/tools.json"),
            "工具开关是项目级配置，硬事实必须描述它"
        );
        // 要点逐条钉住：「不裁剪」是默认语义、「白名单」是写了之后的语义、
        // 「立即生效」是时机、「恒开」是协议工具的例外。
        for must in ["不裁剪", "白名单", "立即生效", "恒开"] {
            assert!(body().contains(must), "硬事实缺少工具开关要点: {must}");
        }
        // 旧的默认描述必须消失（它描述的行为已被改变，留着会直接误导模型）
        for stale in ["只启用 `read_file`", "静态白名单且为空"] {
            assert!(!body().contains(stale), "旧默认描述必须消失: {stale}");
        }
        assert!(
            !body().contains("scope: global"),
            "全局层不存工具策略，不得再描述已删除的 scope 字段"
        );
        assert!(
            !body().contains("POST /api/tools/reload"),
            "该端点已随旧子系统删除，不得再向模型描述"
        );
    }

    /// `plugins.json` 现已有热重载（与 mcp.json 同口径）。这条**曾经是反例**
    /// （旧实现只在启动读一次、必须重启），改错了会让模型误以为改完要重启而不敢自建插件。
    #[test]
    fn 硬事实写明插件有热重载() {
        assert!(
            body().contains("`plugins.json` 有热重载"),
            "必须明确 plugins.json 已支持热重载"
        );
        assert!(
            body().contains("/api/plugins/reload"),
            "必须给出插件手动重载端点"
        );
        assert!(
            body().contains("/api/mcp/reload"),
            "必须给出 MCP 手动重载端点（两者都要有）"
        );
        // 旧的反例表述不得残留
        assert!(
            !body().contains("没有热重载"),
            "不得再声称 plugins.json 无热重载"
        );
    }

    /// 工具开关的生效时机与「写错不会整份失效」必须写进硬事实。
    ///
    /// 两条都是模型**无法从代码里看出来、且会直接影响行为**的事实：
    /// - 生效时机：用户问「我刚关掉了它在跑的命令工具，为什么它还在跑」时，模型要能回答。
    ///   旧文案写的是「下一轮任务生效」（即本任务内不生效），那是被用户投诉的错事实。
    /// - 写错不至于整份失效：旧行为是一处写错就回落三个工具，模型据此会去「重写整份文件」。
    #[test]
    fn 硬事实写清工具开关立即生效且按轴解析() {
        assert!(
            body().contains("改动立即生效"),
            "必须写明工具开关改动立即生效"
        );
        assert!(
            body().contains("每个工具轮"),
            "要说清生效粒度（每个工具轮），否则模型无法解释「正在跑的任务」的行为"
        );
        assert!(
            !body().contains("下一轮任务生效"),
            "旧事实「下一轮任务生效」必须消失：它意味着本任务内关闭无效"
        );
        assert!(
            body().contains("各自独立解析"),
            "要说清两条轴独立解析（一处写错只影响它自己），否则模型会重写整份文件"
        );
    }

    /// system 段断言零反斜杠，硬事实里的 Windows 路径必须用正斜杠占位。
    #[test]
    fn 硬事实无反斜杠() {
        assert!(!body().contains('\\'), "硬事实不得含反斜杠（用正斜杠）");
    }

    /// system 段禁止时间戳（会击穿 KV cache 前缀复用）。
    #[test]
    fn 硬事实无时间戳() {
        for bad in ["当前时间", "今天", "2024-", "2025-", "2026-"] {
            assert!(!body().contains(bad), "硬事实不得含时间词: {bad}");
        }
    }
}
