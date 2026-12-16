//! 运行推进：重启恢复、状态流转、finish、run_events
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;

/// 进程重启恢复的计数键前缀（值为 JSON `{attempt, progress}`；旧库是纯整数字符串）。
///
/// 键只在 run **活跃**期间有意义：`finish_run` 在同一终态事务里删掉它，
/// 周期维护另有兜底清扫（见 [`Db::prune_run_control_keys`]）。
pub const RECOVERY_KEY_PREFIX: &str = "recover_attempt:";

/// 用户已请求停止、但进程在终态落库前被杀时留下的持久标记。
///
/// 没有它，一次「点停止 → 进程恰好重启」会让 run 以 `running` 留在库里，
/// 启动恢复把它当成未完成任务继续跑——用户已经做出的停止决定被静默撤销。
pub const CANCEL_REQUESTED_KEY_PREFIX: &str = "cancel_requested:";

/// 「任务正停在 `ask_user_question` 上等用户作答」的持久标记前缀。
///
/// 值为 JSON [`BlockedAsk`]。**它只补一件重启后查不出来的事实：这次等待的截止时刻。**
/// 「是不是停在提问上」由历史本身决定（[`Db::dangling_tool_calls`]：assistant 声明了调用
/// 却没有结果），所以标记丢了也不会误判成「问过已答」——那样做的后果是模型拿到一句
/// 「工具结果缺失」，然后**当作用户没回答就继续执行**（2026-11-27 实测：用户看到问题卡片
/// 还在屏幕上，后台已经在跑下一条命令）。
///
/// 与恢复/停止标记同寿：`finish_run` 在终态事务里删掉，周期维护另有兜底清扫
/// （见 [`Db::prune_run_control_keys`]）。
pub const BLOCKED_ASK_KEY_PREFIX: &str = "blocked_ask:";

/// 一次挂起中的提问（重启恢复用）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BlockedAsk {
    /// 那次工具调用的 id（前端卡片与等回答路径的关联键）。
    pub call_id: String,
    /// 等待截止时刻（Unix 秒）。`0` = 没记下来，按完整时限重新计时。
    #[serde(default)]
    pub deadline_unix: u64,
}

/// 一条「已声明但没有对应结果」的工具调用。
///
/// 正常路径下这种行只出现在「进程在工具执行中间被杀」的窗口里；重启恢复要按**工具语义**
/// 分别处理（提问要接着等，其余补占位），因此判据必须暴露带工具名与原始参数的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingCall {
    pub call_id: String,
    /// 声明这次调用的 assistant 行 id（同一轮 = 同一行）。
    pub assistant_row_id: i64,
    pub tool_name: String,
    /// 原始参数 JSON（声明时为空则为 `{}`）。
    pub args: String,
}

