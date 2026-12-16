//! 交给改写器的上下文：两种场景、按轮裁剪、会话上下文的三类事实与全部预算常量。
//!
//! 为什么单独一个文件：`polish.rs` 的主体是「一次调用的生命周期」（prepare → finish →
//! 追问 → 判定 → 确定性删除），而本节只回答一个问题——**这次点击该让模型看到什么**。
//! 两者改动理由完全不同，混在一个文件里会让两处改动互相牵着走。
//!
//! 预算常量也住在这里：它们与裁剪判据是同一件事（改常量必须同时看
//! [`render_session_context`] 的分配顺序），分居两处迟早出现「常量改了、口径没跟上」。
//!
//! 搬进来时**语义一行未改**：段序、预算口径、判据、常量值全部照搬。

use super::MAX_INSTRUCTION_CHARS;
use crate::platform::state::SharedState;

/// 拼进 system 的「会话上下文」预算（字符）。
///
/// 为什么是 4000：它要装下 [`RECENT_TURNS`] 轮的「用户说过的 + 提问决策 + 交付摘要」，
/// 而每项已按 [`PER_ITEM_CHARS`] 截过。实测本机一段三轮对话拼出来 1.5k～3k 字符。
/// 名字保留 `MAX_RECENT_CHARS`（上一版叫这个）：它是同一笔预算，只是粒度从「条」改成了「轮」。
const MAX_RECENT_CHARS: usize = 4_000;
/// 会话上下文最多回溯多少轮「用户输入」（一轮 = 一条 user 正文及其后的工具与结论）。
/// 不按消息条数取：一轮里可能夹着几十条工具消息，按条数取会让「最近几轮」变成
/// 「最近半轮」。按轮取才是「当前意图」的正确粒度。
pub(crate) const RECENT_TURNS: usize = 3;
/// 每轮最多带几条附带事实（提问决策 / 结论 / 助手正文）。
const PER_TURN_ITEMS: usize = 4;
/// 每条附带事实的截断长度（字符）：提问的选项、结论卡的块都可能很长。
pub(crate) const PER_ITEM_CHARS: usize = 600;
/// 会话上下文的总预算（字符）。与 [`MAX_RECENT_CHARS`] 同值，分两处是因为语义不同：
/// 后者是上一版的名字（预算口径），前者是裁剪侧实际用的那个名字。
#[cfg(test)]
pub(crate) const MAX_SESSION_CONTEXT_CHARS: usize = MAX_RECENT_CHARS;
/// 会话上下文的**行数上限**（防御性兜底）。
///
/// 真正的选择依据是「轮」，行数只防一个极端：一轮里的提问 / 结论异常多时不要把整段历史
/// 读回来。超过它时 `recent_context_messages` 的 `LIMIT` 会截断。
const MAX_SESSION_ROWS: usize = RECENT_TURNS * (PER_TURN_ITEMS + 1) * 4;
/// 一次改写最多附带几张历史图（含当前草稿里的）。
///
/// 取 4：多数「看图改指令」的场景是一两张截图 + 一两条补充，而 4 张大图的请求体已经是
/// 几 MB 量级。超过就只取**最近的**几张（信息密度最高的那几张）。
pub(crate) const MAX_CONTEXT_IMAGES: usize = 4;
/// 「## 用户原始指令」段的上限（字符）。它通常就是输入框里那句话（已限 8000），
/// 这里再兜一道，避免调用方绕过 `MAX_INSTRUCTION_CHARS` 直接调 `build_context`。
const MAX_RAW_CHARS: usize = MAX_INSTRUCTION_CHARS;

