//! 手动压缩上下文：把「等它自己涨到阈值才压」变成一个用户可主动按下的动作。
//!
//! ## 为什么要有这一层，而不是复用 `run_exec` 里的那套
//!
//! 自动压缩只在**一次 LLM 调用之前**按阈值触发（`context::needs_compaction`），
//! 而用户完全有理由在不发任务的时刻压缩：任务刚结束、上下文已经涨上去但这一轮
//! 不打算继续；或者明知接下来要读一大堆文件，先把旧对话收起来。
//! 走 `run_exec` 意味着必须提交一个新任务才能触发压缩——那是把副作用（再跑一轮
//! agent、可能改文件）当成「整理上下文」的代价，不成立。
//!
//! ## 与自动路径共用实现，不另写一套
//!
//! 摘要调用与落库分别复用 [`compact_with_llm`] 与 [`commit_compaction`]（自动压缩、
//! 溢出自恢复走的就是同一条链路），因此手动压缩产生的检查点与自动的**逐字节同构**
//! （同一信封、同一 `role="summary"` 行、同一 `superseded_by` 标记），下次
//! `load_history` 重建时无法也无需区分来源。出现第二套压缩实现是这里最容易腐烂的
//! 方式：两条路径的检查点形状会漂移，而漂移只在「重启后重建历史」时才暴露。
//!
//! ## 三条必须守住的边界
//!
//! 1. **会话正在跑时不许压**：agent 手里握着一份内存 `messages`/`msg_ids`，此刻在库里
//!    标记 superseded 会让那份内存与 DB 分叉（下一轮把已取代的行又发一遍）。判据用
//!    `Db::session_has_active_run`，**不依赖内存注册表**——LAN 上另一台设备也能提交任务。
//! 2. **压不动时如实返回 `compacted=false` + 原因**，不静默成功、也不降级硬裁剪。
//!    自动路径「压不动就硬裁剪兜底」是对的（它必须继续发请求），手动路径照搬就成了
//!    「用户点一下按钮，早期对话被无声删掉」——那是丢数据，不是压缩。
//! 3. **摘要调用失败时不改库**。[`commit_compaction`] 只在拿到有效摘要后才调用，
//!    而 `Db::apply_compaction` 是单事务（失败即整体回滚）。半途而废的压缩
//!    （历史已标记取代、摘要没写进去）等于直接丢历史，比不压坏得多。

use super::compaction::{commit_compaction, compact_with_llm};
use super::{build_round_tools, build_system_prompt, capability_now};
use crate::context::{self, CompactionConfig};
use crate::llm::{ChatMessage, LlmConfig, ToolSchema};
use crate::state::SharedState;

/// 一次手动压缩的结果（路由层据此给前端不同文案）。
#[derive(Debug, Clone)]
pub struct Outcome {
    /// 是否真的产生了检查点（`false` = 没什么可压，库里什么都没改）
    pub compacted: bool,
    /// 被取代（折叠）的历史行数
    pub dropped_count: usize,
    /// 压缩前后的估算 token（前端顶栏据此立刻反映变化，不必等下一次 usage 事件）
    pub tokens_before: u64,
    pub tokens_after: u64,
    /// 新检查点消息 id（未产生检查点时 None）
    pub summary_id: Option<i64>,
    /// 未压缩时的人话原因（直接给前端显示）
    pub reason: Option<String>,
}

