// `GoalRuntimeError` 携带当前快照（~300 字节，qwen 语义：冲突/非法迁移把当前状态带回给调用方）。
// 显式豁免 `result_large_err`：装箱会改动公开 API 形状且没有实际收益。
#![allow(clippy::result_large_err)]

use super::*;

impl GoalService {
    // ---------------------------------------------------------------------
    // 恢复（prepare_restore / activate_restored_work，§4.9）
    // ---------------------------------------------------------------------

    fn prepare_restore_under_op(
        &self,
        state: &SharedState,
        session_id: &str,
        entry: &SessionEntry,
    ) -> Result<(), GoalRuntimeError> {
        let mut rt = lock_mutex(&entry.state);
        if rt.restored {
            return Ok(());
        }
        rt.restore_activation_pending = true;
        let rows = match state.db.goal_state_records(session_id) {
            Ok(rows) => rows,
            Err(error) => {
                rt.restore_activation_pending = false;
                return Err(GoalRuntimeError::PersistenceUnavailable(format!(
                    "读取 goal_state 记录失败: {error:#}"
                )));
            }
        };
        let records = recovery_records_from_rows(rows);
        let recovery = persistence::recover_goal_from_records(&records);
        match recovery {
            GoalRecovery::Unsupported { reason } => {
                // 粘性：此后 operational 调用都抛 PersistenceUnavailable。
                let error = GoalRuntimeError::PersistenceUnavailable(reason);
                rt.recovery_error = Some(error.clone());
                rt.restore_activation_pending = false;
                Err(error)
            }
            GoalRecovery::V2 { payload } => {
                let mut recovered = payload.snapshot.clone();
                recovered.activity = GoalActivity::Idle;
                if let Some(goal) = recovered.goal.as_mut() {
                    if goal.status == GoalStatus::Active {
                        // 重启停机时间不计入 activeTimeMs。
                        goal.updated_at = now_ms();
                    }
                }
                rt.blocked_audit = payload
                    .blocked_audit
                    .as_ref()
                    .map(normalize_recovered_blocked_audit);
                let cause = payload.cause;
                if cause == GoalStateCause::VerifierReject {
                    rt.next_verifier_feedback = recovered
                        .goal
                        .as_ref()
                        .and_then(|goal| goal.last_reason.clone());
                }
                rt.snapshot = recovered;
                rt.recovery_error = None;
                rt.restored = true;
                rt.recovery_cause = Some(cause);
                rt.prepared_restore_has_snapshot = true;
                rt.prepared_restore_cause = Some(cause);
                Ok(())
            }
            GoalRecovery::None => {
                rt.recovery_error = None;
                rt.restored = true;
                rt.prepared_restore_has_snapshot = false;
                rt.prepared_restore_cause = None;
                Ok(())
            }
        }
    }

    fn activate_restored_under_op(
        &self,
        state: &SharedState,
        session_id: &str,
        entry: &SessionEntry,
    ) {
        let mut effects = Vec::new();
        {
            let mut rt = lock_mutex(&entry.state);
            if rt.restore_activated {
                return;
            }
            rt.restore_activation_pending = false;
            // 恢复广播带恢复记录自己的 cause（replayed）。
            if rt.prepared_restore_has_snapshot {
                rt.push_broadcast(rt.prepared_restore_cause, &mut effects);
            }
            self.queue_continuation(state, session_id, &mut rt, None, None, &mut effects);
            rt.restore_activated = true;
        }
        self.run_effects(state, session_id, entry, effects);
    }

    /// 需在持有 `entry.op` 的前提下调用。
    pub(super) fn ensure_restored_under_op(
        &self,
        state: &SharedState,
        session_id: &str,
        entry: &SessionEntry,
    ) -> Result<(), GoalRuntimeError> {
        if lock_mutex(&entry.state).restored {
            return Ok(());
        }
        self.prepare_restore_under_op(state, session_id, entry)?;
        self.activate_restored_under_op(state, session_id, entry);
        Ok(())
    }

    pub(super) fn ensure_ready(
        &self,
        state: &SharedState,
        session_id: &str,
        entry: &SessionEntry,
    ) -> Result<(), GoalRuntimeError> {
        if lock_mutex(&entry.state).restored {
            return Ok(());
        }
        let _op = lock_mutex(&entry.op);
        self.ensure_restored_under_op(state, session_id, entry)
    }

