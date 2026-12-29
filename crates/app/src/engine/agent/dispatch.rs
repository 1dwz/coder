//! 「启动一个 run」的全部准备动作：读状态 → 注册活跃 entry → 检查取消 → 幂等插入
//! user 消息 → 标 running → 执行 → 终态落库。
//!
//! 从 `agent/mod.rs` 切出（2026-12-08）：那个文件已到 1200 行上限，而这一段是一个
//! 自洽的关心点——它回答「一条 run 怎么从库里的一条记录变成一次真实执行」，
//! 与轮次编排、上下文治理都正交。**只改位置与可见性，语义一行不改。**

use super::*;
/// 统一执行入口：加载 run → 注册活跃 entry → 幂等插入 user 消息 → 执行 → 终态落库。
pub(super) async fn run_dispatch(state: SharedState, run_id: String) -> Option<String> {
    // 「查不到」与「读不出来」必须分开报：两者都跳过本次执行，但排查方向完全相反——
    // 前者是任务真的不存在（调用方给错了 id / 已被删），后者是 DB 故障。
    //
    // DB 瞬时故障做**有界短退避重试**（恢复调度只在启动跑一次，没有第二次机会）；
    // 仍失败才放弃，且日志如实说「需重启后恢复」，不再声称恢复调度会自动接上。
    let run = {
        let mut attempt = 0usize;
        loop {
            match state.db.get_run(&run_id) {
                Ok(Some(run)) => break run,
                Ok(None) => {
                    tracing::warn!(run = %run_id, "任务不存在，跳过执行");
                    return None;
                }
                Err(e) => {
                    if attempt >= 3 {
                        tracing::error!(
                            run = %run_id,
                            "读取任务失败，重试 3 次仍不可用（任务停在 pending，需重启后恢复调度）: {e:#}"
                        );
                        return None;
                    }
                    let delay_ms = [200u64, 500, 1000][attempt];
                    attempt += 1;
                    tracing::warn!(
                        run = %run_id,
                        attempt,
                        delay_ms,
                        "读取任务失败，短暂退避后重试: {e:#}"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                }
            }
        }
    };
    // 停止按钮可能先于后台 spawn 生效；已取消的 pending run 不得再启动。
    if run.status == "cancelled" {
        tracing::info!(run = %run_id, "任务在启动前已被取消，跳过执行");
        // 这个 run 可能持有一张续跑许可（自动续跑 run 建出后被停止 → 取消落库、从未跑到
        // begin_turn）：照 cancelled 语义结算，否则许可永不释放、目标卡在 active/Running
        // 再也不会续跑（评审 P2）。未持许可的普通 run 走 release_turn 摘排队键（幂等）。
        super::goal_host::settle_goal_turn(&state, &run.session_id, &run_id, "cancelled", None)
            .await;
        // 取消也是**终态**：不在这里推一次队列，该会话排着的任务就永远不动（`recover_runs`
        // 不碰队列，而这一步没有活跃 entry 可释放，`finalize_run` 也不会跑）——界面照旧
        // 显示「排队中」，用户只能再排一条才会被动推一次（2026-12 审查 P1）。
        // 下一行是**幂等**的：无排队任务时它什么都不做。
        let _ = settle_after_run(&state, &run.session_id);
        // 若之前有被延后的目标续跑在等这个活跃位，这里重排它（未持许可的 run 也可能承载它）。
        super::goal_host::resume_after_run(&state, &run.session_id);
        return None;
    }
    // 防重复执行：另一执行者已注册（如双重恢复调度）→ 静默让位，不重复跑
    let Some(sink) = state.runs.ensure_active(&run_id, &run.session_id) else {
        tracing::warn!(run = %run_id, "任务已在执行中，跳过重复调度");
        return None;
    };
    // 目标轮次准入（qwen `claimGoalTurn`）：本会话有活跃 Goal 就认领一张许可（turn_key = run_id）。
    // 自动续跑 run 的许可已由运行时铸出、并由 `EngineHost::start_goal_turn` 把 turn_key
    // 改挂成这个 run_id，这里取回的是同一张。
    //
    // 顺序**先 begin_turn 再 bind_host**：bind_host 会立刻尝试排续跑，本轮还没占住许可时
    // 一个「目标 active 且空闲」的会话会被它再排出一轮自动续跑（抢在本 run 之前开跑）。
    // 子代理 / 队友会话不接 Goal（三个目标工具对它们不下发，见 tools 装配）。
    if crate::engine::subagent::can_dispatch(&state.db, &run.session_id) {
        let service = crate::engine::goal::service(&state);
        let _ = service.begin_turn(&state, &run.session_id, &run_id);
        super::goal_host::bind_host(&state, &run.session_id);
    }
    // 覆盖「首次读取 pending → cancel_run 落库 → ensure_active 注册」竞态。
    // 此时主动发送一次信号，下面的 finalize 会发 cancelled 事件并释放 entry。
    // 读失败按「没被取消」继续（2026-11-24 加日志）：这里判的是**竞态窗口**——
    // 「首次读取 pending → cancel_run 落库 → ensure_active 注册」之间的取消。读不出来
    // 时不能当成「已取消」（那会把一个正常任务直接终结），但也不能毫无痕迹：记 warn
    // 让「取消了却没生效」有据可查，随后 `finalize_run` 的终态由正常路径决定。
    let cancelled_before_start = match state.db.get_run(&run_id) {
        Ok(Some(r)) => r.status == "cancelled",
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(run = %run_id, "启动前读取任务状态失败，按未取消继续: {e:#}");
            false
        }
    };
    if cancelled_before_start {
        state.runs.request_cancel(&run_id);
        return finalize_run(&state, &run_id, &sink, None, &run.session_id).await;
    }
    // 没改成 running = 在这段窗口里被别人改走了（典型：用户点了停止，取消走的是
    // 纯落库分支并删掉 `cancel_requested:` 键）。必须打住，否则就是「点了停止、任务照跑、
    // 日志无声」（2026-12 对抗审查第十八轮 P2）。
    match state.db.update_run_status(&run_id, "running") {
        Ok(true) => {}
        Ok(false) => {
            // 三态分开：`Err` 不得塌成「没有这一行」（原 dbWriteDiscipline.test.mjs 已删，当前无机械门禁）。
            let now = match state.db.get_run(&run_id) {
                Ok(Some(r)) => r.status,
                Ok(None) => "任务已不存在".to_string(),
                Err(e) => {
                    tracing::warn!(run = %run_id, "读任务状态失败: {e:#}");
                    "读取失败".to_string()
                }
            };
            tracing::warn!(run = %run_id, status = %now, "启动前该任务已被改走，本次不再执行");
            // entry 已在 `ensure_active` 注册：不在这里释放会占住内存活跃表（`active_count`
            // 虚高、同会话后续任务被挡到维护轮 `prune_stale_entries`），且没人推进队列。
            // 刚认领的目标许可走同一套收尾（cancelled → 暂停 / 其它 → error 暂停），不能留着悬空。
            let settle_status = if now == "cancelled" {
                "cancelled"
            } else {
                "error"
            };
            super::goal_host::settle_goal_turn(
                &state,
                &run.session_id,
                &run_id,
                settle_status,
                Some("任务在启动前已被改走"),
            )
            .await;
            state.runs.finish(&run_id);
            let _ = settle_after_run(&state, &run.session_id);
            super::goal_host::resume_after_run(&state, &run.session_id);
            return None;
        }
        // 读失败仍继续：状态已是 running 的概率远高于不是，而不跑会留下永远 pending 的记录。
        Err(e) => tracing::error!(run = %run_id, "任务状态更新失败: {e:#}"),
    }
    // 幂等插入 user 消息：pending 阶段进程重启时尚未插入；running 恢复时已插入则跳过
    if run.user_message_id.is_none() {
        // 这条 user 消息是不是**宿主提示语**：决定 `messages.kind`，前端据此把它渲染成
        // 默认折叠的卡片而不是右侧大气泡。判据是续跑提示首行（不做「该会话开了某功能」的推断——
        // 那会把真实用户输入一起标进去，症状相反：用户自己的话从气泡里消失）。
        let goal_continuation = crate::engine::goal::is_continuation_prompt(&run.user_content);
        let kind = goal_continuation.then_some(crate::engine::goal::CONTINUATION_KIND);
        // 目标轮的消息带 `goal_id / goal_revision / goal_turn_id` 三列（证据窗按它过滤、
        // 按 turn 汇总 token 与证据型工具结果）。非目标轮三列留 NULL。
        let goal_ctx = crate::engine::goal::run_goal_context(&state, &run.session_id, &run_id);
        match state.db.insert_message(
            &run.session_id,
            NewMessage {
                kind,
                goal: goal_ctx.as_ref().map(|ctx| ctx.as_goal_context()),
                ..NewMessage::user(&run.user_content).with_images(run.images.as_deref())
            },
        ) {
            Ok(m) => {
                // 自动续跑提示已落成本轮上下文：向运行时确认「模型会看到这份提示」
                //（qwen `markGoalTurnDelivered`：未确认的续跑收尾时不提交 objective 公告、
                // 不记 wind-down；用户 turn 不调用它——那正是「用户回合重置无进展计数」的判据）。
                if goal_continuation {
                    crate::engine::goal::service(&state).mark_turn_delivered(
                        &state,
                        &run.session_id,
                        &run_id,
                    );
                }
                if let Err(e) = state.db.set_run_user_message(&run_id, m.id) {
                    tracing::warn!(run = %run_id, "回填 user 消息 id 失败: {e:#}");
                } else if let Err(e) = state.db.clear_run_images(&run_id) {
                    // 只在消息 id 已经钉住之后才清 `runs.images`：那一列同时是「首轮消息没落成
                    // 时重启恢复要用的源」，先清后失败就等于把图弄丢了。清不了只是多占
                    // 一份空间（同一张图的第二份 base64 副本），不影响正确性。
                    tracing::warn!(run = %run_id, "首轮消息已落库，但释放 runs.images 副本失败（多占一份空间）: {e:#}");
                }
            }
            Err(e) => {
                tracing::error!(run = %run_id, "插入 user 消息失败: {e:#}");
                sink.emit(&ChatEvent::error(format!("保存消息失败: {e}")));
                // **目标结算不能漏**：这是终态路径之一（本路径从未进入执行循环）——刚认领的
                // permit 走同一套收尾（error → 目标暂停），再落终态；顺序同 `finalize_run`：
                // 目标结算先于终态落库（`finish_run` 会把重型事件裁掉）。
                super::goal_host::settle_goal_turn(
                    &state,
                    &run.session_id,
                    &run_id,
                    "error",
                    Some("保存消息失败"),
                )
                .await;
                state
                    .db
                    .finish_run_or_log(&run_id, "error", Some("保存消息失败"));
                state.runs.finish(&run_id);
                // 同上一条：这是终态路径之一，队列必须在这里推一次（维护轮另有兜底，
                // 但那样会白白多等一分钟；用户此刻看到的就是「排队中」卡住）。
                // `settle_after_run` 不返回 `Err`（它内部把「推不到」当成正常结果），
                // 所以这里是 `let _` 而不是 `if let Err`——后者是永远不成立的分支。
                let _ = settle_after_run(&state, &run.session_id);
                super::goal_host::resume_after_run(&state, &run.session_id);
                return None;
            }
        }
        // 不吞失败（`let _ =` 已删，2026-11-24）：`updated_at` 是侧栏 `ORDER BY` 的依据
        // （`db/sessions.rs` 的 `list_sessions`），静默失败的表现是「这条会话不再上浮」，
        // 没有任何读数说明为什么。`.coder/rules/长期维护规程.md` 三禁止 `let _ = db.xxx(...)`。
        if let Err(e) = state.db.touch_session(&run.session_id) {
            tracing::warn!(session = %run.session_id, "刷新会话 updated_at 失败: {e:#}");
        }
        // 首轮用户消息落地后，后台生成会话标题。
        // 仅当会话仍是默认标题时才生成（见 title 模块），且失败不影响主任务。
        //
        // **宿主写的提示语不参与标题生成**（2026-11-05）：目标续跑那一轮的 user 正文是
        // 「[目标续跑] 继续推进当前目标。」。
        // 一个**新建且从未取过标题**的会话被续跑时，`count <= 1` 成立、
        // 标题仍是默认值，于是标题会被生成为那句宿主提示语——之后即使真有正常对话，
        // 也因为「已不是默认标题」而永远不再生成。侧栏从此只剩一句「目标续跑」。
        let first_round_is_host_prompt = goal_continuation;
        // **正文为空（只有图片 / 只有空白的首轮）不生成标题**（2026-11 实测）：标题模型
        // 拿到的是一段空正文，它只能对着自己的 system（「你是一个会话标题生成器」）编
        // 一个名字——实测把一个纯图片会话命名为「**会话标题生成器**」。而名字一旦写成
        // 就不再生成（条件要求「仍是默认标题」），于是那个垃圾标题永久留在侧栏。
        // 纯图片消息没有文字可取，保留建会话时的目录名准确得多。
        let first_round_has_text = !run.user_content.trim().is_empty();
        if !first_round_is_host_prompt
            && first_round_has_text
            && state
                .db
                .count_messages_by_role(&run.session_id, "user")
                .unwrap_or(0)
                <= 1
        {
            let st = state.clone();
            let sid = run.session_id.clone();
            let content = run.user_content.clone();
            tokio::spawn(async move {
                if crate::model::title::generate_for_session(&st, &sid, &content)
                    .await
                    .is_some()
                {
                    // 通知已订阅该 run 的前端刷新会话列表，即时显示新标题。
                    if let Some(sink) = st.runs.sink_for_session(&sid) {
                        sink.emit(&ChatEvent::SessionTitle {
                            session_id: sid.clone(),
                        });
                    }
                }
            });
        }
    }
    // 恢复上次运行中未消费完的补入输入：进程重启（含自迭代构建触发的看门狗重启）后，
    // 内存队列丢失，但库里 `run_inputs` 仍在。取出「尚未落成消息」的条目
    // （`consumed=0` 或 `message_id IS NULL`）放回内存队列，让它们在本轮执行中被正常注入。
    //
    // **这里只取不删**（2026-12 修掉的一条数据丢失路径）：旧实现在重放前先执行了一条
    // 按 `message_id IS NULL` 删行的语句，它同时命中「还没有任何代码取过」的行，于是用户
    // 在任务中途敲进去的纠偏被整行删掉——不在 `messages`、不在 `run_inputs`、没有日志，
    // 重启之后模型与用户都再也看不到它。
    // 现在 `insert_message_confirming_input` 把「落消息」与「回填关联」放进同一事务，
    // `message_id IS NULL` 只剩一个含义（这条输入还没落成消息），重放因此不重也不漏。
    // 护栏：`恢复路径不得删除尚未落成消息的补入输入`。
    match state.db.take_pending_run_inputs(&run_id) {
        Ok(rows) if !rows.is_empty() => {
            tracing::info!(
                run = %run_id,
                count = rows.len(),
                "恢复重启前未消费的补入输入"
            );
            sink.restore_inputs(
                rows.into_iter()
                    .map(|r| crate::engine::runs::PendingInput {
                        id: r.id,
                        content: r.content,
                        images: r.images,
                        kind: r.kind,
                    })
                    .collect(),
            );
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(run = %run_id, "读取补入输入失败: {e:#}"),
    }
    let text = run_loop::run_exec(&state, &run.session_id, &run.user_content, &sink).await;
    finalize_run(&state, &run_id, &sink, text, &run.session_id).await
}