/// 手动压缩某会话的上下文。
///
/// `Err` = **真的失败**（会话不存在、有任务在跑、未配置模型、摘要调用失败、落库失败），
/// 调用方把原因显示给用户；`Ok(compacted=false)` 不是失败，是「没什么可压」。
pub async fn compact_session(state: &SharedState, session_id: &str) -> anyhow::Result<Outcome> {
    let session = state
        .db
        .get_session(session_id)?
        .ok_or_else(|| anyhow::anyhow!("会话不存在"))?;
    // 活跃任务期间禁止（见模块文档第 1 条边界）。
    if state.db.session_has_active_run(session_id)? {
        anyhow::bail!("该会话有任务正在执行，等它结束（或先取消）再压缩上下文");
    }

    let (mut messages, mut msg_ids) = rebuild_visible(state, session_id, &session.cwd).await;
    // 修复「有 tool_calls 无结果」的历史缺口（会话被中断过就会留下）：上游会按块校验
    // 并 400 拒收，而摘要请求回放的就是这份历史。
    //
    // **只在内存里补**（`heal_orphan_tool_calls` 不写库）：手动压缩不该往历史里塞占位行——
    // 那是用户没要求的写入；库里那份由 `GET messages` 那条路径负责落盘。
    super::heal_orphan_tool_calls(&mut messages, &mut msg_ids);
    let before = context::est_total_tokens(&messages);
    // 只有 system 一条：这个会话还没有任何可压的内容（连摘要的输入都凑不出来）。
    //
    // **必须排在解析模型之前**：反过来的话，一个还没有对话内容的会话会先撞上
    // 「未配置可用的模型，无法生成摘要」，用户于是跑去配模型——而这跟他按的按钮毫无关系
    // （空会话配好模型照样压不动）。先说清真正的原因，再谈别的先决条件。
    if messages.len() <= 1 {
        return Ok(empty_outcome(before, "这个会话还没有可压缩的对话内容"));
    }

    let llm_cfg = llm_config_for(state, session_id)?;

    let schemas = round_schemas(state, &session.cwd).await;
    let res = compact_with_llm(state, &llm_cfg, &messages, &schemas).await?;
    if res.dropped_count == 0 || res.superseded_range.is_none() {
        return Ok(empty_outcome(
            before,
            "早期对话是一个不可拆分的整体（最近一组必须完整保留），压不动",
        ));
    }
    // 落库：与自动路径同一个入口（单事务，失败即回滚，历史完好）。
    let summary_id = match commit_compaction(state, session_id, &res, &msg_ids) {
        Ok(id) => id,
        Err(e) => {
            tracing::error!(session = %session_id, "手动压缩落库失败: {e:#}");
            // 不引入 `anyhow::Context`（`Context` 与本模块的 `context` 同名易混），
            // 直接造一条新错误：原文附在后面，日志与界面都能看到。
            return Err(anyhow::anyhow!(
                "压缩结果落库失败（会话历史未被改动，可稍后重试）：{e:#}"
            ));
        }
    };
    let Some(summary_id) = summary_id else {
        // 上面已判过 `superseded_range`，这里只可能是区间为空导致未写库。
        return Ok(empty_outcome(before, "没有可被摘要取代的历史区间"));
    };
    tracing::info!(
        session = %session_id,
        dropped = res.dropped_count,
        before = res.tokens_before,
        after = res.tokens_after,
        "手动压缩上下文已完成"
    );
    Ok(Outcome {
        compacted: true,
        dropped_count: res.dropped_count,
        tokens_before: res.tokens_before,
        tokens_after: res.tokens_after,
        summary_id: Some(summary_id),
        reason: None,
    })
}

/// 压缩预览：这次点下去大概是什么情况（前端据此决定按钮该不该亮、怎么说）。
///
/// 只估算、不写入。判据与自动触发共用 [`context::needs_compaction`] 与同一份
/// [`CompactionConfig`]，因此「提示说可以压」与「按下去真的压得动」不会各说一套。
pub async fn preview(state: &SharedState, session_id: &str) -> anyhow::Result<serde_json::Value> {
    let Some(session) = state.db.get_session(session_id)? else {
        anyhow::bail!("会话不存在");
    };
    let window = crate::settings::active_model_for_session(&state.db, Some(session_id))
        .map(|m| m.context_window)
        .unwrap_or(0);
    let (messages, _) = rebuild_visible(state, session_id, &session.cwd).await;
    let total = context::est_total_tokens(&messages);
    let cfg = CompactionConfig::default();
    let needs = context::needs_compaction(&messages, window, &cfg);
    Ok(serde_json::json!({
        // 估算值（与发给模型的那份同一口径），不是上游真实 usage
        "est_tokens": total,
        "context_window": window,
        // 是否已到自动触发的阈值：没到也**可以**手动压（这正是本功能的价值），
        // 所以它是「状态说明」而不是「按钮启用条件」。
        "auto_threshold_reached": needs,
        "message_count": messages.len().saturating_sub(1),
        "active_run": state.db.session_has_active_run(session_id)?,
    }))
}

/// 「什么都没压」的统一出口：token 前后相同、无检查点、带原因。
fn empty_outcome(tokens: u64, reason: &str) -> Outcome {
    Outcome {
        compacted: false,
        dropped_count: 0,
        tokens_before: tokens,
        tokens_after: tokens,
        summary_id: None,
        reason: Some(reason.to_string()),
    }
}

