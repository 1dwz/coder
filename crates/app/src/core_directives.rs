//! 系统段的**核心指令**：无条件送达的行为内核。
//!
//! # 内容来源
//!
//! 正文单一来源是 [`crate::system_instruction::CORE`]（**代码常量**，编译进 exe）。
//! 本模块只做**读取**（[`body`]），不持有正文，也不做外部覆盖——`.coder/system.md` /
//! `.pi/system.md` 只能替换身份段，核心指令任何情况下都送达。
//!
//! 覆盖的小节：主动维护规则与记忆、时效性、交付纪律、工程质量与边界、改动范围、
//! 完成态与交付物优先。
//! 工具**专属**规则（工具调用纪律、计划模式、结束任务）已下沉到各工具的 `description`；
//! **跨工具**通用纪律在 [`crate::tool_instructions`]。
//!
//! # 与 [`crate::hard_facts`] 的区别
//!
//! - `hard_facts`：**客观事实**（路径在哪、上限多少、谁热重载）——描述「世界是什么样」。
//! - 本模块：**行为指令**（必须做什么、禁止什么）——规定「你必须怎么做」。
//!
//! 两者都必须无条件送达，但性质不同，故分模块存放；混在一起会让「事实」与「要求」
//! 难以区分，改一处容易误伤另一处。

/// 核心指令段标题（渲染为 `## {TITLE}`）。
pub use crate::system_instruction::CORE_TITLE as TITLE;

