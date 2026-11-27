//! 消息行的**呈现意图**（服务端权威）：这一行的工具名该用哪张卡。
//!
//! # 为什么这份判据必须住在服务端
//!
//! 工具卡片原先是前端把模型幻觉出的 `read-file` / `Read_File` 再归一化一遍，
//! 与后端的 `normalize_fs_tool_name` 是同一个判据的两份实现。判断依据全在服务端
//! （工具最终叫什么），客户端只是缺一个声明。把判据留在这里意味着：新增一个客户端
//! 不必各写一遍，也不会出现「前端说是这个工具、后端另有一份说法」的分叉。
//!
//! # 过程折叠与结论回声已删除（2026-11 操作者要求）
//!
//! 这里曾有两个意图：`folded`（把收尾前的正文折成一行）与 `echo`（藏掉与结论卡
//! 正文逐字相同的 assistant 行）。两者都建立在「结论卡会另存一份正文」这个前提上；
//! 删掉 `summary`、结论改由 `finish_task.blocks` 按 DSL 交付之后，正文就是正文、
//! 卡片就是卡片，没有任何一段内容需要被折起来或藏掉。
//!
//! 删除的是**判据与渲染**，不是历史数据：旧消息照常显示全文。
//!
//! # 为什么是**读时投影**而不是写时落库
//!
//! 展示器键是**当前可见行集合**的函数，不是消息自身的属性：同一份数据在
//! `include_superseded` 两种口径下都会下发，落库标记无法同时正确；历史会话在本次
//! 改动之前就已存在，落库方案要么补迁移、要么旧会话永久失去声明。读时投影天然对齐。
//!
//! # 与 `block_persisted` 的分工
//!
//! `block_persisted` 声明的是「live 块 ↔ 历史行」的对应，那件事**只有在落库那一刻**才知道，
//! 所以它必须是写时事件。本模块声明的是「历史行该怎么呈现」，那是纯函数 ——
//! 两者的判据来源不同，因此机制也不同，不要为了「统一」把它们并成一条路。

use crate::db::Message;

/// 一条消息的呈现意图。**任一为默认值时省略**。
///
/// 字段是**声明**而不是建议：客户端拿到 `view` 就直接查自己的展示器表，
/// 不得再自行对工具名做字符串处理——那正是本次要消灭的第二份判据。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RenderIntent {
    /// 工具行的展示器键（`read_file` / `mcp__server__tool` …）。
    ///
    /// 这是**归一化之后**的名字：模型写成 `Read-File` / `read_file_tool` 也解析成
    /// `read_file`，客户端直接拿去查自己的展示器表，不再做任何字符串处理。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
}

/// 给一批消息逐行算出呈现意图。返回值与入参**等长且同序**（N 个入参对 N 个意图）。
///
/// `None` 表示「这一行没有任何呈现意图」，序列化时整段 `render` 键都不出现——
/// 客户端据此走普通渲染。
pub(crate) fn intents(messages: &[Message]) -> Vec<Option<RenderIntent>> {
    let mut out: Vec<Option<RenderIntent>> = vec![None; messages.len()];
    // 工具行：展示器键。外部工具（`mcp__` / `ex__`）原样保留——归一化只认内置工具，
    // 把远端工具名套到某个内置工具上会让它渲染成一张错误的卡。
    for (i, m) in messages.iter().enumerate() {
        if m.role != "tool" {
            continue;
        }
        let Some(name) = m.tool_name.as_deref() else {
            continue;
        };
        out[i] = Some(RenderIntent {
            view: Some(presenter_key(name)),
        });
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
/// 未识别的外部工具名由后者原样返回，因此这里不需要再判一次「是不是外部工具」。
fn presenter_key(name: &str) -> String {
    super::tool_names::resolve_builtin_tool(name)
        .map(str::to_string)
        .unwrap_or_else(|| super::tool_names::normalize_fs_tool_name(name))
}

#[cfg(test)]
mod tests;