    /// 惰性恢复 / 显式恢复：读 `goal_state_records` 恢复快照，重播广播（带恢复 cause），
    /// 再 `queueContinuation`（有宿主时才真的起续跑）。
    pub fn restore(
        &self,
        state: &SharedState,
        session_id: &str,
    ) -> Result<GoalSnapshotV2, GoalRuntimeError> {
        let entry = self.session_entry(session_id);
        let _op = lock_mutex(&entry.op);
        self.ensure_restored_under_op(state, session_id, &entry)?;
        let rt = lock_mutex(&entry.state);
        if let Some(error) = &rt.recovery_error {
            return Err(error.clone());
        }
        Ok(rt.snapshot.clone())
    }

    /// 恢复广播携带的 cause（`restore()` 成功恢复出快照时才有值）。
    pub fn get_recovery_cause(&self, session_id: &str) -> Option<GoalStateCause> {
        let entry = self.sessions.lock().ok()?.get(session_id).cloned()?;
        let rt = lock_mutex(&entry.state);
        rt.recovery_cause
    }

    // ---------------------------------------------------------------------
    // 对外 API（§4.4）
    // ---------------------------------------------------------------------

    pub fn get_snapshot(
        &self,
        state: &SharedState,
        session_id: &str,
    ) -> Result<GoalSnapshotV2, GoalRuntimeError> {
        let entry = self.session_entry(session_id);
        self.ensure_ready(state, session_id, &entry)?;
        let rt = lock_mutex(&entry.state);
        if let Some(error) = &rt.recovery_error {
            return Err(error.clone());
        }
        Ok(rt.snapshot.clone())
    }

