use super::*;

impl GoalService {
    // ---------------------------------------------------------------------
    // 验证（§4.6）
    // ---------------------------------------------------------------------

    fn verifier_input(
        attempt: &VerificationAttempt,
        window: &GoalVerifierEvidenceWindow,
    ) -> GoalVerifierInput {
        let blocked = attempt.proposal.status == GoalProposalStatus::Blocked;
        GoalVerifierInput {
            goal_id: attempt.goal.goal_id.clone(),
            revision: attempt.goal.revision,
            objective: attempt.goal.objective.clone(),
            current_turn_id: Some(attempt.permit.turn_id.clone()),
            recheck_after_steer: attempt.recheck_after_steer,
            proposal: attempt.proposal.clone(),
            evidence: window.evidence.clone(),
            evidence_turn_ids: window.turn_ids.clone(),
            omitted: (window.omitted > 0).then_some(window.omitted),
            blocked_policy: blocked.then(|| GOAL_BLOCKED_POLICY.to_string()),
        }
    }

    fn empty_window(omitted: usize) -> GoalVerifierEvidenceWindow {
        GoalVerifierEvidenceWindow {
            evidence: Vec::new(),
            turn_ids: Vec::new(),
            omitted,
        }
    }

    /// 解析 `evidenceCursor.recordId` → `after_message_id` → 读 `id > after_message_id`
    /// 的消息（id 升序）→ 证据记录链 → 预算打包成证据窗。
    fn load_evidence_window(
        &self,
        state: &SharedState,
        session_id: &str,
        attempt: &VerificationAttempt,
        budget_bytes: usize,
    ) -> Result<GoalVerifierEvidenceWindow, String> {
        let goal = &attempt.goal;
        let Some(cursor_uuid) = goal.evidence_cursor.record_id.clone() else {
            return Err(EvidenceSourceUnavailableCode::CursorUnset
                .message()
                .to_string());
        };
        let records = state
            .db
            .goal_state_records(session_id)
            .map_err(|error| format!("{error:#}"))?;
        let Some(cursor_row) = records.into_iter().find(|row| row.uuid == cursor_uuid) else {
            return Err(EvidenceSourceUnavailableCode::CursorNotFound
                .message()
                .to_string());
        };
        let messages = read_messages_after(state, session_id, cursor_row.after_message_id)?;
        let chain: Vec<GoalEvidenceRecord> = messages
            .iter()
            .map(evidence::evidence_record_from_message)
            .collect();
        evidence::build_goal_verifier_evidence_window(goal, &attempt.permit, &chain, budget_bytes)
            .map_err(|code| code.message().to_string())
    }

    async fn call_verifier(
        &self,
        state: &SharedState,
        session_id: &str,
        input: GoalVerifierInput,
    ) -> Result<GoalVerificationResult, String> {
        let hook = lock_mutex(&self.verifier_hook).clone();
        match hook {
            Some(hook) => hook(input).await,
            None => {
                verifier::run_goal_verifier(state, session_id, &input, GOAL_VERIFIER_TIMEOUT_MS)
                    .await
            }
        }
    }

    fn is_attempt_current(&self, entry: &SessionEntry, attempt: &VerificationAttempt) -> bool {
        lock_mutex(&entry.state).is_current_verification_attempt(attempt)
    }

