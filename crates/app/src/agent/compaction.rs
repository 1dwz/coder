//! 上下文压缩与裁剪：LLM 摘要、降级硬裁、以及压缩后的消息/id 表重建。
//!
//! 从 `agent/mod.rs` 抽出。这是**一整套自洽的上下文治理层**，与 agent 的轮次编排
//! 正交：轮次循环只调用 `try_recover` / `degrade_trim` / `apply_compaction`，
//! 不关心它们内部的摘要提示词、替换语义与 id 表几何。
//!
//! 三条关键不变量（改动时务必保持）：
//! 1. **替换语义**：压缩不是删除历史，而是把被取代的行标 `superseded_by`；
//!    `load_history` 只返回 `superseded_by IS NULL` 的行——重启重建得到的正是
//!    [摘要 + 保留尾部]，不会「全量旧消息 + 摘要」双重膨胀。
//! 2. **`messages` 与 `msg_ids` 严格等长**：压缩落库要把「被替换的后缀区间（位置）」
//!    翻译成真实 DB 行 id，靠的就是这份对齐；`rebuild_ids_after_compaction` 负责维持。
//! 3. **摘要检查点插在 system 之后**：代表被裁掉的早期上下文，时序不能颠倒。

use super::ChatEvent;
use crate::context::{self, CompactionConfig};
use crate::llm::{ChatMessage, LlmConfig, LlmError, ToolSchema};
use crate::runs::RunSink;
use crate::state::{AppState, SharedState};
/// 溢出/中断恢复：按 [`LlmError::recovery`] 决定「强制压缩后重试」「原样重试一次」还是放弃。
/// 返回 true 表示已恢复可重试；false 表示恢复次数已用尽（或本就不该恢复），错误已上报应终止。
///
/// **两档错误各自独立配额**（`budget`，不是单个 bool）：这是实测逼出来的修正。
/// 旧实现共用一份 `recovered_once`，而它被两种性质完全不同的故障先后消耗：
/// - `Compact`：上下文溢出（必须压缩，重代价）
/// - `RetryAsIs`：网络/超时/限流/5xx（原样重试，零代价）
///
/// 于是「一次网络抖动」会把真溢出的那份配额吃掉：紧接着溢出时报
/// `recovered_once` 已置位 → 直接以 error 终止任务，**而它本可以压缩后继续**。
/// 反之亦然（先溢出再抖动）——两个方向都是功能退化。
///
/// 分档依据是 [`crate::llm::Recovery`] 已经给出的分类，因此不需要新增判据：
/// `Compact` 与 `RetryAsIs` 本就是两个不同的处置动作，各自一次是自然语义。
// 与 stream_round 同一批上下文 + 触发恢复的错误；理由同上。
#[allow(clippy::too_many_arguments)]
pub(super) async fn try_recover(
    state: &SharedState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    schemas: &[ToolSchema],
    sink: &RunSink,
    budget: &mut RecoveryBudget,
    e: &LlmError,
) -> bool {
    // 判据来自错误分类本身，而不是「拿到错误就压缩」。旧实现无条件强制压缩：一次 401
    // （key 填错）会先压缩、压缩调用同样 401 失败、于是降级成**落库的硬裁剪**，再把原请求
    // 重试一次仍 401 —— 会话的活动上下文被永久改掉，而故障一模一样。
    match e.recovery() {
        crate::llm::Recovery::GiveUp => {
            tracing::warn!(run = %sink.run_id(), "LLM 调用失败且压缩救不了（{e}），如实报错");
            let _ = sink.emit(&ChatEvent::error(format!("LLM 调用失败: {e}")));
            false
        }
        crate::llm::Recovery::Compact => {
            if budget.compact_used {
                let _ = sink.emit(&ChatEvent::error(format!("LLM 调用失败: {e}")));
                return false;
            }
            budget.compact_used = true;
            tracing::warn!("上下文溢出（{e}），执行强制压缩后重试（仅此一次）");
            force_compact(state, cfg, session_id, messages, msg_ids, schemas, sink).await;
            true
        }
        crate::llm::Recovery::RetryAsIs => {
            if budget.retry_used {
                let _ = sink.emit(&ChatEvent::error(format!("LLM 调用失败: {e}")));
                return false;
            }
            budget.retry_used = true;
            // 瞬时故障（网络/超时/限流/5xx）：原样再试一次就够，压缩既帮不上忙还会动库。
            tracing::warn!("上游瞬时故障（{e}），不压缩上下文、原样重试一次");
            true
        }
    }
}

