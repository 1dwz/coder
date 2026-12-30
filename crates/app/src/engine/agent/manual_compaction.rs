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
//! ## 四条必须守住的边界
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
//! 4. **压缩进行中的消息要等压完再发**（不是反过来把压缩打断）。压缩期间会话挂在
//!    `state.compacting` 闸门上：`/api/chat` 等它（`wait_compaction_idle`，上限
//!    `COMPACT_WAIT_LIMIT_SECS`）再建 run，`promote_queued_run` 也不出队；同一会话不并发
//!    压两份。旧行为下这里会在落库前的活跃复检处被「会话开始了新任务」放弃（用户点了
//!    压缩、随手发一句，压缩就没了）。

use super::compaction::{commit_compaction, compact_with_llm};
use super::{build_round_tools, build_system_prompt};
use crate::api::respond::ServerFault;
use crate::engine::context::{self, CompactionConfig};
use crate::model::llm::{ChatMessage, LlmConfig, ToolSchema};
use crate::platform::state::SharedState;
use std::time::{Duration, Instant};

/// 手动压缩的**总时限**（秒），从进入 [`compact_session_within`] 算起。
///
/// 为什么必须有这一层硬墙（而不是靠下层的 `REQUEST_TIMEOUT_SECS = 300` + 重试阶梯）：
///
/// - 下层那套是给**后台 agent 轮**用的——一轮本来就要跑几分钟，等 60/120/300s 是合理的；
///   手动压缩是**用户在界面上看着「压缩中…」等的一次点击**，必须有确定上界。
/// - 实测（2026-11-22，会话 `e6559724`，485k token）：摘要调用本身 `elapsed_ms=19108`，
///   再加重建 400 条历史与装配工具，整条链路 20s 以上。而前端当时**没传 `timeoutMs`**，
///   落回 `DEFAULT_TIMEOUT_MS = 20s`——先到期的必然是浏览器，界面于是报
///   「请求超时：服务在期限内没有响应（它可能正忙，或上游模型太慢）」，
///   而服务一直在正常摘要，只是没人在 20 秒里等它。那次压缩整份作废，
///   5 分钟后由自动压缩做了同样的事（485266 → 40637）。
/// - 迟到的响应比明确的失败更糟：hyper 在客户端断开时丢弃 handler future，
///   于是用户既没拿到结果、库里也什么都没变，却花掉了一次完整的上游调用。
///
/// 与前端超时的关系曾是**契约**：客户端必须更晚到期，这样 HTTP 504 才发得出去。
/// 原 `gates/compactContract.test.mjs`（判据实现共享在 `gates/timeoutContract.mjs`）已随
/// 2026-12 前端重写删除，当前无机械门禁——新版前端 `api.compactNow` 未设客户端超时。
///
/// 取 120s 的依据：本机 485k token 的摘要实测 19.1s，留约 6 倍余量；
/// 再久就该让用户重试或换模型，而不是让他对着一个不动的按钮等下去。
pub const COMPACT_DEADLINE_SECS: u64 = 120;

/// 压缩进行中送来的消息（`/api/chat`）最多等多久：`COMPACT_DEADLINE_SECS` + 余量。
///
/// 取“压缩硬墙上限 + 10s”而不是更短或更长：短了会在压缩**正常**结束前就先放弃等待
/// （用户于是看到“还在压缩、请稍后重试”，而其实再等几秒就能发）；长了则是让一条消息
/// 挂在一个已经不按硬墙收场的压缩后面——那是缺陷，该报错而不是无限期挂着。
pub const COMPACT_WAIT_LIMIT_SECS: u64 = COMPACT_DEADLINE_SECS + 10;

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

/// 手动压缩某会话的上下文（生产入口：用 [`COMPACT_DEADLINE_SECS`]）。
///
/// `Err` = **真的失败**（会话不存在、有任务在跑、未配置模型、摘要调用失败、落库失败、
/// 或超过总时限），调用方把原因显示给用户；`Ok(compacted=false)` 不是失败，是「没什么可压」。
pub async fn compact_session(state: &SharedState, session_id: &str) -> anyhow::Result<Outcome> {
    compact_session_within(
        state,
        session_id,
        Duration::from_secs(COMPACT_DEADLINE_SECS),
    )
    .await
}