    pub fn dispatch(
        &self,
        state: &SharedState,
        session_id: &str,
        request: GoalControlRequest,
        refuse_if_active: bool,
    ) -> Result<GoalStateResponse, GoalRuntimeError> {
        let entry = self.session_entry(session_id);
        let _op = lock_mutex(&entry.op);
        self.ensure_restored_under_op(state, session_id, &entry)?;
        let mut effects = Vec::new();
        let result = {
            let mut rt = lock_mutex(&entry.state);
            if let Some(error) = rt.recovery_error.clone() {
                return Err(error);
            }
            let action = request_action_wire(&request);
            if refuse_if_active
                && matches!(&request, GoalControlRequest::Replace { .. })
                && rt
                    .snapshot
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == GoalStatus::Active)
            {
                return Err(GoalRuntimeError::InvalidTransition(
                    "An active Goal cannot be replaced by an approved proposal".to_string(),
                    rt.snapshot.clone(),
                ));
            }
            let record_uuid = new_uuid();
            let next_goal_id = new_uuid();
            let cursor = match &request {
                GoalControlRequest::Create { .. }
                | GoalControlRequest::Replace { .. }
                | GoalControlRequest::Edit { .. } => TranscriptCursor {
                    record_id: Some(record_uuid.clone()),
                },
                _ => current_transcript_cursor(state, session_id),
            };
            let grants = settings::load_grants(&state.db);
            let transition = GoalControlTransition {
                request: request.clone(),
                now: now_ms(),
                next_goal_id,
                cursor,
                token_budget_grant: grants.token,
                turn_budget_grant: grants.turn,
                active_time_budget_grant_ms: grants.active_time_ms,
            };
            let next_goal = match reduce_goal_control(rt.snapshot.goal.as_ref(), &transition) {
                Ok(goal) => goal,
                Err(GoalControlError::Conflict(error)) => {
                    return Err(GoalRuntimeError::Conflict(error.current));
                }
                Err(GoalControlError::InvalidTransition(error)) => {
                    return Err(GoalRuntimeError::InvalidTransition(
                        error.message,
                        error.current,
                    ));
                }
            };
            let mut next_snapshot = GoalSnapshotV2::idle(next_goal);
            if matches!(&request, GoalControlRequest::Clear { .. }) {
                if let Some(current_goal) = rt.snapshot.goal.as_ref() {
                    next_snapshot.cleared_goal = Some(GoalOrder {
                        goal_id: current_goal.goal_id.clone(),
                        revision: current_goal.revision,
                        updated_at: current_goal.updated_at,
                    });
                }
            }
            let cause = request_cause(&request);
            if let Err(message) = journal_goal_state(
                state,
                session_id,
                None,
                &record_uuid,
                payload_of(cause, next_snapshot.clone(), None),
            ) {
                return Err(GoalRuntimeError::PersistenceUnavailable(message));
            }
            let invalidates_permit = !matches!(&request, GoalControlRequest::Resume { .. });
            let invalidated_host = rt.current_permit_host.clone().or_else(|| rt.host.clone());
            if invalidates_permit {
                rt.invalidate_attempts(&format!("Goal {action}"));
                let delivered = rt.current_turn_delivered;
                rt.settle_current_turn_announcement(delivered);
                rt.current_permit = None;
                rt.current_permit_host = None;
                rt.current_turn_key = None;
                rt.queued_turn_key = None;
                rt.current_proposal = None;
                rt.pending_proposal = None;
                rt.blocked_audit = None;
                rt.next_verifier_feedback = None;
                rt.current_turn_feedback = None;
                rt.continuation_queued = false;
                if matches!(&request, GoalControlRequest::Clear { .. }) {
                    rt.announced_objective = None;
                }
            } else {
                // resume：清 blockedAudit（新一轮阻断审计从头计）。
                rt.blocked_audit = None;
            }
            rt.snapshot = next_snapshot;
            let is_resume = matches!(&request, GoalControlRequest::Resume { .. });
            rt.snapshot.activity = if rt.current_permit.is_some() && is_resume {
                GoalActivity::Running
            } else {
                GoalActivity::Idle
            };
            if is_resume {
                rt.promote_queued_user_turn();
            }
            rt.push_broadcast(Some(cause), &mut effects);
            if invalidates_permit {
                if let Some(host) = invalidated_host {
                    effects.push(Effect::Preempt {
                        host,
                        reason: format!("Goal {action}"),
                    });
                }
            }
            let active = rt
                .snapshot
                .goal
                .as_ref()
                .is_some_and(|goal| goal.status == GoalStatus::Active);
            if is_resume || (cause != GoalStateCause::Clear && active) {
                self.queue_continuation(state, session_id, &mut rt, None, None, &mut effects);
            }
            Ok(GoalStateResponse {
                snapshot: rt.snapshot.clone(),
            })
        };
        self.run_effects(state, session_id, &entry, effects);
        result
    }

    pub fn bind_host(&self, state: &SharedState, session_id: &str, host: Arc<dyn GoalTurnHost>) {
        let entry = self.session_entry(session_id);
        let _op = lock_mutex(&entry.op);
        if let Err(error) = self.ensure_restored_under_op(state, session_id, &entry) {
            tracing::warn!(session_id, "Goal 恢复失败，宿主未绑定: {}", error.message());
            return;
        }
        let mut effects = Vec::new();
        {
            let mut rt = lock_mutex(&entry.state);
            if rt.recovery_error.is_some() {
                return;
            }
            rt.host = Some(host);
            self.queue_continuation(state, session_id, &mut rt, None, None, &mut effects);
        }
        self.run_effects(state, session_id, &entry, effects);
    }

    /// 供 unpermitted `get_goal` 的 `lastGoal`（不含 objective 由调用方裁剪）。
    /// 优先读已加载的运行时快照；没加载过就直接从 `goal_state_records` 取最新可解析记录，
    /// 不创建运行时状态、不触发续跑。
    pub fn latest_goal_record(&self, state: &SharedState, session_id: &str) -> Option<GoalRecord> {
        if let Some(entry) = lock_mutex(&self.sessions).get(session_id).cloned() {
            let rt = lock_mutex(&entry.state);
            if rt.restored {
                if rt.recovery_error.is_some() {
                    return None;
                }
                return rt.snapshot.goal.clone();
            }
        }
        let rows = state.db.goal_state_records(session_id).ok()?;
        let records = recovery_records_from_rows(rows);
        match persistence::recover_goal_from_records(&records) {
            GoalRecovery::V2 { payload } => payload.snapshot.goal,
            _ => None,
        }
    }

    /// 会话删除 / 历史回退时清该会话的整份内存态（permit、队列、提案、恢复错误…）。
    /// 持久层的 `goal_state_records` 由 DB 侧同时回收；下次用到该会话时惰性重建。
    pub fn forget_session(&self, state: &SharedState, session_id: &str) {
        let _ = state;
        lock_mutex(&self.sessions).remove(session_id);
    }
}