/// 一轮对话内的**恢复配额**：两档各自一次，另加「流中断续写」的独立计数。
///
/// 为何不合成一个计数器：两者的代价与后果不同（压缩会**落库改历史**，原样重试不会），
/// 共用一件会让一个便宜的动作吃掉贵动作的机会（详见 [`try_recover`]）。
///
/// `stream_continues` 单独计量而不并入 `retry_used`：流中断（无结束信号）与
/// 网络/限流/5xx 是不同的故障面——一次网关掐断不该把「抖动重试」的配额吃掉，
/// 反之亦然；两者的处置也不同（有半截输出时只能续写，见 `agent::STREAM_BREAK_HINT`）。
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RecoveryBudget {
    /// 「强制压缩后重试」是否已用过（`Recovery::Compact`）
    pub compact_used: bool,
    /// 「原样重试」是否已用过（`Recovery::RetryAsIs`）
    pub retry_used: bool,
    /// 已用掉的「流中断后续写」次数（上限 `agent::MAX_STREAM_CONTINUES`）
    pub stream_continues: u32,
}

/// 强制压缩（忽略阈值判断）：LLM 摘要压缩成功后按替换语义入库；
/// 失败 / 无可压缩内容时降级为硬裁剪（`trim_hard_report`，同样落库，见 [`degrade_trim`]）。
pub(super) async fn force_compact(
    state: &AppState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    schemas: &[ToolSchema],
    sink: &RunSink,
) {
    match compact_with_llm(state, cfg, messages, schemas).await {
        Ok(res) if res.dropped_count > 0 => {
            if !apply_compaction(state, session_id, &res, sink, messages, msg_ids) {
                // 落库失败 / id 表不等长：内存与库必须保持原样，改走硬裁（它也落库）。
                tracing::warn!("压缩未能提交，降级为硬裁剪");
                degrade_trim(state, session_id, cfg, sink, messages, msg_ids);
            }
        }
        // 无可压缩内容（单组超大等）
        Ok(_) => degrade_trim(state, session_id, cfg, sink, messages, msg_ids),
        Err(e) => {
            tracing::warn!("强制压缩失败，降级为硬裁剪: {e:#}");
            degrade_trim(state, session_id, cfg, sink, messages, msg_ids);
        }
    }
}

/// 压缩降级：按上下文窗口硬裁剪；窗口未设置（0）时按近期预算（keep_recent_tokens）兜底。
///
/// 硬裁剪同样按**替换语义落库**：把被丢弃的历史行标记 `superseded_by`（指向本条降级检查点），
/// 否则重启后全量旧消息会连同裁剪结果一起重建，压缩等于白做。
pub(super) fn degrade_trim(
    state: &AppState,
    session_id: &str,
    cfg: &LlmConfig,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    let window = if cfg.context_window > 0 {
        cfg.context_window
    } else {
        // 硬裁剪预算 = window * 3/4，反推 window 使预算 ≈ keep_recent_tokens
        let kr = CompactionConfig::default().keep_recent_tokens;
        kr + kr / 3
    };
    let (trimmed, dropped) = context::trim_hard_report(messages, window);
    if dropped > 0 {
        apply_hard_trim(state, session_id, trimmed, dropped, sink, messages, msg_ids);
    } else {
        *messages = trimmed;
    }
}

