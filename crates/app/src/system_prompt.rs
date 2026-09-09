//! 系统提示词构建器（System Prompt Builder）。
//!
//! 设计参考 pi（earendil-works/pi）`packages/coding-agent/src/core/system-prompt.ts`
//! 的分段组装思想，核心要点：
//!
//! - **分段组装**：提示词由固定顺序的多个分段（`## 标题` + 正文）线性拼接而成；
//!   每段标题稳定，便于模型定位，也便于后续段落扩展与测试。
//! - **空段自动跳过**：某能力不存在（如工具清单、技能清单为空）时，
//!   对应分段整体省略，不留下空标题（pi 的「能力依赖检查」思想：
//!   段的内容依赖该能力是否存在，避免注入无法执行的指令）。
//! - **动态上下文注入**：工作目录（Windows 反斜杠归一为 `/` 展示）、
//!   当前日期时间（`chrono::Local`）、操作系统/架构信息，
//!   以及调用方可选注入的额外环境说明。
//! - **去重**：工具/技能按名称去重（保留首个），准则条目去重，避免重复指令。
//! - **可扩展**：支持 `with_section` / `push_section` 追加自定义分段
//!   （对应 pi 的 `appendSystemPrompt` 追加段思想）。
//!
//! 模块自包含、低耦合：不依赖 `AppState` / `Db`，所有输入以参数传入，
//! 可脱离数据库独立单元测试。
//!
//! # 用法（伪代码）
//!
//! ```text
//! let prompt = SystemPromptBuilder::new("D:\\work\\proj")
//!     .with_tools(vec![("read_file", "读取文件内容"), ("bash", "执行命令")])
//!     .with_skills(vec![("git-commit", "规范化提交")])
//!     .with_environment("项目使用 pnpm 作为包管理器")
//!     .with_custom_instructions(db.get_setting("system_prompt"))
//!     .build();
//! ```
//!
//! 分段顺序（固定，空段跳过）：
//! `## 身份与目标` → `## 运行环境` → `## 可用工具` → `## 工具使用准则`
//! → `## 可用技能` → `## 输出与行为约束` → `## 自定义指令` → 追加自定义段。

use std::collections::HashSet;

use chrono::{DateTime, Local};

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

/// 结构化系统提示词构建器。
///
/// 通过 `new` 创建，链式调用 `with_*` / `push_section` 注入内容，
/// 最后 `build` 产出最终提示词字符串。
/// 同一输入（含注入的时间戳）多次 `build` 输出确定。
#[derive(Debug, Clone)]
pub struct SystemPromptBuilder {
    /// 当前工作目录（存储时已做反斜杠归一）。
    cwd: String,
    /// 工具清单 `(名称, 一行描述)`，已按名称去重。
    tools: Vec<(String, String)>,
    /// 技能清单 `(名称, 一行描述)`，已按名称去重。
    skills: Vec<(String, String)>,
    /// 用户自定义附加指令（`None` 或空白表示无）。
    custom_instructions: Option<String>,
    /// 可选的额外环境说明（追加在运行环境段末尾）。
    environment: Option<String>,
    /// 输出与行为约束条目（默认内置，可覆盖/追加）。
    constraints: Vec<String>,
    /// 追加的自定义分段。
    extra_sections: Vec<Section>,
    /// 可注入的当前时间（测试确定性用；`None` 时取 `Local::now()`）。
    now: Option<DateTime<Local>>,
}

impl SystemPromptBuilder {
    /// 创建构建器；`cwd` 为当前工作目录（Windows 路径在展示时
    /// 会将反斜杠 `\` 归一为 `/`，参考 pi 的路径兼容处理）。
    pub fn new(cwd: &str) -> Self {
        Self {
            cwd: normalize_path(cwd),
            tools: Vec::new(),
            skills: Vec::new(),
            custom_instructions: None,
            environment: None,
            constraints: default_constraints(),
            extra_sections: Vec::new(),
            now: None,
        }
    }

    /// 注入工具清单（`(名称, 一行描述)`）。
    ///
    /// 参考 pi 的「启用与展示解耦」：这里只负责提示词中的一行展示
    /// （`- name: description`）；完整的结构化工具定义（JSON Schema）
    /// 应在 LLM 请求体的 tools 字段另行传递。
    /// 同名工具按首次出现去重。
    ///
    /// 接受任何可迭代的 `(S, T)`，其中 `S/T: Into<String>`
    /// （如 `Vec<(String, String)>`、`Vec<(&str, &str)>`）。
    pub fn with_tools<I, S, T>(mut self, tools: I) -> Self
    where
        I: IntoIterator<Item = (S, T)>,
        S: Into<String>,
        T: Into<String>,
    {
        self.tools = dedup_pairs(tools.into_iter().map(|(n, d)| (n.into(), d.into())).collect());
        self
    }