/// [`compact_session`] 的**带时限**版本。
///
/// `deadline` 走参数而不是直接读常量（与 `polish::finish` 同一先例）：这条超时必须能被
/// **快速验证**——用例传 `300ms` 就能证「超时真的会触发、真的回 504、真的不动库」，
/// 不必让门禁等 120 秒；而生产值由 [`compact_session`] 传常量，两者共用同一段代码。
pub async fn compact_session_within(
    state: &SharedState,
    session_id: &str,
    deadline: Duration,
) -> anyhow::Result<Outcome> {
    let started = Instant::now();
    let session = state
        .db
        .get_session(session_id)
        .map_err(ServerFault::wrap)?
        .ok_or_else(|| anyhow::anyhow!("会话不存在"))?;
    // 活跃任务期间禁止（见模块文档第 1 条边界）。
    if state
        .db
        .session_has_active_run(session_id)
        .map_err(ServerFault::wrap)?
    {
        anyhow::bail!("该会话有任务正在执行，等它结束（或先取消）再压缩上下文");
    }
    // 置位「该会话正在压缩」：压缩期间送来的消息会**等这次压完再发**（`/api/chat` 认这个
    // 闸门），而不是立刻建出 run 把这次压缩在落库前的活跃复检处打断。
    // 同一会话不并发压两份：第二次点击直接拒（否则两次摘要各自落库，同一区间被压两遍）。
    let guard = state.compacting.try_enter(session_id).ok_or_else(|| {
        anyhow::anyhow!("这个会话正在压缩上下文，等这次压缩结束再试（同一会话不会同时压两份）")
    })?;
    let out = compact_locked(state, session_id, &session.cwd, started, deadline).await;
    // 先放闸门再推队列：压缩期间排队任务被 `promote_queued_run` 挡着（出队建出的 run
    // 会把压缩打断），现在可以出来了。队列为空时这次推进什么都不做。
    drop(guard);
    let _ = super::settle_after_run(state, session_id);
    out
}

/// 等一次正在进行的（手动）压缩结束，再让调用方建 run。
///
/// 不调它的后果（旧行为）：用户在压缩进行中发一条消息，`/api/chat` 立刻建出 run，
/// 而压缩在落库前的活跃复检处发现「会话开始了新任务」→ 本次压缩被放弃
/// （用户点了压缩、随手发一句，压缩就没了）。调它就是「先压完，再发消息」：
/// 那条消息看到的是压缩后的上下文。
///
/// 返回 `Err(人话)` = 等满 [`COMPACT_WAIT_LIMIT_SECS`] 仍在压缩：调用方**不得**建 run
/// （那会把压缩打断），把这个原因如实回给用户、让他稍后重试。
pub(crate) async fn wait_compaction_idle(
    state: &SharedState,
    session_id: &str,
) -> Result<(), String> {
    let limit = Duration::from_secs(COMPACT_WAIT_LIMIT_SECS);
    if state.compacting.wait_until_idle(session_id, limit).await {
        Ok(())
    } else {
        Err(format!(
            "该会话的上下文压缩仍在进行中（已等 {}s）：这条消息还没发送，请稍后重试",
            limit.as_secs()
        ))
    }
}