/// 用 LLM 执行一次上下文压缩（前缀复用：回放原 system + 原 tools + 被压缩区域原样消息，
/// 末尾追加压缩指令 user 消息，从而与最近一次对话请求共享最长前缀 → 命中上游前缀缓存）。
///
/// 摘要调用带**原样 tools**（保前缀对齐）但 `tool_choice` 缺省；`finish_reason == "length"`
/// 视为失败（fail-closed，由调用方降级硬裁剪），避免把被截断的半截摘要当成检查点。
pub(super) async fn compact_with_llm(
    state: &AppState,
    llm_cfg: &LlmConfig,
    messages: &[ChatMessage],
    schemas: &[ToolSchema],
) -> anyhow::Result<context::CompactionResult> {
    let http = state.http.clone();
    let cfg = llm_cfg.clone();
    // **不给自己设 token 上限**（与 `title` / `polish` 一致，2026-11-30 操作者要求）：直接透传
    // 模型配置的 `max_tokens`（`0` = 不写该字段，走上游默认）。
    //
    // 旧实现把它封顶 8192（前三次修的是「0.min(8192) == 0 等于没封顶」，方向恰好相反）。最后
    // 一次实测表明这个封顶的代价是真实的：摘要输出被截断 → `finish_reason=length` → 本函数
    // `bail!` → 压缩整次作废并降级到硬裁剪。封顶的初衷（防撑破窗口）由别的闸门守着：
    // 折叠后的长度仍受原对话本身的预算约束（`CompactionConfig`），而摘要永远比原文短。
    let summarize: context::SummarizeFn = Box::new(move |input: context::SummarizationInput| {
        Box::pin(async move {
            // 回放前缀与原对话请求共用同一份 tools（`input.tools`，由 context::compact
            // 从传入的 `schemas` 复制），这是命中上游前缀缓存的前提——见 context::compact 文档。
            let reply =
                crate::llm::chat_with_retry(&http, &cfg, &input.messages, &input.tools).await?;
            if reply.finish_reason.as_deref() == Some("length") {
                // 仍然保留：现在本地不再发 `max_tokens`，但**上游自己**也有默认上限。
                // 被上游默认值截断的半截摘要不能当检查点用。
                anyhow::bail!("摘要输出被上游的输出上限截断（finish_reason=length）");
            }
            reply
                .message
                .content
                .filter(|c| !c.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("摘要响应为空"))
        })
    });
    context::compact(messages, &CompactionConfig::default(), schemas, summarize).await
}

/// 压缩结果按**替换语义**落库（自动、溢出自恢复、手动三条路径**共用**的唯一入口）。
///
/// 为什么必须只有一处：检查点信封的字段集与「位置区间 → DB 行 id」的翻译是
/// 【持久化契约】——手写第二份就会漂移，而漂移要到「重启后重建历史」时才暴露
/// （表现为摘要看不见、或被取代的行又回到上下文）。
///
/// 返回 `Ok(None)` = 本次压缩没有可取代的区间（**什么都没改库**）；
/// `Err` = 落库失败（[`Db::apply_compaction`] 是单事务，失败即整体回滚，历史完好）。
/// 两者必须分开：自动路径两者都是「继续用内存里的压缩结果」，而手动路径要把
/// 失败如实告诉用户（他以为压了，实际什么都没变）。
///
/// `own_run` = 如果是**在跑的某个 run 自己**在压（自动压缩 / 硬裁剪），传它的 run id；
/// 手动压缩传 `None`（那就不允许会话里有任何活跃 run）。判据的完整理由住
/// [`Db::apply_compaction`]。
pub(super) fn commit_compaction(
    state: &AppState,
    session_id: &str,
    res: &context::CompactionResult,
    msg_ids: &[Option<i64>],
    own_run: Option<&str>,
) -> anyhow::Result<Option<i64>> {
    let Some((start, end)) = res.superseded_range else {
        return Ok(None);
    };
    // 位置区间 → DB 行 id（跳过 id 为 None 的 system / 临时提示 / 占位消息）
    let shadowed = shadowed_ids(msg_ids, start, end);
    state
        .db
        .apply_compaction(
            session_id,
            &checkpoint_envelope(res),
            &shadowed,
            res.dropped_count,
            res.tokens_before,
            res.tokens_after,
            own_run,
        )
        .map(Some)
}

