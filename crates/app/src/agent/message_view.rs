//! 消息行的**呈现意图**（服务端权威）：这一行该折叠、该隐去、该用哪种工具卡。
//!
//! # 为什么这份判据必须住在服务端
//!
//! 三个事实原先都由前端从消息内容反推（`cut.ts::decorateProcessText` /
//! `decorateConclusionEcho` / `toolview/index.ts::normalizeToolName`），各自都留下过
//! 实测缺陷：
//!
//! - **过程叙述折叠**：判据是「以成功的 `finish_task` 为锚点往回走，不跨工具轮」。
//!   放宽成「上一条 user 为止」实测误标 38 行；收紧成「只认紧邻纯文本」一条都折不到；
//!   曾按「回合内除最后一条全折」实现，真实长会话 280 条正文里折了 264 条（91.9%），
//!   用户看到的是「有两种字体大小 / 刷新后变小了」。
//! - **结论回声**：后端 `persist_finish_summary` 会另落一条与前文逐字相同的 assistant 行；
//!   前端按 `content` 全等去猜哪一条该藏，猜错就是把用户该读的正文藏起来（或重复显示）。
//! - **工具卡片**：前端把模型幻觉出的 `read-file` / `Read_File` 再归一化一遍，
//!   与后端的 `normalize_fs_tool_name` 是同一个判据的两份实现。
//!
//! 三者的共同点是**判断依据全在服务端**（哪些行是同一回合、哪条是收尾行、工具最终叫什么），
//! 客户端只是缺一个声明。把判据留在这里意味着：新增一个客户端不必各写一遍，
//! 也不会出现「前端说是过程叙述、后端另有一份说法」的分叉。
//!
//! # 为什么是**读时投影**而不是写时落库
//!
//! 这三个意图都是**当前可见行集合**的函数，不是消息自身的属性：
//！
//! - 压缩把一段历史标 `superseded_by` 之后，可见集变了 —— 写死的 `folded` 标记会留在
//!   已经被折叠掉的行上，而那行对应的收尾卡片已经不在视图里；
//! - `list_messages` 支持 `include_superseded`，同一份数据会以两种可见集返回，
//!   落库标记无法同时正确；
//! - 历史会话在本次改动**之前**就已经存在，落库方案要么给旧库补迁移、要么旧会话永久失去折叠。
//!
//! 读时投影天然对齐这三种情况：算的永远是「这次要下发的这批行」，与前端渲染的是同一批。
//! 代价是每次 `GET /messages` 多一次 O(n) 扫描（n = 本会话行数，实测最大 2000 量级），
//! 而锚点是其中的收尾行（一个会话实测 1~3 条），实际是 O(n × 收尾行数)。
//!
//! # 与 `block_persisted` 的分工
//!
//! `block_persisted` 声明的是「live 块 ↔ 历史行」的对应，那件事**只有在落库那一刻**才知道，
//! 所以它必须是写时事件。本模块声明的是「历史行该怎么呈现」，那是纯函数 ——
//! 两者的判据来源不同，因此机制也不同，不要为了「统一」把它们并成一条路。

use crate::db::Message;

/// 一条消息的呈现意图。三个键的语义互不重叠，**任一为默认值时省略**。
///
/// 字段是**声明**而不是建议：客户端拿到 `folded: true` 就直接折叠，不得再自行判断
/// 「这一行看着像不像过程叙述」——那正是本次要消灭的第二份判据。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RenderIntent {
    /// 工具行的展示器键（`read_file` / `mcp__server__tool` …）。
    ///
    /// 这是**归一化之后**的名字：模型写成 `Read-File` / `read_file_tool` 也解析成
    /// `read_file`，客户端直接拿去查自己的展示器表，不再做任何字符串处理。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// 这一行是**过程叙述**（同一个回合里、成功收尾之前的交代），渲染成一行摘要。
    #[serde(skip_serializing_if = "is_false")]
    pub folded: bool,
    /// 这一行是**结论回声**：内容与紧随其前的结论卡正文逐字相同，渲染层不显示它。
    #[serde(skip_serializing_if = "is_false")]
    pub echo: bool,
}

