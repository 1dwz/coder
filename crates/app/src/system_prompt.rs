//! 首轮动态上下文构建器（context 段）。
//!
//! # 职责边界
//!
//! **系统提示词（system 消息）不在此处组装**：它由 [`crate::prompt_render::fill`] 把模式 /
//! 子代理类型的**提示词模板**（`crates/app/resources/prompt/**` 或工作区 `.md` 正文）里的
//! `{{env}}` / `{{project_context}}` 替换掉、并把模板没写的那段补在正文之后得到——
//! 宿主**不做分节拼接**，因此「模式 = 一个独立智能体」。
//!
//! 本模块只剩「首轮 user 消息」的组装：随工作区变化、且不必每轮重发的动态段（如可用技能清单），
//! 作为**首轮 user 消息**注入一次（落库 `kind='context'`）。空则调用方不发该消息。
//!
//! - **空段自动跳过**：某能力不存在（如技能清单为空）时对应分段整体省略。
//! - **上下文预算**：`CONTEXT_BUDGET_CHARS = 0`（默认不限）时不裁剪；设为正值后按 [`Priority`]
//!   丢弃（Low → Normal，High 永保），并在末尾追加「N 个较小的段已被省略」提示。
//!   段间顺序恒为登记顺序，优先级只管丢弃。

use crate::text::truncate_chars;
use std::collections::HashSet;

/// 单个上下文分段：稳定标题 + 正文。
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
    fn rendered_chars(&self) -> usize {
        3 + self.title.chars().count() + 1 + self.body.chars().count()
    }
}

/// 上下文段优先级：超预算时按 `Low` → `Normal` 顺序整段丢弃；`High` 永不丢弃。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// 可丢弃（当前无段落使用；保留档位供未来低价值段使用）。
    #[allow(dead_code)]
    Low,
    /// 默认。
    Normal,
    /// 核心，永不因预算丢弃。
    High,
}

/// 带优先级登记的上下文段。
#[derive(Debug, Clone)]
struct ContextSection {
    section: Section,
    priority: Priority,
}

/// 首轮动态上下文预算（0 表示不限）。
pub const CONTEXT_BUDGET_CHARS: usize = 0;

/// 上下文段之间的分隔符（渲染与预算计算必须一致）。
const CONTEXT_SECTION_SEPARATOR: &str = "\n\n";

/// 单个段与其后分隔符的字符开销。
const CONTEXT_SECTION_SEPARATOR_CHARS: usize = 2;

/// 首轮动态上下文构建器（**只组装 context 段，不含 system**）。
///
/// 同一输入多次 `build_context` 输出确定。
#[derive(Debug, Clone, Default)]
pub struct ContextBuilder {
    context_sections: Vec<ContextSection>,
    context_budget: usize,
}

impl ContextBuilder {
    /// 创建空构建器（预算取 [`CONTEXT_BUDGET_CHARS`]）。
    pub fn new() -> Self {
        Self {
            context_sections: Vec::new(),
            context_budget: CONTEXT_BUDGET_CHARS,
        }
    }

    /// 注入技能清单（`(名称, 一行描述)`）到上下文段。同名技能按首次出现去重，空清单不产生分段。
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

    /// 注入「可按需加载的外部 MCP server」清单（`(名称, 传输)`）。
    ///
    /// 为什么必须有这一段：`lazy` server 的工具**不预先下发**（见 `crate::mcp` 的
    /// 「按需加载」一节），模型若不知道有它们存在，就无从知道「这个任务可以用 IDA 工具链」
    /// ——这份清单是那条能力的**唯一入口**。与技能清单同思想：上下文里只放「名称 + 一句话」，
    /// 重量级的工具 schema 由模型主动 `mcp_reconnect` 拉取。
    ///
    /// 空清单不产生分段（没配置 MCP 的工作区不该多出这一段）；顺序由调用方保证稳定
    /// （逐字节稳定 = 不击穿上游前缀缓存）。
    pub fn with_mcp_servers<I, S, T>(mut self, servers: I) -> Self
    where
        I: IntoIterator<Item = (S, T)>,
        S: Into<String>,
        T: Into<String>,
    {
        let servers = dedup_pairs(
            servers
                .into_iter()
                .map(|(n, t)| (n.into(), t.into()))
                .collect(),
        );
        if servers.is_empty() {
            return self;
        }
        let mut lines = vec![
            "下列外部 MCP server 已配置但**尚未连接**，其工具未包含在你的工具列表里。\
             需要它们的工具时，先调用 `mcp_reconnect(server=\"名称\")` 连接；\
             连接成功后其工具从下一轮起可用（无需重新提问）："
                .to_string(),
        ];
        for (name, transport) in &servers {
            lines.push(format!("- {name}（{transport}）"));
        }
        self.push_context_section("可按需加载的 MCP 服务器", &lines.join("\n"));
        self
    }