/// 压缩结果按**替换语义**落库并同步内存消息表。
///
/// 步骤：
/// 1. 落库走 [`commit_compaction`]（与手动压缩共用）：`res.superseded_range` 是**位置区间**
///    （相对传入的 messages，含首部 system 偏移），用并行维护的 `msg_ids` 把它翻译成
///    真实 DB 行 id，只对「有 id 的行」打标记（system / 临时提示 / 历史占位消息 id 为 None，天然跳过）。
/// 2. 内存侧用 `res.messages` 替换，并重建与之等长的 `msg_ids`：
///    [None(system)] + 摘要行 id + 保留尾部的原 id（保留尾部是原序列后缀 → 位置对齐安全）。
/// 3. 广播 `Compacted` 事件，前端据此刷新消息列表（否则界面仍显示被压缩掉的历史）。
pub(super) fn apply_compaction(
    state: &AppState,
    session_id: &str,
    res: &context::CompactionResult,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    let Some((_, end)) = res.superseded_range else {
        // 没有可取代的区间：库里什么都没改，内存也不动。这算**成功**（无需降级），
        // 返回 false 会让调用方再硬裁一遍，把本来够小的上下文再砍一刀。
        return true;
    };
    // **先把「重建后的 id 表是否等长」验掉，再落库**（2026-11-17）。
    //
    // 顺序不可颠倒：`commit_compaction` 会真的把被压缩的行标 superseded。
    // 若等长检查放在它之后且失败，库里已是压缩态、内存仍是旧序列——两者分叉，
    // 下一轮会拿旧 msg_ids 去对应新的库内容（或者反过来）。
    //
    // 为什么不用 `debug_assert_eq!`：它在 release 构建里被编译掉，而这里错位的后果是
    // `shadowed_ids` 把**别的行**标成 superseded（丢历史、无从恢复）。
    // 当前实现（逐条 `push`）恒等长，所以这是**纵深防御**而非已知缺陷；
    // 代价几行代码，失去它的代价是静默丢用户历史。
    //
    // 校验用一个探针 summary_id（与真实落库无关，只用来跑一遍重建逻辑）。
    let probe = rebuild_ids_after_compaction(res, end, None, msg_ids);
    if probe.len() != res.messages.len() {
        tracing::error!(
            ids = probe.len(),
            messages = res.messages.len(),
            "压缩后 msg_ids 与 messages 不等长（不应发生）：放弃本次压缩，库与内存都保持原样"
        );
        return false;
    }

    // **落库失败就不应用内存**（2026-12 对抗审查第十五轮 P2）。
    //
    // 旧写法落库失败仍接着改 `messages`（只是 summary_id 为 None）：于是内存是压缩后、
    // 库里是压缩前——下一次 run 从库重建，历史「又全回来了」，模型看到的内容与上一轮
    // 看到的不一致，而日志里只有一行 error。返回 false，调用方降级为硬裁剪（那条路
    // 同样落库，失败了自己会报），两边至少不分叉。
    let summary_id = match commit_compaction(state, session_id, res, msg_ids, Some(sink.run_id())) {
        Ok(id) => id,
        Err(e) => {
            tracing::error!("压缩落库失败，放弃本次压缩（内存与库都保持原样）: {e:#}");
            return false;
        }
    };

    let new_ids = rebuild_ids_after_compaction(res, end, summary_id, msg_ids);
    *messages = res.messages.clone();
    *msg_ids = new_ids;

    let _ = sink.emit(&ChatEvent::Compacted {
        dropped_count: res.dropped_count,
        tokens_before: res.tokens_before,
        tokens_after: res.tokens_after,
        summary_id,
    });
    true
}

