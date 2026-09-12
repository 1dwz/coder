//! 系统提示词构建器（System Prompt Builder）。
//!
//! 设计参考 pi（earendil-works/pi）`packages/coding-agent/src/core/system-prompt.ts`
//! 的分段组装思想，核心要点：
//!
//! - **两层构建**：
//!   - [`SystemPromptBuilder::build_system`]：**system 段**——角色、运行环境、行为规范，
//!     **逐字节稳定**（KV cache 前缀最前端，任何字节变化即整段失效）。
//!   - [`SystemPromptBuilder::build_context`]：**上下文段**——可用技能、项目规则、
//!     子代理协作等随工作区变化的内容，作为**首轮 user 消息**注入（首轮之后进入历史、
//!     不再重复注入）。空则返回空串，调用方不发该消息。
//! - **文案与结构分离**：条款文案来自内置 `resources/system-instruction.xml`
//!   （见 `system_instruction` 模块），**分段顺序**由 `system_instruction::SECTION_ORDER`
//!   唯一确定。本模块只负责**渲染**：把角色、运行环境、各行为规范分段按固定顺序拼成 system 段。
//! - **工具不进 system 文字**：模型通过请求的 `tools` 字段（function call schema）
//!   原生获知工具名称/参数/描述，system 内不重复罗列。
//! - **空段自动跳过**：某能力不存在（如技能清单为空）时对应分段整体省略。
//! - **动态上下文**：工作目录（反斜杠归一为 `/`）、操作系统/架构
//!   （**不注入时间**：随请求变化的内容会击穿 KV cache 前缀复用）。
//! - **上下文预算**：上下文段按优先级（High/Normal/Low）登记；总字符数超
//!   [`CONTEXT_BUDGET_CHARS`] 时按 Low → Normal 顺序**整段丢弃**，被丢弃的段名
//!   追加在上下文末行显式声明（不静默截断）。High 段永不丢弃。
//! - **可扩展**：`with_section`/`push_section`（系统段）与
//!   `with_context_section`/`push_context_section`/`push_context_section_priority`（上下文段）。
//!
//! system 段顺序（固定，空段跳过）：
//! `## 身份与目标` → 追加段 → `## 运行环境` → 行为规范分段（SECTION_ORDER 顺序）→ 追加系统段。

use std::collections::HashSet;

use crate::system_instruction::{SystemInstruction, SECTION_ORDER};

/// 单个提示词分段：稳定标题 + 正文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// 分段标题（不含 `##` 前缀），如 `"可用技能"`。
    pub title: String,
    /// 分段正文（不含标题行）。
    pub body: String,
}

impl Section {
    /// 创建一个分段；标题与正文均去除首尾空白。
    pub fn new(title: &str, body: &str) -> Self {
        Self {
            title: title.trim().to_string(),
            body: body.trim().to_string(),
        }
    }

    /// 渲染为 `## 标题\n正文` 形式。
    fn render(&self) -> String {
        format!("## {}\n{}", self.title, self.body)
    }
}

/// 上下文段优先级：超预算时按 `Low` → `Normal` 顺序整段丢弃；`High` 永不丢弃。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// 可丢弃（如 MCP 连接状态）。
    Low,
    /// 默认（如技能清单、记忆索引）。
    Normal,
    /// 核心（如项目规则、子代理协作），永不因预算丢弃。
    High,
}

/// 带优先级登记的上下文段。
#[derive(Debug, Clone)]
struct ContextSection {
    section: Section,
    priority: Priority,
}

/// 上下文段默认字符预算（0 表示不限）。
///
/// 依据：上下文段全部随工作区变化并整块进入首轮 user 消息，若单段无上限（技能数、
/// MCP server 数可无限增长）会挤占窗口且无任何提示。该预算只约束「上下文段总量」，
/// system 段不参与。
pub const CONTEXT_BUDGET_CHARS: usize = 32_000;

