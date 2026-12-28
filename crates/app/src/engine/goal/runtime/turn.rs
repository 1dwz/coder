use super::*;

impl GoalService {
    pub async fn finish_turn(
        &self,
        state: &SharedState,
        session_id: &str,
        permit: &GoalTurnPermit,
        settlement: TurnSettlement,
    ) {
        let entry = self.session_entry(session_id);
        let attempt = {
            let _op = lock_mutex(&entry.op);
            if self
                .ensure_restored_under_op(state, session_id, &entry)
                .is_err()
            {
                return;
            }
            let mut effects = Vec::new();
            let attempt = {
                let mut rt = lock_mutex(&entry.state);
                if rt.recovery_error.is_some() {
                    return;
                }
                if !rt.is_current_permit(permit) || rt.snapshot.goal.is_none() {
                    tracing::warn!(session_id, "finish_turn on stale permit");
                    return;
                }
                self.finish_turn_locked(
                    state,
                    session_id,
                    &mut rt,
                    permit,
                    settlement,
                    &mut effects,
                )
            };
            self.run_effects(state, session_id, &entry, effects);
            attempt
        };
        if let Some(attempt) = attempt {
            self.run_verification(state, session_id, &entry, attempt)
                .await;
        }
    }

    /// 上游 `finishTurn` 的 10 步（除最后的 `await runVerification`）。返回待验证的 attempt。
    fn finish_turn_locked(
        &self,
        state: &SharedState,
        session_id: &str,
        rt: &mut SessionRuntime,
        permit: &GoalTurnPermit,
        settlement: TurnSettlement,
        effects: &mut Vec<Effect>,
    ) -> Option<VerificationAttempt> {
        let goal = rt.snapshot.goal.clone().expect("caller checked goal");
        let delivered = rt.current_turn_delivered;
        rt.settle_current_turn_announcement(delivered);
        let record_uuid = new_uuid();
        let held_wind_down = rt.wind_down_turn_id.as_deref() == Some(permit.turn_id.as_str());
        let wait_for_shell_id = match (&rt.shell_wait, &rt.current_proposal) {
            (Some(wait), None) if wait.turn_id == permit.turn_id => Some(wait.task_id.clone()),
            _ => None,
        };
        let finished_wind_down = held_wind_down && delivered;
        // 无进展计数：只有运行时自己的续跑、已交付、零证据型 tool result、无提案、无 shell wait、
        // 非用户打断才算空转；wind-down 交接轮豁免。
        let turn_tool_results = turn_tool_results(state, session_id, &permit.turn_id);
        let mut no_progress_turns: Option<i64> = None;
        if let Some(count) = turn_tool_results {
            if !held_wind_down {
                if !delivered
                    || count > 0
                    || rt.current_proposal.is_some()
                    || wait_for_shell_id.is_some()
                {
                    no_progress_turns = Some(0);
                } else if !settlement.interrupted_for_user_input {
                    no_progress_turns = Some(goal.no_progress_turns.unwrap_or(0) + 1);
                }
            }
        }
        let tokens = turn_tokens(state, session_id, &permit.turn_id);
        let transition = GoalTurnFinishedTransition {
            now: now_ms(),
            last_reason: None,
            tokens_used: Some(tokens),
            wind_down_turn_id: finished_wind_down.then(|| permit.turn_id.clone()),
            no_progress_turns,
        };
        let next_goal = match reduce_goal_turn_finished(&goal, &transition) {
            Ok(goal) => goal,
            Err(error) => {
                tracing::warn!(
                    session_id,
                    "reduce_goal_turn_finished 拒绝: {}",
                    error.message
                );
                return None;
            }
        };
        let no_progress_limit_reached = no_progress_turns
            .is_some_and(|count| count >= GOAL_NO_PROGRESS_TURN_LIMIT)
            && next_goal.status == GoalStatus::Active
            && spent_budget(&next_goal, now_ms()).is_none();
        if held_wind_down {
            rt.wind_down_turn_id = None;
        }
        let persisted_snapshot = GoalSnapshotV2::idle(Some(next_goal.clone()));
        let persisted_blocked_audit = rt
            .current_proposal
            .as_ref()
            .and_then(|current| current.blocked_audit_candidate.clone());
        let proposal = rt.current_proposal.clone();
        // 先写 turn_finished 记录（携带本轮产生的 blockedAudit candidate），再决定停/验证。
        if let Err(error) = journal_goal_state(
            state,
            session_id,
            Some(&permit.turn_id),
            &record_uuid,
            payload_of(
                GoalStateCause::TurnFinished,
                persisted_snapshot.clone(),
                persisted_blocked_audit,
            ),
        ) {
            tracing::error!(session_id, "写 turn_finished 记录失败: {error}");
            return None;
        }
        let mut next_turn_key = rt.queued_turn_key.clone();
        // 无进展达上限：用户排队的 turn 优先（它本就会重置计数），不挡在它前面暂停。
        let mut no_progress_snapshot: Option<GoalSnapshotV2> = None;
        if no_progress_limit_reached && next_turn_key.is_none() {
            let paused = no_progress_paused_snapshot(&next_goal);
            let uuid = new_uuid();
            if let Err(error) = journal_goal_state(
                state,
                session_id,
                Some(&permit.turn_id),
                &uuid,
                payload_of(GoalStateCause::Pause, paused.clone(), None),
            ) {
                tracing::warn!(
                    session_id,
                    "写 no-progress pause 记录失败，仍提交暂停: {error}"
                );
            }
            next_turn_key = rt.queued_turn_key.clone();
            if next_turn_key.is_none() {
                no_progress_snapshot = Some(paused);
            }
        }
        // 新鲜的提案优先；deferredCompletion 只在非自动续跑、无 shell wait 的用户 turn 上重检。
        let recheck = if proposal.is_none()
            && wait_for_shell_id.is_none()
            && settlement.completed_user_turn
        {
            rt.deferred_completion.clone()
        } else {
            None
        };
        let mut active_proposal = proposal;
        if let Some(recheck) = recheck.as_ref() {
            active_proposal = Some(CurrentProposal {
                proposal: recheck.clone(),
                ready_for_verification: true,
                blocked_audit_candidate: None,
            });
        }
        rt.deferred_completion = None;
        if next_goal.status != GoalStatus::Active {
            active_proposal = None;
        } else if active_proposal
            .as_ref()
            .is_some_and(|current| current.proposal.status == GoalProposalStatus::Complete)
            && rt.host_has_pending_steer()
        {
            if self.verifier_configured() {
                rt.deferred_completion = active_proposal
                    .as_ref()
                    .map(|current| current.proposal.clone());
            }
            active_proposal = None;
        }
        if let Some(candidate) = active_proposal
            .as_ref()
            .and_then(|current| current.blocked_audit_candidate.clone())
        {
            rt.blocked_audit = Some(candidate);
        } else if next_goal.status == GoalStatus::Active {
            rt.blocked_audit = None;
        }
        let ready = active_proposal
            .as_ref()
            .is_some_and(|current| current.ready_for_verification);
        rt.pending_proposal = if ready && !self.verifier_configured() {
            active_proposal.as_ref().map(|current| GoalPendingProposal {
                permit: permit.clone(),
                proposal: current.proposal.clone(),
            })
        } else {
            None
        };
        rt.verification_attempt = if ready && self.verifier_configured() {
            rt.next_attempt_id += 1;
            active_proposal.as_ref().map(|current| VerificationAttempt {
                id: rt.next_attempt_id,
                permit: permit.clone(),
                proposal: current.proposal.clone(),
                recheck_after_steer: recheck.is_some(),
                goal: next_goal.clone(),
            })
        } else {
            None
        };
        let verifying = rt.pending_proposal.is_some() || rt.verification_attempt.is_some();
        let mut next_snapshot = no_progress_snapshot.clone().unwrap_or(persisted_snapshot);
        next_snapshot.activity = if verifying {
            GoalActivity::Verifying
        } else {
            GoalActivity::Idle
        };
        rt.snapshot = next_snapshot;
        rt.shell_wait = None;
        rt.current_permit = None;
        rt.current_permit_host = None;
        rt.current_turn_key = None;
        if !delivered {
            if let Some(feedback) = rt.current_turn_feedback.clone() {
                if rt.next_verifier_feedback.is_none() {
                    rt.next_verifier_feedback = Some(feedback);
                }
            }
        }
        rt.current_turn_feedback = None;
        rt.queued_turn_key = if verifying {
            next_turn_key.clone()
        } else {
            None
        };
        rt.continuation_queued = false;
        rt.current_proposal = None;
        if !verifying && next_turn_key.is_some() {
            let active = rt
                .snapshot
                .goal
                .as_ref()
                .is_some_and(|goal| goal.status == GoalStatus::Active);
            if active {
                let goal = rt.snapshot.goal.clone().expect("active goal checked above");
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
        }
        // 暂停快照才是界面要渲染的，它的卡片挂在 `pause` cause 上。
        rt.push_broadcast(
            Some(if no_progress_snapshot.is_some() {
                GoalStateCause::Pause
            } else {
                GoalStateCause::TurnFinished
            }),
            effects,
        );
        if no_progress_snapshot.is_none() && !verifying && rt.current_permit.is_none() {
            self.queue_continuation(
                state,
                session_id,
                rt,
                None,
                wait_for_shell_id.as_deref(),
                effects,
            );
        }
        rt.verification_attempt.clone()
    }
}