/// 检查点的**持久化信封**（JSON）。自动、溢出、手动三条压缩路径共用，见 [`commit_compaction`]。
///
/// 为什么不用纯文本：历史重建需要**逐字**的检查点（前缀对齐），UI 需要摘要正文与统计
/// （折叠了几条、token 变化），二者共存于一行 `role="summary"` 记录中。JSON 信封同时满足，
/// 且解析器对**历史检查点**做了宽容处理（纯文本 / 旧版 JSON 由 [`parse_summary_message`]
/// 兜底）——那一层不是为旧数据库保留的，而是为「同一实例里更早写下的检查点」服务。
/// 压缩结果的**持久化信封**（自动与手动压缩共用，见 [`commit_compaction`]）。
/// 硬裁剪降级路径（[`apply_hard_trim`]）也走本构造，因此字段集只在一处定义。
pub(super) fn checkpoint_envelope(res: &context::CompactionResult) -> String {
    serde_json::json!({
        "summary": res.summary,
        "checkpoint": context::make_summary_message_text(&res.summary),
        "tokens_before": res.tokens_before,
        "tokens_after": res.tokens_after,
        "dropped_count": res.dropped_count,
    })
    .to_string()
}

/// 位置区间 → DB 行 id 列表（跳过 id 为 `None` 的 system / 临时提示 / 占位消息）。
///
/// 压缩与硬裁剪两条落库路径共用：两者都是「把某个位置区间的历史标记 superseded」，
/// 只是区间来源不同（LLM 摘要给 `superseded_range`、硬裁剪按 `dropped` 前缀推算）。
fn shadowed_ids(msg_ids: &[Option<i64>], start: usize, end: usize) -> Vec<i64> {
    msg_ids
        .iter()
        .enumerate()
        .filter(|(i, id)| *i >= start && *i <= end && id.is_some())
        .filter_map(|(_, id)| *id)
        .collect()
}

/// 压缩后重建与 `res.messages` 等长的消息 id 表。
///
/// `res.messages` 的结构恒为 `[system?] + [summary] + kept`，其中 `kept` 是原始序列
/// `[end+1 ..]` 的**后缀切片**（压缩丢的永远是 body 前缀）。因此 kept 里第 `rank` 条消息
/// 的原始 id 就是 `original_ids[end + 1 + rank]`，位置对齐天然成立。
///
/// `system` 行没有 DB id（系统提示词每次动态生成），返回 `None`；
/// 摘要行是本次新插入的，返回 `Some(summary_id)`。
pub(crate) fn rebuild_ids_after_compaction(
    res: &context::CompactionResult,
    superseded_end: usize,
    summary_id: Option<i64>,
    original_ids: &[Option<i64>],
) -> Vec<Option<i64>> {
    let has_system = res.messages.first().is_some_and(|m| m.role == "system");
    let has_summary = res.summary_index.is_some();
    let kept_len = res
        .messages
        .len()
        .saturating_sub(usize::from(has_system) + usize::from(has_summary));
    let kept_start = res.messages.len().saturating_sub(kept_len);

    let mut out: Vec<Option<i64>> = Vec::with_capacity(res.messages.len());
    for (i, m) in res.messages.iter().enumerate() {
        if m.role == "system" {
            out.push(None);
        } else if Some(i) == res.summary_index {
            out.push(summary_id);
        } else {
            let rank = i.saturating_sub(kept_start);
            out.push(
                original_ids
                    .get(superseded_end + 1 + rank)
                    .copied()
                    .flatten(),
            );
        }
    }
    out
}

