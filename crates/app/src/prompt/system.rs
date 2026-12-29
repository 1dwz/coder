//! 提示词里的**结构文本段**（`## 标题` + 正文）及其渲染。
//!
//! # 职责边界
//!
//! **system 消息不在此处组装**：它由 [`crate::prompt::render::render`] 用
//! [`crate::prompt::builtin::SYSTEM_TEMPLATE`] 把六个变量（角色 / 规则 / 记忆 / 文档索引 /
//! 能力清单 / 环境）编排而成，装配入口是 `agent::system_assembly`。技能正文**不在此列**：
//! 它只经 `use_skill` 工具进场（模型自己调，或文件命中 `globs` 时由 `crate::engine::agent::skill_inject` 代调）。
//!
//! 本模块只提供两样东西：[`Section`]（一段的标题 + 正文）与 [`render_sections`]（把它们
//! 拼成一段文本），以及两个**按段构造**的辅助函数（技能清单 / lazy MCP 清单）。消费者有两类，
//! 生命周期完全不同：
//!
//! | 消费者 | 段从哪来 | 频率 |
//! |---|---|---|
//! | `agent::system_assembly::capabilities_text` | 技能 / lazy MCP / 命令 | **每轮**（进 `<capabilities>`） |
//! | `agent::system_assembly::build_initial_context` | 工作区不存在通知 | 首轮一次（落库 `kind='context'`） |
//!
//! # 为什么没有 builder
//!
//! 2026-11-21 之前这里是 `ContextBuilder` + 一个 `ContextSection` newtype 壳。壳当初存在的
//! 理由只是挂一个 `Priority` 字段（超预算时按 Low → Normal 整段丢弃），而那一整族体积上限
//! 早已删除；壳与 builder 于是只剩「往 `Vec` 里 push 再 join」这一件事。改成纯函数后
//! 「段从哪来、按什么顺序」由调用方的 `Vec` 字面量直接表达，不再需要经 7 个 `with_*` 方法
//! 的心智负担——**加一个段 = 在调用方 push 一个 `Section`**。
//!
//! - **空段自动跳过**：`title` 或 `body` 为空白的段整段省略（不产生 `## ` 空标题）。
//! - **不做总量裁剪**：段全部保留，顺序恒为调用方给的顺序。旧实现有一档
//!   `CONTEXT_BUDGET_CHARS` + `Priority` 的超预算整段丢弃，已随体积上限一起删除
//!   （超限降级也是「因长度拒绝内容」）。

use crate::platform::text::truncate_chars;
use crate::prompt::builtin::TEAM_GATE_MARKER;
use std::collections::HashSet;

/// 单个上下文分段：稳定标题 + 正文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// 分段标题（不含 `##` 前缀），如 `"可用知识库"`。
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

    /// 这一段是否该出现：标题与正文都非空。
    ///
    /// 标题也必须判：空标题会渲染成 `## `（只有井号加一个空格），模型看到的是一个
    /// 没有名字的段——比不出现更糟，因为它占位并暗示「这里本该有内容」。
    pub fn is_meaningful(&self) -> bool {
        !self.title.is_empty() && !self.body.is_empty()
    }

    /// 渲染为 `## 标题\n正文` 形式（**调用方须先确认 [`Self::is_meaningful`]**）。
    fn render(&self) -> String {
        format!("## {}\n{}", self.title, self.body)
    }
}

/// 上下文段之间的分隔符（渲染口径）。
const CONTEXT_SECTION_SEPARATOR: &str = "\n\n";

/// 渲染若干段；空段跳过，全部为空时返回空串。
///
/// 空串的约定是「**不发**这条消息 / 这一段不出现」：调用方据此省略首轮 user 消息，
/// 从而保持消息序列稳定（同一输入多次调用必须给出逐字节相同的结果）。
pub fn render_sections(sections: &[Section]) -> String {
    let parts: Vec<String> = sections
        .iter()
        .filter(|s| s.is_meaningful())
        .map(Section::render)
        .collect();
    let body = parts.join(CONTEXT_SECTION_SEPARATOR);
    tracing::debug!(
        sections = parts.len(),
        skipped = sections.len() - parts.len(),
        chars = body.chars().count(),
        "上下文段渲染完成"
    );
    body
}

