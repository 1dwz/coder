use super::*;

impl GoalService {
    // ---------------------------------------------------------------------
    // 效果执行 / 延迟操作
    // ---------------------------------------------------------------------

    /// 顺序执行广播与宿主回调（持有 `op` 锁、不持 `state` 锁），然后排空 `pending_ops`。
    pub(super) fn run_effects(
        &self,
        state: &SharedState,
        session_id: &str,
        entry: &SessionEntry,
        effects: Vec<Effect>,
    ) {
        let mut queue: VecDeque<Effect> = effects.into();
        loop {
            while let Some(effect) = queue.pop_front() {
                match effect {
                    Effect::Broadcast { snapshot, cause } => {
                        let listener = lock_mutex(&self.listener).clone();
                        if let Some(listener) = listener {
                            // 订阅方不能回滚已提交的状态迁移：异常吞掉。
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                listener(session_id, &snapshot, cause);
                            }));
                        }
                    }
                    Effect::StartGoalTurn { host, turn } => {
                        let permit = turn.permit.clone();
                        let scheduled_host = host.clone();
                        let started =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                                host.start_goal_turn(turn)
                            }));
                        if started.is_err() {
                            // 宿主抛 panic 等价于上游 startGoalTurn 同步抛出 / reject。
                            let mut rt = lock_mutex(&entry.state);
                            rt.pending_ops.push_back(DeferredOp::StartFailure {
                                permit,
                                scheduled_host,
                            });
                        }
                    }
                    Effect::Preempt { host, reason } => {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            host.preempt_goal_turn(&reason);
                        }));
                    }
                }
            }
            let next = { lock_mutex(&entry.state).pending_ops.pop_front() };
            match next {
                Some(DeferredOp::StopForSpentBudget) => {
                    let mut effects = Vec::new();
                    {
                        let mut rt = lock_mutex(&entry.state);
                        self.stop_for_spent_budget(state, session_id, &mut rt, &mut effects);
                    }
                    queue.extend(effects);
                }
                Some(DeferredOp::StartFailure {
                    permit,
                    scheduled_host,
                }) => {
                    let mut effects = Vec::new();
                    {
                        let mut rt = lock_mutex(&entry.state);
                        self.handle_start_failure(
                            state,
                            session_id,
                            &mut rt,
                            &permit,
                            &scheduled_host,
                            &mut effects,
                        );
                    }
                    queue.extend(effects);
                }
                None => break,
            }
        }
    }

    /// 上游 `stopForSpentBudget`：预算已花光时结算成 `usage_limited` 而不是再续跑。
    fn stop_for_spent_budget(
        &self,
        state: &SharedState,
        session_id: &str,
        rt: &mut SessionRuntime,
        effects: &mut Vec<Effect>,
    ) {
        let Some(goal) = rt.snapshot.goal.clone() else {
            return;
        };
        if goal.status != GoalStatus::Active
            || rt.current_permit.is_some()
            || rt.pending_proposal.is_some()
            || rt.verification_attempt.is_some()
        {
            return;
        }
        let Some((kind, reason)) = spent_budget(&goal, now_ms()) else {
            return;
        };
        let limited =
            match journal_usage_limited_settle(state, session_id, None, &goal, &reason, Some(kind))
            {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    // settle 写失败不得把 active Goal 留在闸门永不续跑的悬空态。
                    tracing::warn!(
                        session_id,
                        "写 usage_limited 记录失败，仍按已停止提交: {error}"
                    );
                    usage_limited_snapshot(&goal, reason.clone(), Some(kind))
                }
            };
        let same_goal = rt.snapshot.goal.as_ref().is_some_and(|current| {
            current.goal_id == goal.goal_id
                && current.revision == goal.revision
                && current.status == GoalStatus::Active
        });
        if !same_goal || rt.current_permit.is_some() {
            return;
        }
        rt.commit_usage_limited_settle(limited, effects);
    }

    /// 上游 `handleStartFailure`：续跑提示从未到达宿主，回滚本次许可并重新判定。
    fn handle_start_failure(
        &self,
        state: &SharedState,
        session_id: &str,
        rt: &mut SessionRuntime,
        started_permit: &GoalTurnPermit,
        scheduled_host: &Arc<dyn GoalTurnHost>,
        effects: &mut Vec<Effect>,
    ) {
        if !rt.is_current_permit(started_permit) {
            return;
        }
        rt.settle_current_turn_announcement(false);
        let next_turn_key = rt.queued_turn_key.clone();
        rt.current_permit = None;
        rt.current_permit_host = None;
        rt.current_turn_key = None;
        rt.current_proposal = None;
        if let Some(feedback) = rt.current_turn_feedback.clone() {
            if rt.next_verifier_feedback.is_none() {
                rt.next_verifier_feedback = Some(feedback);
            }
        }
        rt.current_turn_feedback = None;
        if let Some(host) = &rt.host {
            if Arc::ptr_eq(host, scheduled_host) {
                rt.host = None;
            }
        }
        let active = rt
            .snapshot
            .goal
            .as_ref()
            .is_some_and(|goal| goal.status == GoalStatus::Active);
        if next_turn_key.is_some() && active {
            let goal = rt.snapshot.goal.clone().expect("active goal checked above");
            rt.current_permit = Some(GoalTurnPermit {
                goal_id: goal.goal_id,
                revision: goal.revision,
                turn_id: new_uuid(),
            });
            rt.current_permit_host = rt.host.clone();
            rt.current_turn_key = next_turn_key;
            rt.current_turn_feedback = rt.next_verifier_feedback.take();
            rt.queued_turn_key = None;
            rt.continuation_queued = false;
            rt.snapshot.activity = GoalActivity::Running;
        } else {
            rt.snapshot.activity = GoalActivity::Idle;
        }
        rt.push_broadcast(None, effects);
        if rt.current_permit.is_none() {
            self.queue_continuation(state, session_id, rt, None, None, effects);
        }
    }

    // ---------------------------------------------------------------------
    // 续跑闸门与 wind-down（§4.4）
    // ---------------------------------------------------------------------

    pub(super) fn queue_continuation(
        &self,
        state: &SharedState,
        session_id: &str,
        rt: &mut SessionRuntime,
        cause: Option<GoalStateCause>,
        wait_for_shell_id: Option<&str>,
        effects: &mut Vec<Effect>,
    ) {
        if rt.restore_activation_pending {
            return;
        }
        // 总开关关闭时不自动开新一轮：目标留在 active（如实显示），用户重新打开开关或
        // `/goal resume` 后继续。不在这里拦的话，关闭开关后已存在的 active 目标会一直续跑。
        if !crate::engine::goal::settings::goal_enabled(&state.db) {
            return;
        }
        let Some(goal) = rt.snapshot.goal.clone() else {
            return;
        };
        if goal.status != GoalStatus::Active
            || rt.current_permit.is_some()
            || rt.pending_proposal.is_some()
            || rt.verification_attempt.is_some()
        {
            return;
        }
        if spent_budget(&goal, now_ms()).is_some() {
            if goal.wind_down_turn_id.is_some() {
                // 已交付并收尾过一次 wind-down：停止。
                rt.pending_ops.push_back(DeferredOp::StopForSpentBudget);
                return;
            }
            // 花光的窗口先买一次交接 turn（wind-down）；交接轮不携带 shell wait（上游只传
            // cause 与 windDown，不传 waitForShellId）。
            rt.continuation_queued = true;
            self.flush_continuation(state, session_id, rt, cause, true, None, effects);
            return;
        }
        rt.continuation_queued = true;
        self.flush_continuation(
            state,
            session_id,
            rt,
            cause,
            false,
            wait_for_shell_id,
            effects,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn flush_continuation(
        &self,
        _state: &SharedState,
        _session_id: &str,
        rt: &mut SessionRuntime,
        cause: Option<GoalStateCause>,
        wind_down: bool,
        wait_for_shell_id: Option<&str>,
        effects: &mut Vec<Effect>,
    ) {
        if !rt.continuation_queued {
            return;
        }
        let Some(host) = rt.host.clone() else {
            return;
        };
        if rt.current_permit.is_some()
            || rt.pending_proposal.is_some()
            || rt.verification_attempt.is_some()
            || rt.snapshot.activity != GoalActivity::Idle
        {
            return;
        }
        let Some(goal) = rt.snapshot.goal.clone() else {
            return;
        };
        if goal.status != GoalStatus::Active {
            return;
        }
        rt.continuation_queued = false;
        let scheduled_host = host;
        let continuation_context = goal.objective.clone();
        // 读数在广播之前取：这些数字描述的是正要排定的这一轮。
        let usage = GoalContinuationUsage {
            tokens_used: goal.tokens_used,
            token_budget: goal.token_budget,
            turn_count: goal.turn_count,
            turn_budget: goal.turn_budget,
            active_time_ms: goal
                .active_time_budget_ms
                .map(|_| elapsed_active_time(&goal, now_ms())),
            active_time_budget_ms: goal.active_time_budget_ms,
        };
        let verifier_feedback = rt.next_verifier_feedback.take();
        rt.current_turn_feedback = verifier_feedback.clone();
        let turn_id = new_uuid();
        let started_permit = GoalTurnPermit {
            goal_id: goal.goal_id.clone(),
            revision: goal.revision,
            turn_id: turn_id.clone(),
        };
        rt.current_permit = Some(started_permit.clone());
        rt.current_permit_host = Some(scheduled_host.clone());
        rt.current_turn_key = Some(format!("goal-runtime:{turn_id}"));
        // 按内容比较而不是 (goalId, revision)：只涨版本不改正文的 edit 不该发一次性提示。
        let objective_updated = rt
            .announced_objective
            .as_ref()
            .is_some_and(|previous| previous != &continuation_context);
        rt.current_turn_announcement = Some(continuation_context.clone());
        rt.current_turn_delivered = false;
        rt.wind_down_turn_id = wind_down.then(|| started_permit.turn_id.clone());
        rt.snapshot.activity = GoalActivity::Running;
        rt.push_broadcast(cause, effects);
        let turn = GoalContinuationTurn {
            permit: started_permit,
            wait_for_shell_id: wait_for_shell_id
                .filter(|id| !id.is_empty())
                .map(str::to_string),
            continuation_context,
            objective_updated,
            wind_down,
            usage: Some(usage),
            verifier_feedback: verifier_feedback.filter(|text| !text.is_empty()),
        };
        effects.push(Effect::StartGoalTurn {
            host: scheduled_host,
            turn,
        });
    }

    pub(super) fn continue_after_verification(
        &self,
        state: &SharedState,
        session_id: &str,
        rt: &mut SessionRuntime,
        cause: GoalStateCause,
        effects: &mut Vec<Effect>,
    ) -> bool {
        rt.continuation_queued = false;
        if rt.promote_queued_user_turn() {
            return false;
        }
        let activity_before = rt.snapshot.activity;
        self.queue_continuation(state, session_id, rt, Some(cause), None, effects);
        activity_before != rt.snapshot.activity
    }

    /// 宿主异步启动 run 失败时回调：等价上游 `startGoalTurn` 的 promise reject →
    /// `handleStartFailure`（回滚许可、退回 feedback、解除宿主绑定并重排）。
    pub fn report_start_failure(
        &self,
        state: &SharedState,
        session_id: &str,
        permit: &GoalTurnPermit,
    ) {
        let entry = self.session_entry(session_id);
        let _op = lock_mutex(&entry.op);
        let mut effects = Vec::new();
        {
            let mut rt = lock_mutex(&entry.state);
            let scheduled_host = rt.current_permit_host.clone().or_else(|| rt.host.clone());
            if let Some(host) = scheduled_host {
                self.handle_start_failure(state, session_id, &mut rt, permit, &host, &mut effects);
            }
        }
        self.run_effects(state, session_id, &entry, effects);
    }
}