/// 拼进 system 的上下文 + 「里面有没有实质内容」。
///
/// 两件事**一次算出来**：判据要复用同一批渲染结果（规则 / 记忆 / 会话上下文 / 原始指令），
/// 各算一遍就是三次读盘 + 两次查库（会话上下文走 SQL），而 `prepare` 在
/// `spawn_blocking` 里跑、持着单连接锁。
///
/// 返回的 bool 只统计**实质内容**，不含「## 工作区」那一行路径——详见 [`super::Optimized::has_context`]。
#[derive(Debug, Default)]
pub struct ContextParts {
    pub text: String,
    pub substantive: bool,
    /// 这次给模型看的是哪种场景（`New` / `InSession`），供日志与调用方读数。
    pub scene: Scene,
}

/// 两种上下文场景——**判据是「这个会话有没有历史」，不是「输入框里有没有字」**。
///
/// 分开的理由：新开会话时用户打的往往是第一句话，多塞任何东西都是噪声；而会话中
/// 用户打的往往是「接着说」的半句话，缺了前几轮就有歧义。两者的段集合因此不同，
/// 但**公共部分（工作区 / 规则 / 记忆 / 原始指令）完全同一份实现**——不复制粘贴。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scene {
    /// 新开会话：`AGENTS.md` + 规则 + 记忆 + 用户原始指令。
    #[default]
    New,
    /// 会话中：上面四样 + **会话上下文**（最近几轮用户输入 / 提问决策 / 结论）。
    InSession,
}

impl Scene {
    pub fn as_str(self) -> &'static str {
        match self {
            Scene::New => "new",
            Scene::InSession => "in_session",
        }
    }
}

/// 会话上下文原料的一行（形状定义在 db::types，查询也在 db）。
pub use crate::platform::db::ContextRow;

/// 会话上下文里可以出现的一类事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextItemKind {
    /// 用户输入（一轮的开头）
    UserInput,
    /// `ask_user_question` 的问与答（用户替模型做的**决定**）
    Ask,
    /// `finish_task` 交出的结论（上一轮交付了什么）
    Finish,
    /// 助手的普通正文（没调工具就直接回车的那句）
    AssistantText,
}

/// 一条已裁剪的历史事实（只留渲染需要的部分）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextItem {
    pub kind: ContextItemKind,
    pub body: String,
}

impl ContextItem {
    fn render(&self) -> String {
        match self.kind {
            ContextItemKind::UserInput => format!("- 用户：{}", self.body),
            ContextItemKind::Ask => format!("- 提问与决策：{}", self.body),
            ContextItemKind::Finish => format!("- 上一轮交付：{}", self.body),
            ContextItemKind::AssistantText => format!("- 助手：{}", self.body),
        }
    }
}

impl ContextRow {
    /// 这一行能不能成为会话上下文的一项；不能则返回 `None`（工具结果、注入段等）。
    fn as_context_item(&self) -> Option<ContextItem> {
        match self.role.as_str() {
            "user" => Some(ContextItem {
                kind: ContextItemKind::UserInput,
                body: render_user_input(self)?,
            }),
            "assistant" => {
                let body = self.content.trim();
                if body.is_empty() {
                    return None;
                }
                Some(ContextItem {
                    kind: ContextItemKind::AssistantText,
                    body: crate::platform::text::truncate_chars(body, PER_ITEM_CHARS),
                })
            }
            "tool" => {
                // 只收两类工具：提问（用户做的决定）与收尾（上一轮交付了什么）。
                // 其它工具（读文件 / 跑命令）的结果对「改写这句话」没有信息量，且体积最大。
                let name = self.tool_name.as_deref().unwrap_or_default();
                let body = if name == crate::engine::ask::TOOL_NAME {
                    render_ask_pair(self.tool_args.as_deref(), self.tool_result.as_deref())?
                } else if name == crate::engine::finish::TOOL_NAME {
                    render_finish(self.tool_args.as_deref())?
                } else {
                    return None;
                };
                let kind = if name == crate::engine::ask::TOOL_NAME {
                    ContextItemKind::Ask
                } else {
                    ContextItemKind::Finish
                };
                Some(ContextItem {
                    kind,
                    body: crate::platform::text::truncate_chars(&body, PER_ITEM_CHARS),
                })
            }
            _ => None,
        }
    }
}