/// `bool` 的 `skip_serializing_if` 判据（serde 只接受函数路径，不认闭包）。
fn is_false(b: &bool) -> bool {
    !*b
}

/// 给一批消息逐行算出呈现意图。返回值与入参**等长且同序**（N 个入参对 N 个意图）。
///
/// `None` 表示「这一行没有任何呈现意图」，序列化时整段 `render` 键都不出现——
/// 客户端据此走普通渲染，而不是去读一堆 `false`。
pub(crate) fn intents(messages: &[Message]) -> Vec<Option<RenderIntent>> {
    let mut out: Vec<Option<RenderIntent>> = vec![None; messages.len()];

    // ① 工具行：展示器键。外部工具（`mcp__` / `ex__`）原样保留——归一化只认内置工具，
    //    把远端工具名套到某个内置工具上会让它渲染成一张错误的卡。
    for (i, m) in messages.iter().enumerate() {
        if m.role != "tool" {
            continue;
        }
        let Some(name) = m.tool_name.as_deref() else {
            continue;
        };
        out[i].get_or_insert_with(Default::default).view = Some(presenter_key(name));
    }

    // ② 折叠与回声：每一次**成功的收尾**各自是一个锚点，分别往回 / 往前扫。
    //    一个会话实测 1~3 次收尾；只看最后一次时，前几次的正文不会被折。
    for (i, m) in messages.iter().enumerate() {
        let Some(body) = conclusion_body(m) else {
            continue;
        };
        fold_back(messages, i, &mut out);
        mark_echo(messages, i, &body, &mut out);
    }

    // ③ 三个键全空的意图没有信息量，整条丢掉（否则每行都会多一个 `"render": {}`）。
    for slot in &mut out {
        if slot.as_ref().is_some_and(|r| r == &RenderIntent::default()) {
            *slot = None;
        }
    }
    out
}

/// 把一批消息序列化成下发给前端的 JSON，并给有意图的行附上 `render` 键。
///
/// 为什么在这里做而不是给 [`Message`] 加一个 `#[serde(flatten)]` 字段：`Message` 是
/// **库行**类型（`db::storage` 与模型上下文重建都用它），呈现意图不是它的事实——
/// 加字段会让「持久化的东西」与「这次读出来怎么显示」混成一体，而后者随可见集变化。
pub(crate) fn annotate(messages: &[Message]) -> anyhow::Result<Vec<serde_json::Value>> {
    let intents = intents(messages);
    let mut out = Vec::with_capacity(messages.len());
    for (m, intent) in messages.iter().zip(intents) {
        let mut v = serde_json::to_value(m)?;
        if let Some(intent) = intent {
            v["render"] = serde_json::to_value(intent)?;
        }
        out.push(v);
    }
    Ok(out)
}

/// 工具名 → 展示器键（**唯一实现**，与执行期用的是同一套归一化）。
///
/// `resolve_builtin_tool` 覆盖协议工具（`finish_task` / `todo_write` / 目标工具 …）
/// 与容错名归一，`normalize_fs_tool_name` 覆盖 fs/shell 工具集。
/// 未识别的外部工具名由后者原样返回，因此这里不需要再判一次「是不是外部工具」。
fn presenter_key(name: &str) -> String {
    super::tool_names::resolve_builtin_tool(name)
        .map(str::to_string)
        .unwrap_or_else(|| super::tool_names::normalize_fs_tool_name(name))
}