/// 该会话当前的 LLM 配置（与主对话同一条解析链：会话级模型 → 默认模型）。
fn llm_config_for(state: &SharedState, session_id: &str) -> anyhow::Result<LlmConfig> {
    let cfg = crate::settings::active_model_for_session(&state.db, Some(session_id))
        .ok_or_else(|| anyhow::anyhow!("未配置可用的模型，无法生成摘要"))?;
    // 思考计划要在字段被 move 进 LlmConfig **之前**算（与 `agent::load_llm_config` 同一顺序）。
    let thinking = crate::thinking::Plan::from_model(&cfg);
    Ok(LlmConfig {
        base_url: cfg.base_url,
        api_key: cfg.api_key,
        model: cfg.model,
        context_window: cfg.context_window,
        max_tokens: cfg.max_tokens,
        vision: cfg.vision,
        thinking,
        // 会话粘性：与主对话同一个会话 id，摘要请求才会命中同一条上游前缀缓存。
        session_id: session_id.to_string(),
    })
}

/// 本轮真实下发的工具 schema（摘要请求要与之共享前缀才命中上游缓存）。
///
/// 手动压缩发生在轮边界（无活跃任务），取当前装配结果即可，无需还原历史某一轮的原样。
async fn round_schemas(state: &SharedState, cwd: &str) -> std::sync::Arc<Vec<ToolSchema>> {
    let mode = capability_now(cwd, crate::run_mode::RunMode::Default);
    // 摘要请求与主对话共享前缀才命中上游缓存；这里按「非 goal 轮」装配即可——
    // 手动压缩发生在轮边界，且 finish_goal 的存在与否不影响摘要本身。
    build_round_tools(state, cwd, true, &mode, crate::goal::GoalRound::None, None).await
}

/// 由 DB 历史重建 `[system, 检查点…, 正文…]`，并返回与之等长的 DB 行 id 表。
///
/// 与 `run_exec` 的 `rebuild_messages_from_history` 同构，但刻意**少三件事**：
/// 不注入上下文段（库里已有，重复注入会多出一条假消息）、不归位夹层/不补占位
/// （那是为了发给上游必须配对完整；摘要只在被压缩区域上回放，区域边界由
/// `context::compact` 保证组完整）、不恢复子代理结果（已落库的 tool 结果本身就是历史）。
///
/// 少做这些是安全的：手动压缩不向模型发出与对话等价的请求，只需要一个可回放的
/// 前缀；多做反而会在库里造出占位行。
async fn rebuild_visible(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
) -> (Vec<ChatMessage>, Vec<Option<i64>>) {
    let history = state.db.load_history(session_id).unwrap_or_default();
    // 摘要请求的 system 与主对话**同源**：模型事实取该会话生效的那份配置（与 `llm_config_for`
    // 和 `preview` 同一个取值口径 `active_model_for_session`，不另立一套解析）。
    let model_identity = crate::settings::active_model_for_session(&state.db, Some(session_id))
        .map(|m| m.identity());
    let (system_text, _context_text) = build_system_prompt(
        cwd,
        state,
        true,
        &crate::run_mode::RunMode::Default,
        model_identity.as_ref(),
        None,
    )
    .await;
    let mut messages = vec![ChatMessage {
        role: "system".into(),
        content: Some(system_text),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
    }];
    let mut ids: Vec<Option<i64>> = vec![None];
    for m in &history {
        let cm = match m.role.as_str() {
            "summary" => super::parse_summary_message(m),
            "user" => Some(ChatMessage {
                role: "user".into(),
                content: m.content.clone(),
                tool_calls: None,
                tool_call_id: None,
                // 图片随消息带上：摘要请求回放的是同一份前缀，去掉图片会让多模态
                // 消息与真实请求不一致（上游按内容哈希缓存时整段落空）。
                images: super::parse_message_images(m.images.as_deref()),
            }),
            "assistant" => Some(ChatMessage {
                role: "assistant".into(),
                content: m.content.clone(),
                tool_calls: m
                    .tool_calls
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok()),
                tool_call_id: None,
                images: Vec::new(),
            }),
            "tool" => Some(ChatMessage {
                role: "tool".into(),
                content: m.tool_result.clone(),
                tool_calls: None,
                tool_call_id: m.tool_call_id.clone(),
                images: Vec::new(),
            }),
            _ => None,
        };
        if let Some(cm) = cm {
            messages.push(cm);
            ids.push(Some(m.id));
        }
    }
    debug_assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");
    (messages, ids)
}
