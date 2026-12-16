//! 轮次主循环（`run_exec`）：一轮 LLM 调用 → 判断该不该继续，含模型热切换、自动压缩、取消、补入输入、三种未完态处置、空轮与 finish 追问
//!
//! 三段之间单向引用（主循环 → 工具轮 / 流式），因此只有被调方 `pub(super)`；
//! 对 `mod.rs` 的依赖走 `use super::*`。

use super::stream_round::{stream_round, RoundOutcome};
use super::tool_round::execute_tool_round;
use super::*;
use crate::engine::context::CompactionConfig;
use crate::engine::runs::RunSink;
use crate::model::llm::ChatMessage;
use crate::platform::db::NewMessage;
use crate::platform::state::SharedState;

pub(super) async fn run_exec(
    state: &SharedState,
    session_id: &str,
    user_content: &str,
    sink: &RunSink,
) -> Option<String> {
    let out = run_exec_inner(state, session_id, user_content, sink).await;
    // **收尾补记「最后一段」**：循环里每个轮边界已经把（上一下记账点→那时刻）累进
    // `run_seconds`（见下方 `reset_wall_clock_mark`）。这里补的是「最后一个轮边界到此刻」。
    //
    // **必须用记账点，不能用 `sink.elapsed_secs()`**：后者是**整段 run**（从 entry 注册起算），
    // 拿它补最后一笔会把已经逐轮累加过的时间再算一遍——实测取消 / error 路径下
    // `run_seconds` ≈ 真实的 2 倍（10 分钟的 run 记成 19 分钟），预算提示与完成回执跟着全错
    // （2026-12 对抗审查 P2）。放在这里而不是 `after_run`：这里对**所有**退出路径都生效。
    let since = sink.wall_clock_mark();
    if let Err(e) = crate::engine::goal::manager::account_wall_clock(&state.db, session_id, since) {
        tracing::warn!(session = %session_id, "目标墙钟收尾记账失败，最后一段未计入: {e:#}");
    }
    state.goal.end_turn(session_id);
    out
}