/// 若这一行是**成功的收尾结果**，返回结论卡正文（已剥外层代码围栏、已 trim）。
///
/// 三档都要满足才算锚点，缺一条就会把「没有卡片承载文字」的行当成收尾：
/// 1. 角色是 `tool`、工具名归一化后是 `finish_task`；
/// 2. 结果 JSON 里 `ok` 与 `finished` **都为 true**（失败的收尾渲染成普通工具行）；
/// 3. `summary` 非空。
fn conclusion_body(m: &Message) -> Option<String> {
    if m.role != "tool" {
        return None;
    }
    let name = m.tool_name.as_deref()?;
    if presenter_key(name) != crate::finish::TOOL_NAME {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(m.tool_result.as_deref()?).ok()?;
    if v.get("ok").and_then(serde_json::Value::as_bool) != Some(true)
        || v.get("finished").and_then(serde_json::Value::as_bool) != Some(true)
    {
        return None;
    }
    let body = match v.get("summary") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let body = strip_outer_fence(&body).trim().to_string();
    (!body.is_empty()).then_some(body)
}

/// 从 `at`（一次成功收尾）往回走，把「本回合的过程叙述」标成 `folded`。
///
/// 四档处置（顺序即优先级，与实测口径一致）：
///
/// | 遇到的行 | 处置 |
/// |---|---|
/// | `tool` | 置 `crossed_tool`，继续 |
/// | `assistant` 正文为空（工具调用行 / 只思考轮） | 继续 |
/// | `assistant` 有正文且未跨工具轮 | **折叠** |
/// | `assistant` 有正文但已跨工具轮 | **停**（那是上一次交付，不是本次的过程叙述） |
/// | 其它角色（user / summary） | 停 |
/// | `system` | 跳过（不进渲染流，因此不构成边界） |
///
/// 「只思考无正文」的轮次**必须**跳过而不是折叠：折叠行渲染成
/// `<details><summary>{正文首行}</summary>`，正文为空时 summary 是空的——一个跑了 40 轮的
/// 会话会变成 40 条 18px 的空行（2026-11-22 操作者截图实测）。
fn fold_back(messages: &[Message], at: usize, out: &mut [Option<RenderIntent>]) {
    let mut crossed_tool = false;
    for j in (0..at).rev() {
        match messages[j].role.as_str() {
            "tool" => crossed_tool = true,
            // `system` 不进渲染流（`cut` 直接丢掉它），所以它既不是边界也看不见。
            "system" => {}
            "assistant" => {
                if messages[j]
                    .content
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                {
                    continue;
                }
                if crossed_tool {
                    break;
                }
                out[j].get_or_insert_with(Default::default).folded = true;
            }
            _ => break,
        }
    }
}

/// 从 `at` 往前扫，把与结论卡正文**逐字相同**的 assistant 行标成 `echo`。
///
/// 只有一条 assistant 行可能是回声（`persist_finish_summary` 落的那一条），但中间常隔着
/// 工具调用行（`assistant(tool_calls)` 与空的 assistant 行），所以不能只看紧邻那一条。
///
/// 判等**只认 trim 后全等**：不做前缀 / 相似度——猜错就是把用户该读的内容藏起来。
fn mark_echo(messages: &[Message], at: usize, body: &str, out: &mut [Option<RenderIntent>]) {
    for j in (at + 1)..messages.len() {
        match messages[j].role.as_str() {
            "tool" | "system" => continue,
            "assistant" => {
                let text = messages[j].content.as_deref().unwrap_or("").trim();
                if text.is_empty() {
                    continue;
                }
                if text != body {
                    break;
                }
                out[j].get_or_insert_with(Default::default).echo = true;
            }
            _ => break,
        }
    }
}

/// 剥掉**整体**包裹的 Markdown 围栏（首行 ` ```lang `、末行 ` ``` `）。
///
/// 模型常把结论整段包进围栏，而结论卡渲染的是剥壳后的正文；不剥壳就会「看着一样、
/// 判等不等」，回声漏藏。正文内部本来就有代码块时保持原样（那是内容，不是外壳）。
fn strip_outer_fence(s: &str) -> String {
    let t = s.trim();
    if !t.starts_with("```") {
        return t.to_string();
    }
    let Some(nl) = t.find('\n') else {
        return t.to_string();
    };
    let body = t[nl + 1..].trim_end();
    if !body.ends_with("```") {
        return t.to_string();
    }
    let inner = &body[..body.len() - 3];
    if inner.contains("```") {
        t.to_string()
    } else {
        inner.to_string()
    }
}

#[cfg(test)]
mod tests;
