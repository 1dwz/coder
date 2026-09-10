//! 系统提示词构建器（System Prompt Builder）。
//!
//! 设计参考 pi（earendil-works/pi）`packages/coding-agent/src/core/system-prompt.ts`
//! 的分段组装思想，核心要点：
//!
//! - **两层构建**：
//!   - [`SystemPromptBuilder::build_system`]：**system 段**——身份、环境、工作准则、
//!     行为约束，**逐字节稳定**（KV cache 前缀最前端，任何字节变化即整段失效）。
//!   - [`SystemPromptBuilder::build_context`]：**上下文段**——可用技能、项目规则、
//!     子代理协作等随工作区变化的内容，作为**首轮 user 消息**注入（首轮之后进入历史、
//!     不再重复注入）。空则返回空串，调用方不发该消息。
//! - **工具不进 system 文字**：模型通过请求的 `tools` 字段（function call schema）
//!   原生获知工具名称/参数/描述，system 内不重复罗列（冗余文字稀释指令且击穿缓存前缀）；
//!   跨工具的行为引导集中在「工作准则」段（静态）。
//! - **空段自动跳过**：某能力不存在（如技能清单为空）时对应分段整体省略。
//! - **动态上下文**：工作目录（反斜杠归一为 `/`）、操作系统/架构
//!   （**不注入时间**：随请求变化的内容会击穿 KV cache 前缀复用）。
//! - **可扩展**：`with_section`/`push_section`（系统段）与
//!   `with_context_section`/`push_context_section`（上下文段）。
//!
//! 模块自包含、低耦合：不依赖 `AppState` / `Db`，所有输入以参数传入，可独立单测。
//!
//! # 用法（伪代码）
//!
//! ```text
//! let b = SystemPromptBuilder::new("D:\\work\\proj")
//!     .with_skills(vec![("git-commit", "规范化提交")])
//!     .with_environment("项目使用 pnpm 作为包管理器")
//!     .with_custom_instructions(db.get_setting("system_prompt"));
//! let system = b.build_system();     // → 请求的 system 消息
//! let context = b.build_context();   // → 首轮 user 消息（空则不发）
//! ```
//!
//! system 段顺序（固定，空段跳过）：
//! `## 身份与目标` → `## 运行环境` → `## 工作准则` → `## 输出与行为约束`
//! → `## 自定义指令` → 追加系统段。

use std::collections::HashSet;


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
/// - [`build_system`]：**system 段**——身份、环境、工作准则，逐字节稳定（KV cache 前缀）。
///   不含工具清单、技能、项目规则等动态内容。
/// - [`build_context`]：**上下文段**（作为**首轮 user 消息**注入）——可用技能、项目规则、
///   子代理协作等随工作区变化的内容。空段自动跳过；全部为空时返回空串（调用方不发该消息）。
///
/// 工具清单不在此注入文字描述：模型通过请求的 `tools` 字段（function call schema）原生获知
/// 工具名称、参数与描述，system 内无需重复（冗余文字只会稀释指令并击穿缓存前缀）。
/// 同一输入多次 `build_*` 输出确定（不注入时间戳）。
#[derive(Debug, Clone)]
pub struct SystemPromptBuilder {
    /// 当前工作目录（存储时已做反斜杠归一）。
    cwd: String,
    /// 用户自定义附加指令（`None` 或空白表示无）。
    custom_instructions: Option<String>,
    /// 可选的额外环境说明（追加在运行环境段末尾）。
    environment: Option<String>,
    /// 输出与行为约束条目（默认内置，可覆盖/追加）。
    constraints: Vec<String>,
    /// 追加的自定义分段（系统段尾部）。
    extra_sections: Vec<Section>,
    /// 上下文段（user 消息）：技能清单、规则、子代理协作等。
    context_sections: Vec<Section>,
}

