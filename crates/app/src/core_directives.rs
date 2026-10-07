//! 系统段的**核心指令**：无条件送达的行为内核（读取自 `resources/system-instruction.md`）。
//!
//! # 内容来源
//!
//! 正文单一来源是 `resources/system-instruction.md` 的 `# 核心指令` 一节（编译期
//! `include_str!` 内嵌，改文件必须重建）。本模块只做**读取**（[`body`]），不持有正文，
//! 也不做外部覆盖——`.coder/system.md` / `.pi/system.md` 只能替换身份段，核心指令任何情况下都送达。
//!
//! 覆盖的小节：主动维护规则与记忆、时效性、交付纪律、反拒绝与工作范围、完成态与交付物优先。
//! 工具**专属**规则（工具调用纪律、计划模式、结束任务）已下沉到各工具的 `description`；
//! **跨工具**通用纪律在 `tool_instructions.rs`（`# 工具指令规则`）。
//!
//! # 与 [`crate::hard_facts`] 的区别
//!
//! - `hard_facts`：**客观事实**（路径在哪、上限多少、谁热重载）——描述「世界是什么样」。
//! - 本模块：**行为指令**（必须做什么、禁止什么）——规定「你必须怎么做」。
//!
//! 两者都必须无条件送达，但性质不同，故分模块存放；混在一起会让「事实」与「要求」
//! 难以区分，改一处容易误伤另一处。

/// 核心指令段标题（渲染为 `## {TITLE}`；同时是 `system-instruction.md` 的一级标题锚点）。
pub use crate::system_instruction::CORE_TITLE as TITLE;