    pub(super) async fn run_verification(
        &self,
        state: &SharedState,
        session_id: &str,
        entry: &Arc<SessionEntry>,
        attempt: VerificationAttempt,
    ) {
        // 证据源 flush：coder 的消息/记录都是同步落库，无待刷缓冲。
        if !self.is_attempt_current(entry, &attempt) {
            return;
        }
        let budget_bytes = GOAL_VERIFIER_REQUEST_BYTE_LIMIT as i64
            - verifier::measure_goal_verifier_envelope_bytes(&Self::verifier_input(
                &attempt,
                &Self::empty_window(MAX_SAFE_INTEGER_AS_USIZE),
            )) as i64;
        if budget_bytes < VERIFIER_EVIDENCE_WINDOW_MIN_BYTES as i64 {
            self.record_verification_outcome_op(
                state,
                session_id,
                entry,
                &attempt,
                VerificationOutcome::Paused {
                    reason: GOAL_VERIFIER_ENVELOPE_TOO_LARGE_REASON.to_string(),
                },
            );
            return;
        }
        let window = match self.load_evidence_window(
            state,
            session_id,
            &attempt,
            budget_bytes.max(0) as usize,
        ) {
            Ok(window) => window,
            Err(message) => {
                // verifier 尚未被调用：证据窗不可锚定 → 仍是 usage_limited。
                self.record_verification_outcome_op(
                    state,
                    session_id,
                    entry,
                    &attempt,
                    VerificationOutcome::UsageLimited {
                        reason: message,
                        limit_kind: None,
                    },
                );
                return;
            }
        };
        let input = Self::verifier_input(&attempt, &window);
        if !self.is_attempt_current(entry, &attempt) {
            return;
        }
        let outcome = match self.call_verifier(state, session_id, input).await {
            Ok(result) => {
                if !self.is_attempt_current(entry, &attempt) {
                    return;
                }
                VerificationOutcome::Decision(result)
            }
            Err(message) => {
                if !self.is_attempt_current(entry, &attempt) {
                    return;
                }
                // 验证器已调用（超时 / 失败 / 非 JSON）→ 暂停，resume 可重试。
                VerificationOutcome::Paused {
                    reason: goal_pause_reason_for_verifier_failure(&message),
                }
            }
        };
        self.record_verification_outcome_op(state, session_id, entry, &attempt, outcome);
    }

    fn record_verification_outcome_op(
        &self,
        state: &SharedState,
        session_id: &str,
        entry: &Arc<SessionEntry>,
        attempt: &VerificationAttempt,
        outcome: VerificationOutcome,
    ) {
        let _op = lock_mutex(&entry.op);
        let mut effects = Vec::new();
        {
            let mut rt = lock_mutex(&entry.state);
            if rt.recovery_error.is_some() {
                return;
            }
            self.record_verification_outcome(
                state,
                session_id,
                &mut rt,
                attempt,
                outcome,
                &mut effects,
            );
        }
        self.run_effects(state, session_id, entry, effects);
    }