impl SystemPromptBuilder {
    /// 创建构建器；`cwd` 为当前工作目录（Windows 路径在展示时
    /// 会将反斜杠 `\` 归一为 `/`，参考 pi 的路径兼容处理）。
    pub fn new(cwd: &str) -> Self {
        Self {
            cwd: normalize_path(cwd),
            custom_instructions: None,
            environment: None,
            constraints: default_constraints(),
            extra_sections: Vec::new(),
            context_sections: Vec::new(),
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

    /// 注入用户自定义附加指令；`None` 或纯空白视为无（对应段省略）。
    pub fn with_custom_instructions(mut self, text: Option<&str>) -> Self {
        self.custom_instructions = clean_optional(text);
        self
    }

    /// 注入可选的额外环境说明（追加在「运行环境」段末尾）；空白忽略。
    pub fn with_environment(mut self, info: &str) -> Self {
        let trimmed = info.trim();
        if !trimmed.is_empty() {
            self.environment = Some(trimmed.to_string());
        }
        self
    }

    /// 覆盖默认的输出与行为约束条目。
    pub fn with_constraints<I, S>(mut self, constraints: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.constraints = constraints.into_iter().map(|c| c.into()).collect();
        self
    }

    /// 在现有约束条目之后追加条目（不覆盖默认约束）。
    pub fn append_constraints<I, S>(mut self, constraints: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.constraints.extend(constraints.into_iter().map(|c| c.into()));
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

    /// 构建 **system 段**：身份与目标 → 运行环境 → 工作准则 → 输出与行为约束
    /// → 自定义指令 → 追加系统段。
    ///
    /// **逐字节稳定**：只含与请求无关的静态内容（不含工具清单/技能/规则/时间戳），
    /// 保证上游 KV cache 前缀复用。
    pub fn build_system(&self) -> String {
        let mut sections: Vec<String> = Vec::new();

        // 1. 身份与目标（恒定）
        sections.push(self.identity_section());
        // 2. 运行环境（cwd / 操作系统，恒定）
        sections.push(self.environment_section());
        // 3. 工作准则（恒定：跨工具行为引导，与具体工具集无关）
        sections.push(self.work_guidelines_section().render());
        // 4. 输出与行为约束（恒定，内置 + 调用方覆盖/追加）
        sections.push(self.constraints_section().render());
        // 5. 自定义指令（用户附加，空白已过滤）
        if let Some(custom) = &self.custom_instructions {
            sections.push(format!("## 自定义指令\n{}", custom.trim_end()));
        }
        // 6. 追加系统段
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
    fn identity_section(&self) -> String {
        "## 身份与目标\n\
         你是 Coder，一个运行在 Windows 上的 AI 编程助手。\n\
         你的目标：准确理解用户意图，高效完成编程、文件操作与系统管理任务。\n\
         需要实际操作文件或执行命令时，优先调用提供的工具完成，而不是只给出文字说明。"
            .to_string()
    }

    /// 运行环境段：工作目录（已归一）、操作系统信息、可选额外说明。
    ///
    /// **刻意不含当前时间**：分钟级时间戳会让系统提示词每分钟变化一次，
    /// 实测跨分钟缓存命中率从 98% 掉到 0%。需要时间时由工具返回。
    fn environment_section(&self) -> String {
        let mut lines = vec![
            format!("- 工作目录：{}", self.cwd),
            format!(
                "- 操作系统：{} ({})",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        ];
        if let Some(extra) = &self.environment {
            lines.push(format!("- {}", extra));
        }
        Section {
            title: "运行环境".to_string(),
            body: lines.join("\n"),
        }
        .render()
    }

    /// 工作准则段：**纯静态的跨工具行为引导**，与具体工具集无关
    /// （工具「是什么」由请求的 tools 字段/function call schema 描述，此处不重复）。
    ///
    /// 目的是引导模型的**行为倾向**：该调就调、能并行就并行、失败自己修。
    fn work_guidelines_section(&self) -> Section {
        let items: Vec<String> = vec![
            "需要真实操作（读写文件、运行命令、查询状态）时直接调用工具，不要用文字描述代替实际执行。".to_string(),
            "一次需要多个工具时，**同一回合内并行发起多个工具调用**，不要逐个串行等待；工具之间无依赖就并发执行。".to_string(),
            "调用工具前确认参数完整、正确（尤其路径与命令内容），避免凭猜测拼参数。".to_string(),
            "工具执行失败时先阅读错误信息判断原因：可修正则修正后重试（最多 2 次）；仍失败则如实报告，不要假装成功。".to_string(),
            "不要以完全相同的参数重复调用同一个工具。".to_string(),
            "能用一次工具调用（一条命令/一次读取）完成的事，不要拆成多次。".to_string(),
            "纯问答、解释类请求直接用文字回答，不要为不需要操作的问题调用工具。".to_string(),
        ];
        Section {
            title: "工作准则".to_string(),
            body: items
                .into_iter()
                .map(|t| format!("- {t}"))
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    /// 输出与行为约束段：默认内置通用约束，可经 `with_constraints` 覆盖或
    /// `append_constraints` 追加。
    fn constraints_section(&self) -> Section {
        Section {
            title: "输出与行为约束".to_string(),
            body: self
                .constraints
                .iter()
                .map(|c| format!("- {}", c.trim()))
                .collect::<Vec<_>>()
                .join("\n"),
        }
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

/// 内置的默认输出与行为约束。
fn default_constraints() -> Vec<String> {
    vec![
        "回答保持简洁，直接给出结论与必要步骤，不堆砌客套话与重复信息。".to_string(),
        "默认使用简体中文回答；代码、命令、标识符与文件路径保留原语言。".to_string(),
        "涉及删除文件、覆盖数据、执行破坏性命令等高危操作时，必须先向用户确认。".to_string(),
        "不编造文件内容或命令输出；不确定时明确说明并先行核实。".to_string(),
        "引用文件时给出完整路径，便于用户定位。".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_skills() -> Vec<(&'static str, &'static str)> {
        vec![("git-commit", "规范化提交代码")]
    }

    #[test]
    fn 系统段顺序稳定且输出确定() {
        let a = SystemPromptBuilder::new("D:\\work\\proj")
            .with_custom_instructions(Some("项目使用 pnpm"))
            .build_system();
        let b = SystemPromptBuilder::new("D:/work/proj")
            .with_custom_instructions(Some("项目使用 pnpm"))
            .build_system();
        // 同一输入（含注入）输出完全确定
        assert_eq!(a, b);

        // 系统段按固定顺序出现
        let order = [
            "## 身份与目标",
            "## 运行环境",
            "## 工作准则",
            "## 输出与行为约束",
            "## 自定义指令",
        ];
        let mut last = 0;
        for title in order {
            let pos = a.find(title).unwrap_or_else(|| panic!("缺少分段: {title}"));
            assert!(pos >= last, "分段顺序错误: {title}");
            last = pos;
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
        assert!(!sys.contains("除上述工具外"), "system 不应含工具兜底句");
        assert!(sys.contains("## 工作准则"), "工作准则段必须恒定存在");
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
    fn 自定义指令注入与空白过滤() {
        let with_custom = SystemPromptBuilder::new("D:\\work")
            .with_custom_instructions(Some("项目使用 pnpm，禁止使用 npm"))
            .build_system();
        assert!(with_custom.contains("## 自定义指令"));
        assert!(with_custom.contains("项目使用 pnpm，禁止使用 npm"));

        let without = SystemPromptBuilder::new("D:\\work")
            .with_custom_instructions(None)
            .build_system();
        assert!(!without.contains("## 自定义指令"));

        let blank = SystemPromptBuilder::new("D:\\work")
            .with_custom_instructions(Some("   \n\t "))
            .build_system();
        assert!(!blank.contains("## 自定义指令"));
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
    fn 约束可覆盖与追加() {
        let overridden = SystemPromptBuilder::new("D:\\work")
            .with_constraints(vec!["只用英文回答"])
            .build_system();
        assert!(overridden.contains("- 只用英文回答"));
        assert!(!overridden.contains("默认使用简体中文回答"));

        let appended = SystemPromptBuilder::new("D:\\work")
            .append_constraints(vec!["禁用 emoji"])
            .build_system();
        assert!(appended.contains("默认使用简体中文回答"));
        assert!(appended.contains("- 禁用 emoji"));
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
        let prompt = SystemPromptBuilder::new("D:\\work")
            .with_environment("项目使用 pnpm 作为包管理器")
            .build_system();
        assert!(prompt.contains(format!("- 操作系统：{}", std::env::consts::OS).as_str()));
        assert!(prompt.contains("- 项目使用 pnpm 作为包管理器"));
        assert!(!prompt.contains("当前时间"), "系统提示词不得包含时间戳");
        assert!(!prompt.contains("2025-"), "系统提示词不得包含日期");
    }

    /// 同一输入必须逐字节稳定（KV cache 前缀复用的前提）。
    #[test]
    fn 同一输入产出逐字节相同的系统段() {
        let build = || {
            SystemPromptBuilder::new("D:\\work")
                .with_environment("额外说明")
                .build_system()
        };
        assert_eq!(build(), build(), "系统段在同一输入下必须完全一致");
    }
}
