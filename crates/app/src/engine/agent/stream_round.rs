//! 一轮流式 LLM 调用的折叠器（`stream_round`）：Delta 转发、断流分档、按错误分档的溢出自恢复
//!
//! 三段之间单向引用（主循环 → 工具轮 / 流式），因此只有被调方 `pub(super)`；
//! 对 `mod.rs` 的依赖走 `use super::*`。

use super::*;
use crate::engine::runs::RunSink;
use crate::model::llm::{ChatMessage, LlmConfig, LlmError, StreamEvent, TokenUsage, ToolSchema};
use crate::platform::state::SharedState;

// ---------------------------------------------------------------------------
// 流式 LLM 调用与溢出自恢复
// ---------------------------------------------------------------------------

/// 一轮流式调用的结果。
///
/// 为什么是结构体而不是元组：加入 `reasoning` 后元组会变成
/// `(ChatMessage, Option<String>, Option<TokenUsage>, Option<String>)` ——
/// 两个相邻的 `Option<String>`（`finish_reason` 与 `reasoning`）**类型完全相同**，
/// 调用点写反了编译器一声不响，症状是「finish_reason 变成一段思考文字」或
/// 「思考过程被当成结束原因」。命名后这类错误在编译期就不可能发生。
pub(super) struct RoundOutcome {
    /// 本轮折叠出的 assistant 消息（正文 + tool_calls）。
    pub message: ChatMessage,
    /// 结束原因；截断/断流时是哨兵值（见 [`INCOMPLETE_REASON`]）。
    pub finish_reason: Option<String>,
    /// 上游 usage；未返回时为 `None`（前端据此跳过本轮，不误报 0）。
    pub usage: Option<TokenUsage>,
    /// 本轮思考过程原文；模型没吐思考时为 `None`。
    ///
    /// 调用方必须把它随 assistant 消息一起落库——它只在流式期经 SSE 下发过，
    /// 不落库的话刷新后「思考过程」折叠块会永久消失。
    pub reasoning: Option<String>,
    /// 本轮**真的存在**的 live 块 id（懒创建：没吐正文就没有 `text` 块）。
    ///
    /// 调用方把本轮正文/思考落成 assistant 行之后，必须用
    /// [`ChatEvent::BlockPersisted`] 把它们原样回报给前端——前端靠这份声明把 live 块
    /// 换成历史行。**id 只能由 [`round_block_ids`] 生成**，两处各拼一次字符串就会漂移，
    /// 漂移的后果是前端永远留着一个「已落库却还在 live 里」的块（= 内容重复与错位）。
    pub blocks: Vec<String>,
}

/// 本轮两个 live 块的 id。
pub(super) struct RoundBlockIds {
    pub text: String,
    pub reasoning: String,
}

/// 一轮的两个块 id 的**唯一**构造点。
///
/// 为什么不就地 `format!` 两次：这两个 id 有两个消费者——`block_start`/`block_delta`
/// 的下发，与落库后的 [`ChatEvent::BlockPersisted`] 声明。两份拼接一旦漂移，前端就会
/// 永远保留一个「已落库却还在 live 里」的块，表现为内容重复或顺序错位。
///
/// `n` 取**本 run 的轮次序号**（[`RunSink::begin_round`]，同一轮内不变），因此思考块与正文块
/// 的序号相同——它们靠 id 前缀区分，不靠序号。
///
/// **不要再用「消息条数」当序号**（2026-12 复核的 P2）：块 id 的唯一性要求是「同一 run 内
/// 不重复」，而消息条数会被上下文压缩**拉低**，之后必然重新爬回某个旧值。那时新一轮会拿到
/// 旧 id，前端判据是「已有同 id 就复用该块」，于是新正文被追加进上一轮那个**已落库、
/// 已不在渲染集合里**的块——表现为「这一轮的正文一个字都不显示」（内容最终对，只是不流式，
/// 于是极易被当成网络慢）。轮次序号只增不减，与数组长度彻底解耦。
pub(super) fn round_block_ids(run_id: &str, n: u64) -> RoundBlockIds {
    RoundBlockIds {
        text: format!("run:{run_id}:text:{n}"),
        reasoning: format!("run:{run_id}:reasoning:{n}"),
    }
}