    fn record_verification_outcome(
        &self,
        state: &SharedState,
        session_id: &str,
        rt: &mut SessionRuntime,
        attempt: &VerificationAttempt,
        outcome: VerificationOutcome,
        effects: &mut Vec<Effect>,
    ) {
        if !rt.is_current_verification_attempt(attempt) {
            return;
        }
        let Some(base_goal) = rt.snapshot.goal.clone() else {
            return;
        };
        let now = now_ms();
        let (decision, result) = match outcome {
            VerificationOutcome::Decision(result) => (true, Some(result)),
            VerificationOutcome::UsageLimited { reason, limit_kind } => {
                let limited = match journal_usage_limited_settle(
                    state,
                    session_id,
                    Some(&attempt.permit.turn_id),
                    &base_goal,
                    &reason,
                    limit_kind,
                ) {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        tracing::error!(session_id, "写 usage_limited 记录失败: {error}");
                        return;
                    }
                };
                if !rt.is_current_verification_attempt(attempt) || rt.snapshot.goal.is_none() {
                    return;
                }
                rt.verification_attempt = None;
                rt.pending_proposal = None;
                rt.next_verifier_feedback = None;
                rt.commit_usage_limited_settle(limited, effects);
                return;
            }
            VerificationOutcome::Paused { reason } => {
                let paused = settled_snapshot(&base_goal, GoalStatus::Paused, reason, None);
                let uuid = new_uuid();
                if let Err(error) = journal_goal_state(
                    state,
                    session_id,
                    Some(&attempt.permit.turn_id),
                    &uuid,
                    payload_of(GoalStateCause::Pause, paused.clone(), None),
                ) {
                    tracing::error!(session_id, "写 pause 记录失败: {error}");
                    return;
                }
                if !rt.is_current_verification_attempt(attempt) || rt.snapshot.goal.is_none() {
                    return;
                }
                rt.verification_attempt = None;
                rt.pending_proposal = None;
                rt.next_verifier_feedback = None;
                rt.continuation_queued = false;
                rt.current_turn_feedback = None;
                rt.snapshot = paused;
                rt.push_broadcast(Some(GoalStateCause::Pause), effects);
                return;
            }
        };
        let Some(result) = result else { return };
        let _ = decision;
        let tokens = result.total_token_count.unwrap_or(0);
        let metered_goal = reduce_goal_spend(&base_goal, tokens, now);
        let is_accept = matches!(&result.decision, GoalVerifierDecision::Accept);
        if is_accept {
            let mut accepted_goal = metered_goal.clone();
            accepted_goal.active_time_ms = elapsed_active_time(&base_goal, now);
            accepted_goal.updated_at = now;
            // 接受理由原样保留（infeasible 的下一步指引已由 verifier 写进 reason）。
            accepted_goal.last_reason = Some(result.reason.clone());
            let accepted_snapshot = GoalSnapshotV2::idle(Some(accepted_goal.clone()));
            let mut terminal_goal = accepted_goal.clone();
            terminal_goal.status = match attempt.proposal.status {
                GoalProposalStatus::Complete => GoalStatus::Complete,
                GoalProposalStatus::Blocked => GoalStatus::Blocked,
            };
            let terminal_snapshot = GoalSnapshotV2::idle(Some(terminal_goal));
            if let Err(error) = journal_goal_state(
                state,
                session_id,
                Some(&attempt.permit.turn_id),
                &new_uuid(),
                payload_of(
                    GoalStateCause::VerifierAccept,
                    accepted_snapshot.clone(),
                    None,
                ),
            ) {
                tracing::error!(session_id, "写 verifier_accept 记录失败: {error}");
                return;
            }
            if !rt.is_current_verification_attempt(attempt) || rt.snapshot.goal.is_none() {
                return;
            }
            if attempt.proposal.status == GoalProposalStatus::Complete
                && rt.host_has_pending_steer()
            {
                // 验证期间来了用户 Enter：不终结，欠一次重新确认（recheck）。
                rt.deferred_completion = Some(attempt.proposal.clone());
                rt.verification_attempt = None;
                rt.snapshot = accepted_snapshot;
                if !self.continue_after_verification(
                    state,
                    session_id,
                    rt,
                    GoalStateCause::VerifierAccept,
                    effects,
                ) {
                    rt.push_broadcast(Some(GoalStateCause::VerifierAccept), effects);
                }
                return;
            }
            let terminal_cause = match attempt.proposal.status {
                GoalProposalStatus::Complete => GoalStateCause::Complete,
                GoalProposalStatus::Blocked => GoalStateCause::Blocked,
            };
            if let Err(error) = journal_goal_state(
                state,
                session_id,
                Some(&attempt.permit.turn_id),
                &new_uuid(),
                payload_of(terminal_cause, terminal_snapshot.clone(), None),
            ) {
                tracing::error!(session_id, "写终态记录失败: {error}");
                return;
            }
            if !rt.is_current_verification_attempt(attempt) || rt.snapshot.goal.is_none() {
                return;
            }
            rt.verification_attempt = None;
            rt.pending_proposal = None;
            if attempt.proposal.status == GoalProposalStatus::Complete {
                rt.queued_turn_key = None;
            }
            rt.continuation_queued = false;
            rt.next_verifier_feedback = None;
            rt.current_turn_feedback = None;
            // complete 结束了一个带着 objective 的 Goal；blocked 只是挂起（resume 接着用同一份）。
            if attempt.proposal.status == GoalProposalStatus::Complete {
                rt.announced_objective = None;
            }
            rt.snapshot = terminal_snapshot;
            rt.push_broadcast(Some(terminal_cause), effects);
            return;
        }
        // reject：写 verifier_reject 记录（lastReason + blockedAudit），续跑并把理由带给模型。
        let mut rejected_goal = metered_goal.clone();
        rejected_goal.active_time_ms = elapsed_active_time(&base_goal, now);
        rejected_goal.updated_at = now;
        rejected_goal.last_reason = Some(result.reason.clone());
        let rejected_snapshot = GoalSnapshotV2::idle(Some(rejected_goal));
        if let Err(error) = journal_goal_state(
            state,
            session_id,
            Some(&attempt.permit.turn_id),
            &new_uuid(),
            payload_of(
                GoalStateCause::VerifierReject,
                rejected_snapshot.clone(),
                rt.blocked_audit.clone(),
            ),
        ) {
            tracing::error!(session_id, "写 verifier_reject 记录失败: {error}");
            return;
        }
        if !rt.is_current_verification_attempt(attempt) || rt.snapshot.goal.is_none() {
            return;
        }
        rt.verification_attempt = None;
        rt.pending_proposal = None;
        rt.snapshot = rejected_snapshot;
        if attempt.proposal.status == GoalProposalStatus::Complete && rt.host_has_pending_steer() {
            rt.deferred_completion = Some(attempt.proposal.clone());
        } else {
            rt.next_verifier_feedback = Some(result.reason.clone());
        }
        let continuation_broadcast = self.continue_after_verification(
            state,
            session_id,
            rt,
            GoalStateCause::VerifierReject,
            effects,
        );
        if !continuation_broadcast {
            rt.push_broadcast(Some(GoalStateCause::VerifierReject), effects);
        }
    }

    pub fn record_terminal_proposal(
        &self,
        state: &SharedState,
        session_id: &str,
        permit: &GoalTurnPermit,
        proposal: GoalTerminalProposal,
    ) -> Result<GoalProposalReceipt, String> {
        let entry = self.session_entry(session_id);
        if let Err(error) = self.ensure_ready(state, session_id, &entry) {
            return Err(error.message());
        }
        let mut rt = lock_mutex(&entry.state);
        if let Some(error) = &rt.recovery_error {
            return Err(error.message());
        }
        if !rt.is_current_permit(permit) {
            return Err(STALE_GOAL_TURN_MESSAGE.to_string());
        }
        validate_goal_proposal_reason(&proposal.reason)?;
        if let Some(current) = &rt.current_proposal {
            return Ok(GoalProposalReceipt {
                recorded: false,
                ready_for_verification: current.ready_for_verification,
            });
        }
        let mut ready_for_verification = true;
        let mut blocked_audit_candidate = None;
        if is_repeated_blocker_proposal(&proposal) {
            let blocker_kind = proposal
                .blocker_kind
                .map(|kind| kind.as_wire_str())
                .unwrap_or("repeated");
            let fingerprint = format!("{blocker_kind}\n{}", proposal.reason);
            let same = rt
                .blocked_audit
                .as_ref()
                .filter(|audit| audit.fingerprint == fingerprint);
            let (count, turn_ids) = match same {
                Some(audit) => {
                    let mut turn_ids = audit.turn_ids.clone();
                    turn_ids.push(permit.turn_id.clone());
                    let keep_from = turn_ids.len().saturating_sub(3);
                    ((audit.count + 1).min(3), turn_ids[keep_from..].to_vec())
                }
                None => (1, vec![permit.turn_id.clone()]),
            };
            ready_for_verification = count >= 3;
            blocked_audit_candidate = Some(GoalBlockedAudit {
                fingerprint,
                count,
                turn_ids,
            });
        }
        rt.current_proposal = Some(CurrentProposal {
            proposal,
            ready_for_verification,
            blocked_audit_candidate,
        });
        Ok(GoalProposalReceipt {
            recorded: true,
            ready_for_verification,
        })
    }

    pub fn take_pending_terminal_proposal(
        &self,
        state: &SharedState,
        session_id: &str,
    ) -> Option<GoalPendingProposal> {
        let entry = self.session_entry(session_id);
        if self.ensure_ready(state, session_id, &entry).is_err() {
            return None;
        }
        let mut rt = lock_mutex(&entry.state);
        if rt.recovery_error.is_some() {
            return None;
        }
        rt.pending_proposal.take()
    }
}
