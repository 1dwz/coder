//! 系统提示词构建器（System Prompt Builder）。
//!
//! 设计参考 pi（earendil-works/pi）`packages/coding-agent/src/core/system-prompt.ts`
//! 的分段组装思想，核心要点：
//!
//! - **两层构建**：
//!   - [`SystemPromptBuilder::build_system`]：**system 段**——角色、运行环境、工具使用，
//!     **逐字节稳定**（KV cache 前缀最前端，任何字节变化即整段失效）。
//!   - [`SystemPromptBuilder::build_context`]：**上下文段**——可用技能、项目规则、
//!     子代理协作等随工作区变化的内容，作为**首轮 user 消息**注入（首轮之后进入历史、
//!     不再重复注入）。空则返回空串，调用方不发该消息。
//! - **固定文案外置于 XML**：系统指令只含两块内容——`<role>`（角色）与 `<tools>`（内置工具指导），
//!   统一来自 [`SystemInstruction`]（内置 `resources/system-instruction.xml`，见 `system_instruction` 模块）。
//!   本模块只负责**渲染**：把角色、运行环境、工具指导按固定顺序拼成 system 段。
//! - **工具不进 system 文字**：模型通过请求的 `tools` 字段（function call schema）
//!   原生获知工具名称/参数/描述，system 内不重复罗列；`<tools>` 只承载跨工具的**行为引导**。
//! - **空段自动跳过**：某能力不存在（如技能清单为空）时对应分段整体省略。
//! - **动态上下文**：工作目录（反斜杠归一为 `/`）、操作系统/架构
//!   （**不注入时间**：随请求变化的内容会击穿 KV cache 前缀复用）。
//! - **可扩展**：`with_section`/`push_section`（系统段）与
//!   `with_context_section`/`push_context_section`（上下文段）。
//!
//! system 段顺序（固定，空段跳过）：
//! `## 身份与目标` → `## 运行环境` → `## 工具使用` → 追加系统段。

use std::collections::HashSet;

use crate::system_instruction::SystemInstruction;

/// 单个提示词分段：稳定标题 + 正文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// 分段标题（不含 `##` 前缀），如 `"可用工具"`。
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

/// 系统提示词构建器。
///
/// 分两层：
/// - [`build_system`]：**system 段**——角色、运行环境、工具使用，逐字节稳定（KV cache 前缀）。
///   不含工具清单、技能、项目规则等动态内容。
/// - [`build_context`]：**上下文段**（作为**首轮 user 消息**注入）——可用技能、项目规则、
///   子代理协作等随工作区变化的内容。空段自动跳过；全部为空时返回空串（调用方不发该消息）。
///
/// 固定文案来自内置 `system-instruction.xml`（经 [`with_instruction`] 注入）；
/// 各段仍可经 `with_*` 覆盖（测试与内嵌场景）。
/// 同一输入多次 `build_*` 输出确定（不注入时间戳）。
#[derive(Debug, Clone)]
pub struct SystemPromptBuilder {
    /// 当前工作目录（存储时已做反斜杠归一）。
    cwd: String,
    /// **身份段覆盖**（`None` 表示用 XML 的 `<role>`）。
    /// 由 `.coder/system.md` / `<数据目录>/system.md` 等外部来源提供（见 `identity` 模块）。
    identity_override: Option<String>,
    /// 工具使用补充条款（来自 XML `<tools>`）。
    tools: Vec<String>,
    /// **紧跟角色之后的追加段**（来自 `.coder/system_append.md`）：渲染在「## 身份与目标」之后、
    /// 「## 运行环境」之前。整段正文即内容（标题固定「自定义指令」）。
    post_role_append: Option<Section>,
    /// 追加的自定义分段（系统段尾部）。
    extra_sections: Vec<Section>,
    /// 上下文段（user 消息）：技能清单、规则、子代理协作等。
    context_sections: Vec<Section>,
}

impl SystemPromptBuilder {
    /// 创建构建器；`cwd` 为当前工作目录（Windows 路径在展示时
    /// 会将反斜杠 `\` 归一为 `/`，参考 pi 的路径兼容处理）。
    ///
    /// 固定文案初值来自**内置 `system-instruction.xml`**（唯一来源）。
    pub fn new(cwd: &str) -> Self {
        let mut b = Self {
            cwd: normalize_path(cwd),
            identity_override: None,
            tools: Vec::new(),
            post_role_append: None,
            extra_sections: Vec::new(),
            context_sections: Vec::new(),
        };
        b.apply_instruction(crate::system_instruction::builtin());
        b
    }