/// 拼接交给改写器的上下文。**只有这一个入口**，两件事一次算出：
///
/// | 场景 | 段落组成 |
/// | --- | --- |
/// | [`Scene::New`] | 工作区 → `AGENTS.md` + 规则 → 记忆索引 → 用户原始指令 |
/// | [`Scene::InSession`] | 上面四段 + 会话上下文（最近 [`RECENT_TURNS`] 轮的用户输入、提问决策、结论） |
///
/// 四段公共部分用的收集口径与真实运行**同一份**（`rules::collect` / `memory::collect`），
/// 但**渲染档位不同**：polish 给全量正文（`render_full_for_prompt`），主对话给「索引 +
/// 按需读取」那一档。差异是有意的——polish 点一次付一次，主对话每个 run 都要付。
///
/// **用户原始指令**总是最后一段、且逐字带上：契约上它同时是 `messages` 里的那条 user 消息
/// （见 `super::Prepared`），重复是有意的——system 里那份让模型看到「要改的就是这段、它排在哪」，
/// user 消息那份保证即使 system 被上游截断也丢不掉原文。
pub(crate) fn build_context(
    cwd: &str,
    state: &SharedState,
    session_id: &str,
    instruction: &str,
) -> ContextParts {
    let mut out = String::new();
    // **全量正文**（不截断、不按档位退化成介绍行）：polish 是「点一次付一次」，与主对话
    // 每轮付费不是同一件事。两条链共用同一份收集结果（`collect`），只有渲染档位不同——
    // 差异是有意的，取舍与实测见 `docs/DESIGN-system-instruction.md`。
    //
    // 不再取 `touched`：全量档把每条规则的正文都展开，不存在「未命中的 `globs`」这一档，
    // 也就不需要「本会话读过哪些文件」来判命中（主对话那条仍按 `touched` 判）。
    let collected = crate::prompt::rules::collect(cwd);
    let rules = crate::prompt::rules::render_full_for_prompt(&collected);
    let memory =
        crate::prompt::memory::render_full_for_prompt(&crate::prompt::memory::collect(cwd));

    if !cwd.trim().is_empty() {
        out.push_str(&format!("## 工作区\n{}\n\n", cwd.trim().replace('\\', "/")));
    }
    if !rules.is_empty() {
        out.push_str("## AGENTS.md 与规则\n");
        out.push_str(&rules);
        out.push_str("\n\n");
    }
    if !memory.is_empty() {
        out.push_str(&memory);
        out.push_str("\n\n");
    }

    // 会话上下文只在这一层出现：新开会话时它必然为空，多算一次就是白读一次库。
    let session_ctx = render_session_context(state, session_id);
    let scene = if session_ctx.is_empty() {
        Scene::New
    } else {
        Scene::InSession
    };
    if !session_ctx.is_empty() {
        out.push_str("## 会话上下文（本会话最近几轮，只读参考）\n");
        out.push_str(&session_ctx);
        out.push_str("\n\n");
    }

    let raw = crate::platform::text::truncate_chars(instruction.trim(), MAX_RAW_CHARS);
    if !raw.is_empty() {
        out.push_str("## 用户原始指令（要改写的草稿原文）\n");
        out.push_str(&raw);
        out.push('\n');
    }

    // 判据与正文**同一次计算**：实质内容里有任何一样非空，就是「不只是这句话本身」。
    // 「## 工作区」那行路径不计入（它是定位信息，任何真实会话都有）；原始指令也不计入
    // ——它就是用户这句话本身，算进去会让这个字段恒为 true。
    //
    // **内置基础规则不计入（2026-12）**：它恒随 system 的 base 段下发
    // （`rules::builtin::BASE_SYSTEM_RULES`），拿渲染后的文本判「有没有规则」会让
    // `substantive` 恒为 true——那个字段就不再回答任何问题。
    // 所以这里看**收集到的规则条数**，不看渲染结果。
    let substantive = !collected.is_empty() || !memory.is_empty() || !session_ctx.is_empty();
    ContextParts {
        text: out.trim_end().to_string(),
        substantive,
        scene,
    }
}