/// 系统提示词构建器。
///
/// 分两层：
/// - [`build_system`]：**system 段**——角色、运行环境、行为规范，逐字节稳定（KV cache 前缀）。
///   不含工具清单、技能、项目规则等动态内容。
/// - [`build_context`]：**上下文段**（作为**首轮 user 消息**注入）——可用技能、项目规则、
///   子代理协作等随工作区变化的内容。空段自动跳过；全部为空时返回空串（调用方不发该消息）。
///
/// **身份唯一来源**：内置 `system-instruction.xml` 的 `<role>` 是默认身份；
/// 外部身份文件（`.coder/system.md` / `<数据目录>/system.md`）经 [`with_identity`] 提供时
/// **整体替换**默认身份。两者分字段存放，`with_instruction` 与 `with_identity`
/// **调用顺序不影响结果**。
///
/// 同一输入多次 `build_*` 输出确定（不注入时间戳）。
#[derive(Debug, Clone)]
pub struct SystemPromptBuilder {
    /// 当前工作目录（存储时已做反斜杠归一）。
    cwd: String,
    /// **默认身份**（来自内置 XML 的 `<role>`；契约保证非空）。
    default_role: Option<String>,
    /// **外部身份覆盖**（来自 `.coder/system.md` / `<数据目录>/system.md`）：优先于默认身份。
    external_identity: Option<String>,
    /// 行为规范分段（来自 XML `<section>`，按 `SECTION_ORDER` 顺序渲染）。
    sections: Vec<crate::system_instruction::Section>,
    /// **紧跟角色之后的追加段**（来自 `.coder/system_append.md`）：渲染在「## 身份与目标」之后、
    /// 「## 运行环境」之前。整段正文即内容（标题固定「自定义指令」）。
    post_role_append: Option<Section>,
    /// 追加的自定义分段（系统段尾部）。
    extra_sections: Vec<Section>,
    /// 上下文段（user 消息）：技能清单、规则、子代理协作等（含优先级）。
    context_sections: Vec<ContextSection>,
    /// 上下文段总字符预算（0 = 不限）。
    context_budget: usize,
}

impl SystemPromptBuilder {
    /// 创建构建器；`cwd` 为当前工作目录（Windows 路径在展示时
    /// 会将反斜杠 `\` 归一为 `/`，参考 pi 的路径兼容处理）。
    ///
    /// 固定文案初值来自**内置 `system-instruction.xml`**（唯一来源）。
    pub fn new(cwd: &str) -> Self {
        let mut b = Self {
            cwd: normalize_path(cwd),
            default_role: None,
            external_identity: None,
            sections: Vec::new(),
            post_role_append: None,
            extra_sections: Vec::new(),
            context_sections: Vec::new(),
            context_budget: CONTEXT_BUDGET_CHARS,
        };
        b.apply_instruction(crate::system_instruction::builtin());
        b
    }

    /// 用一份系统指令（通常来自 [`crate::system_instruction::builtin`]）填充各段条款。
    ///
    /// 覆盖默认身份与行为规范分段，不改分段顺序与「逐字节稳定」不变量。
    /// **不影响**已设置的外部身份（见 [`with_identity`]）：两者独立存储。
    pub fn with_instruction(mut self, si: SystemInstruction) -> Self {
        self.apply_instruction(si);
        self
    }

    /// 把系统指令的各段写入构建器（内部复用）。
    fn apply_instruction(&mut self, si: SystemInstruction) {
        if let Some(role) = si.role {
            self.default_role = Some(role);
        }
        self.sections = si.sections;
    }

    /// 注入技能清单（`(名称, 一行描述)`）到**上下文段**（user 消息）。
    /// 同名技能按首次出现去重。空清单不产生分段。
    pub fn with_skills<I, S, T>(mut self, skills: I) -> Self
    where
        I: IntoIterator<Item = (S, T)>,
        S: Into<String>,
        T: Into<String>,
    {
        let skills = dedup_pairs(skills.into_iter().map(|(n, d)| (n.into(), d.into())).collect());
        if skills.is_empty() {
            return self;
        }
        let mut lines = vec![
            "当任务命中下列技能的适用场景时，先调用 use_skill(name=技能名) \
             加载完整工作流程，再按流程执行："
                .to_string(),
        ];
        let shown = skills.len().min(crate::skills::MAX_SKILLS_IN_PROMPT);
        for (name, desc) in skills.iter().take(shown) {
            let desc = truncate_chars(desc.trim(), crate::skills::MAX_SKILL_DESC_CHARS);
            if desc.is_empty() {
                lines.push(format!("- {name}"));
            } else {
                lines.push(format!("- {name}: {desc}"));
            }
        }
        if skills.len() > shown {
            lines.push(format!("- （共 {} 个技能，此处仅列前 {shown} 个）", skills.len()));
        }
        self.push_context_section("可用技能", &lines.join("\n"));
        self
    }