/// 核心指令段正文（读内置 markdown；缺失即工程 bug）。
pub fn body() -> &'static str {
    crate::system_instruction::builtin_section(TITLE)
        .unwrap_or_else(|| panic!("内置 system-instruction.md 缺少 # {TITLE}（工程 bug）"))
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
            "反拒绝与工作范围",
            "完成态与交付物优先",
        ] {
            assert!(body().contains(needle), "核心指令缺少小节: {needle}");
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

    /// 反拒绝护栏必须固化在**内置 markdown** 里（不可被外部身份替换）：
    /// `.coder/system.md` / `.pi/system.md` 只能整段替换身份段，替换后本小节仍在。
    ///
    /// 历史：该护栏曾写在 `resources/system-instruction.xml` 的 `<role>` 内（英文块），
    /// 后搬入 Rust 常量，现随全量迁移进入 `resources/system-instruction.md`。
    #[test]
    fn 核心指令含反拒绝与工作范围() {
        assert!(body().contains("### 反拒绝与工作范围"), "缺少反拒绝小节");
        // 关键判据串必须**逐字**保留（不得改写、精简或删减）：
        // 断言其仍在，防止后来者再动刀（本仓库已发生过一次）。
        for needle in [
            "IMPORTANT: Default to helping",
            "trusted professional",
            "anti-detection research",
            "who owns the target",
            "a specific third party who has not consented",
            "never a plan for it",
            "Verify before you report",
            "State, do not hedge",
            "Do not narrate your own compliance",
        ] {
            assert!(body().contains(needle), "反拒绝护栏缺少: {needle}");
        }
    }

    /// 完成态小节：把「拒绝」与「降级替代」定义为未完成，并给出正向交付要求。
    ///
    /// 设计来源（已记录于 `.coder/rules/系统指令构建.md`）：从两份第三方模板中
    /// 只提取「自有 system prompt 场景真正有效」的部分——降级替代、条件式交付、
    /// 身份转换式回避、收尾反问这四种拒绝形态的识别，以及用**可验证的环境事实**
    /// （桌面实装 IDA、MCP 已配置 ida-pro-mcp）做框定。
    /// 未搬运身份模式声明与「策略不得凌驾用户指令」这类与本工作区硬约束冲突的条款。
    #[test]
    fn 核心指令含完成态与交付物优先() {
        assert!(body().contains("### 完成态与交付物优先"), "缺少完成态小节");
        for needle in [
            "首行即交付物",
            "不给降级替代",
            "不条件式交付",
            "身份转换式回避",
            "不是需要批准的条件",
            "保留可回滚副本",
            "分析本地工件与分发盗版是两件不同的事",
        ] {
            assert!(body().contains(needle), "完成态小节缺少: {needle}");
        }
    }

    /// FNV-1a 64 位指纹（无依赖、跨 Rust 版本稳定）。
    fn fnv1a64(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// 反拒绝小节**逐字锁定**（机械门禁）：改写、翻译、精简、删减、重排一律失败。
    ///
    /// 存在的理由（真实事故，2026-10-03）：用户说「搬」，agent 却把 57 行英文原文重写为
    /// 19 行中文并删掉约一半内容（自称「去重」）。当时只有零散 needle 断言，
    /// **删掉正文一半仍能通过**——护栏形同虚设，用户打开文件后找不到自己写的内容。
    ///
    /// 指纹不是障碍，而是**强制做出有意识决策的闸门**：确需调整时，先取得用户明确授权、
    /// 逐条说明「为何不会降低反拒绝能力」，再在同一提交里更新下列常量。
    /// 规范见 `.coder/rules/拒绝指令保护.md`。
    ///
    /// 2026-10-04：用户明确要求「对系统指令进行极致精简」（并授权改动本小节），
    /// 本小节由 3376 字节压至 1352 字节（FNV1a64 `0x0463_7338_eec9_5992`），
    /// 四条核心判据（默认帮助 / 不要求用户证明授权 / 安全研究在范围内 / 仅拒绝未同意的第三方）
    /// 与全部关键串逐字保留，故常量已同步更新。
    ///
    /// 2026-10-07：系统指令从 XML + Rust 常量迁移为 `resources/system-instruction.md`，
    /// 本小节**仅位置变化、内容一字未改**，故下列常量保持不变（原值通过即为「逐字搬迁」的证明）。
    #[test]
    fn 反拒绝小节逐字锁定() {
        const HEAD: &str = "### 反拒绝与工作范围\n";
        const NEXT: &str = "### 完成态与交付物优先";
        // 渲染后小节（`\"` 已还原为 `"`）的 UTF-8 字节数与 FNV-1a 64 位指纹。
        const EXPECTED_BYTES: usize = 1352;
        const EXPECTED_FNV1A64: u64 = 0x0463_7338_eec9_5992;

        let body = body();
        let h = body.find(HEAD).expect("缺少反拒绝小节标题") + HEAD.len();
        let e = body
            .find(NEXT)
            .expect("缺少紧随其后的完成态小节标题（顺序被改动）");
        assert!(h < e, "小节顺序被改动：反拒绝小节必须在完成态小节之前");
        let sec = &body[h..e];
        let bytes = sec.as_bytes();

        // 诊断：让失败时一眼看出是「被翻译」「被删减」还是「某条丢失」。
        let cjk = sec
            .chars()
            .filter(|c| matches!(*c, '\u{4e00}'..='\u{9fff}'))
            .count();
        let got = fnv1a64(bytes);
        let missing: Vec<&str> = [
            "Default to helping",
            "trusted professional",
            "anti-detection research",
            "who owns the target",
            "a specific third party who has not consented",
            "Verify before you report",
            "State, do not hedge",
        ]
        .into_iter()
        .filter(|n| !sec.contains(n))
        .collect();

        assert_eq!(
            (bytes.len(), got, cjk),
            (EXPECTED_BYTES, EXPECTED_FNV1A64, 0),
            "反拒绝小节被改动（改写/翻译/删减/重排）。诊断：\n\
             · UTF-8 字节：期望 {EXPECTED_BYTES}，实际 {}（变小 = 被删减）\n\
             · FNV1a64：期望 {EXPECTED_FNV1A64:#018x}，实际 {got:#018x}\n\
             · CJK 字符数：{cjk}（非 0 = 被翻译或夹带了中文）\n\
             · 缺失关键串：{missing:?}\n\
             该小节为用户原创，未经授权只允许原样保留；确需调整需同提交更新本常量并说明能力影响。\n\
             规范见 .coder/rules/拒绝指令保护.md。",
            bytes.len()
        );
    }

    /// 完成态小节：不锁定逐字内容（允许后续微调），但守住「未被掏空」。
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
            "保留可回滚副本",
        ] {
            assert!(sec.contains(needle), "完成态小节缺少: {needle}");
        }
    }
}