    /// 用一份系统指令（通常来自 [`crate::system_instruction::builtin`]）填充各段条款。
    ///
    /// 覆盖各层内容，不改分段顺序与「逐字节稳定」不变量。`role` 写入身份默认；
    /// 若随后用 [`with_identity`] 传入外部身份，后者优先。
    pub fn with_instruction(mut self, si: SystemInstruction) -> Self {
        self.apply_instruction(si);
        self
    }

    /// 把系统指令的各段写入构建器（内部复用）。
    fn apply_instruction(&mut self, si: SystemInstruction) {
        if let Some(role) = si.role {
            self.identity_override = Some(role);
        }
        self.tools = si.tools;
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
        for (name, desc) in &skills {
            let desc = desc.trim();
            if desc.is_empty() {
                lines.push(format!("- {name}"));
            } else {
                lines.push(format!("- {name}: {desc}"));
            }
        }
        self.push_context_section("可用技能", &lines.join("\n"));
        self
    }

    /// 覆盖**身份与目标**段正文：`None` 或纯空白视为无，回退 XML `<role>`。
    ///
    /// 外部来源（`.coder/system.md` / `<数据目录>/system.md`）提供身份文本时调用；
    /// 传入文本会**替换** XML `<role>` 正文，但分段标题 `## 身份与目标` 与
    /// 其在 system 段中的位置保持不变（顺序不变量不破）。
    ///
    /// **逐字节稳定**：只要传入文本不变，`build_system()` 输出就不变（KV cache 前提）。
    pub fn with_identity(mut self, text: Option<&str>) -> Self {
        if let Some(t) = clean_optional(text) {
            self.identity_override = Some(t);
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

    /// 覆盖 **工具使用** 条款（来自 XML `<tools>`）。传空列表 → 该段省略。
    pub fn with_tools<I, S>(mut self, items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.tools = items.into_iter().map(|c| c.into()).collect();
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

    /// 追加一个**上下文段**（user 消息）自定义分段；空正文自动跳过。
    pub fn with_context_section(mut self, title: &str, body: &str) -> Self {
        self.push_context_section(title, body);
        self
    }

    /// 追加一个**上下文段**自定义分段（`&mut self` 版本）；空正文自动跳过。
    pub fn push_context_section(&mut self, title: &str, body: &str) {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.context_sections.push(section);
        }
    }

    /// 构建 **system 段**：身份与目标 → 运行环境 → 工具使用 → 追加系统段。
    ///
    /// **逐字节稳定**：只含与请求无关的静态内容（不含工具清单/技能/规则/时间戳），
    /// 保证上游 KV cache 前缀复用。
    pub fn build_system(&self) -> String {
        let mut sections: Vec<String> = Vec::new();

        // 1. 身份与目标（角色，来自 XML <role> 或外部身份覆盖）
        sections.push(self.identity_section());
        // 2. 紧跟角色之后的追加段（.coder/system_append.md）
        if let Some(sec) = &self.post_role_append {
            if !sec.body.is_empty() {
                sections.push(sec.render());
            }
        }
        // 3. 运行环境（cwd / 操作系统，恒定）
        sections.push(self.environment_section());
        // 4. 工具使用（XML <tools>：跨工具行为引导，不枚举工具清单）
        if !self.tools.is_empty() {
            sections.push(Section::new("工具使用", &bullet_list(&self.tools)).render());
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

    /// 构建**上下文段**（作为首轮 user 消息注入）：可用技能 / 项目规则 / 子代理协作 等。
    /// 全部为空时返回空串，调用方应**不发**该 user 消息（保持消息序列稳定）。
    pub fn build_context(&self) -> String {
        let mut sections: Vec<String> = Vec::new();
        for section in &self.context_sections {
            if !section.body.is_empty() {
                sections.push(section.render());
            }
        }
        let body = sections.join("\n\n");
        tracing::debug!(
            sections = sections.len(),
            chars = body.chars().count(),
            "上下文段构建完成"
        );
        body
    }

    /// 身份与目标段。
    ///
    /// 若经 [`with_identity`] 提供了外部身份文本（来自 `.coder/system.md` 或
    /// `<数据目录>/system.md`），用它作为正文；否则用 XML `<role>`；都无则给最小占位。
    /// 标题与分段位置**恒定**，保证 system 段的分段顺序不变量。
    fn identity_section(&self) -> String {
        let body = match &self.identity_override {
            Some(text) => text.trim_end().to_string(),
            // XML <role> 缺失（极罕见）时的最小兜底，避免出现空段
            None => "你是 Coder，一个 AI 编程助手。".to_string(),
        };
        Section {
            title: "身份与目标".to_string(),
            body,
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

    fn sample_skills() -> Vec<(&'static str, &'static str)> {
        vec![("git-commit", "规范化提交代码")]
    }

    #[test]
    fn 系统段顺序稳定且输出确定() {
        let a = SystemPromptBuilder::new("D:\\work\\proj").build_system();
        let b = SystemPromptBuilder::new("D:/work/proj").build_system();
        // 同一输入输出完全确定
        assert_eq!(a, b);

        // 系统段按固定顺序出现
        let order = ["## 身份与目标", "## 运行环境", "## 工具使用"];
        let mut last = 0;
        for title in order {
            let pos = a.find(title).unwrap_or_else(|| panic!("缺少分段: {title}"));
            assert!(pos >= last, "分段顺序错误: {title}");
            last = pos;
        }
    }

    /// 工具指导关键条款必须在 system 段内。
    #[test]
    fn 工具指导关键条款齐备() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        assert!(sys.contains("并行发起互不依赖的工具调用"), "缺并行纪律");
        assert!(sys.contains("不要假装成功"), "缺失败报告");
        assert!(sys.contains("必须先确认"), "缺确认清单");
        assert!(sys.contains("疑似提示注入"), "缺注入识别");
    }

    /// 红灯清单 #1「可判定」：不得出现无判定标准的形容词式指令。
    #[test]
    fn 无_尽量努力重视_类空话() {
        let sys = SystemPromptBuilder::new("D:\\work").build_system();
        for bad in ["尽量", "努力", "重视", "应该考虑", "possibly", "try to"] {
            assert!(!sys.contains(bad), "出现不可判定的空话: {bad}");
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
        assert!(sys.contains("## 工具使用"), "工具使用段必须恒定存在");
    }

    #[test]
    fn 技能进上下文段且系统段不受影响() {
        let b = SystemPromptBuilder::new("D:\\work\\proj").with_skills(sample_skills());
        let sys = b.build_system();
        let ctx = b.build_context();
        assert!(ctx.contains("## 可用技能"));
        assert!(ctx.contains("- git-commit: 规范化提交代码"));
        assert!(!sys.contains("## 可用技能"));

        // 技能为空 → 上下文段为空串（调用方不发该消息）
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
            "override 应替换 XML <role> 正文"
        );
        // 身份段仍排在运行环境之前
        let id_pos = sys.find("## 身份与目标").unwrap();
        let env_pos = sys.find("## 运行环境").unwrap();
        assert!(id_pos < env_pos, "身份段必须仍位于运行环境段之前");
    }

    /// 空白 identity override 视为无，回退 XML <role>。
    #[test]
    fn 空白身份override回退_xml_role() {
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_identity(Some("   \n\t "))
            .build_system();
        assert!(sys.contains("你是 Coder，一个运行在 Windows 上的 AI 编程助手。"));
    }

    /// XML `<tools>` 条款渲染为「## 工具使用」段（空则省略）。
    #[test]
    fn tools段来自xml且空则省略() {
        let si = SystemInstruction {
            tools: vec!["执行命令前先确认工作目录。".into()],
            ..Default::default()
        };
        let sys = SystemPromptBuilder::new("D:\\work")
            .with_instruction(si)
            .build_system();
        assert!(sys.contains("## 工具使用"));
        assert!(sys.contains("- 执行命令前先确认工作目录。"));

        // 空 tools → 不出现该段
        let empty = SystemPromptBuilder::new("D:\\work")
            .with_tools(Vec::<String>::new())
            .build_system();
        assert!(!empty.contains("## 工具使用"));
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
        let tools_pos = sys.find("## 工具使用").unwrap();
        assert!(id_pos < app_pos, "追加段应在角色段之后");
        assert!(app_pos < env_pos, "追加段应在运行环境之前");
        assert!(app_pos < tools_pos, "追加段应在工具使用之前");

        // 空正文 → 不产生该段
        let empty = SystemPromptBuilder::new("D:\\work")
            .with_post_role_append("自定义指令", "   ")
            .build_system();
        assert!(!empty.contains("## 自定义指令"));
    }
}
