//! 系统段的**硬事实**：不可丢失、不可被外部覆盖的工程事实。
//!
//! # 内容来源
//!
//! 正文单一来源是 [`crate::system_instruction::FACTS`]（代码常量）。本模块只做**读取**
//! （[`body`]），不持有正文。
//!
//! # 为什么单独成模块
//!
//! 系统段的内容按**可变性**分两类，必须分开存放：
//!
//! - **软内容（可替换）**：身份与人格，来自 [`crate::system_instruction::ROLE`]，
//!   并可被 `<工作区>/.coder/system.md`（优先）、`<工作区>/.pi/system.md`（pi 兼容）或
//!   `<数据目录>/system.md` **整段覆盖**。它表达「这个智能体是谁」，属可配置项。
//! - **硬事实（不可丢）**：各级配置路径、生效方式差异、各项上限等**运行期客观事实**。
//!   模型缺了它们就会凭猜测操作（例如误以为 `plugins.json` 也会自动热重载、把端口猜成 3000）。
//!   这类内容与身份是不同章节，**不受外部身份覆盖**。
//!
//! # 维护约定
//!
//! - 改端口、路径、字段名、常量值、命令或 API 端点后，**必须同步改
//!   [`crate::system_instruction::FACTS`]**（正文住在代码里，改完必须重建才生效）。
//! - 这里只放「无论如何都要让模型知道」的事实；能由工具返回的动态信息（时间、目录列表）不放。
//! - 不含反斜杠：`system_prompt.rs::tests::系统指令无反斜杠无时间戳` 断言整个 system 段零反斜杠，
//!   Windows 路径一律写正斜杠。

/// 工程事实段标题（渲染为 `## {TITLE}`）。
pub use crate::system_instruction::FACTS_TITLE as TITLE;

/// 工程事实段正文。
pub fn body() -> &'static str {
    crate::system_instruction::FACTS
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

    /// 模式定义位置与生效方式，加上**编排者子代理的 roster 例外**与**工具限制的单轴事实**。
    ///
    /// 四条都是模型会直接踩的事实：
    /// - 模式正文住在 `.coder/modes/*.md`，改它**不需重启也不需要 reload 端点**（无监测线程）；
    /// - 模式**会话级锁定**（换模式要新建会话）——不知道就会建议用户改选项然后失效；
    /// - **编排者的子代理跑默认全能力**：不知道这条的模型会以为子任务也受编排者 roster 约束，
    ///   从而把「需要写文件」的子任务降级成纯调研。反例：若只写「子代理继承父模式」，
    ///   它会把编排者派发当成什么都干不了，而事实恰好相反。
    /// - **工具限制只有模式这一条轴**：项目级工具开关已整份删除；留着旧印象会让模型去写一份
    ///   已不存在的 `.coder/tools.json`（写完没有任何效果，而它不知道）。
    #[test]
    fn 硬事实写明模式定义位置与生效方式() {
        for must in [
            ".coder/modes/",
            "subagent_mode",
            "新建会话",
            "编排者的子代理跑默认全能力",
            "只读模式的子代理",
            "不裁剪",
            "GET /api/modes/:name",
        ] {
            assert!(body().contains(must), "硬事实缺少模式相关要点: {must}");
        }
        // 不得写成需要重启：模式 .md 在下一轮解析即生效
        assert!(
            !body().contains("模式配置需重启"),
            "模式 .md 改动在下一轮解析即生效，不得写成需要重启"
        );
        // 已删除的机制不得再作为「现行配置」出现（只能以「已删除」的口径提及）
        for stale in ["POST /api/tools/reload", "scope: global"] {
            assert!(!body().contains(stale), "已删除的旧机制不得残留: {stale}");
        }
    }

    /// 规模上限必须给对：它们是模型判断「这份规则/技能还能不能加」的依据。
    #[test]
    fn 硬事实给出规模上限() {
        for must in ["64 KiB", "256 KiB", "60 条", "32 KiB"] {
            assert!(body().contains(must), "硬事实缺少上限: {must}");
        }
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