impl Db {
    /// 进程重启后需恢复的任务（pending/running）。
    pub fn list_recoverable_runs(&self) -> anyhow::Result<Vec<Run>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM runs
                         WHERE status IN ('pending','running') ORDER BY created_at"
            ))?;
            let rows = stmt.query_map([], row_to_run)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// 为「声明了工具调用但没有对应结果」的 assistant 消息补写显式占位 tool 结果。
    ///
    /// **调用方必须先确认会话没有活跃 run**（见 [`Db::session_has_active_run`]）。
    /// 会话还在跑时，未返回的 tool 是进行中，不是中断；误补会写成假失败。
    ///
    /// **为什么必须在写入侧做**：工具循环里 assistant(tool_calls) 先入库、tool 结果后入库
    /// （见 `agent.rs` 的 `insert_message` 调用点）。进程在两者之间被杀（本项目自迭代构建
    /// 时看门狗重启正是这种情形）就会在 DB 里永久留下「有调用无结果」的缺口。
    ///
    /// 旧实现只在**读取侧**用 `heal_orphan_tool_calls` 自愈内存序列，DB 里的缺口从不落盘，
    /// 于是：① 用户重新打开会话看到的是「助手说了要做但什么都没发生」，无从判断是被中断；
    /// ② 缺口只能靠每次重放时重新推断，属隐性状态。
    ///
    /// 本函数把占位结果**落盘**，使中断成为可持久化、可展示的事实。
    /// 只补缺失项，绝不改写已有结果；幂等（已补过的 call_id 不再重复插入）。
    ///
    /// **并发安全**：扫描与插入在**同一次持锁 + 单事务**内完成。若像早期草稿那样
    /// 「先持锁扫描、释放后逐条插入」，两个并发调用（多标签页 GET `/messages`、
    /// 或 `run_exec` 与 GET 并发）会各自扫出同一缺口、各自插入一遍，同一 call_id 得到
    /// 多条占位行。单事务下第二个调用看到的是已补写的行，自然幂等。
    ///
    /// 补写的占位行按 `surface_seq` 中值鎢定在声明它的 assistant 之后（经
    /// [`place_message_after_conn`]），保证展示顺序不依赖 id；忽略已被压缩取代
    /// （`superseded_by` 非空）的声明——那段历史不再进上下文，补写只会制造游离 tool 行。
    ///
    /// 返回补写的每一条 **`(call_id, 新结果行 id)`**。
    ///
    /// 为什么不是条数：调用方（`agent::run_loop`）还要拿这两个值补发
    /// `block_done` / `block_persisted`。少了那两条事件，前端从事件流重建的 live 块
    /// 会**永远停在 `running`**，而库里那些调用早已有结果（2026-12 实测：一条 8 小时的
    /// 任务里积了 16 张永远「进行中」的等待卡）。
    pub fn backfill_dangling_tool_results(
        &self,
        session_id: &str,
        reason: &str,
    ) -> anyhow::Result<Vec<(String, i64)>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let missing = scan_dangling_calls(&tx, session_id)?;
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        // 返回 `(call_id, 新结果行 id)` 而不是条数：调用方还要拿它补发
        // `block_done` / `block_persisted`（见 `agent::run_loop` 的注释）。
        let mut backfilled: Vec<(String, i64)> = Vec::new();
        // 同一 assistant 声明多个缺失调用时的顺序锚：下一条鎢定刚插入的行，
        // 而非仍鎢 assistant（否则多条会挤向同一中值、次序不确定）。
        let mut order_anchor: Option<(i64, i64)> = None; // (assistant 行 id, 上次插入行 id)
        for (cid, after_id, name, args) in &missing {
            let text = dangling_placeholder_text(reason, cid, name);
            // 表层顺序：鎢点（上一次插入行 / assistant）之后的中值。
            let anchor_id: i64 = match order_anchor {
                Some((prev_after, inserted_id)) if prev_after == *after_id => inserted_id,
                _ => *after_id,
            };
            let new_id = insert_tool_row_after(
                &tx,
                &ToolRow {
                    session_id,
                    call_id: cid,
                    tool_name: name,
                    args,
                    text: &text,
                    anchor_id,
                },
            )?;
            order_anchor = Some((*after_id, new_id));
            backfilled.push((cid.clone(), new_id));
        }
        tx.commit()?;
        Ok(backfilled)
    }

    /// 把「停在提问上的那一轮」按声明顺序一次性补齐：提问给真实结果，其余同轮调用补占位。
    ///
    /// 与 [`Db::backfill_dangling_tool_results`] 的分工：那条是进程重启后的**通用**恢复
    /// （所有缺口一律补「结果缺失」占位），这条只用于「本轮的提问还给得出真实结果」的
    /// 情形——提问的结果必须与同轮其它调用的占位**在同一事务里、按声明顺序**落座。
    /// 否则模型读到的结果顺序与它声明的调用顺序不一致（`agent::tool_results` 的注释
    /// 解释了为什么这个顺序不能漂），而提问恰好排在其它调用之前时正是这种情形。
    ///
    /// 只处理 `assistant_row_id` 那一轮；更早轮次的缺口仍由通用 backfill 兜。
    /// 返回提问那条结果行的 id（`None` = 该轮已经没有悬空调用，别处已经补过）。
    pub fn settle_dangling_round(
        &self,
        session_id: &str,
        assistant_row_id: i64,
        ask_call_id: &str,
        ask_result: &str,
        reason: &str,
    ) -> anyhow::Result<Option<i64>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let round: Vec<(String, i64, String, String)> = scan_dangling_calls(&tx, session_id)?
            .into_iter()
            .filter(|(_, after_id, _, _)| *after_id == assistant_row_id)
            .collect();
        if round.is_empty() {
            return Ok(None);
        }
        let mut ask_row = None;
        let mut anchor = assistant_row_id;
        for (cid, _after, name, args) in &round {
            let text = if cid == ask_call_id {
                ask_result.to_string()
            } else {
                dangling_placeholder_text(reason, cid, name)
            };
            let new_id = insert_tool_row_after(
                &tx,
                &ToolRow {
                    session_id,
                    call_id: cid,
                    tool_name: name,
                    args,
                    text: &text,
                    anchor_id: anchor,
                },
            )?;
            if cid == ask_call_id {
                ask_row = Some(new_id);
            }
            anchor = new_id;
        }
        tx.commit()?;
        Ok(ask_row)
    }

    /// 会话历史里「声明了但没有对应结果」的工具调用（按声明顺序）。
    ///
    /// 判据与 [`Db::backfill_dangling_tool_results`] **同一实现**（`scan_dangling_calls`）：
    /// 一处补占位、一处按工具语义分别处理（提问要接着等），两份判据分叉就会产出
    /// 「补了占位、却仍被当成挂起提问」这类自相矛盾的决定。
    ///
    /// **调用方必须先确认会话没有正在执行的任务**（`Db::session_has_active_run`）：
    /// 会话在跑时，未返回的工具是进行中，不是中断。
    pub fn dangling_tool_calls(&self, session_id: &str) -> anyhow::Result<Vec<DanglingCall>> {
        let conn = self.lock()?;
        Ok(scan_dangling_calls(&conn, session_id)?
            .into_iter()
            .map(
                |(call_id, assistant_row_id, tool_name, args)| DanglingCall {
                    call_id,
                    assistant_row_id,
                    tool_name,
                    args: if args.is_empty() { "{}".into() } else { args },
                },
            )
            .collect())
    }

    /// 记下「本 run 正停在提问上」，连同等待的截止时刻。
    ///
    /// 只在**提问真的开始等**之前写、拿到结论之后清；进程在这段窗口里被杀正是它存在的理由。
    pub fn set_blocked_ask(&self, run_id: &str, v: &BlockedAsk) -> anyhow::Result<()> {
        let raw = serde_json::to_string(v)?;
        self.set_setting(&format!("{BLOCKED_ASK_KEY_PREFIX}{run_id}"), &raw)
    }

    /// 读挂起提问标记。
    ///
    /// 坏值按「没有标记」处理并留痕：`call_id` 缺失时无从恢复，而**没有标记不等于
    /// 没停过提问**——「是否停在提问上」由历史（[`Db::dangling_tool_calls`]）判定，
    /// 标记只补「截止时刻」这一项查不出来的事实。
    pub fn blocked_ask(&self, run_id: &str) -> anyhow::Result<Option<BlockedAsk>> {
        let Some(raw) = self.get_setting(&format!("{BLOCKED_ASK_KEY_PREFIX}{run_id}"))? else {
            return Ok(None);
        };
        match serde_json::from_str::<BlockedAsk>(&raw) {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                tracing::warn!(run = %run_id, "挂起提问标记无法解析，按无标记处理: {e:#}");
                Ok(None)
            }
        }
    }

    /// 清掉挂起提问标记（提问拿到结论后调用；终态事务里另有精确删除）。
    pub fn clear_blocked_ask(&self, run_id: &str) -> anyhow::Result<()> {
        self.lock()?.execute(
            "DELETE FROM settings WHERE key=?1",
            [format!("{BLOCKED_ASK_KEY_PREFIX}{run_id}")],
        )?;
        Ok(())
    }

    /// 更新任务状态（running/phase 等，不改终态列）。
    /// 把 run 置为 `status`；返回 **是否真的改了**（0 行 = 它已是终态或被别人改走了）。
    ///
    /// **状态谓词不可省**（2026-12 对抗审查第十八轮 P2）：旧写法是
    /// `UPDATE runs SET status=?2 WHERE id=?1`——没有谓词，于是「取消」与「启动」的竞态
    /// 能让一条已 `cancelled` 的 run 被改回 `running` 并真的跑下去；而它「用户点过停止」
    /// 的唯一痕迹（`cancel_requested:` 键）已被那条终态事务一并删除，内存里也没有信号
    /// （取消时若 entry 还没注册，`request_cancel` 走的是纯落库分支）。结果是
    /// **用户点了停止，任务照跑，日志一个字都没有**。
    ///
    /// 允许覆盖的三档：`pending`（正常启动）、`running`（重启恢复重标）、
    /// `interrupted`（恢复路径转回运行）。`done` / `error` / `cancelled` 一律改不动。
    pub fn update_run_status(&self, id: &str, status: &str) -> anyhow::Result<bool> {
        let n = self.lock()?.execute(
            "UPDATE runs SET status=?2, updated_at=?3 WHERE id=?1 \
             AND status IN (\x27pending\x27,\x27running\x27,\x27interrupted\x27)",
            rusqlite::params![id, status, crate::platform::clock::now_rfc3339()],
        )?;
        Ok(n > 0)
    }

    /// 更新任务阶段（thinking/tool，侧栏与恢复用）。
    /// 更新阶段；**只对仍在跑的 run 生效**（终态之后不得再说 thinking/tool）。
    ///
    /// 同 [`Db::update_run_status`]：没有状态谓词时，一条已收尾的 run 仍会被
    /// `RunSink::emit` 在送达路径上改成 `phase=\x27thinking\x27`，界面上就出现
    /// 「任务已结束但还显示在思考」。返回是否真的改了。
    pub fn update_run_phase(&self, id: &str, phase: &str) -> anyhow::Result<bool> {
        let n = self.lock()?.execute(
            "UPDATE runs SET phase=?2, updated_at=?3 WHERE id=?1 AND status=\x27running\x27",
            rusqlite::params![id, phase, crate::platform::clock::now_rfc3339()],
        )?;
        Ok(n > 0)
    }

    /// 回填 user 消息 id（恢复时幂等：有值则跳过插入）。
    pub fn set_run_user_message(&self, id: &str, message_id: i64) -> anyhow::Result<()> {
        self.lock()?.execute(
            "UPDATE runs SET user_message_id=?2 WHERE id=?1",
            rusqlite::params![id, message_id],
        )?;
        Ok(())
    }

    /// 任务终态（含错误信息与完成时间）。幂等可重复调用。
    ///
    /// 同一事务内顺带做三件收尾（都是「终态后不再有消费者」的数据）：
    /// 1. 删掉该 run 的**重型事件日志**，保留一条紧凑的 `outcome` 摘要（见下）；
    /// 2. 删掉该 run 的 `run_inputs` 行（见 [`Db::finish_run`] 内的说明）；
    ///
    /// 为何事件日志要删：终态 run 的流式事件没有任何消费者（前端只对活跃 run 重放事件，
    /// 终态 run 一律从 `messages` 重建历史），而 `tool_result`/`block_done` 会把整份工具
    /// 输出再存一遍，是库体积的主要来源。但「任务怎么结束的」必须留证，故保留摘要
    /// （见 [`outcome_payload`]）。放在终态落库的同一事务里，保证「任务已结束」与
    /// 「事件已回收」不会出现中间态，也使运行期间结束的任务无需等到下次启动才回收。
    ///
    /// 为何 `run_inputs` 也要收尾：它是**运行中补入输入**的落库副本，只在「活跃 run 的崩溃
    /// 恢复窗口」里有消费者（[`Db::take_pending_run_inputs`] 供 `run_dispatch` 重放）。
    /// 已关联消息的条目只是副本，未关联消息的条目则先在本事务内转为 `messages(kind='input')`，
    /// 再统一删除副本；这样终态不会丢掉已经提交、但尚未到达注入边界的用户输入。
    ///
    /// 两者此前都留在表里（`mark_run_input_consumed` 只置 `consumed=1`、从不行删），
    /// 于是每个长命会话的「插入过几次输入」就永久累积几行——违反 7x24 标准的数据有界。
    /// 终态落库失败时记 `tracing::error!` 并入**有界重试队列**（周期维护重试），
    /// 不吞掉原因；**行已不存在（会话被删）不算失败**：那一条直接跳过、不入队
    /// （见 [`Db::finish_run`] 里 `UPDATE … == 0` 那条分支），已入队的旧条目在重试时放弃。
    ///
    /// 生产路径禁止 `let _ = db.finish_run(...)`：失败会让 run 停在 pending/running，
    /// `idx_runs_one_active` 锁死该会话。本包装是唯一允许的「尽力而为」出口。
    pub fn finish_run_or_log(&self, id: &str, status: &str, error: Option<&str>) {
        if let Err(e) = self.finish_run(id, status, error) {
            tracing::error!(
                run = %id,
                status,
                "终态落库失败（已入重试队列，周期维护会重试）: {e:#}"
            );
            self.enqueue_finish_retry(id, status, error);
        }
    }

    /// 入队一条终态落库重试；同一 run 只保留**最新**意图。
    fn enqueue_finish_retry(&self, id: &str, status: &str, error: Option<&str>) {
        let mut q = self
            .finish_retries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        q.retain(|x| x.run_id != id);
        if q.len() >= MAX_FINISH_RETRIES {
            let dropped = q.remove(0);
            tracing::error!(
                run = %dropped.run_id,
                status = %dropped.status,
                "终态重试队列已满，丢弃最旧一条（该 run 需等下一次重启恢复）"
            );
        }
        q.push(FinishRetry {
            run_id: id.to_string(),
            status: status.to_string(),
            error: error.map(str::to_string),
        });
    }

    /// 当前待重试的终态落库条数（维护轮日志与测试读数）。
    pub fn pending_finish_count(&self) -> usize {
        self.finish_retries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// 重试所有终态落库失败的 run。由周期维护调用。
    ///
    /// 返回 `(attempted, succeeded)`；失败项重新入队，下一轮再试。
    /// 先取走再逐条重试，避免持队列锁去抢 DB 连接锁（两把锁的嵌套顺序）。
    /// run 已被删除（例如会话被级联删除）时**放弃**该条，不无限重试。
    pub fn retry_pending_finishes(&self) -> (usize, usize) {
        let items = {
            let mut q = self
                .finish_retries
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *q)
        };
        if items.is_empty() {
            return (0, 0);
        }
        let attempted = items.len();
        let mut succeeded = 0usize;
        for it in items {
            match self.finish_run(&it.run_id, &it.status, it.error.as_deref()) {
                Ok(()) => {
                    succeeded += 1;
                    tracing::info!(
                        run = %it.run_id,
                        status = %it.status,
                        "终态落库重试成功"
                    );
                }
                Err(e) => {
                    // 「run 已不存在」不是可恢复故障：会话可能已被删除，重试永远不会成功。
                    // 「读 run 也失败」则是 DB 仍在故障，重新入队等下一轮。
                    match self.get_run(&it.run_id) {
                        Ok(None) => {
                            tracing::info!(run = %it.run_id, "终态重试放弃：run 已不存在");
                        }
                        _ => {
                            tracing::warn!(
                                run = %it.run_id,
                                status = %it.status,
                                "终态落库重试仍失败（下轮再试）: {e:#}"
                            );
                            self.enqueue_finish_retry(&it.run_id, &it.status, it.error.as_deref());
                        }
                    }
                }
            }
        }
        (attempted, succeeded)
    }

    pub fn finish_run(&self, id: &str, status: &str, error: Option<&str>) -> anyhow::Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let updated = tx.execute(
            // `phase` 必须一起清空：它是「**正在**做什么」（thinking / tool / 等），
            // 终态之后再说「thinking」是假读数。`list_sessions` 会把 brief 的 status 与
            // phase 一并交给模型（实测 2026-11-05：修完 `busy` 后同屏出现
            // `busy:false` + `phase:"thinking"` 的矛盾组合）。同屏两个矛盾的读数
            // 比少一个读数更糟——模型会去猜哪个才是真的。
            "UPDATE runs SET status=?2, error=?3, phase=NULL, updated_at=?4, finished_at=?4 WHERE id=?1",
            rusqlite::params![id, status, error, crate::platform::clock::now_rfc3339()],
        )?;
        // 行已不存在 = 会话被级联删掉了（用户在任务跑着时删了会话，或子代理父会话被删）。
        //
        // 这不是故障，也不该入重试队列：行永远不会回来，重试必然失败。旧实现在下面那一句
        // `SELECT session_id … WHERE id=?1` 上抛 `Query returned no rows`，于是线上日志里出现
        // `ERROR … 终态落库失败（已入重试队列）`——把「本来就没什么可写」报成「写库坏了」，
        // 而且多一次必然失败的重试（实测 2026-12-04：删会话后两条 cancelled run 各报一次）。
        //
        // 返回 `Ok(())` 不是「把错压成成功」：终态要表达的那个事实（这个任务不再活跃）已经成立
        // ——库里连这条 run 都没有了。
        if updated == 0 {
            tracing::info!(
                run = %id,
                status,
                "终态落库跳过：任务行已不存在（会话被删），无需重试"
            );
            return Ok(()); // 事务随 `tx` 一起回滚，没有任何东西被改动
        }
        // 终态前把尚未关联真实消息的输入补写为 user 消息，再删除副本。
        // 这一步必须和终态更新、run_inputs 清理处于同一事务：否则进程在两者之间退出
        // 会让用户已经提交的输入既不在消息历史里，也不再有活跃消费者可以恢复。
        {
            // 只取**还需要写入 messages 的四列**：`id` 不必取——本函数末尾会把该 run 的
            // `run_inputs` 整批删除，那两列（`consumed` / `message_id`）随行一起消失。
            let pending: Vec<(String, Option<String>, Option<String>)> = {
                let mut stmt = tx.prepare(
                    "SELECT content, images, kind FROM run_inputs
                     WHERE run_id=?1 AND message_id IS NULL ORDER BY id",
                )?;
                let rows = stmt.query_map([id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })?;
                rows.collect::<Result<_, _>>()?
            };
            let session_id: String =
                tx.query_row("SELECT session_id FROM runs WHERE id=?1", [id], |r| {
                    r.get(0)
                })?;
            let ts = crate::platform::clock::now_rfc3339();
            for (content, images, kind) in pending {
                // kind 沿用条目自带的（未指定则退化为 `input`，与历史行为一致）。
                let kind = resolve_message_kind(kind.as_deref());
                tx.execute(
                    "INSERT INTO messages(session_id, role, content, images, kind, created_at)
                     VALUES(?1, 'user', ?2, ?3, ?4, ?5)",
                    rusqlite::params![session_id, content, images, kind, ts],
                )?;
                // 不回写 `consumed=1, message_id=?`：那两列的唯一读者是活跃 run 的崩溃恢复
                // 路径（`take_pending_run_inputs`），而这里已是终态收尾，末尾就会删掉这些行。
            }
        }
        tx.execute("DELETE FROM run_inputs WHERE run_id=?1", [id])?;
        // 恢复计数、停止标记与挂起提问标记只为**活跃** run 服务：终态之后它们的唯一读者
        // （`runner::recover_runs` / `agent::ask_resume`）再也不会看这条 run。不删会随
        // 「每次重启恢复一条 run」在 settings 里无界累积（实测本机 5 个键里有 3 个属于早已 done 的 run）。
        for prefix in [
            RECOVERY_KEY_PREFIX,
            CANCEL_REQUESTED_KEY_PREFIX,
            BLOCKED_ASK_KEY_PREFIX,
        ] {
            tx.execute(
                "DELETE FROM settings WHERE key=?1",
                [format!("{prefix}{id}")],
            )?;
        }
        // 终态清理：删掉该 run 的**全部事件**，再插入一条紧凑的 outcome 摘要。
        //
        // 为何不能整表不删：`tool_result` / `block_done` 把整份工具输出**再存一遍**
        // （同内容已在 `messages.tool_result`），实测占库体积主体；而终态 run 的流式事件
        // 没有任何消费者（前端只对活跃 run 重放），全删无损失。
        //
        // 为何仍要插回一条摘要：run_events 是「任务怎么结束的」唯一持久化凭证——`runs` 表
        // 只留最终 status，而事件日志原本带着过程量（阶段、迭代轮数、最后一条错误、耗时）。
        // 全删之后排查「任务为何中断/为何没做完」只能靠 inference。
        //
        // **一条语句删干净**（旧实现是两条 `json_extract(payload,'$.outcome')` 分别删
        // 非摘要与摘要，合起来等价于「全删」）：
        // 1. 少一次全表 JSON 解析——旧形态对本 run 的每一行都要解一遍 payload；
        // 2. 更要紧的是**去掉了一条永久失败路径**：`json_extract` 遇到畸形 payload 会
        //    `malformed JSON` 报错，于是整个终态事务回滚、run 停在 pending/running，
        //    被 `idx_runs_one_active` 锁死该会话（且没有任何自愈路径）。改用 run_id
        //    索引删除后，终态落库完全不碰 JSON。
        tx.execute("DELETE FROM run_events WHERE run_id=?1", [id])?;
        tx.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![
                id,
                outcome_payload(status, error),
                crate::platform::clock::now_rfc3339()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 清掉**不属于活跃 run** 的恢复/停止/挂起提问标记。
    ///
    /// `finish_run` 已在终态事务里精确删除这三个键；这里兜住两类残留：
    /// ① `request_cancel` 与终态落库并发时可能后写进去的键（极小窗口）；
    /// ② 本次修复之前已经累积在 `settings` 里的历史键（实测本机 5 个键里 3 个属于 done 的 run）。
    ///
    /// 7x24 标准要求 `settings` 不随运行时间无界增长，因此启动恢复与周期维护各扫一次。
    /// 返回删除条数。
    pub fn prune_run_control_keys(&self) -> anyhow::Result<usize> {
        let conn = self.lock()?;
        // 前缀匹配用 `substr(...) = ?`，**不用 `LIKE ? || '%'`**：三个前缀都含 `_`
        // （`recover_attempt:` / `cancel_requested:` / `blocked_ask:`），而 `_` 在 LIKE 里是
        // 「任意单字符」通配——将来任何形如 `recoverXattempt:<id>` 的键都会被误删，
        // 且没有人会想到去查这条语句。`substr` 没有通配语义，比给 LIKE 加 ESCAPE 更难写错。
        let n = conn.execute(
            "DELETE FROM settings
              WHERE (substr(key,1,length(?1)) = ?1
                  OR substr(key,1,length(?2)) = ?2
                  OR substr(key,1,length(?3)) = ?3)
                AND substr(key, instr(key, ':') + 1) NOT IN (
                    SELECT id FROM runs WHERE status IN ('pending','running')
                )",
            rusqlite::params![
                RECOVERY_KEY_PREFIX,
                CANCEL_REQUESTED_KEY_PREFIX,
                BLOCKED_ASK_KEY_PREFIX
            ],
        )?;
        Ok(n)
    }

    /// 追加事件日志，返回单调递增 seq。
    ///
    /// **顺带收紧该 run 的事件条数**：活跃 run 的流式帧是「只插入、从不删除」的，
    /// 一次长输出（逐 token 的 `block_delta`）实测可积累两万余行 / 2.5 MB。
    /// 终态 run 由 `finish_run` 收敛为一条摘要，但**运行中的** run
    /// 此前没有任何上界——违反 7x24 标准的「磁盘有界」。故每次追加后调用
    /// [`cap_active_run_events`] 把该 run 的流式帧裁到窗口内。
    pub fn append_run_event(&self, run_id: &str, payload: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO run_events(run_id, payload, created_at) VALUES(?1,?2,?3)",
            rusqlite::params![run_id, payload, crate::platform::clock::now_rfc3339()],
        )?;
        let seq = conn.last_insert_rowid();
        // 用 seq 作廉价节流：每 STREAM_PRUNE_STRIDE 条才真正扫描一次，
        // 把「每次追加一次 DELETE 子查询」的常数开销摊薄（见其文档）。
        if seq % STREAM_PRUNE_STRIDE == 0 {
            cap_active_run_events(&conn, run_id)?;
        }
        Ok(seq)
    }

    /// 原子「检查活跃 run + 创建新 run」（单事务），并发提交时最多一个成功。
    ///
    /// 首轮 user 消息落库后，清掉 `runs.images`。
    ///
    /// 为何必须清（2026-12 审查 P2）：这一列存的是同一张图的**第二份完整副本**
    /// （base64），而它唯一的读者就是「首轮 user 消息还没落库」那一次（`agent::run_dispatch`）。
    /// 不清的话一份图会永久占两份空间，且只随会话删除回收。
    ///
    /// **只能在 `set_run_user_message` 成功之后调**：那一列同时是「首轮消息没落成时
    /// 重启恢复要用的源」。先清后失败就等于把图弄丢了。
    ///
    /// 清不了只是多占一份空间，不影响正确性——调用方只 warn。
    pub fn clear_run_images(&self, run_id: &str) -> anyhow::Result<()> {
        let conn = self.lock()?;
        conn.execute("UPDATE runs SET images=NULL WHERE id=?1", [run_id])?;
        Ok(())
    }

    /// 语义与 [`crate::engine::runs::RunManager::create_with_images`] 的应用层检查一致，但把
    /// check-then-insert 收进同一事务，消除两个并发 `/api/chat` 双双通过检查、
    /// 为同一会话创建两个 pending run 的竞态。部分唯一索引 `idx_runs_one_active`
    /// 作为最后一道防线（即便逻辑回归也不会插入第二个活跃 run）。
    ///
    /// 返回 `Err` 的消息面向用户（HTTP 409 直接透出），且**按类型分流**：
    /// [`SessionGone`] / [`SessionBusy`] 是客户端错（404 / 409），其余才是服务端故障。
    pub fn create_run_if_idle(
        &self,
        session_id: &str,
        user_content: &str,
        images: Option<&str>,
    ) -> anyhow::Result<Run> {
        let id = make_run_id();
        let ts = crate::platform::clock::now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        // 事务内检查 ①：会话仍在。调用方（`background_inject::deliver` 等）通常先
        // `get_session` 确认过一次，但那是**另一个**取锁区间——两步之间用户可能删掉会话，
        // 而 `delete_session_rows` 已经跑完，这里新插入的 run 不会被级联删除。
        // 那条 run 会被 `runner::recover_runs` 当成「未完成任务」自动恢复执行：
        // 一个已被删除的会话里跑起一轮模型，且用户看不到它。
        let session_exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sessions WHERE id=?1",
            [session_id],
            |r| r.get(0),
        )?;
        if session_exists == 0 {
            return Err(anyhow::Error::new(SessionGone));
        }
        // 事务内检查 ①.5：**分组并发上限**（父会话 + 子会话合计）。
        //
        // 与检查②同一个事务，才能拦住「两个子会话同时派活、各自看到 8 个名额」这种
        // check-then-insert 竞态。这里不是重复检查 `MAX_ACTIVE_TEAMMATES`：
        // 那条在 `subagent::active_cap` 里只管**子会话**，不算父会话自己那条，也不在此事务内。
        let root = group_root(&tx, session_id)?;
        let group_active: i64 = tx.query_row(
            "SELECT COUNT(*) FROM runs r
               JOIN sessions s ON s.id = r.session_id
              WHERE COALESCE(s.parent_session_id, s.id) = ?1
                AND r.status IN ('pending','running')",
            [&root],
            |r| r.get(0),
        )?;
        if group_active >= Self::MAX_ACTIVE_RUNS_PER_SESSION_GROUP {
            return Err(anyhow::Error::new(ConcurrencyFull {
                limit: Self::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
                active: group_active,
            }));
        }
        // 事务内检查 ②：与索引同条件（pending/running 视为活跃）
        let active: Option<String> = tx
            .query_row(
                "SELECT id FROM runs WHERE session_id=?1 AND status IN ('pending','running')
                 ORDER BY created_at DESC, id DESC LIMIT 1",
                [session_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if let Some(active_id) = active {
            // **类型化**错误：调用方据 `err.is::<SessionBusy>()` 分辨 409（真的是会话忙）
            // 与 500（DB 故障），不靠文案。
            return Err(anyhow::Error::new(SessionBusy {
                active_run_id: active_id,
            }));
        }
        tx.execute(
            INSERT_RUN_SQL,
            rusqlite::params![id, session_id, user_content, images, ts],
        )?;
        tx.commit()?;
        Ok(Run::pending(id, session_id, user_content, images, ts))
    }

    /// 每个会话**组**（父会话 + 它的全部子会话）同时在跑的任务数上限。
    ///
    /// 为什么需要这条分组闸门：防重复的那两个机制都不管**数量**——
    /// `idx_runs_one_active` 保证「一个会话只有一条活跃 run」，`MAX_ACTIVE_TEAMMATES`
    /// 保证「子会话同时在跑的不超过 8 条」，但两者都不限制「主任务 + 8 条子任务」
    /// 这个合计值落地的并发总量。本地 12 核机器上 9 条独立模型循环已是交互可接受的
    /// 上限（与 `MAX_ACTIVE_TEAMMATES` 的注释同一口径），因此取 `1 + 8 = 9`：
    /// 主会话自己那条 + 它名下全部子会话。
    ///
    /// 它**是分组上限而不是全局上限**：另一个父会话有它自己的 9 个名额，
    /// 所以 N 个会话的上界是 `9 × N`。全局那一侧由传输层的
    /// `app::MAX_CONNECTIONS` 与运行期读数（`/api/health` 的 `active_entries`）看着。
    pub const MAX_ACTIVE_RUNS_PER_SESSION_GROUP: i64 = 9;

    /// 某会话所属分组（父会话 + 子会话）此刻在跑的 run 数。
    ///
    /// 判据口径与 [`Db::count_active_children`] 一致（`pending` / `running` 都算），
    /// 但数的是**整组**：父会话自己那条也计入。`parent_session_id` 为空时分组就是它自己。
    pub fn count_active_runs_in_group(&self, session_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM runs r
               JOIN sessions s ON s.id = r.session_id
              WHERE COALESCE(s.parent_session_id, s.id) = ?1
                AND r.status IN ('pending','running')",
            [group_root(&conn, session_id)?],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 事件重放：run_id 且 id > after_id，按 id 升序。
    pub fn list_run_events(&self, run_id: &str, after_id: i64) -> anyhow::Result<Vec<RunEvent>> {
        self.lock().and_then(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, payload FROM run_events WHERE run_id=?1 AND id>?2 ORDER BY id",
            )?;
            let rows = stmt.query_map(rusqlite::params![run_id, after_id], |r| {
                Ok(RunEvent {
                    id: r.get(0)?,
                    payload: r.get(1)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    // `update_run_event_payload` 已删除（2026-11-21）。它曾是 `RunSink::emit` 里
    // 「拿到 seq 后把 seq 注入 payload 再 UPDATE 回去」的一步，而 seq 的真实出口是
    // 广播元组与 SSE 的 `id:` 行——payload 里的那个字段没有消费者。
    //
    // 删它的理由不止省一次热路径写：INSERT 是原子的、UPDATE 与进程被强杀之间没有保证，
    // 于是这一步自己造出了「payload 只写一半」的失败面。`cap_active_run_events` 的
    // 容错 `payload_json` 与 `finish_run` 放弃 `json_extract` 都是为兜它而加的
    // （见 `db/storage.rs` 的注释与护栏 `畸形事件不得让流式帧裁剪失败`）。
    //
    // **不要把它加回来**：任何需要「事件行 id」的消费者都应该读 `RunEvent.id`
    // 或 SSE 的 `id:` 行，而不是解析 payload。

    /// 任务当前事件计数（订阅起点）。
    pub fn run_event_max_seq(&self, run_id: &str) -> anyhow::Result<i64> {
        let conn = self.lock()?;
        let v = conn
            .query_row(
                "SELECT COALESCE(MAX(id),0) FROM run_events WHERE run_id=?1",
                [run_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0))
    }

    // ---------------------------------------------------------------------
    // 运行中插入的输入（run_inputs）与会话任务队列（run_queue）
    // ---------------------------------------------------------------------

    /// 单个 run 的**待注入输入上限**。
    ///
    /// 与 [`Db::MAX_QUEUE_PER_SESSION`] 同口径：`POST /api/runs/:id/input` 是 LAN 可达的
    /// 无鉴权端点，活跃窗口内 inbox / `run_inputs` 若无上限即可把内存和磁盘灌满。
    /// 上限取 100：远超正常纠偏次数，又能挡住滥用。`finish_run` 会清掉该 run 的输入行。
    pub const MAX_INPUTS_PER_RUN: i64 = 100;
}

/// 解析一条会话所属的分组根（父会话 + 子会话的唯一分组键）。
///
/// 分组键取 `parent_session_id`（子会话）或自己（父会话）。写成 SQL 里的
/// `COALESCE(s.parent_session_id, s.id)` 同样能算，但事务内与事务外两处各写一遍
/// 会在「哪天改了分组语义」时只改一处。集中到这里，调用方只需要拿到根 id。
///
/// **先查根、再数计数**而不是一条 SQL 完成：一条 SQL 要自己回表取父 id，
/// 而这里两个调用点（事务内 / 事务外）都需要一个可对比的 `String`。
/// 会话不存在时退回 `session_id` 本身——调用方在自己那个事务里已经先判过了存在性。
fn group_root(conn: &Connection, session_id: &str) -> anyhow::Result<String> {
    let parent: Option<Option<String>> = conn
        .query_row(
            "SELECT parent_session_id FROM sessions WHERE id=?1",
            [session_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match parent {
        // 找到了且是子会话 → 用父会话作键
        Some(Some(p)) => p,
        // 找到了且是父会话（或会话不存在）→ 用自己作键
        Some(None) | None => session_id.to_string(),
    })
}

/// 扫描会话历史里「声明了但没有对应结果」的工具调用。
///
/// 返回 `(call_id, 声明它的 assistant 行 id, 工具名, 参数 JSON)`，按声明顺序。
/// 忽略已被压缩取代（`superseded_by` 非空）的声明：那段历史不再进上下文，
/// 为它补占位只会制造游离 tool 行。
///
/// 这是「历史里有调用无结果」的**唯一判据**：写入侧补占位
/// （[`Db::backfill_dangling_tool_results`]）与读取侧按语义处理
/// （[`Db::dangling_tool_calls`]）都走它。
fn scan_dangling_calls(
    conn: &Connection,
    session_id: &str,
) -> anyhow::Result<Vec<(String, i64, String, String)>> {
    // 声明过的调用 → (call_id, assistant 行 id, 工具名, 参数 JSON)；已有结果的 call_id
    let mut declared: Vec<(String, i64, String, String)> = Vec::new();
    let mut answered: std::collections::HashSet<String> = std::collections::HashSet::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, role, tool_calls, tool_call_id FROM messages\n             WHERE session_id=?1 AND superseded_by IS NULL\n             ORDER BY COALESCE(surface_seq, id) ASC, id ASC",
        )?;
        let rows = stmt.query_map([session_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        for row in rows {
            let (id, role, calls, call_id) = row?;
            match role.as_str() {
                "assistant" => {
                    let Some(raw) = calls else { continue };
                    let Some(arr) = parse_tool_call_ids(&raw) else {
                        continue;
                    };
                    for (cid, name, args) in arr {
                        declared.push((cid, id, name, args));
                    }
                }
                "tool" => {
                    if let Some(cid) = call_id {
                        answered.insert(cid);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(declared
        .into_iter()
        .filter(|(cid, _, _, _)| !answered.contains(cid))
        .collect())
}

/// 「有调用无结果」的占位结果正文。
///
/// `backfill_dangling_tool_results`（通用恢复）与 `settle_dangling_round`（同轮补齐）
/// 共用一份文案：两条路径写进历史的东西必须同形，否则「中断」在界面上会有两种说法。
fn dangling_placeholder_text(reason: &str, call_id: &str, tool_name: &str) -> String {
    format!(
        "{{\"ok\":false,\"error\":\"工具结果缺失：{reason}；调用 {call_id}（{tool_name}）未返回结果。\"}}"
    )
}

/// 一条待落座的 tool 结果行（`insert_tool_row_after` 的入参）。
///
/// 单独成结构体而不是继续加参数：这条 INSERT 已经有六列事实要传，再多一个就分不清
/// 「哪个参数是它会话 / 哪个是正文」——而全部传错时 SQLite 不会报错，只会写出一行怪数据。
struct ToolRow<'a> {
    session_id: &'a str,
    call_id: &'a str,
    tool_name: &'a str,
    /// 原始参数 JSON（声明时为空则落 `{}`）。
    args: &'a str,
    /// 结果正文（真实结果或占位说明）。
    text: &'a str,
    /// 表层顺序锚点（声明它的 assistant 行，或同一轮上一条结果行）。
    anchor_id: i64,
}

/// 插入一条 tool 结果行，并按**表层顺序**锚定在 `row.anchor_id` 之后。
///
/// 表层顺序（`surface_seq` 中值）不依赖自增 id，历史重放才不会出现「结果排到别处」。
/// `last_insert_rowid()` 必须紧接 insert 取——中间任何一次写入都会覆盖它。
fn insert_tool_row_after(conn: &Connection, row: &ToolRow<'_>) -> anyhow::Result<i64> {
    // 参数原样带入（供前端回放命令摘要）；声明时无参数则用空对象占位。
    let args_json = if row.args.is_empty() { "{}" } else { row.args };
    // 与 `insert_message_on` 同一道落库闸：这条路径直接写表、不经过那一个函数，漏了它就是
    // 一条「工具结果里的真实 token 进库」的窄路（工具卡与 F5 重建都从这行读）。
    let args_json = crate::security::tokens::real_to_virtual(args_json);
    let text = crate::security::tokens::real_to_virtual(row.text);
    conn.execute(
        "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens, images, kind, created_at)\n         VALUES(?1,'tool',NULL,NULL,?2,?3,?4,?5,NULL,NULL,NULL,NULL,NULL,NULL,NULL,?6)",
        rusqlite::params![
            row.session_id,
            row.call_id,
            row.tool_name,
            args_json,
            text,
            crate::platform::clock::now_rfc3339()
        ],
    )?;
    let new_id = conn.last_insert_rowid();
    place_message_after_conn(conn, row.session_id, new_id, row.anchor_id)?;
    Ok(new_id)
}