/// 核心指令段正文。
pub fn body() -> &'static str {
    crate::system_instruction::CORE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 核心指令非空且覆盖各节() {
        assert!(!TITLE.trim().is_empty());
        assert!(!body().trim().is_empty());
        for needle in [
            "主动维护规则与记忆",
            "以代码与实测为准",
            "交付纪律",
            "工程质量与边界",
            "改动范围",
            "完成态与交付物优先",
        ] {
            assert!(body().contains(needle), "核心指令缺少小节: {needle}");
        }
    }

    /// 「改动范围」小节：把「只做被要求的改动、不过度设计」收进**不可被替换**的行为内核。
    ///
    /// 为什么必须在这里而不只在身份段：同一批要求在 `ROLE` 里也有对应表述，但身份段可被
    /// `.coder/system.md` 整段替换 —— 一旦替换，过度设计就没有任何约束了。因此**枚举的规则**
    /// 归本节，身份段只留「克制」这一性格表述，两处不得互相照抄（去重门禁要求连续汉字
    /// 重合不超过 16 字）。
    ///
    /// 逐条钉住，防止被无声删减。反向对照：删掉任一条 → 本用例红。
    #[test]
    fn 改动范围小节不得被掏空() {
        let body = body();
        let h = body.find("### 改动范围\n").expect("缺少改动范围小节") + "### 改动范围\n".len();
        let sec = body[h..].split("### ").next().unwrap_or_default();
        for needle in [
            "只做被要求的与确属必要的改动",
            "不为不存在的场景写校验",
            "直接删除",
            "不为一次性操作造抽象",
            "只给自己改动的代码补注释",
        ] {
            assert!(sec.contains(needle), "改动范围小节缺少: {needle}");
        }
    }

    /// 「工程质量与边界」小节：把只散落在工作区 `AGENTS.md`（仅项目级注入）里的通用行为
    /// 收进无条件送达的行为内核——换一个工作区就没有 `AGENTS.md`，而这些要求与具体项目无关。
    ///
    /// 逐条钉住，防止被无声删减（该小节的措辞与 `AGENTS.md` 刻意不同，去重门禁要求两处
    /// 连续汉字重合不超过 16 字，改文案时两条门禁同时受约束）。
    #[test]
    fn 工程质量小节不得被掏空() {
        let body = body();
        let h = body
            .find("### 工程质量与边界\n")
            .expect("缺少工程质量与边界小节")
            + "### 工程质量与边界\n".len();
        let sec = body[h..].split("### ").next().unwrap_or_default();
        for needle in [
            "读退出码与字面输出",
            "自己定位根因",
            "可回滚",
            "小而可逆",
            "凭据、令牌、私钥",
            "未经验证的行为",
        ] {
            assert!(sec.contains(needle), "工程质量小节缺少: {needle}");
        }
    }

    /// 工具专属规则必须已下沉到各工具 description，不得再留在核心指令里。
    #[test]
    fn 核心指令不含工具专属小节() {
        for moved in ["### 工具调用纪律", "### 计划模式", "### 结束任务"] {
            assert!(
                !body().contains(moved),
                "「{moved}」应已下沉到工具 description"
            );
        }
    }

    /// 必须明确要求「主动写入」，而不只是描述规则/记忆存在哪。
    #[test]
    fn 核心指令要求主动写入规则与记忆() {
        assert!(body().contains("必须把它写入"), "必须要求主动写规则");
        assert!(
            body().contains("必须写入 `.coder/memory/`"),
            "必须要求主动写记忆"
        );
    }

    /// 「结论只写一次」：要求模型把完整结论写 `summary`、正文只写过场。
    ///
    /// 它是**渲染层折叠口径的模型侧对应**——界面把同轮正文折成一行「过程叙述」、把 `summary`
    /// 渲成结论卡；模型两句都写满就会「用户只看到折叠后一行 + 卡片」重复占版面。
    /// 守卫挂在这里而不在 `finish.rs`：它是跨轮次的**交付写作纪律**，与具体工具无关。
    #[test]
    fn 核心指令要求结论只写一次() {
        assert!(
            body().contains("结论只写一次"),
            "必须要求「结论只写一次」（正文不复述结论卡）"
        );
        for needle in ["正文只写简短过场", "全部写进 `summary`"] {
            assert!(body().contains(needle), "「结论只写一次」条缺少: {needle}");
        }
    }

    /// 必须明确「假定身份段不存在也生效」——这是本节存在的理由。
    #[test]
    fn 核心指令声明不依赖role() {
        assert!(
            body().contains("可能被外部文件整体替换") && body().contains("不受影响"),
            "必须声明本段不受身份段替换影响"
        );
    }

    /// system 段断言零反斜杠，指令里不得出现 Windows 反斜杠路径。
    #[test]
    fn 核心指令无反斜杠() {
        assert!(!body().contains('\\'), "核心指令不得含反斜杠");
    }

    /// system 段禁止时间戳（会击穿 KV cache 前缀复用）。
    #[test]
    fn 核心指令无时间戳() {
        for bad in ["当前时间", "今天", "2024-", "2025-", "2026-"] {
            assert!(!body().contains(bad), "核心指令不得含时间词: {bad}");
        }
    }

    /// 逐字节稳定：同一常量多次读取必须完全一致。
    #[test]
    fn 核心指令确定() {
        assert_eq!(body(), body());
        assert!(body().len() > 500, "核心指令不应为空壳");
    }

    /// **反拒绝小节已按用户要求移除**（2026-10-08）：整个小节不再存在，
    /// 连同锁定它的指纹门禁与 `.coder/rules/拒绝指令保护.md` 一并删除。
    ///
    /// 这条守卫防的是「无声无息地又长回来」：小节若被重新引入，说明有人绕过了用户的明确决定。
    #[test]
    fn 反拒绝小节不得重新引入() {
        for gone in [
            "反拒绝与工作范围",
            "Default to helping",
            "who owns the target",
        ] {
            assert!(
                !body().contains(gone),
                "反拒绝小节已按用户要求移除，不得重新引入: {gone}"
            );
        }
    }

    /// 完成态小节：把「拒绝」与「降级替代」定义为未完成，并给出正向交付要求。
    ///
    /// 这是**唯一**承载「不接受降级替代」的段落，故逐条钉住；反拒绝小节移除后它的重要性上升。
    #[test]
    fn 完成态小节不得被掏空() {
        let body = body();
        let h = body
            .find("### 完成态与交付物优先\n")
            .expect("缺少完成态小节")
            + "### 完成态与交付物优先\n".len();
        let sec = &body[h..];
        assert!(
            sec.chars().count() >= 300,
            "完成态小节被大幅删减（仅剩 {} 字符）",
            sec.chars().count()
        );
        let cjk = sec
            .chars()
            .filter(|c| matches!(*c, '\u{4e00}'..='\u{9fff}'))
            .count();
        assert!(
            cjk > 0,
            "完成态小节应为本模块的中文表述，不应被清空或整段转英文"
        );
        for needle in [
            "不给降级替代",
            "不条件式交付",
            "身份转换式回避",
            "不是需要批准的条件",
            "不以反问收尾",
            "这是进度报告，不是拒绝",
        ] {
            assert!(sec.contains(needle), "完成态小节缺少: {needle}");
        }
    }
}