/// 知识库条目清单段（`(名称, 一行描述)`）。同名条目按首次出现去重；空清单返回 `None`。
///
/// 超过 [`crate::prompt::skills::MAX_SKILLS_IN_PROMPT`] 时截断并**在段内声明省略数与取全的办法**：
/// 只写「此处仅列前 N 个」对模型不是可执行的下一步（它连第 N+1 个的名字都看不到）。
pub fn skills_section<I, S, T>(skills: I) -> Option<Section>
where
    I: IntoIterator<Item = (S, T)>,
    S: Into<String>,
    T: Into<String>,
{
    let skills = dedup_by_first(skills.into_iter().map(|(n, d)| (n.into(), d.into())));
    if skills.is_empty() {
        return None;
    }
    let mut lines = vec![
        "当任务命中下列知识库条目的适用场景时，先调用 use_skill(name=条目名) \
         读取条目内容（超长会截断并附 read_file 提示），再按其流程执行。\
         条目名就是 use_skill 的 name（取自条目 frontmatter 的 name，可与磁盘目录名不同）："
            .to_string(),
    ];
    let shown = skills
        .len()
        .min(crate::prompt::skills::MAX_SKILLS_IN_PROMPT);
    for (name, desc) in skills.iter().take(shown) {
        let desc = truncate_chars(desc.trim(), crate::prompt::skills::MAX_SKILL_DESC_CHARS);
        if desc.is_empty() {
            lines.push(format!("- {name}"));
        } else {
            lines.push(format!("- {name}: {desc}"));
        }
    }
    if skills.len() > shown {
        // 省略提示必须是可执行的：告诉模型「没列出来的照样能按名加载」，
        // 而不是只给它一个它无法消化的计数。
        lines.push(format!(
            "- （共 {} 个知识库条目，此处仅列前 {shown} 个；未列出的条目仍可用 `use_skill(name=…)` 按名加载：\
             name 取条目 frontmatter 的 `name`，可与目录名不同；工作区层 `.coder/skills`，\
             全局层默认 `<数据目录>/skills`，可被设置项 `skills_dir` 整目录覆盖）",
            skills.len()
        ));
    }
    Some(Section::new("可用知识库", &lines.join("\n")))
}

/// 「可派发的角色」清单段（`(id, 名称, 一句话)`）。空清单返回 `None`。
///
/// **每行必须给 id**：模型拿 `name` 去填 `request_teammate(role=…)` 一定失败。
/// 这与知识库条目清单「省略提示必须可执行」是同一条判据：清单里出现的东西必须能直接拿去用。
///
/// 只在能派发的会话里注入（调用方判 `subagent::can_dispatch`）：子代理不能再派子代理，
/// 这一段对它没有意义，每轮白付一次 token。
///
/// 顺序由调用方保证稳定（`roles::dispatchable()` 由 `roles::list()` 过滤而来、保序）：
/// 逐字节稳定 = 不击穿上游前缀缓存。
pub fn roles_section<I, S, T, U>(roles: I) -> Option<Section>
where
    I: IntoIterator<Item = (S, T, U)>,
    S: Into<String>,
    T: Into<String>,
    U: Into<String>,
{
    let roles: Vec<(String, String, String)> = roles
        .into_iter()
        .map(|(a, b, c)| (a.into(), b.into(), c.into()))
        .collect();
    if roles.is_empty() {
        return None;
    }
    let mut lines = vec![format!(
        "下列角色可以指派给 `request_teammate(role=…)`；省略 role 就是通用执行者，\
             参数填 **id**（左列，不是名称）。这一段不是展示清单：动手前先按基础规则的\
             子代理文件标准写出组队判定行（`{TEAM_GATE_MARKER}派 — 角色：一句分工` / \
             `{TEAM_GATE_MARKER}不派 — 类别：一句理由`），\
             再按判定行动；只读会话（没有 `edit`/`command` 工具）按基础规则豁免、不写判定行，\
             只读角色确需派时仍先写判定行；触发条件与最小活清单只以基础规则为准："
    )];
    for (id, name, desc) in &roles {
        let desc = desc.trim();
        if desc.is_empty() {
            lines.push(format!("- {id}（{name}）"));
        } else {
            lines.push(format!("- {id}（{name}）：{desc}"));
        }
    }
    Some(Section::new("可派发的角色", &lines.join("\n")))
}