/// [\`run_exec\`] 的本体；返回前由包装层清掉本轮起点（配对 \`GoalSlot::begin_turn\`）。
async fn run_exec_inner(
    state: &SharedState,
    session_id: &str,
    user_content: &str,
    sink: &RunSink,
) -> Option<String> {
    let session = match state.db.get_session(session_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let _ = sink.emit(&ChatEvent::error(format!("会话不存在: {session_id}")));
            return None;
        }
        Err(e) => {
            let _ = sink.emit(&ChatEvent::error(format!("读取会话失败: {e}")));
            return None;
        }
    };
    let cwd = session.cwd.clone();
    // **hook 层**：本 run 读一次盘（claude `.claude/settings.json` / codex `.codex/hooks.json`
    // / coder `.coder/hooks.json` + 数据目录，形状同一个）。没有配置时 `is_empty()` 让后面
    // 每一处接线都退化成一次布尔判断，零开销。
    //
    // 读一次而不是每轮：hook 配置是**工作区级事实**，改它属于「下个任务生效」那一档
    // （与规则 / 记忆 / 命令同一口径）。真要跑长任务中途改 hook，重开一次任务即可。
    let hooks = crate::integrations::hooks::HookSet::load(&cwd);
    // 「一次请求」的起点（Qoder \`writtenAt\`）：每次进入本函数（含 Stop 判定 deny 之后的
    // 续跑轮）重新起算。目标计时在 \`goal::manager::account_wall_clock\` 里累进库列。
    state.goal.begin_turn(session_id);
    // 目标耗时记账点归 `sink` 所有（同一个 run 的读数只有一个作者）：`RunEntry` 里那份
    // 由 `started_at` 初始化，此处对齐到 `begin_turn` —— 两者只差构造循环的那几毫秒。
    sink.reset_wall_clock_mark();
    // 请求开头是否在目标模式下（Qoder hook 上下文的 `goalActive` / `goalId`）在
    // `spawn_run` 注册活跃位时已经取过——这里**不**再取：覆盖它会把「取消先于执行」
    // 那条路径的取值换成执行时的（那时 Stop 判定可能已把 complete 的目标删掉）。
    // 工作区目录不存在 ⇒ 本轮只读（判据唯一实现见 [`crate::workspace::workspaces::dir_exists`]）。
    // 任务创建后目录被删、排队中的任务、恢复的旧 run 都在这里兜住：只判创建时不够，
    // 因为这些任务的相对路径基准已经失效，却仍握着写类工具——`write_file` 的
    // `create_dir_all(parent)` 会把目录骨架静默重建出来。
    let mut caps = CapabilitySnapshot::of(&cwd, state.mcp.revision(), state.plugins.revision());
    if !caps.workspace_exists {
        tracing::warn!(
            session = %session_id,
            cwd = %cwd,
            "工作区目录不存在，本轮强制只读（写类工具既不下发也不执行）"
        );
    }

    // **重启恢复：上一轮停在「等用户作答」上必须接着等**（2026-11-27）。
    //
    // 必须**先于**下面那次缺口落盘：`backfill_dangling_tool_results` 会把「声明了调用却
    // 没有结果」一律补成「上次任务中断」占位，而其中一种缺口的语义完全不同——那次调用是
    // `ask_user_question`，它没结果是因为**用户在作答**，不是因为中断。先补占位，模型就会
    // 当作「用户没回答」继续执行（用户看到的是「问题卡片还在，后台已经在跑下一条命令」）。
    //
    // 续等成功后结果已落成真实工具行，下面的缺口落盘自然找不到它。
    super::ask_resume::resume_pending_ask(state, session_id, sink).await;

    // **中断缺口落盘（入口处，先于任何 early-return）**：工具循环里 assistant(tool_calls)
    // 先入库、tool 结果后入库，进程在两者之间被杀（本项目自迭代构建时看门狗重启正是这种
    // 情形）会在 DB 留下「有调用无结果」缺口。
    //
    // 必须放在 `run_exec` 入口而非 `load_history` 之前——mock 分支（未配置 LLM）会在
    // 历史重建前就 `return`，放在后面则该路径永远不落盘。
    backfill_interrupt_gaps(state, session_id, sink);

    // MCP / 插件：任务开始时只补连 **eager** 且此前失败的 server（`lazy` 是按需的，
    // 不在这里连——它要等模型显式 `mcp_reconnect`，见 `McpManager::ensure_eager_connected`）。
    //
    // 传 `cwd` 而不是进程工作目录：项目级 `.coder/mcp.json` 与规则/记忆同口径，
    // 按**本会话的工作目录**解析。它同时把这个工作区登记进 MCP 的根注册表（首次）。
    state.mcp.ensure_eager_connected(&cwd).await;
    state.plugins.ensure_all_connected().await;

    // 未配置 LLM → mock 回复，保证开箱可跑
    let llm_cfg = load_llm_config(state, session_id).await;
    let Some((mut cfg, mut model_identity)) = llm_cfg else {
        // 工具清单与真实下发**同源**（同一函数）：mock 回复是用户核对「工具装配是否正常」的第一处
        // 可见反馈，若这里列出被禁工具、或漏掉条件性工具，用户会以为开关没生效/工具缺失
        // （而真实请求里两者并不一致）。
        let tools = collect_available_tool_names(state, &cwd, Some(session_id)).await;
        let reply = format!(
            "[mock 模式] 未配置 LLM。会话工作目录: {cwd}\n已注册工具: {}",
            if tools.is_empty() {
                "(无)".into()
            } else {
                tools.join(", ")
            },
        );
        // 不吞失败（`let _ =` 已删，2026-11-24）：与真实路径同一条纪律——正文没落库，
        // 刷新后这一轮就是空会话。见主循环对 `assistant_msg` 的处理与
        // `round_support::persist_carry`，两处都记日志。
        if let Err(e) = state
            .db
            .insert_message(session_id, NewMessage::assistant(&reply))
        {
            tracing::warn!(session = %session_id, "mock 回复落库失败（刷新后本轮为空）: {e:#}");
        }
        return Some(reply);
    };
    // 会话粘性：把会话 id 随每次 LLM 请求发给上游（`X-Session-Id`），让中转把本会话
    // 固定路由到同一渠道——否则渠道漂移会让上游前缀缓存整段落空。会话 id 在 run 期间
    // 恒定，写入一次即可覆盖本轮全部子调用（主轮 / 强制压缩摘要 / 降级重试）。
    cfg.session_id = session_id.to_string();

    // 本 run 的工具集：内置 + MCP + 插件 + 条件性内置（见 `build_tool_defs`）。
    let mut schemas = build_round_tools(state, &cwd, Some(session_id)).await;

    // 组装会话历史：[system, 历史压缩检查点(role=summary), 其余未被取代的消息]
    //
    // **替换语义**：`load_history` 只返回 `superseded_by IS NULL` 的行，所以被压缩过的历史
    // 天然不会回到上下文——重启重建得到的正是 [摘要 + 保留尾部]，不会「全量旧消息 + 摘要」双重膨胀。
    let history = match state.db.load_history(session_id) {
        Ok(msgs) => msgs,
        Err(e) => {
            let _ = sink.emit(&ChatEvent::error(format!("读取历史失败: {e}")));
            return None;
        }
    };
    // 本会话的技能作用域：解析一次、全程复用（`/技能名` 注入与文件触发的技能注入都看它）。
    let skill_scope = crate::prompt::skills::resolve_scope(&state.db, &cwd, Some(session_id));
    // 本会话内**工具读写过的文件**（相对工作区、正斜杠）：规则 `globs` 档与文件触发的
    // 技能注入共用它。首次在 system 装配时算一次，之后**每个轮边界重新取库重算**
    // （判据见 `ContextHits`：拿旧切片重算等于永远判「没变」）。
    let mut hits = ContextHits::compute(state, &cwd, session_id);
    let (system_text, context_text, _sections) = build_system_prompt(
        &cwd,
        state,
        Some(session_id),
        Some(&model_identity),
        &hits.touched,
    )
    .await;
    let (mut messages, mut msg_ids, injected_ctx_id) = rebuild_messages_from_history(
        state,
        session_id,
        &history,
        &cwd,
        system_text,
        &context_text,
    );
    // 上下文段刚被注入并落库 → 通知前端重拉消息列表，让「工作区上下文」卡立刻出现。
    //
    // 只在**真的落库成功**时发：DB 写失败时那一行只存在于内存，前端重拉什么也拿不到，
    // 报一条「已注入」再去拉一个空，等于用一次无益请求换一个假信号。
    if let Some(message_id) = injected_ctx_id {
        let _ = sink.emit(&ChatEvent::ContextInjected {
            session_id: session_id.to_string(),
            message_id: Some(message_id),
        });
    }
    // 最后一条 user 是刚入库的原文；发给 LLM 时替换为带 @文件/@技能/@命令 上下文的增强版
    if let Some(m) = messages.iter_mut().rev().find(|m| m.role == "user") {
        if m.content.as_deref() == Some(user_content) {
            // `/技能名` 注入用同一份作用域（`use_skill` 能取到的、`/` 才能注入）。
            m.content = Some(augment_user_content(&skill_scope, &cwd, user_content));
        }
    }
    // **UserPromptSubmit hook**：在真正发出请求之前问一次用户脚本——这是提示词的最后一站，
    // 与 claude 的语义一致（可以拒绝，也可以补充上下文）。
    //
    // 拒绝时本轮**不产生任何模型调用**：直接以 error 收尾并把理由说给用户，
    // 而不是先跑一轮再回头说「刚才那轮不该跑」。
    if !hooks.is_empty() {
        let decision = hooks
            .user_prompt_submit(session_id, sink.run_id(), user_content)
            .await;
        for msg in &decision.system_messages {
            tracing::info!(run = %sink.run_id(), "hook 提示: {msg}");
        }
        if decision.blocked {
            let msg = format!("本次提示词被 hook 拒绝：{}", decision.reason);
            tracing::info!(run = %sink.run_id(), "{msg}");
            let _ = sink.emit(&ChatEvent::error(msg));
            return None;
        }
        if let Some(text) = decision.context_text() {
            // 追加上下文只进**本次请求**、不落库：它是 hook 对「这一轮」的判断，
            // 刷新后不该作为「用户说过的话」重放（与 goal_steer / 续写提示同一口径）。
            if let Some(m) = messages.iter_mut().rev().find(|m| m.role == "user") {
                let base = m.content.clone().unwrap_or_default();
                m.content = Some(format!("{base}\n\n[hook 追加上下文]\n{text}"));
            }
            tracing::info!(
                run = %sink.run_id(),
                chars = text.chars().count(),
                "UserPromptSubmit hook 已追加上下文"
            );
        }
    }

    let compaction_cfg = CompactionConfig::default();
    // 自动压缩被关闭时，保留旧行为：按上下文窗口硬裁剪一次（context_window=0 表示不限制）。
    // 裁剪同样按替换语义落库，否则重启后「全量历史 + 裁剪结果」双重膨胀。
    if cfg.context_window > 0 && !compaction_cfg.enabled {
        degrade_trim(state, session_id, &cfg, sink, &mut messages, &mut msg_ids);
    }

    // 溢出/中断自恢复配额：两档各自一次（见 `RecoveryBudget`）
    let mut recovery = compaction::RecoveryBudget::default();
    // 输出未完成时的「续写」预算：**两档独立计数，互不占用**。
    // `continues_used` 管环境没送完（截断 / 断流）；`reasoning_continues_used` 单独管
    // 「模型只想不写」。混用会把环境故障的恢复能力吃光——理由与实测见两个常量的文档。
    let mut continues_used: u32 = 0;
    let mut reasoning_continues_used: u32 = 0;
    // 续写前已交付的半截正文。交付与落库的是「半截 + 续写」拼起来的**完整内容**：
    // 旧实现只交付续写那一段，前半段只存在于事件流里（终态一回收就彻底消失），
    // 用户看到的就是「回答从中途开始」——与「输出一半就没有了」是同一类缺陷。
    //
    // **它是一次性缓冲，不是 run 级累加器**：拼接交付时当场清空（见下面 `std::mem::take`
    // 那一处）。`continues_used` 只限「续写几次」，既不限「拼哪段内容」，也不阻挡
    // `continue` 回到循环顶部——两件事必须分开管。
    let mut carry = String::new();
    // `carry` 里那几段正文对应的 live 块 id。
    //
    // 为什么必须跟着 `carry` 一起走：那几段正文**当时没有落成 assistant 行**（截断/断流
    // 的轮次不落库），它们的 live 块因此永远等不到「已落库」声明，会一直留在 `rows` 之后。
    // 而它们的内容随后被拼进下一行的正文——于是同一段文字出现两遍（历史行里一份、
    // live 里一份），且中间可能夹着插入的气泡。所以拼接落库时必须把这些块一并报成
    // 「已并入这一行」。
    let mut carry_blocks: Vec<String> = Vec::new();
    // 目标预算耗尽提示：在**下一个轮边界**注入（见 `persist_usage` 的调用点）。
    //
    // 为什么不在记账那一瞬直接 push：那时 assistant(tool_calls) 刚发出、工具结果还没回，
    // 插一条 user 消息会插进「调用 → 结果」配对中间，上游直接 400。在轮边界统一注入
    // （与补入输入同一个位置）则不破坏任何配对。
    let mut goal_steer: Option<String> = None;
    // turn-budget 提醒（Qoder `Yfo`）：本 run 的 `turnCount` 从 0 起算，每完成一次模型回答
    // 加一；原文在**发请求之前**用当前 `turnCount` 算提醒，所以第一轮（0）拿到 `Zne`
    // 指引、第二轮（1）起拿到 `Kne` 读数。注入位置与 `goal_state` 附件、补入输入同一处
    // 轮边界（紧贴在 assistant(tool_calls) 之后插会把调用与结果拆开）。
    //
    // 为什么按 run 计数而非按请求（原文 `turnCount` 也是每次 run 从 0 起）：`Zne` 只发一次，
    // 续跑轮必须看到累计值，否则每一轮都重新发一遍「This run has a turn budget」。
    super::turn_budget::reset(state, session_id, sink.run_id());
    // 上一次注入时用的 `turnCount`（Qoder `zfo` 的 `e !== i.turnCount` 判据）：同一轮内重进
    // 轮边界（空轮追问 / 续写提示）不再重发同一条提醒——它已经在 `messages` 里了，重发只会
    // 让同一段正文出现两遍。
    let mut turn_injected: Option<u64> = None;
    // 空轮（无工具调用且无正文）追问标记：整轮对话内仅允许一次，防止与模型互相空转
    let mut empty_round_retried = false;
    // 模型只吐正文、未调用 finish_task 就停下来：追问一次，要求它继续干活或显式结束。
    // 整轮限一次，防止模型反复拒绝 finish 时与宿主互相空转。
    let mut finish_nudge_retried = false;
    // Stop hook 的连续续跑次数（claude 口径 8 次封顶）。计数跨轮累计、由本 run 独有：
    // 没有它，一条「条件永不满足」的 Stop hook 会让任务永远不结束——而本仓不设轮次上限。
    let mut stop_hook_continues: u32 = 0;

    // 「收尾边界」上仍有**未注入**的补入输入时，先注入再继续本轮，不结束任务。
    //
    // 为什么必须有这一步：「运行中插入」的语义是「加入**本次任务**」（要另开一条任务请用
    // 排队），因此它只能等到「上一轮 LLM 请求完成之后」才注入（注入点见循环顶）——而模型
    // 恰恰会在这一轮声明收尾。旧实现在这类分支直接 `return`，那批输入就落在「既没进过模型
    // 上下文、也不再有轮边界」的夹缝里：用户界面已按「已插入」呈现，模型却从未看到它。
    //
    // 不会因此死循环：每条输入只被消费一次（`take_inputs` 真删除），条数另有上限
    // （`Db::MAX_INPUTS_PER_RUN`）。取消请求优先——用户已要求停止时不再开新轮，
    // 那批输入按既有终态路径（`finish_run` 转为 messages 行）留在历史里。
    macro_rules! inject_before_finish {
        () => {
            if !sink.cancelled() && sink.has_pending_inputs() {
                if !inject_pending_inputs(
                    state,
                    session_id,
                    &cwd,
                    sink,
                    &mut messages,
                    &mut msg_ids,
                ) {
                    return None; // DB 故障：以 error 收尾
                }
                tracing::info!(
                    run = %sink.run_id(),
                    "收尾边界发现未注入的补入输入，已注入并继续本轮任务"
                );
                continue;
            }
        };
    }

    // Stop hook（**外部脚本**）：本轮即将收尾时问一次用户配置的 hook。
    //
    // 拒绝 = 「现在还不能收尾」，把理由作为下一条 user 消息**继续本轮**——与 `/goal` 的
    // Stop 判定同一处置（那边是内部目标，这边是用户脚本）。区别只有一处：这里必须先看
    // 是否有计数余量（[`crate::integrations::hooks::MAX_STOP_CONTINUATIONS`]），否则用户脚本写错条件
    // 就让任务永不结束，而界面上只是「一直在跑」。
    //
    // 位置在 `stop_check!()` **之前**：外部脚本与内部目标都可能要求继续，两者的顺序不影响
    // 正确性（任一拒绝就继续），但「先问用户脚本」更符合直觉——用户配置的优先级高于内置目标。
    macro_rules! stop_hooks {
        ($last:expr) => {{
            if !hooks.is_empty() && stop_hook_continues < crate::integrations::hooks::MAX_STOP_CONTINUATIONS {
                let decision = hooks
                    .stop(session_id, sink.run_id(), $last, stop_hook_continues > 0)
                    .await;
                for msg in &decision.system_messages {
                    tracing::info!(run = %sink.run_id(), "hook 提示: {msg}");
                }
                if decision.blocked {
                    stop_hook_continues += 1;
                    let reason = decision.reason.clone();
                    tracing::info!(
                        run = %sink.run_id(),
                        count = stop_hook_continues,
                        max = crate::integrations::hooks::MAX_STOP_CONTINUATIONS,
                        "Stop hook 拒绝收尾，注入理由继续本轮: {reason}"
                    );
                    // 宿主文本、不落库：它是 hook 对**这一轮**的指令，刷新后不该作为
                    // 「用户说过的话」回放（与 goal_steer / 续写提示同一口径）。
                    messages.push(ChatMessage::text(
                        "user",
                        format!("[Stop hook] 现在还不能收尾：{reason}"),
                    ));
                    msg_ids.push(None);
                    continue;
                }
            }
        }};
    }

    // Stop 判定（Qoder \`goal-loop-stop\`）：本请求即将以 finish_task / 正文收尾，先问一次目标。
    //
    // \`Deny\` = 目标仍 active：把宿主提示作为下一条 user 消息**继续本轮**（Qoder 的
    // \`retryAsStopHook\`/\`after_hook_continuation\`），不退出 run；\`Allow\` 才真的收尾。
    //
    // 提示是宿主文本，不落库（与 \`goal_steer\` / 续写提示同一口径：刷新后不应作为
    // 「用户说过的话」重放）。
    //
    // **deny 后不要重置记账点**（2026-12 对抗审查 P3）：那会让「本轮开头到 deny 那一刻」
    // 那一段永久丢失（一次 45 s 的轮次下次从 0 起算），目标触顶暂停或正常完成时系统性少记。
    // 记账点只在下一次轮首由 `reset_wall_clock_mark` 一次性推进并记掉上一段，本处不能动它。
    macro_rules! stop_check {
        () => {{
            let decision = crate::engine::goal::stop::stop_decision(
                state,
                session_id,
                sink,
                Some(sink.wall_clock_mark()),
            );
            if let Some(text) = decision.injection {
                    tracing::info!(
                        run = %sink.run_id(),
                        kind = decision.continuation_kind,
                        turns = decision.turns_used,
                        "目标仍 active：Stop 判定 deny，注入续跑提示继续本轮"
                    );
                    messages.push(ChatMessage::text("user", text));
                    msg_ids.push(None);
                    // 不重置记账点（见 `stop_check` 上方注释）：下一轮轮首会一次性记掉。
                    continue;
                }
            }
        };
    }

    // 每轮注入 `goal_state` 附件（Qoder `Lmo` → `qne`）：仅当目标 `active`。
    //
    // 它是**临时消息**（不落库，msg_ids 记 None）：宿主对「本轮」的事实陈述，刷新后由
    // 目标行本身重建，不该作为「用户说过的话」出现在历史里。
    macro_rules! inject_goal_state {
        () => {
            if let Ok(Some(goal)) = crate::engine::goal::manager::refresh(&state.db, session_id) {
                if goal.is_active() {
                    let text = crate::engine::goal::prompt::goal_state_attachment(
                        &goal,
                        &crate::platform::clock::now_rfc3339(),
                    );
                    messages.push(ChatMessage::text("user", text));
                    msg_ids.push(None);
                }
            }
        };
    }

    loop {
        // 模型**每个工具轮重新确认**（热切换）：会话级切换是立即写库的
        // （`POST /api/sessions/:id/model`），而历史上它要到下一个 run 才生效——运行中切模型于是
        // 表现为「界面已显示新模型、任务还在用旧的」，且两边都不报错。
        // 处置分两档（别合并）：**system 只在自述事实真变了的时候重建**（稳态下 system 一个字节
        // 都不动，上游前缀缓存不被无谓击穿），而**执行参数每轮无条件换成最新那份**。
        //
        // 位置在自动压缩检查**之前**：`context_window` 是这次解析出的那份配置的字段，
        // 本轮的压缩阈值必须按它判定——见下面 `identity_changed` / `exec_changed` 的注释。
        //
        // 自述事实 = 渲染进 system 的那份投影（配置名 / 上游 id / 图片能力）：只有它变了才
        // 刷新 system，因此「system 说的模型」与「本轮请求的模型」不可能分叉。
        // 代价：每轮一次设置读取 + 模型列表 JSON 解析——与一轮 LLM 请求相比可忽略。
        //
        // 解析不出来（模型被删/停用 → mock 模式）时不动本轮：`run_exec` 开头的 `cfg` 仍可用，
        // 中断任务比继续跑一轮更糟；下一次真的配好了会在那一轮生效。
        if let Some((mut next_cfg, next_identity)) = load_llm_config(state, session_id).await {
            // 会话粘性：`load_llm_config` 返回的配置不带会话 id（那是调用方补的）。
            next_cfg.session_id = session_id.to_string();
            // **执行参数每轮都换，不等 identity 变化**（2026-12 修）：
            // `context_window` / `max_tokens` / 思考档位 / 端点 / 密钥都不出现在提示词里，
            // 换掉它们不重写任何前缀，却直接决定这一轮请求怎么发、**压缩阈值怎么算**。
            //
            // 旧实现只在 `model_identity` 变化时才整体替换 `cfg`，于是「只改窗口、不改模型」
            // 的编辑要等到**下一个任务**才生效：界面读的是库里的新窗口（实测 400k、占用 454k
            // 显示 113%），循环里仍拿旧窗口（1M → 阈值 85 万）判定 ⇒ 既不压缩，也说不清为什么。
            // 同一条事实两个答案（界面一个、执行一个），正是「改了不生效」的典型形态。
            let identity_changed = next_identity != model_identity;
            let exec_changed = cfg.context_window != next_cfg.context_window
                || cfg.max_tokens != next_cfg.max_tokens
                || cfg.base_url != next_cfg.base_url
                || cfg.api_key != next_cfg.api_key;
            let old_model = cfg.model.clone();
            cfg = next_cfg;
            if identity_changed {
                let old_identity = std::mem::replace(&mut model_identity, next_identity);
                // 段里的 token 清单是环境段的一部分：整段替换要把它一起带上，
                // 否则新段比旧段少一段内容，替换后这份清单静默消失。
                let tokens = crate::security::tokens::prompt_section();
                let replaced = messages
                    .first()
                    .and_then(|m| m.content.as_deref())
                    .and_then(|sys| {
                        crate::prompt::render::refresh_env(
                            sys,
                            &cwd,
                            &tokens,
                            Some(&old_identity),
                            Some(&model_identity),
                        )
                    });
                let text = match replaced {
                    Some(t) => t,
                    None => {
                        // 旧环境段不在 system 里（自定义指令改过它、或 system 结构被外部改过）：
                        // 整份重渲染一次——「system 说的模型」必须等于本轮请求的那个，不能留矛盾。
                        tracing::warn!(
                            run = %sink.run_id(),
                            "环境段未能就地替换，改为整份重渲染 system（模型事实须与本轮请求一致）"
                        );
                        build_system_text(
                            &state.db,
                            state,
                            &cwd,
                            Some(session_id),
                            Some(&model_identity),
                            &hits.touched,
                        )
                        .await
                    }
                };
                if let Some(first) = messages.first_mut() {
                    first.content = Some(text);
                }
                tracing::info!(
                    run = %sink.run_id(),
                    from = %old_model,
                    to = %cfg.model,
                    vision = cfg.vision,
                    "本会话的模型已变化，本轮起即时生效（system 自述事实同步刷新）"
                );
            } else if exec_changed {
                // 只改执行参数（窗口 / 输出上限 / 端点 / 密钥）：system 一个字节都不动，
                // 前缀缓存不受影响，只记一行便于事后归因「那次改动到底什么时候生效的」。
                tracing::info!(
                    run = %sink.run_id(),
                    model = %cfg.model,
                    context_window = cfg.context_window,
                    max_tokens = cfg.max_tokens,
                    "模型的执行参数已更新，本轮起即时生效（system 无需重写）"
                );
            }
        }

        // 每轮 LLM 调用前的自动压缩检查
        if context::needs_compaction(&messages, cfg.context_window, &compaction_cfg) {
            // 自动摘要也是 LLM 请求，停止按钮必须能打断它，不能等摘要完成后才检查取消。
            let compact_result = tokio::select! {
                result = compact_with_llm(state, &cfg, &messages, &schemas) => result,
                _ = sink.cancelled_changed() => {
                    tracing::info!(run = %sink.run_id(), "任务在上下文压缩期间被取消");
                    return None;
                }
            };
            match compact_result {
                Ok(res) if res.dropped_count > 0 => {
                    if !apply_compaction(state, session_id, &res, sink, &mut messages, &mut msg_ids)
                    {
                        // 落库失败 / id 表不等长：内存与库都保留原样，改走硬裁（它也落库）。
                        tracing::warn!("自动压缩未能提交，降级为硬裁剪");
                        degrade_trim(state, session_id, &cfg, sink, &mut messages, &mut msg_ids);
                    }
                }
                Ok(_) => degrade_trim(state, session_id, &cfg, sink, &mut messages, &mut msg_ids),
                Err(e) => {
                    tracing::warn!("自动压缩失败，降级为硬裁剪: {e:#}");
                    degrade_trim(state, session_id, &cfg, sink, &mut messages, &mut msg_ids);
                }
            }
        }

        // 协作式取消：每轮 LLM 调用前检查（当前工具执行完成后、下轮边界优雅停止）
        if sink.cancelled() {
            tracing::info!(run = %sink.run_id(), "任务被取消，停止执行");
            return None;
        }
        // 运行中补入的用户消息：在**轮边界**注入（上一轮 assistant 已完成、工具结果已全部
        // 入库并 push 进 messages/msg_ids，此刻追加 user 消息不会破坏配对与位置对齐）。
        // 绝不插在工具轮中间——那会插进 assistant(tool_calls) 与 tool 结果之间，破坏配对。
        if !inject_pending_inputs(state, session_id, &cwd, sink, &mut messages, &mut msg_ids) {
            return None; // DB 故障：以 error 收尾
        }
        // 目标预算刚耗尽：让模型知道（收尾这一轮，别开新工作）。临时消息不落库——
        // 它是宿主对**这一轮**的收尾指令，刷新后不该作为「用户说过的话」回放。
        // 目标 wall-clock：每轮请求前把自上次记账以来走过的秒数累进目标的 `run_seconds`
        // （Qoder \`wallClockLastAccountedAt\` 的口径；只对 active 目标累加）。
        {
            let since = sink.reset_wall_clock_mark();
            // 记账失败只少记时长（下一轮会从新的起点继续），不终止本轮；但必须留痕。
            if let Err(e) =
                crate::engine::goal::manager::account_wall_clock(&state.db, session_id, since)
            {
                tracing::warn!(session = %session_id, "目标墙钟记账失败，本轮时长未计入: {e:#}");
            }
        }
        // 每轮 `goal_state` 附件（Qoder `Lmo`）：位置与补入输入同处轮边界。
        inject_goal_state!();
        // turn-budget 提醒（Qoder `Yfo`）：按**当前**已完成轮数算，第二轮起是剩余轮次读数。
        // 临时的 user 消息不落库（`msg_ids` 记 `None`），刷新后由时间线重建。
        if let Some(cfg) = super::round_support::load_model_cfg(state, session_id) {
            let turn = super::turn_budget::turn_count(state, session_id, sink.run_id());
            let steer = if turn_injected == Some(turn) {
                None
            } else {
                turn_injected = Some(turn);
                super::turn_budget::reminder_messages(&cfg, turn)
            };
            if let Some(steer) = steer {
                messages.push(ChatMessage::text("user", steer));
                msg_ids.push(None);
            }
        }
        if let Some(steer) = goal_steer.take() {
            messages.push(ChatMessage::text("user", steer));
            msg_ids.push(None);
        }
        // 能力边界**每个工具轮重新确认**：改了模式（设置页「模式」分区保存也算）、工作区被删，
        // 从这一轮起立即生效——下发集合与执行拒绝同时收紧。
        // 位置在注入之后、组装请求之前：此刻重建的 `schemas` 才是本次请求真正下发的那一份。
        let now = CapabilitySnapshot::of(&cwd, state.mcp.revision(), state.plugins.revision());
        if now != caps {
            caps = now;
            schemas = build_round_tools(state, &cwd, Some(session_id)).await;
            tracing::info!(
                run = %sink.run_id(),
                cwd = %cwd,
                read_only = !caps.workspace_exists,
                tools = schemas.len(),
                "能力边界已变化（工作区状态 / MCP 工具集合），本轮起即时生效"
            );
        }
        // 轮边界**一次取库**，两件事都用它（判据见 `ContextHits`：必须重新取库，拿上一轮
        // 的切片重算会让「变了没」恒为「没变」）。
        //
        // ① 文件触发的技能：`SKILL.md` 的 `globs` 命中了本会话读写过的文件、而会话里还
        //    没有**完整的**那条 `use_skill` 调用对 → 补一条（与模型自己调用同一条链路）。
        //    整条还在上下文里就跳过，被压缩/裁剪掉才会再补。
        let rules_changed = hits.refresh(state, &cwd, session_id);
        if !inject_triggered_skills(
            state,
            session_id,
            &cwd,
            sink,
            cfg.vision,
            &skill_scope,
            &hits.touched,
            &mut messages,
            &mut msg_ids,
        )
        .await
        {
            return None; // DB 故障：以 error 收尾（与工具轮同一处置）
        }
        // ② 规则 `globs` 档的命中集合变了就重渲染 system：「模型看过那个文件，规矩才到它
        //    眼前」这条语义必须赶在本轮请求之前。稳态下 system 一个字节都不动。
        if rules_changed {
            let text = build_system_text(
                &state.db,
                state,
                &cwd,
                Some(session_id),
                Some(&model_identity),
                &hits.touched,
            )
            .await;
            if let Some(first) = messages.first_mut() {
                first.content = Some(text);
            }
            tracing::info!(
                run = %sink.run_id(),
                hits = ?hits.names,
                "规则 globs 命中集合变化，system 已重渲染"
            );
        }

        let RoundOutcome {
            message,
            finish_reason,
            usage,
            reasoning,
            blocks,
        } = match stream_round(
            state,
            &cfg,
            session_id,
            &mut messages,
            &mut msg_ids,
            &schemas,
            sink,
            &mut recovery,
        )
        .await
        {
            Some(m) => m,
            // 结果未知（DB 故障或错误已上报）：这一轮**不**算进 `turnCount`
            // （原文 `Yfo` 在 `runTurn` 正常返回之后才推进计数）。
            None => return None,
        };
        // 一条**完整**的模型回答：`turnCount += 1`（Qoder 每轮请求返回后推进）。下一个轮边界
        // 读到的就是这个新值——第二轮拿到 `Kne(23)`，与原文一致。
        super::turn_budget::note_completed(state, session_id, sink.run_id());
        let truncated = finish_reason.as_deref() == Some("length");
        // 上游没给出结束信号就断流（`llm::spawn_stream_reader` 投递 Incomplete）。
        // 与截断同类处置（都不能当成模型说完了），但提示文案不同：
        // 截断是本地 max_tokens 小了，断流是链路被掐断，模型该做的事不一样。
        let broken = finish_reason.as_deref() == Some(INCOMPLETE_REASON);
        // 正常结束但只有思考、没有正文（推理模型把预算花在思考上，或上游在思考阶段收尾）。
        // 旧实现把它当「空轮」，追问文案是「你没有输出任何内容」——与模型看到的事实不符
        // （它明明写了很长的思考），于是往往再想一遍还是不写正文。
        let reasoning_only = finish_reason.as_deref() == Some(REASONING_ONLY_REASON);
        // 本轮「模型还没说完」：三者共用「把已收到的内容留下 + 追问续写」的处置。
        let unfinished = truncated || broken || reasoning_only;
        // 对应的续写提示（按原因分开：同一句话不能在两种故障下都成立）
        let continue_hint = if broken {
            STREAM_BREAK_HINT
        } else if reasoning_only {
            REASONING_ONLY_HINT
        } else {
            TRUNCATION_HINT
        };

        if let Some(calls) = &message.tool_calls {
            if !calls.is_empty() {
                // 截断/中断的工具调用参数不可信（JSON 可能被切断）：不执行，提示模型精简后重发（整轮限次）
                if truncated || broken {
                    if continues_used >= MAX_CONTINUES {
                        let msg = "模型输出因 max_tokens 上限或上游中断而未完成，工具调用不完整，已停止。请调大模型 max_tokens 配置、或检查上游服务后重试";
                        let _ = sink.emit(&ChatEvent::error(msg));
                        return None;
                    }
                    continues_used += 1;
                    // 本轮已吐出的正文同样属于「已交付内容」，进 carry（不能只丢工具调用而忘正文）。
                    // **只搬正文块 id**：`blocks` 在有思考时还含 reasoning 块，而 carry 落库行只存正文；
                    // 把 reasoning id 一并声明成「已落库」会让那段思考在界面上消失却查无此行。
                    let content = message.content.as_deref().unwrap_or("");
                    if !content.is_empty() {
                        carry.push_str(content);
                        if let Some(id) = blocks.first() {
                            carry_blocks.push(id.clone());
                        }
                    }
                    tracing::warn!(
                        run = %sink.run_id(),
                        broken,
                        used = continues_used,
                        "工具调用未完成（截断/上游中断），丢弃不完整调用并提示模型重发"
                    );
                    messages.push(ChatMessage::text("user", continue_hint.to_string()));
                    msg_ids.push(None); // 临时提示消息不入库
                    continue;
                }
                // 序列化 assistant 的 tool_calls：失败绝不能静默写空串——
                // 空串落库后历史重建时 `from_str("")` 必失败，assistant 丢掉它声明的
                // tool_calls 而 tool 结果行还在，变成只能靠 heal_orphan_tool_calls 删除的孤儿。
                // 这里是内部数据序列化，失败即代表不变量被破坏，直接报错终止本轮。
                let calls_json = match serde_json::to_string(&calls) {
                    Ok(j) => j,
                    Err(e) => {
                        tracing::error!(run = %sink.run_id(), "tool_calls 序列化失败（不变量被破坏）: {e}");
                        let _ = sink.emit(&ChatEvent::error(format!(
                            "工具调用序列化失败，已中止本轮以避免写入损坏历史: {e}"
                        )));
                        return None;
                    }
                };
                let assistant_msg = state.db.insert_message(
                    session_id,
                    NewMessage::assistant_calls(message.content.as_deref(), &calls_json)
                        .with_reasoning(reasoning.as_deref()),
                );
                if let Err(e) = &assistant_msg {
                    // 入库失败：内存 messages 仍回填，但后续 tool 结果入库后 DB 里只有 tool 无 assistant
                    // （游离 tool），下次会话将由 heal_orphan_tool_calls 自愈删除；此处告警便于排查。
                    tracing::error!(
                        "assistant(tool_calls) 入库失败（DB 故障？），下次会话将自愈游离 tool: {e}"
                    );
                }
                if let Some(steer) = persist_usage(
                    state,
                    session_id,
                    usage.as_ref(),
                    assistant_msg.as_ref().ok(),
                    sink,
                ) {
                    goal_steer = Some(steer);
                }
                // 广播「正文/思考已成历史行」：前端据此把本轮 live 块换成 `rows` 里的这一行。
                //
                // 必须在这里发（紧随落库），不能等整轮工具跑完：这两块的内容此后**只**由
                // 消息行承载，而工具执行可能长达几分钟——晚发就等于让 live 副本（在 `rows`
                // 之后）与历史行（在正确位置）并存，中途插入的气泡被夹在两者之间。
                // 入库失败时不发：块没有对应的行，前端应继续渲染 live 副本。
                if let Ok(m) = &assistant_msg {
                    emit_block_persisted(sink, m.id, &blocks);
                }
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: message.content.clone(),
                    tool_calls: message.tool_calls.clone(),
                    tool_call_id: None,
                    images: Vec::new(),
                    // 本轮思考必须进内存历史：下一轮请求要把它原样送回（DeepSeek 思考模式
                    // 对带 tool_calls 的一轮是硬要求），否则紧接着的那次请求就是 400。
                    reasoning: reasoning.clone(),
                });
                msg_ids.push(assistant_msg.as_ref().ok().map(|m| m.id));
                // 阶段一：解析参数并按顺序广播全部 ToolStart
                //
                // 关键（2026-09-12 重构）：**不再**往工具参数 args 里注入 cwd / _vision。
                // 这两项走带外执行上下文 `ToolContext`，只交给内置工具；外部 MCP 工具的 args
                // 原样透传（server 的 zod `.strict()` schema 会拒绝未知键，实测 `_vision` 报错）。
                // 旧实现「无条件注入 + mcp.rs 事后剥离」是两处对立补丁，现已从结构上消除。
                if !execute_tool_round(
                    state,
                    session_id,
                    &cwd,
                    sink,
                    calls,
                    cfg.vision,
                    &hooks,
                    &mut messages,
                    &mut msg_ids,
                )
                .await
                {
                    return None; // DB 故障：以 error 收尾
                }
                // 收尾边界上仍有未注入的补入输入 → 先注入再继续本轮（判据与说明见 `inject_before_finish!`）
                inject_before_finish!();
                // finish_task 的显式收尾优先于正文：模型成功调用它，本轮就在这里结束。
                //
                // **不再有 summary**（2026-11 删除）：结论由工具结果行里的 `blocks` 承载，
                // 前端按 DSL 渲染成结论卡；Done 事件只带上模型本轮写过的正文，不再用一句
                // 摘要顶替它。用户读到的过程与卡片都在，没有任何一段被浓缩或折叠。
                if last_finish_result(&messages).is_some() {
                    // **carry 必须在这里一起消费**（2026-11-21 修）。
                    //
                    // `carry` 是「之前某轮被截断 / 断流时已经流式交付给前端、但没有落成
                    // assistant 行的半截正文」。本 run 走到这个 `return` 就等于结束，而
                    // `carry` 是循环内的局部变量——不拼进来它随即销毁，那段正文此后只存在
                    // 于事件流里，终态回收一过就再也查不到（用户看到的就是「回答从中途
                    // 开始」）。
                    //
                    // 两条不变量，改这块时都不能破：
                    //
                    // 1. **新行必须排在本轮 assistant 行之前**（`persist_carry` 的 `before`）。
                    //    它是新插入的、id 最大，按 id 追加会让 F5 后的顺序变成
                    //    「本轮正文 → 结论卡 → 更早的半截」，与流式期相反。
                    // 2. **落库失败也照常走下面的 `stop_check!()`**：收尾分支曾在这里
                    //    `None => return`，于是「carry 只是纯空白」或「DB 写失败」这两种
                    //    **本可以继续跑**的情形会绕过 `/goal` 的 Stop 判定，目标被静默终止。
                    let text = message.content.clone().unwrap_or_default();
                    // `Done.text` 的契约是「**本轮正文**的权威全文」——**不带 `carry` 前缀**。
                    //
                    // 前缀已经有自己的消息行（`persist_carry` 落的那一行，位置在本轮行之前）
                    // 与 `block_persisted` 声明；再把它拼进 `Done.text`，前端 `done` 分支会把
                    // 「前缀 + 本轮正文」整段覆盖到**当前这一轮的正文块**上，于是那段前缀多渲染
                    // 一遍，直到这次重拉落地（重拉失败时一直留着）。只有 Stop hook 需要
                    // 「拼起来的完整内容」，所以拼接结果只交给它。
                    let mut delivered = text.clone();
                    if !carry.is_empty() {
                        let earlier = std::mem::take(&mut carry);
                        let absorbed = std::mem::take(&mut carry_blocks);
                        let anchor = assistant_msg.as_ref().ok().map(|m| m.id);
                        if let Some(id) = persist_carry(state, session_id, &earlier, anchor) {
                            emit_block_persisted(sink, id, &absorbed);
                        }
                        delivered = format!("{earlier}{text}");
                    }
                    stop_hooks!(&delivered);
                    stop_check!();
                    return Some(text);
                }
                continue; // 带着工具结果继续问 LLM
            }
        }

        // 空轮护栏：既没有工具调用、又没有**任何正文**，说明这一轮什么都没产生
        // （上游流异常收尾、`content=None`、或模型只发了一个空 delta）。
        //
        // 若直接把它当成"最终回答"，任务会以 status=done 静默结束，而界面上只留下
        // 一句开场白或干脆空白——用户看到的就是"任务莫名中断、什么都没做"。
        // 这是本宿主最隐蔽的一类逻辑错误：终态写入是成功的，一切日志都显示正常。
        //
        // 处理：先原地重问一次（把空轮如实记进上下文，让模型接着产出）；仍然空轮则
        // 明确以 error 收尾，让前端显示失败原因而不是伪装成完成。
        if message.content.as_deref().unwrap_or("").trim().is_empty() && !unfinished {
            if !empty_round_retried {
                empty_round_retried = true;
                tracing::warn!(
                    run = %sink.run_id(),
                    "本轮既无工具调用也无正文（空轮），追问模型续写（仅一次）"
                );
                messages.push(ChatMessage::text("user", EMPTY_ROUND_HINT.to_string()));
                msg_ids.push(None); // 临时提示不入库
                continue;
            }
            let msg =
                "模型本轮既未调用工具、也未输出任何正文（疑似上游流异常收尾），任务无法继续。\
                       请重试；若反复出现，请检查模型配置或上游服务状态";
            let _ = sink.emit(&ChatEvent::error(msg));
            return None;
        }

        // 无工具调用：这不再是「最终回答」。模型必须显式调用 finish_task 才能结束。
        // 正文仍要落库（用户已经在流式阶段看到了），然后追问它继续干活或 finish。
        let text = message.content.unwrap_or_default();
        // 追问次数已用尽却仍「没说完整」：**以失败收尾**，不再落入下面的「按完成结束」。
        //
        // 为何不能继续往下走：下端默认把正文当交付物（`return Some(text)`），而此时
        // `text` 要么是半截、要么是空串——前者会把截断当成功，后者会给出一个
        // **空白且状态为 done** 的任务（用户什么也看不到，日志一切正常）。
        let mut exhausted = false;
        if unfinished {
            // 按**故障类型**取各自的配额（理由见 `reasoning_continues_used` 的声明处）：
            // `reasoning_only` 是「模型只想不写」，与截断/断流（环境没送完）不是同一件事，
            // 因此不能蚕食它们的恢复预算。
            let (used, max) = if reasoning_only {
                (&mut reasoning_continues_used, MAX_REASONING_CONTINUES)
            } else {
                (&mut continues_used, MAX_CONTINUES)
            };
            if *used < max {
                *used += 1;
                // 半截正文先进 carry：交付与落库必须是拼起来的完整内容（见 carry 声明处）。
                // 只有思考内容时 `text` 为空——那就什么都不带，只把追问交给模型。
                if !text.is_empty() {
                    carry.push_str(&text);
                    // 本轮的 live 块跟着 `carry` 走：这一段正文没有自己的历史行，
                    // 内容会被拼进下一行（见 `carry_blocks` 的声明处）。
                    // **只搬正文块 id**（`blocks` 的首项；reasoning 块不随 carry 落库）。
                    if let Some(id) = blocks.first() {
                        carry_blocks.push(id.clone());
                    }
                    messages.push(ChatMessage {
                        role: "assistant".into(),
                        content: Some(text.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                        images: Vec::new(),
                        // 半截正文那一轮同样带回思考：下一轮请求要把历史里每一轮的思考
                        // 一起送回去（DeepSeek 思考模式的要求），丢掉只会让模型自己的
                        // 上下文前后不一致。
                        reasoning: reasoning.clone(),
                    });
                    msg_ids.push(None);
                }
                tracing::warn!(
                    run = %sink.run_id(),
                    truncated,
                    broken,
                    reasoning_only,
                    used = *used,
                    max,
                    "本轮输出未完成，已提示模型接着写"
                );
                messages.push(ChatMessage::text("user", continue_hint.to_string()));
                msg_ids.push(None);
                continue;
            }
            exhausted = true;
            let _ = sink.emit(&ChatEvent::error(if broken {
                "上游连续在未给出结束信号（finish_reason / [DONE]）前断开连接，已交付目前收到的内容；回复可能不完整。请重试，或检查上游服务状态"
            } else if reasoning_only {
                "模型只输出了思考内容、没有正文（已自动追问仍未改善）。请重试，或检查该模型/上游对本次请求的支持情况"
            } else {
                "模型输出因 max_tokens 上限被截断（finish_reason=length），回复可能不完整。请调大模型 max_tokens 配置"
            }));
        }
        // 与续写拼接后才交付与落库（carry 为空时逐字节等同旧行为）。
        //
        // 注：`messages` 里保留的是「半截正文单独一条 assistant + 续写提示」
        //（模型的上下文据此知道从哪里接着写），而 DB 行与返回给前端的是拼接结果——
        // 两者只有这一点差异，且刷新后（由 DB 重建）看到的正是拼接后的完整正文。
        //
        // **拼进去就等于消费掉，必须当场清空**（`std::mem::take`）：`carry` 是 run 级变量，
        // 而下面还有两条 `continue`（finish 追问、收尾边界补入输入）会回到循环顶部。不清空时
        // 同一段半截正文会被拼进**之后每一轮**以正文收尾的交付物里——实测形状：
        // 截断轮收下 `A` 之后，第二、三轮落库分别是 `AB`、`AC`（`A` 出现两遍）。
        let text = if carry.is_empty() {
            text
        } else {
            format!("{}{text}", std::mem::take(&mut carry))
        };
        // 空内容不得落成一条 assistant 行：DB 里多一条空行不会让用户看到任何东西，
        // 却会让「已交付」与「什么都没说」在历史里变得一样（排查时无法区分）。
        //
        // 但**只有思考、没有正文**的那一轮例外：思考本身就是用户看得见的内容，
        // 丢掉它等于让刷新后的历史比流式期少一块（正是「思考过程刷新后消失」这个
        // bug 的形态）。判据因此是「正文与思考都为空」才不落库。
        let assistant_msg = if text.is_empty() && reasoning.is_none() {
            Ok(None)
        } else {
            state
                .db
                .insert_message(
                    session_id,
                    NewMessage {
                        role: "assistant",
                        // 正文为空时写 NULL 而不是空串：`None` 与「确实有正文」可区分，
                        // 前端据此不渲染空气泡。
                        content: (!text.is_empty()).then_some(text.as_str()),
                        ..NewMessage::default()
                    }
                    .with_reasoning(reasoning.as_deref()),
                )
                .map(Some)
        };
        // 落库失败**必须留一条日志**：`Done` 事件已经带着正文，流式期一切正常，所以
        // 用户唯一能察觉的时机是刷新之后「那段答案没了」——如果这里也不记，
        // 事故现场与「模型本来就没说」在日志里完全一样，运维无从归因。
        // 同文件另外三条落库路径都已记日志（mock 路径 / assistant(tool_calls) 路径 /
        // `persist_carry`），这里是唯一例外，属于漏写而不是有意静默。
        // 不把终态改成 `error`：正文已经交付给用户，判成失败反而误导（2026-09-25 的行为口径）。
        if let Err(e) = &assistant_msg {
            tracing::warn!(session = %session_id, "终态正文落库失败（刷新后少一段）：{e:#}");
        }
        // 空内容时不落库（`Ok(None)`）——因此取 `Message` 引用要先展平两层 `Option`。
        //
        // 落库声明同时覆盖 `carry` 吸收掉的更早那几段（它们的内容已并入这一行）。
        if let Ok(Some(m)) = &assistant_msg {
            let mut persisted = blocks.clone();
            persisted.extend(std::mem::take(&mut carry_blocks));
            emit_block_persisted(sink, m.id, &persisted);
        }
        if let Some(steer) = persist_usage(
            state,
            session_id,
            usage.as_ref(),
            assistant_msg.as_ref().ok().and_then(|m| m.as_ref()),
            sink,
        ) {
            goal_steer = Some(steer);
        }
        messages.push(ChatMessage {
            role: "assistant".into(),
            content: Some(text.clone()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            // 与 DB 行同源：落库的那份思考也要留在内存历史里，供下一轮原样回传。
            reasoning: reasoning.clone(),
        });
        msg_ids.push(
            assistant_msg
                .as_ref()
                .ok()
                .and_then(|m| m.as_ref().map(|m| m.id)),
        );
        // 续写次数用尽仍未完成：不落入下端的「按完成结束」（那会把半截/空内容当交付物）。
        if exhausted {
            return None;
        }
        if !finish_nudge_retried {
            finish_nudge_retried = true;
            tracing::info!(
                run = %sink.run_id(),
                "本轮无工具调用（未调用 finish_task），追问模型继续或显式结束（仅一次）"
            );
            messages.push(ChatMessage::text("user", FINISH_NUDGE_HINT.to_string()));
            msg_ids.push(None);
            continue;
        }
        // 追问过一次，模型仍然只吐正文、不调用 `finish_task` —— 先注入未消费的补入输入
        // （那批输入此刻到达就是「最后一轮纠偏」，用户明确期待它生效），没有才按完成收尾。
        inject_before_finish!();
        // 追问后模型仍然只吐正文、不调用 `finish_task` —— **按完成收尾**，不再记 error。
        //
        // 为什么改（2026-09-25 实测）：只读模式的两条真实任务都栽在旧行为上。模型给出完整、
        // 正确的结论后被追问，逐字复述同一段正文，于是任务被记成 `error`
        // 「模型连续两轮都没有调用 finish_task」——而用户已经在流式视图里看到了答案。
        // 那既不是失败也没法恢复（「请重试」只会让人重跑一次已经成功的任务）。
        //
        // 保留追问那一轮的理由：它能拉回真正中途停下的模型（只吐一句开场白就结束）。
        // 拉不回来的情况按「模型以正文交付」处理——这与 codex 的 end-of-turn 语义一致。
        tracing::info!(
            run = %sink.run_id(),
            "追问后模型仍以正文收尾（未调用 finish_task），按完成结束任务"
        );
        stop_hooks!(&text);
        stop_check!();
        return Some(text);
    }

    // 本函数任一路径返回前清掉本轮起点（配对 \`GoalSlot::begin_turn\`）。
    // 循环内所有退出都是 `return`（无 `break`），故此处不可达；保留一个带原因的收尾
    // 以防未来引入 `break` 时静默停住任务。
    //
    // **循环不设轮次上限**（2026-11-26 删除了 `MAX_ROUNDS`：它把一次正常的长任务截断成
    // error，进而把 `/goal` 迁成 blocked）。退出只由取消、finish_task、以及各类
    // 「环境没送完 / 模型只想不写」的有界追问负责，它们都走 `return`，不影响本段结论。
    #[allow(unreachable_code)]
    {
        let _ = sink.emit(&ChatEvent::error(
            "迭代循环异常退出（循环已无 break 路径，出现此消息说明代码被改动）",
        ));
        None
    }
}