    /// 注入技能清单（`(名称, 一行描述)`）。同名技能按首次出现去重。
    pub fn with_skills<I, S, T>(mut self, skills: I) -> Self
    where
        I: IntoIterator<Item = (S, T)>,
        S: Into<String>,
        T: Into<String>,
    {
        self.skills = dedup_pairs(skills.into_iter().map(|(n, d)| (n.into(), d.into())).collect());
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

    /// 追加一个自定义分段（对应 pi 的 `appendSystemPrompt`）；空正文自动跳过。
    /// 消费 `self` 的链式写法。
    pub fn with_section(mut self, title: &str, body: &str) -> Self {
        self.push_section(title, body);
        self
    }

    /// 追加一个自定义分段（`&mut self` 版本，便于增量构建）；空正文自动跳过。
    pub fn push_section(&mut self, title: &str, body: &str) {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.extra_sections.push(section);
        }
    }

    /// 注入固定的当前时间（用于测试的确定性输出；生产代码无需调用）。
    pub fn with_now(mut self, now: DateTime<Local>) -> Self {
        self.now = Some(now);
        self
    }

    /// 构建最终系统提示词。
    ///
    /// 分段按固定顺序拼接；空段（无工具、无技能、无自定义指令、空正文段）
    /// 自动跳过。同一输入（含 `with_now` 注入的时间）输出确定。
    pub fn build(&self) -> String {
        let mut sections: Vec<String> = Vec::new();

        // 1. 身份与目标（恒定存在）
        sections.push(self.identity_section());

        // 2. 运行环境（cwd / 时间 / 操作系统，恒定存在）
        sections.push(self.environment_section());

        // 3. 可用工具（能力依赖检查：无工具则整段省略）
        if !self.tools.is_empty() {
            sections.push(self.tools_section().render());
        }

        // 4. 工具使用准则（能力依赖检查：无工具则准则无从谈起，省略）
        if !self.tools.is_empty() {
            sections.push(self.tool_guidelines_section().render());
        }

        // 5. 可用技能（能力依赖检查：无技能则整段省略）
        if !self.skills.is_empty() {
            sections.push(self.skills_section().render());
        }

        // 6. 输出与行为约束（恒定存在，内置默认 + 调用方覆盖/追加）
        sections.push(self.constraints_section().render());

        // 7. 自定义指令（用户附加，空白已过滤）
        if let Some(custom) = &self.custom_instructions {
            sections.push(format!("## 自定义指令\n{}", custom.trim_end()));
        }

        // 8. 追加自定义段（空正文已在 push 时过滤，此处兜底再查一次）
        for section in &self.extra_sections {
            if !section.body.is_empty() {
                sections.push(section.render());
            }
        }

        let prompt = sections.join("\n\n");
        tracing::debug!(
            tools = self.tools.len(),
            skills = self.skills.len(),
            sections = sections.len(),
            chars = prompt.chars().count(),
            "系统提示词构建完成"
        );
        prompt
    }

    /// 身份与目标段。
    fn identity_section(&self) -> String {
        "## 身份与目标\n\
         你是 Coder，一个运行在 Windows 上的 AI 编程助手。\n\
         你的目标：准确理解用户意图，高效完成编程、文件操作与系统管理任务。\n\
         需要实际操作文件或执行命令时，优先调用提供的工具完成，而不是只给出文字说明。"
            .to_string()
    }