/// 硬裁剪（降级路径）按替换语义落库：插一条说明性检查点行 + 标记被丢弃的前缀行，
/// 并同步内存消息表（替换 `messages` 与 `msg_ids`，保证二者仍等长）。
///
/// 与 [`apply_compaction`] 的差别：没有 LLM 摘要，检查点内容是固定文案（明示这里发生过无摘要裁剪）。
pub(super) fn apply_hard_trim(
    state: &AppState,
    session_id: &str,
    mut trimmed: Vec<ChatMessage>,
    dropped: usize,
    sink: &RunSink,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) {
    // 被丢弃的是 body 前缀：位置区间 [system_len, system_len + dropped - 1]（首条 system 恒保留）
    let system_len = messages
        .first()
        .filter(|m| m.role == "system")
        .map(|_| 1usize)
        .unwrap_or(0);
    let start = system_len;
    let end = system_len + dropped - 1;
    let shadowed = shadowed_ids(msg_ids, start, end);

    let body = "（较早的对话因超出上下文预算被直接裁掉：此处未生成摘要，仅保留后续对话。\n\
                若需要早期细节，请让用户重新提供，或查阅会话原始记录。）";
    let summary_id = if shadowed.is_empty() {
        None
    } else {
        // 复用 `checkpoint_envelope` 的信封构造：字段集只在一处定义，
        // 将来给检查点加字段不会让硬裁剪路径产出旧格式（导致 parse_summary_message
        // 需要兼容更多历史版本）。硬裁剪无 tokens 估算，两个 token 字段填 0。
        let envelope = context::CompactionResult {
            messages: Vec::new(),
            summary: body.to_string(),
            tokens_before: 0,
            tokens_after: 0,
            dropped_count: dropped,
            summary_index: None,
            superseded_range: None,
        };
        let text = checkpoint_envelope(&envelope);
        match state.db.apply_compaction(
            session_id,
            &text,
            &shadowed,
            dropped,
            0,
            0,
            Some(sink.run_id()),
        ) {
            Ok(id) => Some(id),
            Err(e) => {
                tracing::error!("硬裁剪落库失败（内存仍按裁剪结果继续）: {e:#}");
                None
            }
        }
    };

    // 内存消息表同步插入检查点消息（role=user，与 LLM 摘要路径的 make_summary_message 同构）。
    // 旧实现只往 new_ids 加摘要槽位、不往 trimmed 插消息 → messages 与 msg_ids 错位一位：
    // debug 断言 panic（任务卡 running）、release 静默错位（下一次压缩把错误行标记 superseded）。
    if summary_id.is_some() {
        trimmed.insert(
            system_len,
            ChatMessage::text("user", context::make_summary_message_text(body)),
        );
    }

    // 重建 msg_ids 对齐 trimmed：保留尾部的原 id 是 msg_ids 的后缀（裁剪丢的是前缀）
    let kept_len = trimmed
        .len()
        .saturating_sub(system_len + usize::from(summary_id.is_some()));
    let mut new_ids: Vec<Option<i64>> = Vec::with_capacity(trimmed.len());
    if system_len == 1 {
        new_ids.push(None); // system
    }
    if let Some(sid) = summary_id {
        new_ids.push(Some(sid)); // 降级检查点
    }
    new_ids.extend_from_slice(&msg_ids[msg_ids.len().saturating_sub(kept_len)..]);
    // **不做 `debug_assert_eq!`**（2026-11-17，与 `apply_compaction` 同一处置）：
    // release 下它被编译掉，而上面的 `apply_compaction` **已经改了库**——
    // 此刻等长不成立的话，库是裁剪态、内存是旧序列，下一轮把错误行标 superseded。
    // 这里的兜底只能是「不复位内存」：那会让内存与库分叉，比错位更糟；
    // 所以改成**报警 + 按已落库的结果复位**，并明确写出这一轮的历史已按裁剪处理。
    // （`new_ids` 的构造形状保证恒等长；这条是纵深防御。）
    if new_ids.len() != trimmed.len() {
        tracing::error!(
            ids = new_ids.len(),
            messages = trimmed.len(),
            "硬裁剪后 msg_ids 与 messages 不等长（不应发生）：仍按新序列复位，避免与已落库状态分叉"
        );
    }

    *messages = trimmed;
    *msg_ids = new_ids;

    if summary_id.is_some() {
        let _ = sink.emit(&ChatEvent::Compacted {
            dropped_count: dropped,
            tokens_before: 0,
            tokens_after: 0,
            summary_id,
        });
    }
}