/// 会话上下文：**从当前可见上下文裁剪**，只取最近 [`RECENT_TURNS`] 轮里的
/// 用户输入 / 提问决策 / 结论（`finish_task`），**不整段塞入全部历史**。
///
/// 为什么要裁剪而不是「按消息条数取最近 N 条」：一轮里可能夹着几十条工具消息，按条数
/// 取会让「最近几轮」退化成「最近半轮」；而工具结果对「改写用户这句话」几乎没有信息量。
/// 真正有用的是三样：用户说了什么、你替他做过哪些决定、上一轮交付了什么。
///
/// 取法两条硬约束（都有反向对照）：
/// 1. **走 SQL 侧的窗口查询**（[`crate::platform::db::Db::recent_context_messages`]），不 `load_history`：
///    实测本机最大会话那条路径是 1364 行 / 928K 字符、持锁 122ms，会顶住同进程里所有其他
///    DB 操作。
/// 2. **排除注入段**（`kind` 非 NULL）：技能 / MCP / 命令清单不是「人说过的话」。
///
/// 预算仍然**从最新往回分配**：这段的唯一用途是理解用户**当前**意图，先拼后截会把最新的
/// 那几轮砍掉（那正是「优化结果跑题」的成因）。
pub(crate) fn render_session_context(state: &SharedState, session_id: &str) -> String {
    let rows = match state
        .db
        .recent_context_messages(session_id, MAX_SESSION_ROWS)
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(session = %session_id, "读取历史失败，指令优化不带会话上下文: {e:#}");
            return String::new();
        }
    };

    // 从最新往回走，凑够 `RECENT_TURNS` 轮用户输入就停。
    let mut picked: Vec<String> = Vec::new();
    let mut turns = 0usize;
    let mut items_in_turn = 0usize;
    let mut used = 0usize;
    for m in rows.iter().rev() {
        let Some(item) = m.as_context_item() else {
            continue;
        };
        // 轮的分界由「这一行是不是一条用户输入」决定（与渲染顺序一致：先见到新的，
        // 再往回走）。允许每轮多带几样，防止一轮里的提问决策被挤出预算。
        let is_user = item.kind == ContextItemKind::UserInput;
        if is_user {
            if turns >= RECENT_TURNS {
                break;
            }
            turns += 1;
            items_in_turn = 1;
        } else {
            if items_in_turn >= PER_TURN_ITEMS {
                continue;
            }
            items_in_turn += 1;
        }
        let line = item.render();
        let cost = line.chars().count() + 1; // +1 = 换行
        if used + cost > MAX_RECENT_CHARS {
            // 一条都还没装上：截这一条，别让整段为空（那等于白读了库）。
            if picked.is_empty() && !is_user {
                continue;
            }
            if picked.is_empty() {
                picked.push(crate::platform::text::truncate_chars(
                    &line,
                    MAX_RECENT_CHARS.saturating_sub(1),
                ));
            }
            break;
        }
        used += cost;
        picked.push(line);
    }
    picked.reverse();
    picked.join("\n")
}

/// 最近几条用户输入里带的图（供「看图改指令」）。
///
/// 只在**会话中**场景调（新会话没有历史）；上限 [`MAX_CONTEXT_IMAGES`]，从**最新**往回取——
/// 用户点「优化」那一刻刚拖进去的图通常在最后一条里，这跟「最近对话从最新往回分预算」
/// 是同一条优先级。
///
/// 读库失败时返回空并记 warn：图是加成，不是前提（不得因一块历史图片读不出来就整次失败）。
pub(crate) fn recent_user_images(
    state: &SharedState,
    session_id: &str,
    scene: Scene,
) -> Vec<crate::model::llm::ImagePart> {
    if scene != Scene::InSession {
        return Vec::new();
    }
    let rows = match state
        .db
        .recent_context_messages(session_id, MAX_SESSION_ROWS)
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(session = %session_id, "读取历史图片失败，本次优化不带图: {e:#}");
            return Vec::new();
        }
    };
    let mut out: Vec<crate::model::llm::ImagePart> = Vec::new();
    for row in rows.iter().rev() {
        if row.role != "user" {
            continue;
        }
        for img in images_of(row) {
            if out.len() >= MAX_CONTEXT_IMAGES {
                return out;
            }
            out.push(img);
        }
    }
    out
}