impl RoundBlockIds {
    /// 本轮**真的存在**的块：块是懒创建的，没吐正文就没有 `text` 块，
    /// 报一个不存在的块只会给前端一条指向空气的声明。
    ///
    /// `reasoning_emitted` 是「思考块**曾经开过**」（不限于内容非空）：只有空白字符的
    /// `reasoning_content` 会被 `reasoning_text_or_none` 归一成 `None` 不落库，但它那个
    /// live 块已经发过 `block_start`/`block_done`。不把 id 一并声明，那条空胶囊就永远
    /// 摘不掉，在界面上与历史行的「思考过程」并排出现两遍（2026-12-27 实测）。
    pub fn existing(&self, has_text: bool, reasoning_emitted: bool) -> Vec<String> {
        let mut ids = Vec::new();
        if has_text {
            ids.push(self.text.clone());
        }
        if reasoning_emitted {
            ids.push(self.reasoning.clone());
        }
        ids
    }
}

/// 一轮流式 LLM 调用：Delta 实时转发前端，折叠出最终 (ChatMessage, finish_reason, usage)（含 usage 日志与 Usage 事件）。
/// 建立阶段错误（chat_stream_with_retry 的可重试退避已耗尽）与流中断错误
/// 均走一次「按错误分档的恢复」（配额见 [`compaction::RecoveryBudget`]，两档各自一次）。
/// 返回 `None` 表示客户端已断开或错误已上报（调用方应终止循环）。
/// 上游未返回 usage 时第三个元素为 None（前端顶栏跳过本轮，不误报 0）。
///
/// # 流中断（无 `finish_reason` / `[DONE]`）的处理
///
/// 这是用户报的「输出一半截断」与「只输出思考内容」两类故障的根因：旧实现把
/// 连接关闭一律当正常结束，于是半截正文（或只有思考块的空正文）被当成
/// 「模型说完了」写进历史。现在按**已经收到了多少内容**分两种情形：
///
/// - **什么都没收到**：重发本轮流，零代价（已转发给前端的事件为空，重发不会双写）。
/// - **已收到部分输出**：**不能重发**——前半段已经逐 token 转发给前端并落了事件，
///   重发会让同一段文字在界面上再出现一遍（`block_delta` 是追加语义）。
///   因此把已收到的部分当本轮结果返回（`finish_reason` 打 [`INCOMPLETE_REASON`] 哨兵），
///   由调用方走「留下半截内容 + 追问续写」的处置。
///
/// 断流续写次数由调用方（`run_loop` 的 `continues_used`）统一计数：
/// 上游持续断流时必须有界（否则会在一轮里无声地打转）。
// 8 个参数是「一轮 LLM 调用所需的最小上下文」；抽成结构体只会把同一批借用
// （messages/msg_ids 需 &mut 共存）包一层，调用点反而更冗长，故保留扁平签名。
//
// `unused_assignments`：`close_reasoning!` 宏内的 `reasoning_open = false` 只在
// 宏最后一次展开后不再被读（宏展开内部的流程分析局限），该赋值是幂等所必需的。
#[allow(clippy::too_many_arguments, unused_assignments)]
pub(super) async fn stream_round(
    state: &SharedState,
    cfg: &LlmConfig,
    session_id: &str,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
    schemas: &[ToolSchema],
    sink: &RunSink,
    budget: &mut compaction::RecoveryBudget,
) -> Option<RoundOutcome> {
    // 轮次序号在 `loop` **外面**领：同一轮内的重试必须复用同一个 id（否则前半段与后半段的
    // 增量会落到两个块上，前端各开一个）。序号来源与消息条数无关，见 [`round_block_ids`]。
    let round_seq = sink.begin_round();
    // 本轮的思考块是否**开过**（`block_start` 已发）。只空白字符的思考会被归一成 `None`、
    // 不落库，但 live 块已经在客户端存在——落库声明必须把它一并拎上，否则那条空胶囊摘不掉。
    let mut reasoning_block_emitted = false;
    loop {
        // 重试通知：每次重试即将开始时发一条 `retry` 事件。
        //
        // 为何走回调而不是让 agent 自己察觉：重试发生在**这一次调用内部**，
        // 调用方只看到「失败」或「成功」，中间等了几次、等多久它不知道。
        // 回调是同步的（`sink.emit` 只写一条事件 + 广播），不会堵住重试。
        let on_retry = |n: &crate::model::llm::RetryNotice| {
            let _ = sink.emit(&ChatEvent::Retry {
                scope: "llm".into(),
                attempt: n.attempt,
                max_attempts: n.max_attempts,
                delay_ms: n.delay_secs.saturating_mul(1000),
                // 绝对到期时刻：前端只用它判断「还在等吗」，重放时算不出未来。
                next_at: crate::platform::clock::now_rfc3339_after_secs(n.delay_secs),
                kind: n.kind.to_string(),
                message: n.message.clone(),
            });
        };
        // 建立阶段开个相位：从「发出请求」到「拿到响应头」这一段可能长达几分钟
        // （服务端要先吃完整个上下文：实测一轮 745k est_tokens），而这期间**一条事件都没有**
        // ——思考块与正文块都是懒创建（首个 delta 才 BlockStart），所以界面上唯一能变的东西
        // 就是 `runs.phase`。不写它，用户看到的就是「任务挂着、耗时在跳、内容一动不炒」，
        // 与卡死同形（2026-10-28 操作者截图报的就是这个状态）。
        //
        // 写 `thinking` 而不是新档位：前端与侧栏对 `thinking` 已有成型的文案与渲染，
        // 而「正在等上游开始说」在用户语义里就是「在想」。新增档位要同步前端映射，
        // 而这里要传达的事实并没有多一层。
        sink.set_phase("thinking");
        let stream_result = tokio::select! {
            result = crate::model::llm::chat_stream_with_retry_notified(
                &state.http, cfg, messages, schemas, Some(&on_retry)
            ) => result,
            _ = sink.cancelled_changed() => {
                tracing::info!(run = %sink.run_id(), "任务在建立 LLM 请求时被取消");
                return None;
            }
        };
        let mut rx = match stream_result {
            Ok(rx) => {
                // 重试过但最终建立了：重试等待期间写入的 `retrying` 相位必须当场复位，
                // 否则首包到来之前的这一小段时间界面仍在说「等待重试」。
                sink.set_phase("thinking");
                // 请求已成功建立：此前那次重试（如 rate_limit）不再代表本次调用的失败原因；
                // 留着会让之后一次无关失败把目标误迁成 `usage_limited`（不可 resume）。
                sink.clear_retry_kind();
                rx
            }
            Err(e) => {
                let recovered = tokio::select! {
                    result = try_recover(state, cfg, session_id, messages, msg_ids, schemas, sink, budget, &e) => result,
                    _ = sink.cancelled_changed() => {
                        tracing::info!(run = %sink.run_id(), "任务在 LLM 请求恢复期间被取消");
                        return None;
                    }
                };
                if !recovered {
                    return None;
                }
                continue;
            }
        };

        // 本轮两个 UI block：思考（reasoning，仅当模型返回 reasoning_content 时创建）
        // 与正文（text）。思考块懒创建——首个 Reasoning 事件才 BlockStart，
        // 遇到正文首字/流结束即 BlockDone；前端据此渲染「思考中 Ns」累积块（不逐字抖动）。
        //
        // id 由 [`round_block_ids`] 单点生成：落库后要原样回报给前端（`BlockPersisted`）。
        let block_ids = round_block_ids(sink.run_id(), round_seq);
        let text_block_id = block_ids.text.clone();
        let reasoning_block_id = block_ids.reasoning.clone();
        let mut reasoning_open = false;
        let mut reasoning_text = String::new();
        let reasoning_started = std::time::Instant::now();
        // 思考块收尾：已开启则发 BlockDone（幂等：仅首次生效）。
        //
        // `reasoning_open = false` 是幂等的关键（正文开始处与流结束处各调一次，
        // 第二次必须变成 no-op）；最后一次赋值后不再有读操作。
        macro_rules! close_reasoning {
            () => {
                if reasoning_open {
                    reasoning_open = false;
                    if !sink.emit(&ChatEvent::BlockDone {
                        block_id: reasoning_block_id.clone(), block_type: "reasoning".into(),
                        status: "done".into(),
                        data: serde_json::json!({
                            "content": reasoning_text.clone(),
                            "elapsed_ms": reasoning_started.elapsed().as_millis() as u64,
                        }),
                        error: None,
                    }) { return None; }
                }
            };
        }
        // 正文块懒创建：模型可能只吐思考（无正文），或只吐正文（无思考），
        // 统一在首个对应事件时创建，避免产生空块。
        let mut text_open = false;
        let mut open_text_block = || {
            if !text_open
                && !sink.emit(&ChatEvent::BlockStart {
                    block_id: text_block_id.clone(),
                    block_type: "text".into(),
                    parent_id: None,
                    status: "streaming".into(),
                    data: serde_json::json!({"content": ""}),
                })
            {
                return false;
            }
            text_open = true;
            true
        };
        let mut message = ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        };
        // 正文块收尾：已开启则发 BlockDone。**不置 `text_open = false`**——
        // 与 `close_reasoning!` 不同，这条只在本轮的**两个互斥出口**各出现一次
        // （流中途断开的分支会 `return`，正常结束的分支在其之后），不存在第二次调用，
        // 省掉那行赋值以免引入一个「看起来该幂等、实际没人验证过」的状态。
        //
        // 为什么必须是宏而不是各写一份：`data.content` 是**跨端契约**（前端按它渲染气泡），
        // 两处各写一份时只改一处就会让两条路径吐出形状不同的 payload——
        // 而这条路径（中途断开）恰是最少见、最不会被人手点到的。
        macro_rules! emit_text_done {
            () => {
                if text_open
                    && !sink.emit(&ChatEvent::BlockDone {
                        block_id: text_block_id.clone(), block_type: "text".into(),
                        status: "done".into(),
                        data: serde_json::json!({"content": message.content.clone().unwrap_or_default()}),
                        error: None,
                    })
                { return None; }
            };
        }
        let mut usage = None;
        let mut finish_reason = None;
        let mut stream_err: Option<LlmError> = None;
        // 本轮是否已从事件流里拿到过任何内容（正文 / 思考 / 工具调用分片）。
        // 断流时它决定「重发」还是「接着写」——见本函数文档。
        let mut saw_output = false;
        loop {
            let ev = tokio::select! {
                event = rx.recv() => event,
                _ = sink.cancelled_changed() => {
                    tracing::info!(run = %sink.run_id(), "任务在 LLM 流式响应期间被取消");
                    return None;
                }
            };
            let Some(ev) = ev else { break };
            match ev {
                // 思考增量：懒开思考块 → 累积 → 发 BlockDelta
                Ok(StreamEvent::Reasoning { text }) => {
                    saw_output = true;
                    if !reasoning_open {
                        if !sink.emit(&ChatEvent::BlockStart {
                            block_id: reasoning_block_id.clone(),
                            block_type: "reasoning".into(),
                            parent_id: None,
                            status: "streaming".into(),
                            // 块出现时刻（Unix 毫秒）：思考卡片的实时计时起点（重放/F5
                            // 后仍能还原；客户端自己记挂载时刻会让计时从头开始）。
                            data: serde_json::json!({
                                "content": "",
                                "started_at_ms": crate::platform::clock::unix_millis(),
                            }),
                        }) {
                            return None;
                        }
                        reasoning_open = true;
                        reasoning_block_emitted = true;
                    }
                    reasoning_text.push_str(&text);
                    if !sink.emit(&ChatEvent::BlockDelta {
                        block_id: reasoning_block_id.clone(),
                        data: serde_json::json!({"text": text}),
                    }) {
                        return None;
                    }
                }
                Ok(StreamEvent::Delta { text }) => {
                    saw_output = true;
                    close_reasoning!(); // 正文开始 → 思考块收尾
                    if !open_text_block() {
                        return None;
                    }
                    crate::model::llm::fold_stream_into(
                        &mut message,
                        &mut usage,
                        &mut finish_reason,
                        &StreamEvent::Delta { text: text.clone() },
                    );
                    // 正文增量**只发 typed 一条**（早先还同时发一条 `delta`，前端靠
                    // 「已有 typed 正文块则丢弃 delta」去重；同一段文字发两遍只会在
                    // 去重判据写错时变成「流式期正文翻倍」，见 `event.rs` 文件头）。
                    if !sink.emit(&ChatEvent::BlockDelta {
                        block_id: text_block_id.clone(),
                        data: serde_json::json!({"text": text}),
                    }) {
                        return None;
                    }
                }
                Ok(ev) => {
                    if matches!(ev, StreamEvent::ToolCallDelta { .. }) {
                        saw_output = true;
                    }
                    crate::model::llm::fold_stream_into(
                        &mut message,
                        &mut usage,
                        &mut finish_reason,
                        &ev,
                    )
                }
                Err(e) => {
                    stream_err = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = stream_err {
            // **断流但已有输出**：不能重发本轮（半截正文已转发给前端，重发会双写），
            // 改为把它当作本轮结果交回去，由调用方插续写提示让模型接着写。
            //
            // 为何放在 `try_recover` 之前：后者对可重试错误是「原样重试本轮流」，
            // 那正是双写的来源。断流续写次数由调用方（`run_loop` 的 `continues_used`）统一计。
            if e.is_midstream_break() && saw_output {
                tracing::warn!(
                    run = %sink.run_id(),
                    error = %e,
                    "流在中途断开但已收到部分输出：本轮按半截返回，由调用方提示模型接着写"
                );
                close_reasoning!();
                emit_text_done!();
                let reasoning = reasoning_text_or_none(&reasoning_text);
                let blocks = block_ids.existing(has_text(&message), reasoning_block_emitted);
                return Some(RoundOutcome {
                    message,
                    finish_reason: Some(INCOMPLETE_REASON.to_string()),
                    usage,
                    reasoning,
                    blocks,
                });
            }
            let recovered = tokio::select! {
                result = try_recover(state, cfg, session_id, messages, msg_ids, schemas, sink, budget, &e) => result,
                _ = sink.cancelled_changed() => {
                    tracing::info!(run = %sink.run_id(), "任务在流恢复期间被取消");
                    return None;
                }
            };
            if !recovered {
                return None;
            }
            continue;
        }
        close_reasoning!();
        emit_text_done!();
        // 正常结束但只有思考、没有正文：不能当成「模型什么都没说」——
        // 它明明写了一整段思考，只是没来得及给正文。打上哨兵值交给调用方追问。
        //
        // **本轮有工具调用时不算**：那是模型正常的「想一下、调个工具」形态，正文
        // 本来就该由工具结果之后的下一轮来写。判据见 `reasoning_only_finish`。
        let has_tool_calls = message.tool_calls.as_ref().is_some_and(|c| !c.is_empty());
        let reason_for_caller = if reasoning_only_finish(
            finish_reason.as_deref(),
            !reasoning_text.is_empty(),
            has_text(&message),
            has_tool_calls,
        ) {
            tracing::warn!(
                run = %sink.run_id(),
                reasoning_chars = reasoning_text.chars().count(),
                "本轮只输出了思考内容、没有正文：交给调用方追问正文"
            );
            Some(REASONING_ONLY_REASON.to_string())
        } else {
            finish_reason.clone()
        };
        if let Some(u) = usage {
            tracing::info!(
                prompt_tokens = u.prompt_tokens,
                completion_tokens = u.completion_tokens,
                total_tokens = u.total_tokens,
                reasoning_tokens = u.reasoning_tokens.unwrap_or(0),
                finish_reason = finish_reason.as_deref().unwrap_or("none"),
                "LLM 流式调用完成"
            );
            if finish_reason.as_deref() == Some("length") {
                tracing::warn!(
                    "模型输出达到 max_tokens 上限被截断（completion_tokens={})",
                    u.completion_tokens
                );
            }
            if !sink.emit(&ChatEvent::Usage {
                prompt_tokens: u.prompt_tokens,
                completion_tokens: u.completion_tokens,
                prompt_tokens_billed: u.prompt_tokens_billed(),
                cache_read_tokens: u.cache_read_tokens,
                cache_write_tokens: u.cache_write_tokens,
                current_prompt_tokens: u.prompt_tokens,
                reasoning_tokens: u.reasoning_tokens,
            }) {
                return None;
            }
        }
        let reasoning = reasoning_text_or_none(&reasoning_text);
        let blocks = block_ids.existing(has_text(&message), reasoning_block_emitted);
        return Some(RoundOutcome {
            message,
            finish_reason: reason_for_caller,
            usage,
            reasoning,
            blocks,
        });
    }
}

/// 思考文本 → 落库值：空白归一为 `None`。
///
/// 为什么要归一：模型偶尔吐一个只有空白的 `reasoning_content`（实测过 `"\n"`）。
/// 存进去会让前端渲染出一个空的「思考过程」折叠块，点开什么都没有——比不显示更差。
/// 与 [`crate::platform::db::NewMessage::with_reasoning`] 同一口径，两处都做是为了让
/// 「空思考从不进库」这条不依赖调用方记得。
fn reasoning_text_or_none(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| text.to_string())
}

/// 正文非空白（与 [`reasoning_text_or_none`] 同一口径：只有空白等于没有）。
///
/// 抽成函数是为了让「本轮到底有没有正文」这个判据只有一处：它同时决定
/// `reasoning_only_finish` 的追问，与 [`RoundBlockIds::existing`] 要不要把 `text` 块
/// 报给前端（报一个不存在的块 = 前端永远摘不掉那一行）。
fn has_text(message: &ChatMessage) -> bool {
    message
        .content
        .as_deref()
        .map(|c| !c.trim().is_empty())
        .unwrap_or(false)
}