/// 已进入压缩闸门（[`compact_session_within`] 的临界区）：摘要 + 落库。
///
/// 拆出来只为了一个目的：外层靠 RAII 凭据保证**任何**返回路径（包括 `?` 提前返回与
/// panic 展开）都会释放闸门并补一次队列推进。
async fn compact_locked(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
    started: Instant,
    deadline: Duration,
) -> anyhow::Result<Outcome> {
    let (mut messages, mut msg_ids) = rebuild_visible(state, session_id, cwd).await?;
    // 修复「有 tool_calls 无结果」的历史缺口（会话被中断过就会留下）：上游会按块校验
    // 并 400 拒收，而摘要请求回放的就是这份历史。
    //
    // **只在内存里补**（`heal_orphan_tool_calls` 不写库）：手动压缩不该往历史里塞占位行——
    // 那是用户没要求的写入；库里那份由 `GET messages` 那条路径负责落盘。
    super::heal_orphan_tool_calls(&mut messages, &mut msg_ids);
    let before = crate::model::llm::tokens::est_total_tokens(&messages);
    // 只有 system 一条：这个会话还没有任何可压的内容（连摘要的输入都凑不出来）。
    //
    // **必须排在解析模型之前**：反过来的话，一个还没有对话内容的会话会先撞上
    // 「未配置可用的模型，无法生成摘要」，用户于是跑去配模型——而这跟他按的按钮毫无关系
    // （空会话配好模型照样压不动）。先说清真正的原因，再谈别的先决条件。
    if messages.len() <= 1 {
        return Ok(empty_outcome(before, "这个会话还没有可压缩的对话内容"));
    }

    let llm_cfg = llm_config_for(state, session_id)?;

    let schemas = round_schemas(state, cwd, Some(session_id)).await;
    // 本地准备（读库 + 装配 system + 装配工具）已经吃掉多少。与 `polish::finish` 同一处置：
    // 超了就地如实报错，**不要再发一个注定越墙的上游请求**——那既费钱又只会换来
    // 一个更难归因的超时（用户会以为「压缩把人卡住了」）。
    let spent = started.elapsed();
    if spent >= deadline {
        anyhow::bail!(
            "本次压缩超时：本地准备（读历史与装配工具）已用 {:.1}s，上限 {}s；\
             会话历史未被改动，可稍后重试",
            spent.as_secs_f64(),
            deadline.as_secs().max(1)
        );
    }
    let remain = deadline - spent;
    // 硬墙包住**整笔**摘要调用（含下层重试）：`compact_with_llm` 只用 `chat_with_retry`
    // 的单请求 300s 上限，管不住「重试若干次」的累计量。
    let res = match tokio::time::timeout(
        remain,
        compact_with_llm(state, &llm_cfg, &messages, &schemas),
    )
    .await
    {
        Ok(r) => r?,
        Err(_) => anyhow::bail!(
            "本次压缩超时（已等 {:.1}s，上限 {}s）：上游模型响应过慢，会话历史未被改动；\
             可重试或换一个更快的模型（这与「连不上后端」是两回事）",
            started.elapsed().as_secs_f64(),
            deadline.as_secs().max(1)
        ),
    };
    if res.dropped_count == 0 || res.superseded_range.is_none() {
        return Ok(empty_outcome(
            before,
            "早期对话是一个不可拆分的整体（最近一组必须完整保留），压不动",
        ));
    }
    // 落库**前**再查一次活跃任务：摘要请求最长等 120s，这段窗口里用户完全可能又提了一个任务。
    // 真正的护栏在 [`Db::apply_compaction`] 的事务里（那是唯一作者，自动路径也走它）；
    // 这一道只负责给出更贴近现场的文案——用户刚发了消息，得说清“你刚发的那个在跑，所以没压”，
    // 而不是一句笼统的“落库失败”。
    if state
        .db
        .session_has_active_run(session_id)
        .map_err(ServerFault::wrap)?
    {
        anyhow::bail!(
            "压缩期间这个会话开始了新任务——现在折叠历史会让在跑的对话与库分叉，\
             本次压缩已放弃（历史未被改动）"
        );
    }
    // 落库：与自动路径同一个入口（单事务，失败即回滚，历史完好）。
    let summary_id = match commit_compaction(state, session_id, &res, &msg_ids, None) {
        Ok(id) => id,
        Err(e) => {
            tracing::error!(session = %session_id, "手动压缩落库失败: {e:#}");
            // 不引入 `anyhow::Context`（`Context` 与本模块的 `context` 同名易混），
            // 直接造一条新错误：原文附在后面，日志与界面都能看到。
            return Err(ServerFault::wrap(anyhow::anyhow!(
                "压缩结果落库失败（会话历史未被改动，可稍后重试）：{e:#}"
            )));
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
    let Some(session) = state
        .db
        .get_session(session_id)
        .map_err(ServerFault::wrap)?
    else {
        anyhow::bail!("会话不存在");
    };
    let window = crate::config::settings::active_model_for_session(&state.db, Some(session_id))
        .map(|m| m.context_window)
        .unwrap_or(0);
    let (messages, _) = rebuild_visible(state, session_id, &session.cwd).await?;
    let total = crate::model::llm::tokens::est_total_tokens(&messages);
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
        "active_run": state
            .db
            .session_has_active_run(session_id)
            .map_err(ServerFault::wrap)?,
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
    let cfg = crate::config::settings::active_model_for_session(&state.db, Some(session_id))
        .ok_or_else(|| anyhow::anyhow!("未配置可用的模型，无法生成摘要"))?;
    // 思考计划要在字段被 move 进 LlmConfig **之前**算（与 `agent::load_llm_config` 同一顺序）。
    // 与主对话同一入口（`thinking_plan_for`）：否则手动压缩会在「主对话带思考等级、
    // 摘要不带」上分叉，命中同一条上游缓存前缀时反而多一种请求形状。
    let thinking = crate::config::settings::thinking_plan_for(&state.db, &cfg, Some(session_id));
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
async fn round_schemas(
    state: &SharedState,
    cwd: &str,
    session: Option<&str>,
) -> std::sync::Arc<Vec<ToolSchema>> {
    // 摘要请求与主对话共享前缀才命中上游缓存；手动压缩发生在轮边界，取当前装配结果即可。
    build_round_tools(state, cwd, session).await
}

/// 由 DB 历史重建 `[system, 检查点…, 正文…]`，并返回与之等长的 DB 行 id 表。
///
/// 与 `run_exec` 的 `rebuild_messages_from_history` 同构，但刻意**少两件事**：
/// 不注入上下文段（库里已有，重复注入会多出一条假消息）、不归位夹层/不补占位
/// （那是为了发给上游必须配对完整；摘要只在被压缩区域上回放，区域边界由
/// `context::compact` 保证组完整）。
///
/// 少做这些是安全的：手动压缩不向模型发出与对话等价的请求，只需要一个可回放的
/// 前缀；多做反而会在库里造出占位行。
///
/// # 读库失败必须上抛，不得压成空历史（2026-11-17）
///
/// 旧实现是 `load_history(session_id).unwrap_or_default()`。读库失败于是得到**空历史**，
/// 而这个空值会一路传到两处用户可见的判断上：
///
/// - `compact_session` 判 `messages.len() <= 1` → 回「这个会话还没有可压缩的对话内容」；
/// - `preview` 算出的 token 数是「只有 system 一条」的量级 → 顶栏与按钮一致显示「无需压缩」。
///
/// 两者都把**一次读库故障**说成「你的会话是空的」。用户要么以为历史没了（真去配模型、
/// 新建会话），要么在 UI 上看到「不用压」而实际上下文早已涨满——下一次请求上游 400。
/// 这是本仓明令禁止的形态（`代码质量基线.md` 的「读不到 ≠ 没有」），也是
/// `settings/kv.rs` 记过的同一族缺陷（读失败压成空值后再被当真）。
///
/// 现在把 `Err` 交给调用方（`compact_session` / `preview` 都返回 `anyhow::Result`），
/// 由路由层变成 500 与一句「读不到会话历史」——那是**故障**，不是事实陈述。
async fn rebuild_visible(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
) -> anyhow::Result<(Vec<ChatMessage>, Vec<Option<i64>>)> {
    let history = state.db.load_history(session_id).map_err(|e| {
        // 标记必须包在**最外层**：`anyhow::Error::is::<ServerFault>()` 只看最外层类型，
        // 反过来包（外层普通 `anyhow!`）会让标记看不见，路由层又把它当业务错误。
        ServerFault::wrap(anyhow::anyhow!(
            "读取会话历史失败，无法压缩（这不是「会话是空的」）：{e:#}"
        ))
    })?;
    // 摘要请求的 system 与主对话**同源**：模型事实取该会话生效的那份配置（与 `llm_config_for`
    // 和 `preview` 同一个取值口径 `active_model_for_session`，不另立一套解析）。
    let model_identity =
        crate::config::settings::active_model_for_session(&state.db, Some(session_id))
            .map(|m| m.identity());
    // 摘要请求的前缀必须与真实对话一致：规则 `globs` 档的命中依据同样取会话的读写历史，
    // 否则摘要回放的 system 会比真实请求少几段正文，前缀缓存与语义都对不上。
    let touched = super::touched_paths(state, session_id, cwd);
    let (system_text, _context_text, _sections) = build_system_prompt(
        cwd,
        state,
        Some(session_id),
        model_identity.as_ref(),
        &touched,
    )
    .await;
    let mut messages = vec![ChatMessage::text("system", system_text)];
    let mut ids: Vec<Option<i64>> = vec![None];
    for m in &history {
        let cm = match m.role.as_str() {
            "summary" => super::parse_summary_message(m),
            // 历史回放走与 `replay_history` 同一个入口：摘要请求回放的是同一份前缀，
            // 两处各写一遍时最容易分叉的正是「图片带不带、思考带不带」。
            _ => super::replay_message_of(m),
        };
        if let Some(cm) = cm {
            messages.push(cm);
            ids.push(Some(m.id));
        }
    }
    debug_assert_eq!(messages.len(), ids.len(), "messages 与 msg_ids 必须等长");
    Ok((messages, ids))
}
