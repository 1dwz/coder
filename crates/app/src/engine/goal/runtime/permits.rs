use super::*;

impl GoalService {
    pub fn begin_turn(
        &self,
        state: &SharedState,
        session_id: &str,
        turn_key: &str,
    ) -> Option<GoalTurnPermit> {
        let entry = self.session_entry(session_id);
        let _op = lock_mutex(&entry.op);
        if self
            .ensure_restored_under_op(state, session_id, &entry)
            .is_err()
        {
            return None;
        }
        let mut effects = Vec::new();
        let result = {
            let mut rt = lock_mutex(&entry.state);
            if rt.recovery_error.is_some() {
                return None;
            }
            let goal = rt.snapshot.goal.clone()?;
            if goal.status != GoalStatus::Active {
                return None;
            }
            if rt.snapshot.activity == GoalActivity::Verifying
                || rt.pending_proposal.is_some()
                || rt.verification_attempt.is_some()
            {
                if rt.queued_turn_key.is_none() {
                    rt.queued_turn_key = Some(turn_key.to_string());
                }
                rt.continuation_queued = false;
                return None;
            }
            if rt.current_permit.is_some() {
                if rt.current_turn_key.as_deref() == Some(turn_key) {
                    return rt.current_permit.clone();
                }
                if rt.queued_turn_key.is_none() {
                    rt.queued_turn_key = Some(turn_key.to_string());
                }
                rt.continuation_queued = false;
                return None;
            }
            rt.continuation_queued = false;
            let permit = GoalTurnPermit {
                goal_id: goal.goal_id.clone(),
                revision: goal.revision,
                turn_id: new_uuid(),
            };
            rt.current_permit = Some(permit.clone());
            rt.current_permit_host = rt.host.clone();
            rt.current_turn_key = Some(turn_key.to_string());
            rt.current_turn_feedback = rt.next_verifier_feedback.take();
            rt.snapshot.activity = GoalActivity::Running;
            rt.push_broadcast(None, &mut effects);
            permit
        };
        self.run_effects(state, session_id, &entry, effects);
        Some(result)
    }