/// 「可按需加载的外部 MCP server」清单段（`(名称, 传输, whenUse 提示)`）。空清单返回 `None`。
///
/// 为什么必须有这一段：`lazy` server 的工具**不预先下发**（见 `crate::integrations::mcp` 的
/// 「按需加载」一节），模型若不知道有它们存在，就无从知道「这个任务可以用 IDA 工具链」
/// ——这份清单是那条能力的**唯一入口**。与知识库条目清单同思想：上下文里只放「名称 + 一句话」，
/// 重量级的工具 schema 由模型主动 `mcp_reconnect` 拉取。
///
/// 第三列是配置里的 `whenUse`（空串 = 没配）：工具不预先下发时，模型只能靠这句话判断
/// 「当前任务要不要加载它」，因此它与名称、传输渲染在**同一行**——列表里每行都是一个
/// 自包含的选型单元。
///
/// 顺序由调用方保证稳定（`loadable_servers` 已排序）：逐字节稳定 = 不击穿上游前缀缓存。
pub fn mcp_servers_section<I, S, T, U>(servers: I) -> Option<Section>
where
    I: IntoIterator<Item = (S, T, U)>,
    S: Into<String>,
    T: Into<String>,
    U: Into<String>,
{
    // 名称去重走与知识库条目清单**同一个**实现；其余两列保持 (传输, 提示) 的配对关系。
    let servers = dedup_by_first(
        servers
            .into_iter()
            .map(|(n, t, w)| (n.into(), (t.into(), w.into()))),
    );
    if servers.is_empty() {
        return None;
    }
    let mut lines = vec![
        "下列外部 MCP server 已配置但**尚未连接**，其工具未包含在你的工具列表里。\
         需要它们的工具时，先调用 `mcp_reconnect(server=\"名称\")` 连接；\
         连接成功后其工具从下一轮起可用（无需重新提问）。\
         条目末尾的提示是它的**适用场景**，据此判断当前任务该不该加载它："
            .to_string(),
    ];
    for (name, (transport, when_use)) in &servers {
        let hint = truncate_chars(
            when_use.trim(),
            crate::integrations::mcp::MAX_WHEN_USE_CHARS,
        );
        if hint.is_empty() {
            lines.push(format!("- {name}（{transport}）"));
        } else {
            lines.push(format!("- {name}（{transport}）：{hint}"));
        }
    }
    Some(Section::new("可按需加载的 MCP 服务器", &lines.join("\n")))
}

/// 清单按名称去重（保留首次出现的顺序与其余列）。
///
/// 「重复」的**唯一判据**：名称 `trim` 后相同即视为同一条，第二条起整条丢弃。
/// 知识库条目清单与 MCP 清单共用它，不各写一份（两份必然漂移，且漂移不报错）。
///
/// `trim` 不是防御性编程：MCP 名称来自 JSON 配置，`" name "` 会被原样保留；条目名称由
/// 目录扫描解析（不带空白）。只按 `==` 比较时「同一个 server 写了两遍、其中一遍带空格」
/// 会进清单两行，而 `mcp_reconnect` 只认其中一种写法。
fn dedup_by_first<T>(items: impl IntoIterator<Item = (String, T)>) -> Vec<(String, T)> {
    let mut seen: HashSet<String> = HashSet::new();
    items
        .into_iter()
        .filter(|(name, _)| seen.insert(name.trim().to_string()))
        .collect()
}

#[cfg(test)]
mod tests;