    /// 追加一个上下文段并指定优先级（`&mut self` 版本）；空正文自动跳过。
    pub fn push_context_section_priority(&mut self, title: &str, body: &str, priority: Priority) {
        let section = Section::new(title, body);
        if !section.body.is_empty() {
            self.context_sections
                .push(ContextSection { section, priority });
        }
    }

    /// 追加一个上下文段（默认 [`Priority::Normal`]）；空正文自动跳过。
    pub fn push_context_section(&mut self, title: &str, body: &str) {
        self.push_context_section_priority(title, body, Priority::Normal);
    }

    /// 构建上下文段。全部为空时返回空串，调用方应**不发**该 user 消息（保持消息序列稳定）。
    pub fn build_context(&self) -> String {
        let all: Vec<&ContextSection> = self
            .context_sections
            .iter()
            .filter(|c| !c.section.body.is_empty())
            .collect();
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
    fn 技能进上下文段() {
        let b = ContextBuilder::new().with_skills(sample_skills());
        let ctx = b.build_context();
        assert!(ctx.contains("## 可用技能"));
        assert!(ctx.contains("- git-commit: 规范化提交代码"));

        let empty = ContextBuilder::new().build_context();
        assert_eq!(empty, "");
    }

    /// 「可按需加载的 MCP 服务器」段：非空清单产生分段并含连接指引；空清单不产生分段。
    ///
    /// 反向对照：把 `with_mcp_servers` 的空清单提前返回删掉，空清单断言即红。
    #[test]
    fn mcp清单进上下文段且空清单不产生分段() {
        let b = ContextBuilder::new().with_mcp_servers(vec![("rea", "stdio"), ("github", "http")]);
        let ctx = b.build_context();
        assert!(ctx.contains("## 可按需加载的 MCP 服务器"), "{ctx}");
        assert!(ctx.contains("- rea（stdio）"), "{ctx}");
        assert!(ctx.contains("- github（http）"), "{ctx}");
        // 必须给出可执行的下一步：模型据此知道用哪个工具加载、何时生效
        assert!(ctx.contains("mcp_reconnect"), "{ctx}");
        assert!(ctx.contains("下一轮"), "{ctx}");

        assert_eq!(
            ContextBuilder::new()
                .with_mcp_servers(Vec::<(String, String)>::new())
                .build_context(),
            "",
            "无 MCP server 时不得产生空分段"
        );
    }

    #[test]
    fn 技能按名称去重() {
        let b = ContextBuilder::new().with_skills(vec![("dup", "第一次"), ("dup", "第二次")]);
        let ctx = b.build_context();
        assert_eq!(ctx.matches("- dup: ").count(), 1);
        assert!(ctx.contains("- dup: 第一次"));
    }

    #[test]
    fn 上下文段可追加且空正文跳过() {
        let mut b = ContextBuilder::new();
        b.push_context_section("项目规则", "总是用中文注释。");
        b.push_context_section("空段", "   ");
        let ctx = b.build_context();
        assert!(ctx.contains("## 项目规则"));
        assert!(ctx.contains("总是用中文注释。"));
        assert!(!ctx.contains("## 空段"));
    }

    /// 未超预算时不出现预算提示。
    #[test]
    fn 上下文预算_未超时不提示() {
        let mut b = ContextBuilder::new();
        b.context_budget = 100_000;
        b.push_context_section("小段", "内容");
        let ctx = b.build_context();
        assert!(ctx.contains("## 小段"));
        assert!(!ctx.contains("因上下文预算"));
    }

    /// 超预算时按优先级丢弃：Low 先走、Normal 次之、High 永不丢弃。
    #[test]
    fn 上下文预算_超限按优先级整段丢弃() {
        let mut b = ContextBuilder::new();
        b.push_context_section_priority("核心", "核心内容", Priority::High);
        b.push_context_section_priority("默认", "默认内容", Priority::Normal);
        b.push_context_section_priority("次要", "次要内容", Priority::Low);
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
            let mut b = ContextBuilder::new();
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
        let mut b = ContextBuilder::new();
        b.push_context_section_priority("先登记的低优先", "甲", Priority::Low);
        b.push_context_section_priority("后登记的高优先", "乙", Priority::High);
        let ctx = b.build_context();
        assert!(
            ctx.find("## 先登记的低优先").unwrap() < ctx.find("## 后登记的高优先").unwrap(),
            "优先级不得改变段间顺序"
        );
    }

    /// 同一输入多次构建输出一致。
    #[test]
    fn 同一输入产出相同上下文() {
        let build = || {
            ContextBuilder::new()
                .with_skills(sample_skills())
                .build_context()
        };
        assert_eq!(build(), build());
    }
}