    pub fn release_turn(
        &self,
        state: &SharedState,
        session_id: &str,
        turn_key: &str,
        requeue: bool,
    ) -> bool {
        let entry = self.session_entry(session_id);
        let _op = lock_mutex(&entry.op);
        if self
            .ensure_restored_under_op(state, session_id, &entry)
            .is_err()
        {
            return false;
        }
        let mut effects = Vec::new();
        let released = {
            let mut rt = lock_mutex(&entry.state);
            if rt.recovery_error.is_some() {
                return false;
            }
            let mut released = false;
            if rt.queued_turn_key.as_deref() == Some(turn_key) {
                rt.queued_turn_key = None;
                released = true;
            }
            if rt.current_permit.is_some() && rt.current_turn_key.as_deref() == Some(turn_key) {
                if let Some(feedback) = rt.current_turn_feedback.clone() {
                    if rt.next_verifier_feedback.is_none() {
                        rt.next_verifier_feedback = Some(feedback);
                    }
                }
                let delivered = rt.current_turn_delivered;
                rt.settle_current_turn_announcement(delivered);
                rt.current_permit = None;
                rt.current_permit_host = None;
                rt.current_turn_key = None;
                rt.current_turn_feedback = None;
                rt.current_proposal = None;
                rt.snapshot.activity = GoalActivity::Idle;
                // 先 promote 等待中的预约、而不是立刻铸续跑：否则唯一能 drain 的宿主
                // 正被等在 queuedTurnKey 上的调用方堵住，续跑会被永久搁浅。
                let next_turn_key = rt.queued_turn_key.clone();
                let active = rt
                    .snapshot
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == GoalStatus::Active);
                if next_turn_key.is_some()
                    && active
                    && rt.pending_proposal.is_none()
                    && rt.verification_attempt.is_none()
                {
                    let goal = rt.snapshot.goal.clone().expect("active goal checked above");
                    rt.queued_turn_key = None;
                    rt.continuation_queued = false;
                    rt.current_permit = Some(GoalTurnPermit {
                        goal_id: goal.goal_id,
                        revision: goal.revision,
                        turn_id: new_uuid(),
                    });
                    rt.current_permit_host = rt.host.clone();
                    rt.current_turn_key = next_turn_key;
                    rt.current_turn_feedback = rt.next_verifier_feedback.take();
                    rt.snapshot.activity = GoalActivity::Running;
                }
                rt.push_broadcast(None, &mut effects);
                released = true;
            }
            if released && rt.current_permit.is_none() && requeue {
                self.queue_continuation(state, session_id, &mut rt, None, None, &mut effects);
            }
            released
        };
        self.run_effects(state, session_id, &entry, effects);
        released
    }

    pub fn mark_turn_delivered(&self, state: &SharedState, session_id: &str, turn_key: &str) {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return;
        }
        let mut rt = lock_mutex(&entry.state);
        if rt.recovery_error.is_some() {
            return;
        }
        if rt.current_permit.is_some() && rt.current_turn_key.as_deref() == Some(turn_key) {
            rt.current_turn_delivered = true;
        }
    }

    /// 把在飞的续跑许可从运行时内部键 `goal-runtime:<turnId>` 改挂到宿主实际建出的
    /// `run_id` 上（coder 的 turn_key = `runs.id`）。
    ///
    /// 为什么需要：续跑许可在 [`Self::flush_continuation`] 时已铸出并占用
    /// `goal-runtime:<turnId>` 作为 turn_key，而宿主到 `start_goal_turn` 里才建出 run；
    /// 不改挂的话 dispatch 的 `begin_turn(run_id)` 命中不了这张许可（会把它记进
    /// `queued_turn_key` 并返回 None），本轮就没有 permit 可写进消息三列。
    ///
    /// 锁纪律同 [`Self::mark_turn_delivered`]：不取操作锁——宿主回调本身跑在操作锁里，
    /// 再取一次会自锁（此时 `restored` 已为真，`ensure_ready` 不会碰操作锁）。
    pub fn rebind_turn_key(
        &self,
        state: &SharedState,
        session_id: &str,
        old_key: &str,
        new_key: &str,
    ) -> bool {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return false;
        }
        let mut rt = lock_mutex(&entry.state);
        if rt.recovery_error.is_some() {
            return false;
        }
        let current =
            rt.current_permit.is_some() && rt.current_turn_key.as_deref() == Some(old_key);
        let queued = rt.queued_turn_key.as_deref() == Some(old_key);
        if current {
            rt.current_turn_key = Some(new_key.to_string());
        }
        if queued {
            rt.queued_turn_key = Some(new_key.to_string());
        }
        current || queued
    }

    /// 宿主告诉运行时「这次续跑现在起不来」（会话里还有活跃 / 待启动的 run）：
    /// 回滚在飞许可（公告与 verifier feedback 原样退回下轮重新携带）、保留宿主绑定、
    /// 不立刻重排——等宿主在 run 收尾后调 [`Self::resume_continuation`] 再排一次。
    ///
    /// 等价上游 `handleStartFailure` 的回滚部分；两处差异是 coder 宿主适配：
    /// - **不解绑宿主**（上游解绑是因为 `startGoalTurn` 的 promise reject 代表宿主彻底不可用；
    ///   coder 这里只是会话忙，解绑会把续跑晾到下一次有新 run 才恢复）；
    /// - **不立刻 `queueContinuation`**（那会在同一操作里立刻再铸一张许可并再次撞忙）。
    ///
    /// 锁纪律同 [`Self::rebind_turn_key`]：只取 state 锁——只应由宿主在 `start_goal_turn`
    /// 回调里调用（调用方此时持有该会话的操作锁，串行化由它保证）。
    pub fn defer_continuation_start(
        &self,
        state: &SharedState,
        session_id: &str,
        started_permit: &GoalTurnPermit,
    ) -> bool {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return false;
        }
        let broadcast = {
            let mut rt = lock_mutex(&entry.state);
            if rt.recovery_error.is_some() || !rt.is_current_permit(started_permit) {
                return false;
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
            let active_goal = rt
                .snapshot
                .goal
                .clone()
                .filter(|goal| goal.status == GoalStatus::Active);
            if let (Some(next_turn_key), Some(goal)) = (next_turn_key, active_goal) {
                // 有排队的用户 turn 在等：把许可直接让给它（与 handle_start_failure 同口径）。
                rt.current_permit = Some(GoalTurnPermit {
                    goal_id: goal.goal_id,
                    revision: goal.revision,
                    turn_id: new_uuid(),
                });
                rt.current_permit_host = rt.host.clone();
                rt.current_turn_key = Some(next_turn_key);
                rt.current_turn_feedback = rt.next_verifier_feedback.take();
                rt.queued_turn_key = None;
                rt.continuation_queued = false;
                rt.snapshot.activity = GoalActivity::Running;
            } else {
                rt.snapshot.activity = GoalActivity::Idle;
            }
            Some((rt.snapshot.clone(), None))
        };
        if let Some((snapshot, cause)) = broadcast {
            let listener = lock_mutex(&self.listener).clone();
            if let Some(listener) = listener {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    listener(session_id, &snapshot, cause);
                }));
            }
        }
        true
    }

    /// run 收尾后重排续跑（与 [`Self::defer_continuation_start`] 配对）：目标仍 active、
    /// 无在飞许可、无待验证提案时重新 `queueContinuation`（有宿主就立刻再试 `start_goal_turn`）。
    ///
    /// 何时调用：`finalize_run` 释放活跃 run（`finish_run` + `runs.finish` + 队列推进）之后。
    /// 没有挂起的续跑时它什么都不做：已停下 / 完整 / 有待验证提案的会话在 `queue_continuation`
    /// 入口就被挡住；若此刻又忙（例如刚 promoted 的排队用户 run 还是 pending），这次
    /// `start_goal_turn` 会再走一次 `defer_continuation_start` 把许可退回，下一次收尾再试。
    pub fn resume_continuation(&self, state: &SharedState, session_id: &str) {
        let entry = self.session_entry(session_id);
        let _op = lock_mutex(&entry.op);
        if self
            .ensure_restored_under_op(state, session_id, &entry)
            .is_err()
        {
            return;
        }
        let mut effects = Vec::new();
        {
            let mut rt = lock_mutex(&entry.state);
            if rt.recovery_error.is_some() {
                return;
            }
            self.queue_continuation(state, session_id, &mut rt, None, None, &mut effects);
        }
        self.run_effects(state, session_id, &entry, effects);
    }

    pub fn permit_for_turn(
        &self,
        state: &SharedState,
        session_id: &str,
        turn_key: &str,
    ) -> Option<GoalTurnPermit> {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return None;
        }
        let rt = lock_mutex(&entry.state);
        if rt.recovery_error.is_some() {
            return None;
        }
        if rt.current_permit.is_some() && rt.current_turn_key.as_deref() == Some(turn_key) {
            rt.current_permit.clone()
        } else {
            None
        }
    }

    pub fn get_verifier_feedback(
        &self,
        state: &SharedState,
        session_id: &str,
        permit: &GoalTurnPermit,
    ) -> Option<String> {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return None;
        }
        let rt = lock_mutex(&entry.state);
        if rt.recovery_error.is_some() {
            return None;
        }
        if !rt.is_current_permit(permit) {
            tracing::warn!(session_id, "get_verifier_feedback on stale permit");
            return None;
        }
        rt.current_turn_feedback.clone()
    }

    pub fn get_goal_for_worker(
        &self,
        state: &SharedState,
        session_id: &str,
        permit: &GoalTurnPermit,
    ) -> Result<GoalWorkerView, String> {
        let entry = self.session_entry(session_id);
        if let Err(error) = self.ensure_ready(state, session_id, &entry) {
            return Err(error.message());
        }
        let rt = lock_mutex(&entry.state);
        if let Some(error) = &rt.recovery_error {
            return Err(error.message());
        }
        if !rt.is_current_permit(permit) || rt.snapshot.goal.is_none() {
            return Err(STALE_GOAL_TURN_MESSAGE.to_string());
        }
        let goal = rt.snapshot.goal.clone().expect("checked above");
        Ok(GoalWorkerView {
            goal_id: goal.goal_id,
            revision: goal.revision,
            objective: goal.objective,
            evidence_cursor: goal.evidence_cursor,
            verifier_feedback: rt
                .current_turn_feedback
                .clone()
                .filter(|text| !text.is_empty()),
        })
    }

    pub fn request_shell_wait(
        &self,
        state: &SharedState,
        session_id: &str,
        permit: &GoalTurnPermit,
        task_id: &str,
    ) -> bool {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return false;
        }
        let mut rt = lock_mutex(&entry.state);
        if rt.recovery_error.is_some() {
            return false;
        }
        if !rt.is_current_permit(permit) || rt.snapshot.goal.is_none() {
            return false;
        }
        if rt.wind_down_turn_id.as_deref() == Some(permit.turn_id.as_str())
            || rt.current_proposal.is_some()
        {
            return false;
        }
        let Some(host) = rt.current_permit_host.as_ref() else {
            return false;
        };
        if !host.is_background_shell_running(task_id) {
            return false;
        }
        rt.shell_wait = Some(ShellWait {
            turn_id: permit.turn_id.clone(),
            task_id: task_id.to_string(),
        });
        true
    }

    /// 上游 `getPendingShellWait()`：当前 permit 正在等它完成的后台 shell 任务 id。
    pub fn get_pending_shell_wait(&self, state: &SharedState, session_id: &str) -> Option<String> {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return None;
        }
        let rt = lock_mutex(&entry.state);
        match (&rt.shell_wait, &rt.current_permit) {
            (Some(wait), Some(permit)) if wait.turn_id == permit.turn_id => {
                Some(wait.task_id.clone())
            }
            _ => None,
        }
    }

    /// 供宿主查询：是否有排队中的用户 turn / 待刷续跑 / 宿主侧待消费的 steer。
    pub fn has_pending_steer_or_queued(&self, state: &SharedState, session_id: &str) -> bool {
        let _ = state;
        let Some(entry) = lock_mutex(&self.sessions).get(session_id).cloned() else {
            return false;
        };
        let rt = lock_mutex(&entry.state);
        rt.queued_turn_key.is_some() || rt.continuation_queued || rt.host_has_pending_steer()
    }
}