    /// 覆盖**身份与目标**段正文：`None` 或纯空白视为无，回退默认身份（XML `<role>`）。
    ///
    /// 外部来源（`.coder/system.md` / `<数据目录>/system.md`）提供身份文本时调用；
    /// 传入文本会**替换**默认身份正文，但分段标题 `## 身份与目标` 与
    /// 其在 system 段中的位置保持不变（顺序不变量不破）。
    ///
    /// **逐字节稳定**：只要传入文本不变，`build_system()` 输出就不变（KV cache 前提）。
    pub fn with_identity(mut self, text: Option<&str>) -> Self {
        if let Some(t) = clean_optional(text) {
            self.external_identity = Some(t);
        }
        self
    }

    /// 设置**紧跟角色之后**的追加段（来自 `.coder/system_append.md`）。
    ///
    /// 该段渲染在「## 身份与目标」**之后**、「## 运行环境」**之前**，标题固定为 `title`
    /// （默认用「自定义指令」）。空正文视为无（不产生该段）。
    ///
    /// 语义：`.coder/system.md` **替换**角色段正文；本追加段则在角色段**之后紧接着**补充内容。
    pub fn with_post_role_append(mut self, title: &str, body: &str) -> Self {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.post_role_append = Some(section);
        }
        self
    }

    /// 追加一个**系统段**自定义分段（对应 pi 的 `appendSystemPrompt`）；空正文自动跳过。
    pub fn with_section(mut self, title: &str, body: &str) -> Self {
        self.push_section(title, body);
        self
    }

    /// 追加一个**系统段**自定义分段（`&mut self` 版本）；空正文自动跳过。
    pub fn push_section(&mut self, title: &str, body: &str) {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.extra_sections.push(section);
        }
    }

    /// 追加一个**上下文段**（user 消息）自定义分段（默认 [`Priority::Normal`]）；空正文自动跳过。
    pub fn with_context_section(mut self, title: &str, body: &str) -> Self {
        self.push_context_section(title, body);
        self
    }

    /// 追加一个**上下文段**并指定优先级（`&mut self` 版本）；空正文自动跳过。
    pub fn push_context_section_priority(&mut self, title: &str, body: &str, priority: Priority) {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.context_sections.push(ContextSection { section, priority });
        }
    }

    /// 追加一个**上下文段**（user 消息）自定义分段（默认 [`Priority::Normal`]）；空正文自动跳过。
    pub fn push_context_section(&mut self, title: &str, body: &str) {
        self.push_context_section_priority(title, body, Priority::Normal);
    }

    /// 构建 **system 段**：身份与目标 → 追加段 → 运行环境 → 行为规范分段 → 追加系统段。
    ///
    /// **逐字节稳定**：只含与请求无关的静态内容（不含工具清单/技能/规则/时间戳），
    /// 保证上游 KV cache 前缀复用。
    pub fn build_system(&self) -> String {
        let mut sections: Vec<String> = Vec::new();

        // 1. 身份与目标（外部身份覆盖 > XML <role> 默认）
        sections.push(self.identity_section());
        // 2. 紧跟角色之后的追加段（.coder/system_append.md）
        if let Some(sec) = &self.post_role_append {
            if !sec.body.is_empty() {
                sections.push(sec.render());
            }
        }
        // 3. 运行环境（cwd / 操作系统，恒定）
        sections.push(self.environment_section());
        // 4. 行为规范分段（XML <section>；顺序由 SECTION_ORDER 决定，与 XML 书写顺序无关）
        for sec in self.ordered_sections() {
            if !sec.items.is_empty() {
                sections.push(Section::new(&sec.title, &bullet_list(&sec.items)).render());
            }
        }
        // 5. 追加系统段
        for section in &self.extra_sections {
            if !section.body.is_empty() {
                sections.push(section.render());
            }
        }

        let prompt = sections.join("\n\n");
        tracing::debug!(
            sections = sections.len(),
            chars = prompt.chars().count(),
            "系统段构建完成"
        );
        prompt
    }

    /// 按 [`SECTION_ORDER`] 排序的行为规范分段（未登记的 id 排在末尾，保持稳定）。
    fn ordered_sections(&self) -> Vec<&crate::system_instruction::Section> {
        let mut out: Vec<&crate::system_instruction::Section> = self.sections.iter().collect();
        out.sort_by_key(|s| {
            SECTION_ORDER
                .iter()
                .position(|(k, _)| *k == s.id)
                .unwrap_or(usize::MAX)
        });
        out
    }

    /// 构建**上下文段**（作为首轮 user 消息注入）：可用技能 / 项目规则 / 子代理协作 等。
    ///
    /// 全部为空时返回空串，调用方应**不发**该 user 消息（保持消息序列稳定）。
    ///
    /// **预算**：`context_budget > 0` 且各段合计超预算时，按 `Low` → `Normal` 顺序
    /// 整段丢弃（`High` 永不丢弃），并在末尾追加一行显式说明被丢弃的段名与原因。
    pub fn build_context(&self) -> String {
        let rendered: Vec<(&str, Priority, String)> = self
            .context_sections
            .iter()
            .filter(|c| !c.section.body.is_empty())
            .map(|c| (c.section.title.as_str(), c.priority, c.section.render()))
            .collect();

        let total: usize = rendered.iter().map(|(_, _, s)| s.chars().count()).sum();
        let (mut parts, dropped) = if self.context_budget > 0 && total > self.context_budget {
            select_within_budget(&rendered, self.context_budget)
        } else {
            (rendered.iter().map(|(_, _, s)| s.clone()).collect(), Vec::new())
        };

        if !dropped.is_empty() {
            parts.push(format!(
                "## 上下文预算提示\n以下分段因超出上下文预算（{CONTEXT_BUDGET_CHARS} 字符）已省略，\
                 需要时请用工具按需读取：{}。",
                dropped.join("、")
            ));
        }
        let body = parts.join("\n\n");
        tracing::debug!(
            sections = parts.len(),
            dropped = dropped.len(),
            chars = body.chars().count(),
            "上下文段构建完成"
        );
        body
    }

    /// 身份与目标段。
    ///
    /// 优先用外部身份文本（`.coder/system.md` / `<数据目录>/system.md`）；否则用内置 XML
    /// 的 `<role>`。标题与分段位置**恒定**，保证 system 段的分段顺序不变量。
    fn identity_section(&self) -> String {
        // 契约保证 XML <role> 存在且非空，故 default_role 恒为 Some（除非调用方传入空指令）
        let body = self
            .external_identity
            .clone()
            .or_else(|| self.default_role.clone())
            .unwrap_or_default();
        Section {
            title: "身份与目标".to_string(),
            body: body.trim_end().to_string(),
        }
        .render()
    }

    /// 运行环境段：工作目录（已归一）、操作系统信息。
    ///
    /// **刻意不含当前时间**：分钟级时间戳会让系统提示词每分钟变化一次，
    /// 实测跨分钟缓存命中率从 98% 掉到 0%。需要时间时由工具返回。
    fn environment_section(&self) -> String {
        let lines = vec![
            format!("- 工作目录：{}", self.cwd),
            format!(
                "- 操作系统：{} ({})",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        ];
        Section {
            title: "运行环境".to_string(),
            body: lines.join("\n"),
        }
        .render()
    }
}

