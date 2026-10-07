//! 系统提示词构建器（System Prompt Builder）。
//!
//! 设计参考 pi（earendil-works/pi）`packages/coding-agent/src/core/system-prompt.ts`
//! 的分段组装思想，核心要点：
//!
//! - **两层构建**：
//!   - [`SystemPromptBuilder::build_system`]：**system 段**——身份与目标、核心指令、
//!     工具指令规则、运行环境、工程事实，逐字节稳定。
//!   - [`SystemPromptBuilder::build_context`]：**上下文段**——可用技能、项目规则、
//!     子代理协作等随工作区变化的内容，作为**首轮 user 消息**注入。空则返回空串。
//! - 内置文案来自两份 markdown（`resources/system-instruction.md` 与 `tool-instructions.md`），
//!   经 `include_str!` 编译期内嵌：`# 身份与目标`（可被外部文件整段替换的软内容）+
//!   `# 核心指令` / `# 工程事实` / `# 工具指令规则`（不可被外部覆盖）。渲染输出用的 [`Section`]
//!   （`with_section` / `push_section`）是另一件事，仍然保留。
//! - **工具不进 system 文字**：模型通过请求的 `tools` 字段（function call schema）
//!   原生获知工具名称/参数/描述，system 内不重复罗列（工具**专属规则**同样随 `description` 下发）。
//! - **空段自动跳过**：某能力不存在（如技能清单为空）时对应分段整体省略。
//! - **动态上下文**：工作目录（反斜杠归一为 `/`）、操作系统/架构
//!   （**不注入时间**：随请求变化的内容会击穿 KV cache 前缀复用）。
//! - **上下文预算**：`CONTEXT_BUDGET_CHARS = 0`（默认不限）时不裁剪；设为正值后
//!   `build_context` 按 `Priority` 丢弃（Low → Normal，High 永保），并在末尾追加
//!   「N 个较小的段已被省略」提示。段间顺序恒为登记顺序，优先级只管丢弃。
//! - **可扩展**：`with_section`/`push_section`（系统段）与
//!   `with_context_section`/`push_context_section`/`push_context_section_priority`（上下文段）。
//!
//! system 段顺序（固定，空段跳过）：身份与目标 → 核心指令 → 工具指令规则 → 追加段（自定义指令）
//! → 运行环境 → 工程事实 → 追加系统段。段序有测试守着，调整即破坏 KV cache 前缀复用。

use crate::text::truncate_chars;
use std::collections::HashSet;

use crate::system_instruction::SystemInstruction;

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

    /// 渲染后的字符数（预算估算用，不分配字符串）。
    /// 与 [`Section::render`] 保持一致：`"## " + title + "\n" + body`。
    fn rendered_chars(&self) -> usize {
        3 + self.title.chars().count() + 1 + self.body.chars().count()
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
    /// 超预算时的丢弃顺序依据（见 [`Priority`]）。
    priority: Priority,
}

/// 首轮动态上下文预算（0 表示不限）。
pub const CONTEXT_BUDGET_CHARS: usize = 0;

/// 上下文段之间的分隔符（渲染与预算计算必须一致）。
const CONTEXT_SECTION_SEPARATOR: &str = "\n\n";

/// 单个段与其后分隔符的字符开销。
const CONTEXT_SECTION_SEPARATOR_CHARS: usize = 2;