/// 从一行历史里解出随消息的图片。
///
/// 解析失败 / 空数组都返回空：图是**加成**，不是前提——一块坏数据不得把整段上下文带挂掉
/// （那会让「优化指令」直接报错，而用户什么都没做错）。
pub(super) fn images_of(row: &ContextRow) -> Vec<crate::model::llm::ImagePart> {
    let Some(raw) = row.images.as_deref() else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<crate::model::llm::ImagePart>>(raw).unwrap_or_default()
}

/// 把一条用户输入渲染成一行；有图时**点名数量**。
///
/// 为什么文字里也要提图：图片本体是作为独立 `image_url` 块发过去的，而文本里的
/// 「（附 2 张图片）」让模型把「那一块图」与「这句话」关联起来——否则在长上下文里
/// 它可能只看文字、完全忽略图。纯图无正文时写成「（只有图片）」，与
/// `llm::http::IMAGE_ONLY_HINT` 同一口径。
pub(super) fn render_user_input(row: &ContextRow) -> Option<String> {
    let body = row.content.trim();
    let n = images_of(row).len();
    if body.is_empty() && n == 0 {
        return None;
    }
    let mut text = if body.is_empty() {
        "（只有图片）".to_string()
    } else {
        crate::platform::text::truncate_chars(body, PER_ITEM_CHARS)
    };
    if n > 0 {
        text.push_str(&format!("（附 {n} 张图片）"));
    }
    Some(text)
}

/// 把一次提问 + 它的结果压成一行「问 → 答」。
///
/// 为什么两者都要：只留问题会让改写器以为「用户被问了但没答」（于是又去猜），
/// 只留答案会丢掉「这是在选什么」。答案为空（还挂着 / 被拒）时如实写成
/// 「（未作答）」，与 [`crate::engine::ask::render_answer`] 的三档结局口径一致。
pub(super) fn render_ask_pair(args: Option<&str>, result: Option<&str>) -> Option<String> {
    let q = args
        .and_then(|a| serde_json::from_str::<serde_json::Value>(a).ok())
        .and_then(|v| {
            let qs = v.get("questions")?.as_array()?;
            let mut parts: Vec<String> = Vec::new();
            for q in qs.iter().take(2) {
                if let Some(text) = q.get("question").and_then(|x| x.as_str()) {
                    parts.push(text.trim().to_string());
                }
            }
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("；"))
            }
        })?;
    let a = result
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| crate::platform::text::truncate_chars(r, PER_ITEM_CHARS))
        .unwrap_or_else(|| "（未作答）".to_string());
    Some(format!("{q} ⇒ {a}"))
}

/// 把一次 `finish_task` 的产物（blocks 或正文）压成一行结论摘要。
///
/// 只取**块里的第一段可用文字**或正文：结论卡可能有十几个块，全带上就等于把上一轮的
/// 交付物整份塞进上下文——那样这段预算会被一轮吃掉，最近几轮反而看不见。
pub(super) fn render_finish(args: Option<&str>) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(args?).ok()?;
    if let Some(blocks) = v.get("blocks").and_then(|b| b.as_array()) {
        for b in blocks {
            for key in ["v", "title"] {
                if let Some(s) = b.get(key).and_then(|x| x.as_str()) {
                    let s = s.trim();
                    if !s.is_empty() {
                        return Some(s.to_string());
                    }
                }
            }
        }
    }
    for key in ["text", "summary", "content"] {
        if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
            let s = s.trim();
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}