    /// 运行环境段：工作目录（已归一）、当前时间、操作系统信息、可选额外说明。
    fn environment_section(&self) -> String {
        let now = self.now.unwrap_or_else(Local::now);
        let mut lines = vec![
            format!("- 工作目录：{}", self.cwd),
            format!("- 当前时间：{}", now.format("%Y-%m-%d %H:%M")),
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

    /// 可用工具段：每个工具一行 `- name: description`，附兜底说明。
    fn tools_section(&self) -> Section {
        let mut lines: Vec<String> = self
            .tools
            .iter()
            .map(|(name, desc)| {
                let desc = desc.trim();
                if desc.is_empty() {
                    format!("- {name}")
                } else {
                    format!("- {name}: {desc}")
                }
            })
            .collect();
        // pi 模板中的兜底句：允许存在未列出的自定义工具
        lines.push("除上述工具外，视项目情况可能还有其他自定义工具可用。".to_string());
        Section {
            title: "可用工具".to_string(),
            body: lines.join("\n"),
        }
    }

    /// 工具使用准则段：内置通用准则 + 按已启用工具生成的工具感知准则（去重）。
    fn tool_guidelines_section(&self) -> Section {
        let mut items: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push = |text: &str| {
            let text = text.trim().to_string();
            if !text.is_empty() && seen.insert(text.clone()) {
                items.push(format!("- {text}"));
            }
        };

        // 内置通用准则
        push("只有在确实需要执行操作（读写文件、运行命令、查询状态）时才调用工具；纯问答、解释类请求直接用文字回答。");
        push("调用工具前先确认参数完整、正确（尤其是路径与命令内容），避免凭猜测拼参数。");
        push("工具执行失败时，先阅读错误信息判断原因：可修正参数则修正后重试（最多重试 2 次）；仍失败则如实向用户报告失败原因，不要假装成功。");
        push("不要以完全相同的参数重复调用同一个工具。");

        // 工具感知准则（pi 思想：按实际启用的工具生成，避免为不存在的工具写死指令）
        let names: HashSet<&str> = self.tools.iter().map(|(n, _)| n.as_str()).collect();
        if names.iter().any(|n| {
            matches!(
                *n,
                "bash" | "powershell" | "shell" | "cmd" | "run_command" | "execute_command"
            )
        }) {
            push("文件搜索、目录浏览等操作，能用命令行（bash/powershell 类工具）一次完成时优先使用命令行，减少工具调用次数。");
        }
        // 2026-09-10 修复「$ 被吞」：run_command 由 pwsh -Command 直接执行整条命令（argv 直传，无中间 shell），
        // 禁止再嵌套 powershell/pwsh -NoProfile -Command "..." 包装层——外层 pwsh 会把双引号里的 $ 变量先插值成空，
        // 内层收到的脚本已残缺。命令应直接写 PowerShell 代码；含 $ 的字符串用单引号；字符串内转义引号用反引号 `"（不是 \"）。
        if names.contains("run_command") {
            push("run_command 由 pwsh -Command 直接执行整条命令，命令里直接写 PowerShell 代码即可，禁止嵌套 powershell/pwsh -NoProfile -Command \"...\" 包装（嵌套双引号内的 $ 变量会被外层先展开成空）。");
            push("PowerShell 命令中含 $ 的字符串一律用单引号包裹（如 '$f'、'$env:VAR'），字符串内需要引号时用反引号转义（`\"`），不要用反斜杠（\\\" 在 PowerShell 里不是转义）。");
        }
        if names.iter().any(|n| {
            matches!(*n, "write_file" | "edit_file" | "apply_patch" | "write" | "edit")
        }) {
            push("修改文件前如目标内容不确定，先用读取类工具查看现状，再进行写入或编辑。");
        }

        Section {
            title: "工具使用准则".to_string(),
            body: items.join("\n"),
        }
    }

    /// 可用技能段：use_skill 使用说明 + 技能列表（仅当技能清单非空时注入）。
    fn skills_section(&self) -> Section {
        let mut lines = vec![
            "当任务命中下列技能的适用场景时，先调用 use_skill(name=技能名) \
             加载完整工作流程，再按流程执行："
                .to_string(),
        ];
        for (name, desc) in &self.skills {
            let desc = desc.trim();
            if desc.is_empty() {
                lines.push(format!("- {name}"));
            } else {
                lines.push(format!("- {name}: {desc}"));
            }
        }
        Section {
            title: "可用技能".to_string(),
            body: lines.join("\n"),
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
    use chrono::TimeZone;

    /// 固定时间戳，保证测试确定性。
    fn fixed_now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2025, 6, 1, 12, 0, 0).unwrap()
    }

    fn sample_tools() -> Vec<(&'static str, &'static str)> {
        vec![("read_file", "读取文件内容"), ("bash", "执行命令")]
    }

    fn sample_skills() -> Vec<(&'static str, &'static str)> {
        vec![("git-commit", "规范化提交代码")]
    }

    #[test]
    fn 分段顺序稳定且输出确定() {
        let a = SystemPromptBuilder::new("D:\\work\\proj")
            .with_tools(sample_tools())
            .with_skills(sample_skills())
            .with_custom_instructions(Some("项目使用 pnpm"))
            .with_now(fixed_now())
            .build();
        let b = SystemPromptBuilder::new("D:/work/proj")
            .with_tools(sample_tools())
            .with_skills(sample_skills())
            .with_custom_instructions(Some("项目使用 pnpm"))
            .with_now(fixed_now())
            .build();
        // 同一输入（含注入时间）输出完全确定
        assert_eq!(a, b);

        // 分段按固定顺序出现
        let order = [
            "## 身份与目标",
            "## 运行环境",
            "## 可用工具",
            "## 工具使用准则",
            "## 可用技能",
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

    #[test]
    fn 工具为空时省略工具段与准则段() {
        let prompt = SystemPromptBuilder::new("D:\\work\\proj")
            .with_skills(sample_skills())
            .with_now(fixed_now())
            .build();
        assert!(!prompt.contains("## 可用工具"));
        assert!(!prompt.contains("## 工具使用准则"));
        // 技能段不受影响
        assert!(prompt.contains("## 可用技能"));
    }

    #[test]
    fn 技能为空时省略技能段() {
        let prompt = SystemPromptBuilder::new("D:\\work\\proj")
            .with_tools(sample_tools())
            .with_now(fixed_now())
            .build();
        assert!(!prompt.contains("## 可用技能"));
        assert!(!prompt.contains("use_skill"));
        // 工具段不受影响
        assert!(prompt.contains("## 可用工具"));
    }

    #[test]
    fn 工作目录反斜杠归一展示() {
        let prompt = SystemPromptBuilder::new("D:\\MyFiles\\my proj\\sub dir")
            .with_now(fixed_now())
            .build();
        assert!(prompt.contains("- 工作目录：D:/MyFiles/my proj/sub dir"));
        assert!(!prompt.contains('\\'), "提示词中不应残留反斜杠路径");
    }

    #[test]
    fn 自定义指令注入与空白过滤() {
        // 注入正常指令
        let with_custom = SystemPromptBuilder::new("D:\\work")
            .with_custom_instructions(Some("项目使用 pnpm，禁止使用 npm"))
            .with_now(fixed_now())
            .build();
        assert!(with_custom.contains("## 自定义指令"));
        assert!(with_custom.contains("项目使用 pnpm，禁止使用 npm"));

        // None：整段省略
        let without = SystemPromptBuilder::new("D:\\work")
            .with_custom_instructions(None)
            .with_now(fixed_now())
            .build();
        assert!(!without.contains("## 自定义指令"));

        // 纯空白：视为无，整段省略
        let blank = SystemPromptBuilder::new("D:\\work")
            .with_custom_instructions(Some("   \n\t "))
            .with_now(fixed_now())
            .build();
        assert!(!blank.contains("## 自定义指令"));
    }

    #[test]
    fn 自定义分段追加且空正文跳过() {
        let prompt = SystemPromptBuilder::new("D:\\work")
            .with_section("项目背景", "这是一个 Rust workspace 项目。")
            .with_section("空段", "   ")
            .with_now(fixed_now())
            .build();
        assert!(prompt.contains("## 项目背景"));
        assert!(prompt.contains("这是一个 Rust workspace 项目。"));
        assert!(!prompt.contains("## 空段"));
        // 自定义段追加在末尾（内置分段之后）
        assert!(prompt.find("## 项目背景").unwrap() > prompt.find("## 身份与目标").unwrap());
    }

    #[test]
    fn 约束可覆盖与追加() {
        // 覆盖默认约束
        let overridden = SystemPromptBuilder::new("D:\\work")
            .with_constraints(vec!["只用英文回答"])
            .with_now(fixed_now())
            .build();
        assert!(overridden.contains("- 只用英文回答"));
        assert!(!overridden.contains("默认使用简体中文回答"));

        // 追加约束：默认约束保留，新条目出现
        let appended = SystemPromptBuilder::new("D:\\work")
            .append_constraints(vec!["禁用 emoji"])
            .with_now(fixed_now())
            .build();
        assert!(appended.contains("默认使用简体中文回答"));
        assert!(appended.contains("- 禁用 emoji"));
    }

    #[test]
    fn 工具与技能按名称去重() {
        let prompt = SystemPromptBuilder::new("D:\\work")
            .with_tools(vec![
                ("read_file", "读取文件内容"),
                ("read_file", "重复描述"),
                ("bash", "执行命令"),
            ])
            .with_skills(vec![("dup", "第一次"), ("dup", "第二次")])
            .with_now(fixed_now())
            .build();
        assert_eq!(prompt.matches("- read_file: ").count(), 1);
        assert!(prompt.contains("- read_file: 读取文件内容"));
        assert_eq!(prompt.matches("- dup: ").count(), 1);
        assert!(prompt.contains("- dup: 第一次"));
    }

    #[test]
    fn 环境与时间注入() {
        let prompt = SystemPromptBuilder::new("D:\\work")
            .with_environment("项目使用 pnpm 作为包管理器")
            .with_now(fixed_now())
            .build();
        assert!(prompt.contains("- 当前时间：2025-06-01 12:00"));
        assert!(prompt.contains(format!("- 操作系统：{}", std::env::consts::OS).as_str()));
        assert!(prompt.contains("- 项目使用 pnpm 作为包管理器"));
    }
}