/// 系统提示词构建器。
///
/// 分两层：
/// - [`build_system`]：**system 段**——身份与目标、核心指令、工具指令规则、运行环境、工程事实，
///   逐字节稳定（KV cache 前缀）。不含工具清单、技能、项目规则等动态内容。
///   其中「核心指令」「工具指令规则」与「工程事实」来自内置 markdown 的对应小节
///   （`core_directives` / `tool_instructions` / `hard_facts`），不依赖身份段：
///   身份被外部文件整段替换后三者仍在。
/// - [`build_context`]：**上下文段**（作为**首轮 user 消息**注入）——可用技能、项目规则、
///   子代理协作等随工作区变化的内容。空段自动跳过；全部为空时返回空串（调用方不发该消息）。
///
/// **身份唯一来源**：内置 `system-instruction.md` 的 `# 身份与目标` 是默认身份；
/// 外部身份文件（`.coder/system.md` / `.pi/system.md` / `<数据目录>/system.md`）经 [`with_identity`] 提供时
/// **整体替换**默认身份。两者分字段存放，`with_instruction` 与 `with_identity`
/// **调用顺序不影响结果**。
///
/// 同一输入多次 `build_*` 输出确定（不注入时间戳）。
#[derive(Debug, Clone)]
pub struct SystemPromptBuilder {
    /// 当前工作目录（存储时已做反斜杠归一）。
    cwd: String,
    /// **默认身份**（来自内置 md 的 `# 身份与目标`；契约保证非空）。
    default_role: Option<String>,
    /// **外部身份覆盖**（来自 `.coder/system.md` / `.pi/system.md` / `<数据目录>/system.md`）：优先于默认身份。
    external_identity: Option<String>,
    /// **紧跟角色之后的追加段**（来自 `.coder/system_append.md` / `.pi/system_append.md`）：渲染在「## 身份与目标」之后、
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
    /// 固定文案初值来自**内置 `system-instruction.md`**（唯一来源）。
    pub fn new(cwd: &str) -> Self {
        let mut b = Self {
            cwd: normalize_path(cwd),
            default_role: None,
            external_identity: None,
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
    /// 覆盖默认身份，不改分段顺序与「逐字节稳定」不变量。
    /// **不影响**已设置的外部身份（见 [`with_identity`]）：两者独立存储。
    #[allow(dead_code)] // 文档化的扩展点：当前唯一调用方是测试，保留给自定义指令来源
    pub fn with_instruction(mut self, si: SystemInstruction) -> Self {
        self.apply_instruction(si);
        self
    }

    /// 把系统指令的各段写入构建器（内部复用）。
    fn apply_instruction(&mut self, si: SystemInstruction) {
        if let Some(role) = si.role {
            self.default_role = Some(role);
        }
    }

    /// 注入技能清单（`(名称, 一行描述)`）到**上下文段**（user 消息）。
    /// 同名技能按首次出现去重。空清单不产生分段。
    pub fn with_skills<I, S, T>(mut self, skills: I) -> Self
    where
        I: IntoIterator<Item = (S, T)>,
        S: Into<String>,
        T: Into<String>,
    {
        let skills = dedup_pairs(
            skills
                .into_iter()
                .map(|(n, d)| (n.into(), d.into()))
                .collect(),
        );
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
            lines.push(format!(
                "- （共 {} 个技能，此处仅列前 {shown} 个）",
                skills.len()
            ));
        }
        self.push_context_section("可用技能", &lines.join("\n"));
        self
    }

    /// 覆盖**身份与目标**段正文：`None` 或纯空白视为无，回退默认身份（内置 md 的身份段）。
    ///
    /// 外部来源（`.coder/system.md` / `.pi/system.md` / `<数据目录>/system.md`）提供身份文本时调用；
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

    /// 设置**紧跟角色之后**的追加段（来自 `.coder/system_append.md` / `.pi/system_append.md`）。
    ///
    /// 该段渲染在「## 身份与目标」**之后**、「## 运行环境」**之前**，标题固定为 `title`
    /// （默认用「自定义指令」）。空正文视为无（不产生该段）。
    ///
    /// 语义：`.coder/system.md` / `.pi/system.md` **替换**角色段正文；本追加段则在角色段**之后紧接着**补充内容。
    pub fn with_post_role_append(mut self, title: &str, body: &str) -> Self {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.post_role_append = Some(section);
        }
        self
    }

    /// 追加一个**系统段**自定义分段（对应 pi 的 `appendSystemPrompt`）；空正文自动跳过。
    #[allow(dead_code)] // 文档化的扩展点：当前唯一调用方是测试
    pub fn with_section(mut self, title: &str, body: &str) -> Self {
        self.push_section(title, body);
        self
    }