/// 按预算挑选分段：先原样累加 `High`，再按登记顺序尝试 `Normal`、最后 `Low`；
/// 放不下且**非 High** 的段整段丢弃（追加到 dropped 列表）。High 段无条件保留。
fn select_within_budget(
    rendered: &[(&str, Priority, String)],
    budget: usize,
) -> (Vec<String>, Vec<String>) {
    let mut kept: Vec<String> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut used = 0usize;

    for pri in [Priority::High, Priority::Normal, Priority::Low] {
        for (title, p, body) in rendered {
            if *p != pri {
                continue;
            }
            let cost = body.chars().count();
            if pri == Priority::High || used + cost <= budget {
                used += cost;
                kept.push(body.clone());
            } else {
                dropped.push((*title).to_string());
            }
        }
    }
    (kept, dropped)
}

/// 把一组条目渲染为 `- 条目` 列表（逐条 trim，丢弃空项）。
fn bullet_list(items: &[String]) -> String {
    items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| format!("- {s}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 路径展示归一：将 Windows 反斜杠 `\` 替换为 `/`，并去除首尾空白
/// （参考 pi：注入 cwd 时 `path.replace('\\', "/")` 以兼容 Windows）。
fn normalize_path(path: &str) -> String {
    path.trim().replace('\\', "/")
}

/// 清洗可选文本：`None` 或纯空白返回 `None`，否则返回去除首尾空白后的内容。
fn clean_optional(text: Option<&str>) -> Option<String> {
    match text {
        Some(t) => {
            let t = t.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        None => None,
    }
}

/// 按字符数截断（超长补省略号）。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 工具/技能清单按名称去重（保留首次出现的顺序与描述）。
fn dedup_pairs(pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut seen: HashSet<String> = HashSet::new();
    pairs
        .into_iter()
        .filter(|(name, _)| seen.insert(name.trim().to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_instruction::builtin;

    /// 不可判定/空话措辞黑名单（对全部条款机械校验，不是抽样式检查）。
    ///
    /// 收录理由：这些词无法在具体场景判定「做到没有」，模型只能自行解释，
    /// 等价于没有约束。新增措辞必须先在此登记或改写条款。
    pub const CLAUSE_WORD_BLACKLIST: &[&str] = &[
        "尽量", "努力", "重视", "应该考虑", "尽可能", "大概", "可能", "适当", "等等",
        "合理", "高效", "良好", "充分", "简洁", "最小", "贴合", "复杂", "难以", "明确",
        "优秀", "尽快", "差不多",
        "possibly", "try to", "as much as",
    ];

    /// 每条条款必须命中的强制标记（一条一要点 ⇒ 必须有可判定的强制语）。
    const CLAUSE_FORCE_MARKERS: &[&str] =
        &["必须", "一律", "仅限", "只", "先", "直接", "优先", "最多", "不"];

    fn all_clauses() -> Vec<String> {
        let si = builtin();
        let mut out: Vec<String> = si.all_items().map(|s| s.to_string()).collect();
        // role 正文也纳入黑名单/反斜杠/日期校验，但不要求强制标记（它是身份陈述）
        if let Some(role) = si.role {
            out.extend(role.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()));
        }
        out
    }

    /// 去标点与空白后的归一化形态（用于重复检测）。
    fn normalize(s: &str) -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && !"，。、：；,.:;「」（）()/".contains(*c))
            .collect()
    }

    fn sample_skills() -> Vec<(&'static str, &'static str)> {
        vec![("git-commit", "规范化提交代码")]
    }

    #[test]
    fn 系统段顺序稳定且输出确定() {
        let a = SystemPromptBuilder::new("D:\\work\\proj").build_system();
        let b = SystemPromptBuilder::new("D:/work/proj").build_system();
        assert_eq!(a, b);

        // 身份 → 运行环境 → 各行为规范分段（顺序由 SECTION_ORDER 决定）
        let mut order: Vec<String> = vec!["## 身份与目标".into(), "## 运行环境".into()];
        order.extend(SECTION_ORDER.iter().map(|(id, _)| {
            let title = builtin().section(id).map(|s| s.title.clone()).unwrap_or_default();
            format!("## {title}")
        }));
        let mut last = 0;
        for title in &order {
            let pos = a.find(title.as_str()).unwrap_or_else(|| panic!("缺少分段: {title}"));
            assert!(pos >= last, "分段顺序错误: {title}");
            last = pos;
        }
    }

    /// 工具指导关键条款必须在 system 段内。
    #[test]
    fn 工具指导关键条款齐备() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(sys.contains("并行发起互不依赖的工具调用"), "缺并行纪律");
        assert!(sys.contains("如实报告失败原因"), "缺失败报告");
        assert!(sys.contains("必须先取得用户同意"), "缺确认清单");
        assert!(sys.contains("先向用户指出"), "缺注入识别");
    }

    /// 红线清单 #1「可判定」：任何一条都不允许出现不可判定措辞（全量，不抽样）。
    #[test]
    fn 条款无不可判定措辞() {
        for c in all_clauses() {
            for bad in CLAUSE_WORD_BLACKLIST {
                assert!(!c.contains(bad), "条款含不可判定措辞「{bad}」: {c}");
            }
        }
    }

    /// 红线清单 #2「一条一要点」：不得用分号把两个要点塞进一条。
    #[test]
    fn 条款不用分号连接多要点() {
        for c in all_clauses() {
            assert!(!c.contains('；'), "条款用分号塞了多个要点: {c}");
            assert!(!c.contains(";"), "条款用分号塞了多个要点: {c}");
        }
    }

    /// 红线清单 #3：一条一行一句（不得含换行）。
    #[test]
    fn 条款均为单行() {
        let si = builtin();
        for c in si.all_items() {
            assert!(!c.contains('\n'), "条款含换行: {c}");
            assert!(!c.contains('\r'), "条款含回车: {c}");
        }
    }

    /// 红线清单 #4：每条条款必须命中强制标记（可判定）。
    #[test]
    fn 条款均含强制标记() {
        for c in builtin().all_items() {
            assert!(
                CLAUSE_FORCE_MARKERS.iter().any(|m| c.contains(m)),
                "条款缺强制标记（必须/一律/仅限/只/先/直接/优先/最多/不）: {c}"
            );
        }
    }

    /// 红线清单 #5：任意两条去标点归一化后不得重复。
    #[test]
    fn 条款无重复() {
        let clauses: Vec<String> = builtin().all_items().map(|s| s.to_string()).collect();
        for i in 0..clauses.len() {
            for j in (i + 1)..clauses.len() {
                assert_ne!(
                    normalize(&clauses[i]),
                    normalize(&clauses[j]),
                    "条款重复: {} / {}",
                    clauses[i],
                    clauses[j]
                );
            }
        }
    }

    /// 红线清单 #6：全文不得出现反斜杠、日期与时间词。
    #[test]
    fn 系统指令无反斜杠无时间戳() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        // 运行环境段的 cwd 已归一回正斜杠，故 system 段整体不应有反斜杠
        assert!(!sys.contains('\\'), "系统段不应残留反斜杠");
        let si_text = {
            let si = builtin();
            let mut s = si.role.clone().unwrap_or_default();
            for it in si.all_items() {
                s.push('\n');
                s.push_str(it);
            }
            s
        };
        for bad in ["当前时间", "今天", "2025-", "2026-", "\\"] {
            assert!(!si_text.contains(bad), "系统指令含禁止内容: {bad}");
        }
    }

    /// 红线清单 #7：条款数量与长度受常量约束（与解析器常量单一事实源）。
    #[test]
    fn 条款数量与长度在上限内() {
        use crate::system_instruction::{MAX_ITEM_CHARS, MAX_ITEMS_PER_SECTION, MAX_SECTION_COUNT};
        let si = builtin();
        assert!(si.sections.len() <= MAX_SECTION_COUNT);
        let mut total = 0;
        for sec in &si.sections {
            assert!(sec.items.len() <= MAX_ITEMS_PER_SECTION, "分段 {} 条款过多", sec.id);
            for it in &sec.items {
                assert!(it.chars().count() <= MAX_ITEM_CHARS, "条款过长: {it}");
                total += it.chars().count();
            }
        }
        assert!(total <= crate::system_instruction::MAX_TOTAL_ITEM_CHARS);
    }

    /// 每个 SECTION_ORDER 中的 id 都必须在内置 XML 里真实出现（防止登记了空段）。
    #[test]
    fn 每个登记分段都有正文() {
        let si = builtin();
        for (id, _) in SECTION_ORDER {
            let sec = si.section(id).unwrap_or_else(|| panic!("SECTION_ORDER 登记了 {id} 但 XML 缺该段"));
            assert!(!sec.items.is_empty(), "分段 {id} 条款为空");
        }
    }

    /// 关键不变量：system 段绝不含工具清单、技能、项目规则（这些属上下文段）。
    #[test]
    fn 系统段不含工具清单与技能与规则() {
        let sys = SystemPromptBuilder::new("D:\\work\\proj")
            .with_skills(sample_skills())
            .build_system();
        assert!(!sys.contains("## 可用工具"), "system 不应含工具清单段");
        assert!(!sys.contains("## 可用技能"), "system 不应含技能段");
        assert!(!sys.contains("use_skill"), "system 不应含技能提示");
        // 行为规范分段必须恒定存在
        assert!(sys.contains("## 执行纪律"), "执行纪律段必须恒定存在");
    }

    #[test]
    fn 技能进上下文段且系统段不受影响() {
        let b = SystemPromptBuilder::new("D:\\work\\proj").with_skills(sample_skills());
        let sys = b.build_system();
        let ctx = b.build_context();
        assert!(ctx.contains("## 可用技能"));
        assert!(ctx.contains("- git-commit: 规范化提交代码"));
        assert!(!sys.contains("## 可用技能"));

        let empty = SystemPromptBuilder::new("D:\\work\\proj").build_context();
        assert_eq!(empty, "");
    }

    #[test]
    fn 上下文段可追加且空正文跳过() {
        let b = SystemPromptBuilder::new("D:\\work")
            .with_context_section("项目规则", "总是用中文注释。")
            .with_context_section("空段", "   ");
        let ctx = b.build_context();
        assert!(ctx.contains("## 项目规则"));
        assert!(ctx.contains("总是用中文注释。"));
        assert!(!ctx.contains("## 空段"));
    }

    /// 超预算时按 Low → Normal 丢弃，High 永不丢弃，且显式声明被丢弃的段。
    #[test]
    fn 上下文预算_按优先级整段丢弃并声明() {
        let big = "x".repeat(500);
        let mut b = SystemPromptBuilder::new("D:\\work");
        b.context_budget = 600;
        b.push_context_section_priority("核心", &big, Priority::High);
        b.push_context_section_priority("常规", &big, Priority::Normal);
        b.push_context_section_priority("可丢", &big, Priority::Low);
        let ctx = b.build_context();
        assert!(ctx.contains("## 核心"), "High 段必须保留");
        assert!(ctx.contains("## 上下文预算提示"), "必须显式声明省略");
        assert!(ctx.contains("常规"), "声明里应列出被丢弃的段名");
        assert!(ctx.contains("可丢"));
        assert!(!ctx.contains("## 常规\n"), "Normal 段应被整段丢弃");
    }

    /// 未超预算时不出现预算提示。
    #[test]
    fn 上下文预算_未超时不提示() {
        let mut b = SystemPromptBuilder::new("D:\\work");
        b.context_budget = 100_000;
        b.push_context_section("小段", "内容");
        let ctx = b.build_context();
        assert!(ctx.contains("## 小段"));
        assert!(!ctx.contains("上下文预算提示"));
    }

    #[test]
    fn 工作目录反斜杠归一展示() {
        let prompt = SystemPromptBuilder::new("D:\\MyFiles\\my proj\\sub dir").build_system();
        assert!(prompt.contains("- 工作目录：D:/MyFiles/my proj/sub dir"));
        assert!(!prompt.contains('\\'), "提示词中不应残留反斜杠路径");
    }

    #[test]
    fn 系统段自定义分段追加且空正文跳过() {
        let prompt = SystemPromptBuilder::new("D:\\work")
            .with_section("项目背景", "这是一个 Rust workspace 项目。")
            .with_section("空段", "   ")
            .build_system();
        assert!(prompt.contains("## 项目背景"));
        assert!(prompt.contains("这是一个 Rust workspace 项目。"));
        assert!(!prompt.contains("## 空段"));
        assert!(prompt.find("## 项目背景").unwrap() > prompt.find("## 身份与目标").unwrap());
    }

    #[test]
    fn 技能按名称去重() {
        let b = SystemPromptBuilder::new("D:\\work")
            .with_skills(vec![("dup", "第一次"), ("dup", "第二次")]);
        let ctx = b.build_context();
        assert_eq!(ctx.matches("- dup: ").count(), 1);
        assert!(ctx.contains("- dup: 第一次"));
    }

    #[test]
    fn 环境注入_不含时间戳() {
        let prompt = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(prompt.contains(format!("- 操作系统：{}", std::env::consts::OS).as_str()));
        assert!(!prompt.contains("当前时间"), "系统提示词不得包含时间戳");
        assert!(!prompt.contains("2025-"), "系统提示词不得包含日期");
    }

    /// 同一输入必须逐字节稳定（KV cache 前缀复用的前提）。
    #[test]
    fn 同一输入产出逐字节相同的系统段() {
        let build = || SystemPromptBuilder::new("D:\\work").build_system();
        assert_eq!(build(), build(), "系统段在同一输入下必须完全一致");
    }

    /// 默认身份来自 XML `<role>`。
    #[test]
    fn 身份段默认来自xml的role() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(sys.contains("## 身份与目标"));
        assert!(sys.contains("你是 Coder，一个运行在 Windows 上的 AI 编程助手。"));
    }

    /// 提供 override 时身份段被替换，但标题与位置不变。
    #[test]
    fn 身份段可被外部覆盖且顺序不变() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("自定义身份：你是某个产品的内嵌助手。"))
            .build_system();
        assert!(sys.contains("## 身份与目标"));
        assert!(sys.contains("自定义身份：你是某个产品的内嵌助手。"));
        assert!(
            !sys.contains("你是 Coder，一个运行在 Windows 上的 AI 编程助手。"),
            "override 应替换默认身份正文"
        );
        let id_pos = sys.find("## 身份与目标").unwrap();
        let env_pos = sys.find("## 运行环境").unwrap();
        assert!(id_pos < env_pos, "身份段必须仍位于运行环境段之前");
    }

    /// 「身份」与「指令」互不覆盖：调用顺序不影响结果（回归护栏）。
    #[test]
    fn 身份与指令调用顺序无关() {
        let identity = Some("外部身份文本。");
        let si = builtin();

        let a = SystemPromptBuilder::new("D:\\work")
            .with_identity(identity)
            .with_instruction(si.clone())
            .build_system();
        let b = SystemPromptBuilder::new("D:\\work")
            .with_instruction(si)
            .with_identity(identity)
            .build_system();
        assert_eq!(a, b, "with_identity 与 with_instruction 的调用顺序不应影响输出");
        assert!(a.contains("外部身份文本。"), "外部身份必须保留");
        // 行为规范分段仍来自 XML 指令
        assert!(a.contains("## 执行纪律"));
    }

    /// 空白 identity override 视为无，回退默认身份。
    #[test]
    fn 空白身份override回退默认role() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("   \n\t "))
            .build_system();
        assert!(sys.contains("你是 Coder，一个运行在 Windows 上的 AI 编程助手。"));
    }

    /// 传入空指令（无 section）时行为规范分段整体省略，身份与运行环境仍在。
    #[test]
    fn 空指令则省略行为规范分段() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_instruction(SystemInstruction::default())
            .build_system();
        assert!(sys.contains("## 身份与目标"));
        assert!(sys.contains("## 运行环境"));
        for (id, _) in SECTION_ORDER {
            let title = builtin().section(id).map(|s| s.title.clone()).unwrap_or_default();
            assert!(!sys.contains(&format!("## {title}")), "空指令不应含 {id} 段");
        }
    }

    /// `.coder/system_append.md` 追加段紧跟「身份与目标」之后、在「运行环境」之前。
    #[test]
    fn 追加段紧跟角色之后() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_post_role_append("自定义指令", "本项目一律使用 pnpm。")
            .build_system();
        let id_pos = sys.find("## 身份与目标").unwrap();
        let app_pos = sys.find("## 自定义指令").unwrap();
        let env_pos = sys.find("## 运行环境").unwrap();
        let disc_pos = sys.find("## 执行纪律").unwrap();
        assert!(id_pos < app_pos, "追加段应在角色段之后");
        assert!(app_pos < env_pos, "追加段应在运行环境之前");
        assert!(env_pos < disc_pos, "运行环境应在行为规范分段之前");

        let empty = SystemPromptBuilder::new("D:\\work")
            .with_post_role_append("自定义指令", "   ")
            .build_system();
        assert!(!empty.contains("## 自定义指令"));
    }
}