    /// 追加一个**系统段**自定义分段（`&mut self` 版本）；空正文自动跳过。
    #[allow(dead_code)] // 见 with_section：系统段的底层追加口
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
    ///
    /// `priority` 记录该段的丢弃顺序（[`Priority`]）：仅在 `context_budget > 0`
    /// 且总正文超出预算时生效，见 [`build_context`]。
    pub fn push_context_section_priority(&mut self, title: &str, body: &str, priority: Priority) {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.context_sections
                .push(ContextSection { section, priority });
        }
    }

    /// 追加一个**上下文段**（user 消息）自定义分段（默认 [`Priority::Normal`]）；空正文自动跳过。
    pub fn push_context_section(&mut self, title: &str, body: &str) {
        self.push_context_section_priority(title, body, Priority::Normal);
    }

    /// 构建 **system 段**：身份与目标 → 核心指令 → 工具指令规则 → 追加段 → 运行环境 → 工程事实 → 追加系统段。
    ///
    /// **逐字节稳定**：只含与请求无关的静态内容（不含工具清单/技能/规则/时间戳），
    /// 保证上游 KV cache 前缀复用。
    ///
    /// 「核心指令」来自 [`crate::core_directives`]、「工具指令规则」来自 [`crate::tool_instructions`]、
    /// 「工程事实」来自 [`crate::hard_facts`]，均为内置 markdown 的切片，**与身份段完全解耦**：
    /// 身份段是可被外部文件（`.coder/system.md`）整段覆盖的软内容，而这些必须任何情况下都送达。
    pub fn build_system(&self) -> String {
        let mut sections: Vec<String> = Vec::new();

        // 1. 身份与目标（外部身份覆盖 > 内置 md 身份段默认）
        sections.push(self.identity_section());
        // 2. 核心指令（内置 md 的行为内核，不依赖身份段）
        sections.push(self.core_directives_section());
        // 3. 工具指令规则（内置 md 的跨工具通用纪律，不依赖身份段）
        sections.push(self.tool_instructions_section());
        // 4. 紧跟身份段之后的追加段（.coder/system_append.md）
        if let Some(sec) = &self.post_role_append {
            if !sec.body.is_empty() {
                sections.push(sec.render());
            }
        }
        // 5. 运行环境（cwd / 操作系统，恒定）
        sections.push(self.environment_section());
        // 6. 工程事实（内置 md 的硬事实，不受身份段影响）
        sections.push(self.hard_facts_section());
        // 7. 追加系统段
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

    /// 构建**上下文段**（作为首轮 user 消息注入）：可用技能 / 项目规则 / 子代理协作 等。
    ///
    /// 全部为空时返回空串，调用方应**不发**该 user 消息（保持消息序列稳定）。
    ///
    /// 动态上下文默认保留所有非空段（`CONTEXT_BUDGET_CHARS == 0` 表示不限）。
    /// 设了预算且总正文超出时，按 [`Priority`] 从低到高**整段**丢弃
    /// （`Low` → `Normal`；`High` 永不丢弃），并在末尾追加一行提示，
    /// 使模型知道有内容因预算被省略。
    pub fn build_context(&self) -> String {
        let all: Vec<&ContextSection> = self
            .context_sections
            .iter()
            .filter(|c| !c.section.body.is_empty())
            .collect();
        // 渲染正文与字符数（按登记顺序；预算按字符计，与配置口径一致）
        let rendered: Vec<(usize, &ContextSection, String)> = all
            .iter()
            .enumerate()
            .map(|(i, c)| (i, *c, c.section.render()))
            .collect();
        let mut total: usize = all
            .iter()
            .map(|c| c.section.rendered_chars() + CONTEXT_SECTION_SEPARATOR_CHARS)
            .sum();

        // 超预算：按 (优先级, 登记顺序倒序) 依次整段丢弃，直到回到预算内。
        let mut dropped: Vec<usize> = Vec::new();
        if self.context_budget > 0 && total > self.context_budget {
            let mut order: Vec<usize> = (0..all.len()).collect();
            order.sort_by_key(|&i| (all[i].priority, std::cmp::Reverse(i)));
            for i in order {
                if total <= self.context_budget {
                    break;
                }
                if all[i].priority == Priority::High {
                    continue; // 核心段永不因预算丢弃
                }
                total = total.saturating_sub(
                    all[i].section.rendered_chars() + CONTEXT_SECTION_SEPARATOR_CHARS,
                );
                dropped.push(i);
            }
        }
        dropped.sort_unstable();

        let mut parts: Vec<&str> = Vec::with_capacity(rendered.len());
        for (i, _, text) in &rendered {
            if !dropped.contains(i) {
                parts.push(text.as_str());
            }
        }
        let mut body = parts.join(CONTEXT_SECTION_SEPARATOR);
        if !dropped.is_empty() {
            body.push_str(&format!(
                "{CONTEXT_SECTION_SEPARATOR}（因上下文预算，{} 个较小的段已被省略）",
                dropped.len()
            ));
        }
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
    /// 优先用外部身份文本（`.coder/system.md` / `<数据目录>/system.md`）；否则用内置 md
    /// 的身份段（`# 身份与目标`）。标题与分段位置**恒定**，保证 system 段的分段顺序不变量。
    fn identity_section(&self) -> String {
        // 契约保证身份段存在且非空，故 default_role 恒为 Some（除非调用方传入空指令）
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
        let lines = [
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

    /// 核心指令段：**内置 md** 的行为内核（维护规则/记忆、时效性、交付纪律、反拒绝与完成态）。
    ///
    /// 与身份段的本质区别：身份来自内置 md 的 `# 身份与目标`（可被外部文件整段替换的软内容），
    /// 而本段来自 [`crate::core_directives`]（读内置 md 的 `# 核心指令`），**不读任何外部文件**，
    /// 因此不受身份覆盖或缺失影响。详见 `core_directives` 模块文档。
    fn core_directives_section(&self) -> String {
        Section {
            title: crate::core_directives::TITLE.to_string(),
            body: crate::core_directives::body().to_string(),
        }
        .render()
    }

    /// 工具指令规则段：**内置 md** 的跨工具通用调用纪律（同轮批量、按序执行、真依赖分轮、参数完整）。
    ///
    /// 工具**专属**规则已下沉到各工具的 `description`（随请求 `tools` 字段下发），本段只留跨工具纪律。
    /// 与身份段解耦：来自 [`crate::tool_instructions`]（读内置 md 的 `# 工具指令规则`），不受身份覆盖影响。
    fn tool_instructions_section(&self) -> String {
        Section {
            title: crate::tool_instructions::TITLE.to_string(),
            body: crate::tool_instructions::body().to_string(),
        }
        .render()
    }

    /// 工程事实段：**内置 md** 的不可丢失事实（各级配置路径、生效方式、上限、排查要点）。
    ///
    /// 与 [`SystemPromptBuilder::identity_section`] 的本质区别：身份来自内置 md 的 `# 身份与目标`
    /// （可被外部文件整段覆盖的软内容），而本段来自 [`crate::hard_facts`]（读内置 md 的 `# 工程事实`），
    /// **不读任何外部文件**，因此不受身份覆盖或缺失影响。详见 `hard_facts` 模块文档。
    fn hard_facts_section(&self) -> String {
        Section {
            title: crate::hard_facts::TITLE.to_string(),
            body: crate::hard_facts::body().to_string(),
        }
        .render()
    }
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

    fn sample_skills() -> Vec<(&'static str, &'static str)> {
        vec![("git-commit", "规范化提交代码")]
    }

    #[test]
    fn 系统段顺序稳定且输出确定() {
        let a = SystemPromptBuilder::new("D:\\work\\proj").build_system();
        let b = SystemPromptBuilder::new("D:/work/proj").build_system();
        assert_eq!(a, b);

        let id_pos = a.find("## 身份与目标").unwrap();
        let env_pos = a.find("## 运行环境").unwrap();
        assert!(id_pos < env_pos);
    }

    /// 核心指令段必须在 system 段里，且**不依赖身份段**：
    /// 身份被外部文件整段替换后，行为内核（维护规则/记忆、时效性、交付纪律、反拒绝护栏）仍必须送达。
    #[test]
    fn 核心指令不依赖role() {
        let with_role = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(
            with_role.contains("## 核心指令"),
            "system 段必须含核心指令段"
        );

        let overridden = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("一个完全不同的身份，与工作方式无关。"))
            .build_system();
        assert!(
            overridden.contains("## 核心指令"),
            "身份被覆盖后核心指令不得丢失"
        );
        for needle in [
            "主动维护规则与记忆",
            "以代码与实测为准",
            "交付纪律",
            // 反拒绝护栏：搬家的目的就是「身份被替换后仍在」，必须在本场景下断言
            "反拒绝与工作范围",
            "IMPORTANT: Default to helping",
            "who owns the target",
        ] {
            assert!(
                overridden.contains(needle),
                "身份被覆盖后核心指令缺少: {needle}"
            );
        }
    }

    /// 工具指令规则段必须在 system 段里，且**不依赖身份段**：
    /// 它承载跨工具通用纪律（写脚本/跑脚本同轮、真依赖分轮等成立的前提）。
    #[test]
    fn 工具指令规则不依赖role() {
        let with_role = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(
            with_role.contains("## 工具指令规则"),
            "system 段必须含工具指令规则段"
        );

        let overridden = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("一个完全不同的身份，与工具使用无关。"))
            .build_system();
        assert!(
            overridden.contains("## 工具指令规则"),
            "身份被覆盖后工具指令规则不得丢失"
        );
        for needle in ["按你给出的顺序依次执行", "一次性发出", "真依赖"] {
            assert!(
                overridden.contains(needle),
                "身份被覆盖后工具指令规则缺少: {needle}"
            );
        }
    }

    /// 段序：身份 → 核心指令 → 工具指令规则 → 运行环境。
    #[test]
    fn 核心指令段位置() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        let id_pos = sys.find("## 身份与目标").unwrap();
        let core_pos = sys.find("## 核心指令").unwrap();
        let tool_pos = sys.find("## 工具指令规则").unwrap();
        let env_pos = sys.find("## 运行环境").unwrap();
        assert!(id_pos < core_pos, "核心指令应在身份段之后");
        assert!(core_pos < tool_pos, "工具指令规则应在核心指令之后");
        assert!(tool_pos < env_pos, "工具指令规则应在运行环境之前");
    }

    /// 硬事实段必须出现在 system 段里，且**不依赖身份段**：
    /// 即便身份被外部文件整段替换，工程事实仍在。
    #[test]
    fn 工程事实不依赖role() {
        let with_role = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(
            with_role.contains("## 工程事实"),
            "system 段必须含工程事实段"
        );

        // 外部身份整段替换后，硬事实依然在（这是本设计的核心目的）
        let overridden = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("一个完全不同的身份，与工程无关。"))
            .build_system();
        assert!(
            overridden.contains("## 工程事实"),
            "身份被覆盖后工程事实不得丢失"
        );
        assert!(overridden.contains(".coder/mcp.json"), "硬事实正文必须仍在");

        // 硬事实的关键条目逐一点检（缺任一条都算「关键信息丢失」）
        for needle in [
            "CODER_PROJECT_DIR",
            "CODER_DATA_DIR",
            ".coder/rules/",
            ".coder/memory/",
            "plugins.json",
            "mcp__服务名__工具名",
        ] {
            assert!(with_role.contains(needle), "system 段缺少硬事实: {needle}");
        }
    }

    /// 工程事实段的位置：在「运行环境」之后（顺序稳定，KV cache 前提）。
    #[test]
    fn 工程事实段位于运行环境之后() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        let env_pos = sys.find("## 运行环境").unwrap();
        let facts_pos = sys.find("## 工程事实").unwrap();
        assert!(env_pos < facts_pos, "工程事实段应在运行环境之后");
    }

    /// system 段不得残留反斜杠（运行环境段的 cwd 已归一回正斜杠），也不得含时间戳。
    #[test]
    fn 系统指令无反斜杠无时间戳() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(!sys.contains('\\'), "系统段不应残留反斜杠");
        for bad in ["当前时间", "今天", "2025-", "2026-"] {
            assert!(!sys.contains(bad), "系统段不得含时间词: {bad}");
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
        // 技能**清单**（名称+描述）不得进 system：清单是上下文档。
        // 但 system 可以**点名** use_skill——那是行为约定（「先拉取再执行」），不是清单本身。
        for (name, desc) in sample_skills() {
            assert!(!sys.contains(name), "system 不应含技能名 {name}");
            assert!(!sys.contains(desc), "system 不应含技能描述 {desc}");
        }
        assert!(sys.contains("## 身份与目标"));
        assert!(sys.contains("## 运行环境"));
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

    /// 超预算时按优先级丢弃：Low 先走、Normal 次之、High 永不丢弃。
    #[test]
    fn 上下文预算_超限按优先级整段丢弃() {
        let mut b = SystemPromptBuilder::new("D:\\work");
        b.push_context_section_priority("核心", "核心内容", Priority::High);
        b.push_context_section_priority("默认", "默认内容", Priority::Normal);
        b.push_context_section_priority("次要", "次要内容", Priority::Low);
        // 三段各 12 字符（含分隔符）共 36：预算 30 只够留下两段
        b.context_budget = 30;

        let ctx = b.build_context();
        assert!(ctx.contains("## 核心"), "High 段不得因预算丢弃");
        assert!(!ctx.contains("## 次要"), "Low 段应先被丢弃");
        assert!(ctx.contains("因上下文预算"), "丢弃后应有可读提示");
    }

    /// 预算充足（含 0 = 不限）时不得丢弃任何段。
    #[test]
    fn 上下文预算_充足时全段保留() {
        let build = |budget: usize| {
            let mut b = SystemPromptBuilder::new("D:\\work");
            b.context_budget = budget;
            b.push_context_section_priority("次要", "次要内容", Priority::Low);
            b.push_context_section_priority("核心", "核心内容", Priority::High);
            b.build_context()
        };
        for budget in [0usize, 100_000] {
            let ctx = build(budget);
            assert!(ctx.contains("## 次要"), "budget={budget} 时不丢弃");
            assert!(ctx.contains("## 核心"));
            assert!(!ctx.contains("因上下文预算"));
        }
    }

    /// 段顺序恒为登记顺序：优先级只决定丢弃，不决定排列。
    #[test]
    fn 上下文段顺序恒为登记顺序() {
        let mut b = SystemPromptBuilder::new("D:\\work");
        b.push_context_section_priority("先登记的低优先", "甲", Priority::Low);
        b.push_context_section_priority("后登记的高优先", "乙", Priority::High);
        let ctx = b.build_context();
        assert!(
            ctx.find("## 先登记的低优先").unwrap() < ctx.find("## 后登记的高优先").unwrap(),
            "优先级不得改变段间顺序"
        );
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

    /// 默认身份来自内置 md 的身份段（只校验结构，不校验正文内容）。
    #[test]
    fn 身份段默认来自内置md() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(sys.contains("## 身份与目标"));
        assert!(builtin().role.is_some(), "默认身份应来自内置 md 的身份段");
    }

    /// 提供 override 时身份段被替换，但标题与位置不变。
    #[test]
    fn 身份段可被外部覆盖且顺序不变() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("自定义身份：你是某个产品的内嵌助手。"))
            .build_system();
        assert!(sys.contains("## 身份与目标"));
        assert!(sys.contains("自定义身份：你是某个产品的内嵌助手。"));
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
        assert_eq!(
            a, b,
            "with_identity 与 with_instruction 的调用顺序不应影响输出"
        );
        assert!(a.contains("外部身份文本。"), "外部身份必须保留");
        assert!(a.contains("## 身份与目标"));
    }

    /// 空白 identity override 视为无，回退默认身份（只校验结构，不校验正文内容）。
    #[test]
    fn 空白身份override回退默认role() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("   \n\t "))
            .build_system();
        assert!(sys.contains("## 身份与目标"));
        assert!(builtin().role.is_some(), "空白 override 应回退默认身份");
    }

    /// 空指令仍保留基础 system 结构，外部身份覆盖能力不受影响。
    #[test]
    fn 空指令保留基础系统结构() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_instruction(SystemInstruction::default())
            .build_system();
        assert!(sys.contains("## 身份与目标"));
        assert!(sys.contains("## 运行环境"));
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
        assert!(id_pos < app_pos, "追加段应在角色段之后");
        assert!(app_pos < env_pos, "追加段应在运行环境之前");

        let empty = SystemPromptBuilder::new("D:\\work")
            .with_post_role_append("自定义指令", "   ")
            .build_system();
        assert!(!empty.contains("## 自定义指令"));
    }
}
