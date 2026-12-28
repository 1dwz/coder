# DESIGN-goal：持久目标（`/goal`，QwenLM/qwen-code 移植）

**时效定位**：**现状描述**。语义与常量以 `crates/app/src/engine/goal/` 与
`.coder/memory/目标系统.md` 为准；使用者用法见 [`CONFIGURATION.md`](./CONFIGURATION.md) §2.15。

上游依据：QwenLM/qwen-code 主实现 `packages/core/src/goals/*`（状态机 reducer / 运行时 permit /
独立 verifier / 证据窗 / transcript journal）、`packages/core/src/config/goal-limits.ts`、
`packages/cli/src/ui/commands/goalCommand.ts`、`packages/cli/src/acp-integration/session/Session.ts`。
旧 Qoder CN 复刻版（`session_goals` 单行表、Stop hook 同 run 折返、`turn_budget`）已整份删除，其
设计依据文档（原 `DESIGN-goal-qoder.md` 与 `goal-templates.json`）一并删除。

## 1. 需求与总览

一句话：**给会话一个持久 Goal；一轮结束而目标未完成时，宿主自动再开一轮（一个新 run）。**

四条可判定约束：

1. 目标跨轮次、跨进程重启存活（服务端事实，住 `goal_state_records` journal）。
2. 人能设 / 改 / 暂停 / 恢复 / 清除（`/goal` 命令与 HTTP）；模型只能通过 `update_goal` 提出
   `complete` / `blocked` 提案或申请 `waiting`，**由独立 verifier 按证据窗裁决**，模型不能自己
   把目标标成达成。
3. 三档预算（token / 轮次 / 活跃时间）任一花光先给一次交接轮（wind-down），之后转 `usage_limited`
   停下；连续三轮无进展自动暂停。
4. 自动续跑必须有界：停下条件成立即不再开新轮；用户显式排队的任务优先于自动续跑。

与旧实现的核心差别：

| 维度 | 旧 Qoder 复刻版 | 现在（qwen 移植） |
| --- | --- | --- |
| 续跑粒度 | Stop hook 在同一个 run 内折返 | 一轮 = 一个普通 run（新建 run 续跑） |
| 终态提案 | 模型调 `update_goal` 即改状态 | 只登记提案，独立 verifier 裁决 |
| 预算 | 轮次 + token（`budget_limited` 状态） | token / 轮次 / 活跃时间三档 + wind-down 交接轮 → `usage_limited` |
| 无进展 | 无 | 连续 3 轮无证据型工具结果 → `paused` |
| 阻塞 | 提示词级「连续三轮」 | 宿主做 blocked 审计（同一措辞连续三轮才送验） |
| 持久化 | `session_goals` 单行表 | `goal_state_records` 只追加 journal + `messages` goal 三列 |
| 工具 | `get_goal` / `create_goal` / `update_goal` | `get_goal` / `update_goal` / `propose_goal` |

## 2. 模块表

路径相对 `crates/app/src/`。

| 模块 | 职责 | 关键符号 |
| --- | --- | --- |
| `engine/goal/protocol.rs` | 线协议与纯类型（常量、预算判定、暂停原因、校验），不碰 DB / 运行时 | `GoalStatus` / `GoalActivity` / `GoalLimitKind` / `GoalBlockerKind` / `GoalEvidenceProofKind` / `GoalStateCause`、`TranscriptCursor`、`GoalTurnPermit`、`GoalRecord`、`GoalSnapshotV2`、`GoalControlRequest`、`GoalTerminalProposal`、`GoalBlockedAudit`、`GoalStateRecordPayloadV2`；`GOAL_STATE_VERSION = 2`、`GOAL_NO_PROGRESS_TURN_LIMIT = 3`、`GOAL_DEFAULT_TOKEN_BUDGET = 30_000_000`、`validate_goal_proposal_reason`、`is_goal_*_budget_spent`、`goal_*_budget_reason`、`goal_pause_reason_for_*` |
| `engine/goal/reducer.rs` | 纯函数状态机与严格解析（闭键白名单） | `reduce_goal_control`、`reduce_goal_turn_finished`、`reduce_goal_spend`、`elapsed_active_time`、`GoalControlTransition`、`GoalBudgetGrant`、`GoalControlError`（`Conflict` / `InvalidTransition`）、`parse_goal_state_record_payload_v2` |
| `engine/goal/persistence.rs` | 从记录恢复快照的纯选择 | `recover_goal_from_records`、`select_goal_recovery_from_records`、`GoalRecovery::{V2, Unsupported, None}` |
| `engine/goal/card.rs` | 历史卡片投影（只读视图） | `project_goal_card`、`GoalCard` / `GoalCardKind`、`is_goal_checkpoint_bookkeeping_record` |
| `engine/goal/evidence.rs` | 证据窗构建与来源归类（provenance / proofKind） | `build_goal_verifier_evidence_window`、`evidence_record_from_message`、`GoalEvidenceRecord`、`GoalVerifierEvidenceWindow`、`EvidenceSourceUnavailableCode`、`VERIFIER_EVIDENCE_*` 常量 |
| `engine/goal/verifier.rs` | 独立 verifier：prompt / payload / 严格解析 / side query | `GOAL_VERIFIER_SYSTEM_PROMPT`、`build_goal_verifier_payload`、`measure_goal_verifier_envelope_bytes`、`parse_goal_verifier_text`、`run_goal_verifier`、`GOAL_VERIFIER_TIMEOUT_MS`（120_000）、`GOAL_VERIFIER_REQUEST_BYTE_LIMIT`（256_000） |
| `engine/goal/continuation.rs` | 续跑提示词渲染（唯一实现） | `render_goal_continuation_prompt`、`render_goal_continuation_turn`、`GoalContinuationTurn`、`GoalContinuationUsage` |
| `engine/goal/runtime/`（`mod.rs` / `dispatch.rs` / `permits.rs` / `turn.rs` / `verify.rs` / `continuation.rs`） | 运行时：permit / 续跑队列 / dispatch / finish_turn / 验证 / 恢复 / 宿主回调 | `GoalService`、`SessionRuntime`、`GoalTurnHost`、`GoalStateListener`、`GoalRuntimeError`、`TurnSettlement`、`GoalProposalReceipt`、`GoalWorkerView`、`GoalPendingProposal`；`restore` / `get_snapshot` / `dispatch` / `bind_host` / `begin_turn` / `release_turn` / `mark_turn_delivered` / `rebind_turn_key` / `defer_continuation_start` / `resume_continuation` / `finish_turn` / `record_terminal_proposal` / `request_shell_wait` / `get_goal_for_worker` / `forget_session` |
| `engine/goal/tools.rs`（+ `tools/`） | 三个模型工具与待审批提案 | `GET_GOAL` / `UPDATE_GOAL` / `PROPOSE_GOAL`、`tool_defs`、`tool_names`、`execute` / `execute_with_service` / `execute_with_approval`、`ProposalPrompt`、`apply_pending_goal_proposal`、`PendingGoalProposal`、`MAX_PENDING_GOAL_PROPOSALS`（256） |
| `engine/goal/command.rs`（+ `command/`） | `/goal` 解析、控制计划与文本回执 | `parse_goal_command`、`plan_goal_control`、`format_goal_state`、`ParsedGoalCommand`、`GoalCommandPlan` |
| `engine/goal/settings.rs` | 设置键常量、归一化与 cap | `GOAL_TOKEN_BUDGET_KEY`、`GOAL_MAX_TURNS_KEY`、`GOAL_MAX_ACTIVE_MINUTES_KEY`、`GOAL_MODEL_PROPOSED_KEY`、`GOAL_ENABLED_KEY`；`TOKEN_BUDGET_DEFAULT`、`TOKEN_BUDGET_CAP`、`TURN_BUDGET_CAP`、`ACTIVE_MINUTES_CAP`；`load_grants`、`goal_enabled`、`model_proposed_allowed`、`display_budgets`、`model_proposed_wire` |
| `engine/goal/mod.rs` | 宿主接线：服务句柄、状态广播、历史卡片、续跑判据 | `service(state)`、`install_listener`、`goal_cards`、`turn_permit`、`run_goal_context`、`is_continuation_prompt`、`CONTINUATION_KIND`（`goal_continuation`） |
| `engine/agent/goal_host.rs` | `GoalTurnHost` 的 coder 实现与 run 收尾结算 | `EngineHost`、`bind_host`、`settle_goal_turn`、`pause_active_goal_for`、`resume_after_run` |
| `platform/db/goals.rs` | journal 落库读写 | `GoalStateRecordRow`、`Db::append_goal_state_record`、`Db::goal_state_records`、`Db::latest_goal_state_record`、`Db::goal_state_record_sessions` |
| `api/routes/goal.rs` | `/api/sessions/:id/goal` 三个 handler 与 `/api/chat` 兜底入口 | `get_goal`、`goal_command`、`clear_goal`、`run_goal_command`、`is_goal_command_line` |
| `frontend/src/features/chat/GoalBar.tsx` | 目标条与可折叠历史卡 | `GoalBar`；`Chat.tsx` 挂载在输入区上方；`Composer.tsx` 拦截 `/goal ` 行；`useGoal` 轮询 + SSE `goal_state` 效果 |

## 3. 数据模型

### 3.1 五状态与活跃态

`GoalStatus`（线值 `snake_case`）：

| 状态 | 含义 | 如何进入 | 如何离开 |
| --- | --- | --- | --- |
| `active` | 目标进行中（唯一会自动续跑的状态） | `create` / `replace` / `resume` | `pause` / `clear` / `complete` / `blocked` / `usage_limited` |
| `paused` | 暂停（用户暂停、用户中断、run 出错、无进展） | `pause`（只从 active）、`finish_turn` 无进展达 3、run cancelled/error、verifier 失败 | `resume` |
| `blocked` | 已接受的阻塞提案（可恢复） | verifier 接受 `blocked` 提案 | `resume` |
| `usage_limited` | 某档预算花光（或证据窗不可锚定） | wind-down 已交付后 `stop_for_spent_budget`、verifier 前证据窗不可用 | `resume`（预算限额会续额） |
| `complete` | 目标达成 | verifier 接受 `complete` 提案 | 终态：不能 `edit`、不能 `resume`；只能 `clear` / `replace` |

`GoalActivity`：`idle` / `running` / `verifying`。运行时展示态（不进 journal：写库时 `activity`
恒写 `idle`）。

### 3.2 记录与快照

`GoalRecord`（camelCase 线键）：

- `goalId`、`revision`（新建为 1，`edit` 自增）、`objective`（trim 后非空）、`status`；
- `evidenceCursor: { recordId: string | null }`（证据窗锚点：指向某条 `goal_state` 记录的 uuid）；
- `turnCount`、`activeTimeMs`、`tokensUsed`；
- 三档预算（可缺省 = 无上限）：`tokenBudget` / `turnBudget` / `activeTimeBudgetMs`；
- `windDownTurnId`（预算花光窗口的交接轮已交付标记）、`noProgressTurns`（连续无进展的自主轮数，
  0 不落字段）、`lastReason`（暂停 / 限额 / verifier 理由）、`limitKind`（只在 `usage_limited` 时）；
- `createdAt`、`updatedAt`。

`GoalSnapshotV2` = `{ v: 2, goal: GoalRecord | null, activity, clearedGoal? }`；`goal` 为 `null`
时 `clearedGoal` 记被清除目标的 `{ goalId, revision, updatedAt }`（供卡片投影还原正文）。

`GoalStateRecordPayloadV2` = `{ v: 2, cause: GoalStateCause, snapshot: GoalSnapshotV2,
blockedAudit?: GoalBlockedAudit }`。

- `GoalStateCause`：`create` / `replace` / `edit` / `pause` / `resume` / `turn_finished` /
  `checkpoint`（遗留，仍解析）/ `verifier_accept` / `verifier_reject` / `complete` / `blocked` /
  `usage_limited` / `clear` / `migrated`（遗留）。
- `GoalBlockedAudit` = `{ fingerprint, count (1..=3), turnIds }`。
- `GoalLimitKind`：`token_budget` / `turn_budget` / `time_budget`（`is_budget` = 这三者；`resume`
  时按续额处理）；`evidence_catalog` / `checkpoint_request` 为遗留值（旧记录仍解析；`resume` 时
  换新证据窗、不涨 revision）。
- `GoalBlockerKind`：`authority` / `external` / `repeated` / `infeasible`。
- `GoalTerminalProposal` = `{ status: complete | blocked, reason, evidenceRefs?（废弃，接受即忽略）,
  blockerKind? }`；`reason` 校验：非空、码点 ≤ 8000、UTF-8 字节 ≤ 16000。
- 暂停理由上限 500 码点（超长截断加 `…`）。

### 3.3 归约规则（`reducer.rs` 纯函数）

`reduce_goal_control(current, transition)`：

- `create { objective }`：已有 Goal 即 `Conflict`；新建 `goalId = transition.next_goal_id`、
  `revision = 1`、计数 / 用量清零、预算按 `transition.*_grant` 武装（`Unbounded` 不写字段 = 无上限）；
  `evidenceCursor.recordId` = 本次记录的预生成 uuid。
- `replace { objective, expectedGoalId, expectedRevision }`：版本不符 `Conflict`；任意状态可替换
  （新 goalId、revision 1、计数清零、预算重新武装）；运行时另有 `refuse_if_active` 守卫
  （已批准提案不得替换 active Goal）。
- `edit`：`complete` 不可编辑；否则 `revision + 1`、替换 objective、游标指向新记录、清
  `noProgressTurns` / `lastReason` / `limitKind`，并对已花光的预算项逐项续额。
- `pause { reason? }`：只从 `active`；`reason` 写入 `lastReason`（不带理由时清掉旧的 verifier 拒绝文案）。
- `resume`：`complete` 与 `active` 拒绝；`usage_limited` 且 `limitKind` 属预算类 → `active` 并逐项
  续额（把上限抬到「当前计量 + 授予额度」，**不重置已用量**）；遗留证据限额 → `active` + 新游标；
  其余（`paused` / `blocked` / 其它 `usage_limited`）→ `active`，清 `noProgressTurns`，只在
  `paused` 时清 `lastReason`（`blocked` 的已接受阻断文案保留）。
- `clear`：删除目标（`Ok(None)`），运行时把旧引用写进 `snapshot.clearedGoal`。
- 续额逐项独立：只有**已花光**的那一档被前移（有限额度 → `used + 额度`；`Unbounded` → `None`），
  未花光的不动，原本无上限的永不追加；任一项续额即清 `windDownTurnId`。

`reduce_goal_turn_finished(current, transition)`：只接受 `active` 或 `paused`；`turnCount + 1`、
`tokensUsed += transition.tokens_used`（该 turn 的 assistant 行 `SUM(total_tokens)`）、写
`lastReason` / `windDownTurnId` / `noProgressTurns`（0 写成无字段）。

`reduce_goal_spend(goal, tokens, now)`：`tokens > 0` 时累加 `tokensUsed` 并推进
`activeTimeMs`（`elapsed_active_time`：active 时把 `now - updated_at` 计入）。

### 3.4 三档预算与 wind-down

`spent_budget(goal, now)` 按 **token → turn → active-time** 顺序判定第一档命中（判据均为 `>=`）：

- token：`tokensUsed >= tokenBudget`，理由 `goal_token_budget_reason`；
- turn：`turnCount >= turnBudget`，理由 `goal_turn_budget_reason`；
- active time：`elapsed_active_time >= activeTimeBudgetMs`，理由 `goal_active_time_budget_reason`。

wind-down 闸门（`queue_continuation`）：

1. 目标 `active`、无在飞许可 / 待验提案 / 验证中且预算已花光：
   - `windDownTurnId` 尚未写入 → 启动**一次**交接轮（`wind_down = true`）：提示词切换成交接文案
     （跳过进度引导行，保留预算行），不打 shell wait；
   - `windDownTurnId` 已写入（上一交接轮已**交付并收尾**）→ `DeferredOp::StopForSpentBudget`：
     写 `usage_limited` 记录（带 `limitKind` 与预算理由），广播 `usage_limited` 并停。
2. `wind_down_turn_id` 只在 `finish_turn` 时确认：该轮是持有的 wind-down 轮且已交付
   （`mark_turn_delivered`）才写入；重启后该标记缺失会重新授予一次交接轮。
3. 预算未花光：正常续跑（`wind_down = false`）。

### 3.5 无进展暂停（no-progress）

`finish_turn` 里计算 `noProgressTurns`（仅当能测到本轮证据型 tool 结果数时；读库失败返回 `None`
→ **关闭**上限，不把「没测到」当成「什么都没发生」）：

- 本轮是 wind-down 轮 → 不计数（不增也不清）；
- 否则若「未交付」或「证据型 tool 结果数 > 0」或「本轮有提案」或「在等后台 shell」→ 计数清零（写 0）；
- 否则若未被用户输入打断（`interrupted_for_user_input`；coder 宿主恒传 false）→ 计数 +1
  （被打断时保持原值、不增不减）；
- 计数达到 `GOAL_NO_PROGRESS_TURN_LIMIT = 3`、目标仍 `active` 且未触预算 → 写 `pause` 记录并停
  （`GOAL_PAUSE_REASON_NO_PROGRESS`）；若此时有排队的用户 turn，则**不暂停**（用户 turn 优先，它本来就会重置计数）。

「证据型 tool 结果」= `messages` 中该 `goal_turn_id` 的 `role='tool'` 行，排除目标三工具
（`get_goal` / `update_goal` / `propose_goal`）。

### 3.6 blocked 审计

- `is_repeated_blocker_proposal`：`blocked` 提案且 `blockerKind` 不是 `authority` / `external` /
  `infeasible`（即省略或 `repeated`）。
- 重复阻断：`fingerprint = "{blockerKind|repeated}\n{reason}"`；与上一层 `blockedAudit.fingerprint`
  相同 → `count = min(prev + 1, 3)`、`turnIds` 保留最近 3 个；不同 → `count = 1`、`turnIds = [turnId]`。
- 只有 `count >= 3` 才 `readyForVerification = true`；`authority` / `external` / `infeasible` 首次即送验。
- 审计候选随 `turn_finished` 记录落库（`payload.blockedAudit`），`verifier_reject` 记录也携带；
  恢复时规范化旧指纹（以 `\n` 开头 → 补 `repeated\n` 前缀）；`resume` 或使许可失效的控制动作清空审计。
- 裁决政策 `blockedPolicy` 随 `blocked` 提案送进 verifier（原文常量在 `verifier.rs` / 运行时
  `BLOCKED_POLICY`）。

## 4. 持久化（journal + 消息三列 + 恢复）

### 4.1 表

schema v4（`SCHEMA_VERSION = 4`，`platform/db/migrations.rs::step_v3_to_v4`）：

```sql
CREATE TABLE IF NOT EXISTS goal_state_records(
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    uuid TEXT NOT NULL UNIQUE,
    session_id TEXT NOT NULL,
    run_id TEXT,
    payload TEXT NOT NULL,
    after_message_id INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_goal_state_records_session ON goal_state_records(session_id, seq);
```

- 唯一事实源：只追加记录流，**没有会话级快照表**；当前状态由 `engine::goal::reducer` /
  `persistence` 重放得出。
- 写入（`runtime::journal_goal_state`）：`uuid` 由写方预生成（= 记录 id，同时是证据游标锚点）；
  `payload` 是 `GoalStateRecordPayloadV2` JSON，其中 `snapshot.activity` 恒为 `idle`；
  `after_message_id = db.max_message_id(session_id)`（写这条时该会话 messages 的最大 id）。
- 证据窗 = `messages.id > after_message_id`（其中 `after_message_id` 取自 `evidenceCursor.recordId`
  指向的记录）。
- `append_goal_state_record` 带 `WHERE EXISTS(sessions)` 自保（已删会话静默丢弃，防孤儿行）。
- 清理：`delete_session_rows` 与 `truncate_from_message` 都按会话删 `goal_state_records`；写记录
  前已删会话不落库（`platform/db/goals.rs` 的测试钉住）。
- 旧 `session_goals` 在 v4 迁移里 `DROP TABLE`（旧状态不迁移）；旧设置键
  `goal_max_token_budget` 行删除。

### 4.2 恢复

`persistence::select_goal_recovery_from_records`：从后往前找**最新可解析**的 `goal_state` 记录。

- 新记录坏掉 → 跳过并 warn，回退更旧的可解析记录（`skipped … newer goal_state record(s)`）；
- 全部不可解析 → `Unsupported` → 运行时置粘性 `GoalRuntimeError::PersistenceUnavailable`（此后该
  会话的 operational 调用都返回它）；
- 无记录 → `None`（空快照）；
- `restore` 成功时：`activity = idle`；若 Goal 仍 `active` 把 `updatedAt` 置为 `now`（重启停机时间
  不计入 `activeTimeMs`）；恢复 `blockedAudit`（含旧指纹规范化）；恢复 cause 为 `verifier_reject`
  时把 `lastReason` 记为 `nextVerifierFeedback`（交给下一轮续跑）；
- `activate_restored_under_op`：以恢复记录的 cause 重播一次广播，随后 `queueContinuation`
  （有宿主才真的起续跑）。

### 4.3 消息的 goal 三列

`messages` 表新增三列（v4 迁移 `ALTER TABLE ADD COLUMN`）：`goal_id TEXT`、`goal_revision INTEGER`、
`goal_turn_id TEXT`（NULL = 非目标轮）。`NewMessage.goal: Option<GoalContext>` 写三列；
`GoalContext { goal_id, revision, turn_id }` 来自 `engine::goal::run_goal_context(state, session_id,
run_id)`（该 run 持 permit 时的 `{goal_id, revision, turn_id}`）。

- `turn_id` 是 `permit.turn_id`（运行时为这一 Goal 轮生成的 UUID），**不是** run id；run 身份是
  `turn_key`（见 §5）。
- 用途：证据窗按 `goalContext`（`goal_id` + `revision`）过滤；按 turn 汇总 token
  （`SUM(total_tokens)` WHERE `goal_turn_id`）与证据型工具结果数。
- 已覆盖的落库点：dispatch 首轮 user、工具轮 assistant / tool 结果、终态 assistant、补入输入等
  （凡经 `NewMessage.goal` 的路径）。**未覆盖**（三列 NULL）：首轮 context 段注入、
  workspace_files 注入对、压缩摘要、`background_inject` 的 run 外 user 行（它们非证据 / 非目标轮）。

### 4.4 历史卡片

`engine::goal::goal_cards(state, session_id)`：按 `goal_state_records` 升序逐条
`project_goal_card`；解析失败的记录跳过并 warn；检查点记账记录按重复项压下
（`is_goal_checkpoint_bookkeeping_record`：形状完全相等且 cause 为 `checkpoint` 或紧随
`verifier_reject`/`checkpoint` 的 `verifier_reject`）；`clear` 记录的快照没有 Goal，卡片正文取上一条
记录的 `previous_goal`。

`GoalCardKind`：`set`（create/replace/edit/resume）、`achieved`（complete）、`cleared`（clear）、
`paused`（pause/migrated）、`aborted`（blocked/usage_limited）、`checking`（turn_finished /
verifier_accept / verifier_reject 且非终态）、`failed`（保留线值，当前投影不产出）。

## 5. 运行时与生命周期

### 5.1 服务与状态

- `GoalService` 住 `AppState.goal`（`platform::session_slot::GoalSlot` 的不透明
  `OnceLock<Arc<dyn Any + Send + Sync>>`；`engine::goal::service(state)` 惰性创建并 downcast；
  `platform` 不依赖 `engine`，防成环）。
- 每会话一条 `SessionEntry`：`op` 锁（串行化「状态迁移 + 广播 + 宿主回调 + 延迟操作」）与
  `state` 锁（`SessionRuntime` 数据）。
- `SessionRuntime` 保存：快照、宿主、当前许可 / 许可宿主 / `current_turn_key`、`queued_turn_key`、
  `continuation_queued`、`announced_objective` / `current_turn_announcement` / `current_turn_delivered`、
  `current_proposal`、`deferred_completion`、`pending_proposal`、`verification_attempt`、`blocked_audit`、
  `next_verifier_feedback` / `current_turn_feedback`、`wind_down_turn_id`、`shell_wait`、恢复状态、
  `pending_ops`。
- 实时数据只在内存；重启后从 `goal_state_records` 惰性恢复（`restore` / `get_snapshot` / `dispatch`）。

### 5.2 permit 与 turn = run

- `GoalTurnPermit { goal_id, revision, turn_id }`；`is_current_permit` 三字段全等。
- **一轮 = 一个普通 run**。`turn_key`：用户发起的 run 是 `run_id`；自动续跑由运行时先铸许可
  （临时 turn_key = `goal-runtime:<turn_id>`），`EngineHost::start_goal_turn` 建出 run 后
  `rebind_turn_key(old → run.id)`，随后 `dispatch` 的 `begin_turn(run_id)` 取回同一张许可。
- 起 run（`engine/agent/dispatch.rs::spawn_run` / `run_dispatch`）：`ensure_active` 之后先
  `begin_turn(session, run_id)` 再 `bind_host`（顺序不可反：`bind_host` 会立刻排续跑，本轮还没占住
  许可时空闲会话会被抢先开一轮）。子代理 / 队友会话跳过（`subagent::can_dispatch`）。
- `begin_turn(turn_key)`：目标非 active → `None`；正在验证 / 有待验提案 / 验证 attempt / 已有
  在飞许可 → 把 `turn_key` 记进 `queued_turn_key` 并返回 `None`；已有许可且 turn_key 相同 →
  返回该许可；否则铸新许可、`activity = running`、广播（`cause = None`）。
- `release_turn(turn_key, requeue)`：清排队键或释放当前许可（退回 feedback、复位 activity、
  已经排队则 promote 排队 turn 为新的许可），`requeue=true` 时再 `queue_continuation`。
- `mark_turn_delivered(turn_key)`：宿主把续跑提示落成本轮 user 消息时确认；未交付就释放的轮次
  不提交 objective 公告、不写 `windDownTurnId`，verifier feedback 退回下一轮。
- 续跑提示是合成 user 消息：`kind = 'goal_continuation'`（`CONTINUATION_KIND`）；判据为正文
  首行 `Continue working on the active Goal.`（`is_continuation_prompt`，与
  `continuation::SHARED_LINES[0]` 同源，测试钉住）；dispatch 据此写 kind 并调 `mark_turn_delivered`。

### 5.3 run 收尾：`goal_host::settle_goal_turn`

在 `finalize_run` 里、**终态事件与 `finish_run` 之前**调用（`finish_turn` 会写 `goal_state`
记录并广播 `ChatEvent::GoalState`，而 `finish_run` 会把重型事件裁掉）；`finalize_panicked_run`
按 `error` 同样尽力结算；`dispatch` 的两条早退终态路径也调用它。四档处置：

| run 终态 | 处置 |
| --- | --- |
| `done` | `finish_turn(permit, TurnSettlement { completed_user_turn, interrupted_for_user_input: false })`；`completed_user_turn` = run 的 `user_content` **不以续跑提示首行开头**（读不到 run 行时保守按用户回合） |
| `cancelled` 且目标 active | `dispatch(Pause)`，reason = `GOAL_PAUSE_REASON_USER_INTERRUPT`（不 `finish_turn`） |
| `error`（含 panic 兜底）且 active | `dispatch(Pause)`，reason = `goal_pause_reason_for_failure(message)` |
| 未持 permit（普通会话 / 非目标轮） | 只 `release_turn(run_id, false)` 摘残留排队键 |

`routes::runs::cancel_run` 只发取消信号，不直接暂停目标（统一由收尾结算，一条路）。

`finish_turn`（`runtime/turn.rs`）流程：

1. 校验 permit 仍是当前许可（否则 warn 返回）；
2. 结算公告（只有已交付才提交 `announced_objective`）；
3. 计算无进展计数（§3.5）、本轮 tokens（`turn_tokens`：该 turn assistant 行 `SUM(total_tokens)`）、
   是否持有 wind-down（`wind_down_turn_id == permit.turn_id` 且已交付 → 写入 `windDownTurnId`）；
4. `reduce_goal_turn_finished`；
5. 先写 `turn_finished` 记录（携带本轮 blocked audit 候选）；
6. 无进展达上限且无排队用户 turn → 写 `pause` 记录并提交暂停（写失败仍提交暂停）；
7. 处理提案：本轮 `current_proposal` 优先；`deferred_completion` 只在「不是自动续跑（`completed_user_turn`）
   且无 shell wait」的用户 turn 上重检（`recheck_after_steer`）；`complete` 提案遇 pending steer
   → 延后（`deferred_completion`）；
8. 记账 blocked audit（有候选写入；无候选且仍 active 清空）；
9. `ready && 有 verifier` → 建 `verification_attempt`（`activity = verifying`）；
   `ready && 无 verifier`（测试 / 无 evidence 源）→ 进 `pending_proposal` 供宿主取；
10. 清许可；若验证进行中把 `next_turn_key` 留在 `queued_turn_key`，否则把排队 turn 直接 promote
    为下一许可；广播 `pause` / `turn_finished`；无暂停且非验证且无许可 → `queue_continuation`
    （带 `wait_for_shell_id`）；最后 `await run_verification`（最长 120s，期间本 run 仍占活跃位）。

### 5.4 验证阶段（`runtime/verify.rs`）

1. attempt 身份校验（`verification_attempt.id`；被 `invalidateAttempts` 清掉后回来的结果丢弃）。
2. 计算证据预算：`budget_bytes = 256_000 - measure_goal_verifier_envelope_bytes(空证据)`；若小于
   `VERIFIER_EVIDENCE_WINDOW_MIN_BYTES`（16_512）→ `Paused`，reason =
   `GOAL_VERIFIER_ENVELOPE_TOO_LARGE_REASON`。
3. 载入证据窗（`load_evidence_window`）：`evidenceCursor.recordId` 未设 / 记录表找不到 → 错误；
   读 `messages` 中 `id > after_message_id` 的记录 → `evidence_record_from_message` →
   `build_goal_verifier_evidence_window`。**此步失败（verifier 尚未调用）→ `usage_limited`**
   （`limitKind = None`，理由为错误消息）。
4. 调 verifier（`call_verifier`；生产 `verifier::run_goal_verifier`，测试可注入 hook）：
   - 成功 → `Decision(result)`；
   - 失败（超时 / 非 JSON / 模型不可用等）→ `Paused`，reason =
     `goal_pause_reason_for_verifier_failure(message)`。
5. `record_verification_outcome`：
   - **accept**：verifier 用量计入 `tokensUsed`（`reduce_goal_spend`）；写 `verifier_accept` 记录
     （快照仍 `active`，`lastReason` = verifier 理由）；若 `complete` 且 `has_pending_steer()` →
     记 `deferred_completion`、不终结、续跑；否则写终态记录（cause = `complete` 或 `blocked`，status
     对应 `complete` / `blocked`）、清队列键（complete 还清 `announced_objective`）并广播；
   - **reject**：写 `verifier_reject` 记录（`lastReason` = 理由，附 `blocked_audit`）；
     `nextVerifierFeedback = reason`（除非 pending steer 下 `complete` 转入 deferred）；
     `continue_after_verification`（先 promote 排队用户 turn，否则立即 `queue_continuation`）。
6. `invalidateAttempts`（在 `dispatch` 的 create/replace/edit/pause/clear）：清 `verification_attempt`
   / `pending_proposal` / `deferred_completion`。

### 5.5 续跑与「会话正忙」

`EngineHost::start_goal_turn`：`render_goal_continuation_turn` → `runs.create_with_images` 建新 run
（`user_message_id` 留空，由 dispatch 落库）→ `rebind_turn_key` → `spawn_run`。

- `Err(SessionBusy)`（本 run 还在收尾 / 刚 promote 的排队用户 run 是 pending）**不是硬失败**：
  `defer_continuation_start` 回滚在飞许可（公告与 feedback 退回下一轮、保留宿主绑定、不立刻重排）；
- 其它错误 → `report_start_failure_async`（异步，避免重入操作锁死锁）→ `handle_start_failure`
  （回滚许可、把许可让给排队 turn、解绑同一宿主、重排）；
- `finalize_run` 在 `finish_run` + `settle_after_run`（推进队列）之后调 `resume_after_run` →
  `GoalService::resume_continuation` 重排一次。

**用户排队的任务优先于自动续跑**：promote 出的用户 run 是 pending → 续跑再撞 SessionBusy 被延后；
用户 run 起跑时 `begin_turn(run_id)` 铸新许可；它收尾后再重排续跑。`finish_turn` 里 `promote_queued_user_turn`
与 `begin_turn` 的 `queued_turn_key` 机制保证有排队 turn 时自动续跑让位。

**shell wait**：`update_goal(status='waiting', task_id, reason)` → `request_shell_wait`：仅当不是
wind-down 轮、本轮尚无提案、宿主 `is_background_shell_running(task_id)`（任务存在、属本会话、running）
为真才接受；成功返回 `terminateTurn: true` 结束本轮。`finish_turn` 把 `wait_for_shell_id` 传给下一轮
续跑（本轮不计无进展）。

**steer / deferred completion**：宿主 `has_pending_steer()` = 该会话活跃 run 的 sink 有未消费补入
输入。`complete` 提案在 finish 时遇 steer → 记 `deferred_completion` 不送验；验证**期间**到达
steer → accept 不终结，转 `deferred_completion`；该 deferred 只在下一个「正常结束的用户 turn」且
无 shell wait 时作为 `recheck_after_steer = true` 的提案重检。

**未配置 LLM（mock 分支）**：`run_exec` mock 分支若本 run 持 permit → `pause_active_goal_for`
（理由 `goal_pause_reason_for_failure("未配置 LLM，无法自动推进目标；请配置模型后 /goal resume")`），
避免「建 run → mock 回复 → done → 续跑」的自激循环（每轮零 token，预算永不花光）。

### 5.6 事件

`ChatEvent::GoalState { snapshot: serde_json::Value, cause: String }`（serde 标签 `goal_state`；
`contracts/event.rs`）。`engine::goal::install_listener` 在 `boot::bootstrap` 调一次；监听器持
`Weak<AppState>`（防引用环），经该会话当前活跃 run 的 sink 发出（无活跃 sink 则跳过，状态已落库）。
`cause` 是迁移原因线值（`GoalStateCause::as_wire_str`），空串 = 无迁移原因的姿态广播（`begin_turn`
/ `release_turn` 等）。`snapshot` 是 `GoalSnapshotV2` 完整 JSON（与 `GET /api/sessions/:id/goal` 同形）。
前端 SSE 归约：`goal_state` → effect `goal` → `App.tsx` 调 `reloadGoal()`（`useGoal` 轮询 10s 兜底）。

### 5.7 启动恢复

`boot::recover_after_restart`（在 `recover_runs` 之后）：对 `db.goal_state_record_sessions()` 的每个
会话，按库判 `session_has_active_run == false` 时 `goal_host::bind_host` + `restore`；
`bind_host` 自身恢复并 `queue_continuation` 起第一轮续跑（active Goal 自动恢复）。有活跃 run 的会话
让位（那条 run 起跑时 `begin_turn` / 收尾后 `resume_after_run` 接管）。

## 6. Verifier 与证据窗

### 6.1 verifier（`verifier.rs`）

- **独立一次性 side query**：system = `GOAL_VERIFIER_SYSTEM_PROMPT` 原文（+ 按条件的
  `GOAL_FOLLOW_UP_INSTRUCTION` / `GOAL_RECHECK_INSTRUCTION`），user = 载荷 JSON 纯文本；不落
  `messages` / `run_events`，不带工具。
- 请求体：`GoalVerifierInput` 序列化（`goalId` / `revision` / `objective` / `currentTurnId` /
  `recheckAfterSteer` / `proposal` / `evidence`（newest first）/ `evidenceTurnIds`（oldest first）/
  `omitted?`（0 省略）/ `blockedPolicy?`（仅 blocked））；字节上限 `GOAL_VERIFIER_REQUEST_BYTE_LIMIT`
  = 256_000（超限在解析模型**之前**报错）。
- 输出严格解析：必须是一个 JSON 对象 `{decision: "accept"|"reject", reason: string}`（reason ≤
  2000 码点），带 markdown 围栏 / 多余键 / 非 JSON 判失败（→ `Paused`）。
- 时限 `GOAL_VERIFIER_TIMEOUT_MS` = 120_000 ms；**单次尝试**（`chat_with_retry_budget(...,
  max_retries = 0, ...)`）；模型走 `resolve_model(Purpose::Chat { session_id: Some(session_id) })`
  （会话指定 → 默认 → 首个可用；无可用模型报错 → `Paused`）；返回 `usage.total_tokens` 作为
  `total_token_count`（计入 goal 的 `tokensUsed`）。

### 6.2 证据窗（`evidence.rs`）

- 候选链：该会话 `messages.id > cursor_row.after_message_id` 的行（id 升序），逐条映射为
  `GoalEvidenceRecord { uuid = messages.id.to_string(), provenance, goal_context, content, proof_kind }`。
- 过滤：只保留 `goal_context.goal_id == permit.goal_id && revision == permit.revision` 的相干记录；
  `provenance` 为 `goal_runtime` / `system` / `goal_control` / `mod_prompt` 的不进证据窗；
  `real_user`（kind 无或 `input`）→ `user_input`；`assistant_output` → `delivered_output`；
  `tool_result` → `external_fact`；`execution_output` → `execution_output`。
- 打包：从最新往旧填；单条内容上限 `VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT` = 8000 字节，超出时保留头
  `VERIFIER_EVIDENCE_HEAD_BYTES` = 3000 字节 + `"\n…[middle truncated]\n"` + 尾部；
  预算用完即停，更旧的只计入 `omitted`（连续尾部语义）；`turn_ids` oldest-first 去重。
- `EvidenceSourceUnavailableCode`：`CursorUnset` / `CursorNotFound` / `DuplicateRecordUuid` /
  `PermitGoalMismatch` / `MalformedTurnContext` / `TurnReentry` / `CurrentTurnNotTail`（其中
  `CursorNotFound` 由运行时查记录表时判定）。
- 最小证据窗 `VERIFIER_EVIDENCE_WINDOW_MIN_BYTES` = 8000 × 2 + 512 = 16_512 字节（给 JSON 转义与键开销留量）。

**coder 的 provenance 映射**（`evidence.rs` 模块文档为唯一说明）：

| `messages` 形状 | provenance | 进证据窗 | proofKind |
| --- | --- | --- | --- |
| `role=user` 且无 `kind` | `real_user` | 是 | `user_input` |
| `role=user` 且 `kind='input'` | `real_user` | 是 | `user_input` |
| `role=user` 且 `kind='context'` / `'tool_image'` / 未知 kind | `system` | 否 | — |
| `role=user` 且 `kind='goal_continuation'` | `goal_runtime` | 否 | — |
| `role=user` 且 `kind='background_task'` / `'subagent_result'` | `execution_output` | 是 | `execution_output` |
| `role=assistant` | `assistant_output` | 是 | `delivered_output` |
| `role=tool`，`tool_name` ∈ `get_goal` / `update_goal` / `propose_goal` | `goal_runtime` | 否 | — |
| `role=tool`，`tool_name` ∈ 队友六工具 | `execution_output` | 是 | `execution_output` |
| `role=tool`，其余工具（含无 `tool_name`） | `tool_result` | 是 | `external_fact` |
| `role=summary` 与其它 role | `system` | 否 | — |

（队友六工具 = `request_teammate` / `assign_task` / `wait_teammate` / `get_teammate_transcript` /
`list_teammates` / `dismiss_teammate`，对应 qwen 的聚合包装类 `execution_output`；目标三工具是
Goal 自己的记账，绝不升级为 `external_fact`。）

## 7. 模型工具

`engine/goal/tools.rs`；`tool_defs(model_proposed_allowed)` 产出 `get_goal` / `update_goal` /
可选 `propose_goal`（描述与 schema 照 `goal-tools.ts`）。分发在
`engine/agent/tool_round.rs`：`tools::execute_with_service(&goal::service(state), state, sid,
Some(sink.run_id()), name, &args)`（不依赖进程级注册，多状态并行测试不串台）。

- **`get_goal`**（schema 空对象；`view` 为废弃参数，接受并忽略，其它未知键拒绝）：
  - 持 permit：`{active: true, snapshot, verifierFeedback?}`，display `Active goal · revision N`；
  - 无 permit：`{active: false}`（有历史 Goal 时附 `lastGoal` 标量摘要，**不含 objective**）。
- **`update_goal`**（参数 `status` / `reason` 必填、`task_id` / `blockerKind` 可选；`evidenceRefs` 废弃忽略）：
  - `status` ∈ `complete` / `blocked` / `waiting`；`reason` 过 `validate_goal_proposal_reason`；
  - `blockerKind` ∈ `authority` / `external` / `repeated` / `infeasible`；
  - `waiting`：必须有 `task_id` 且不得带 `blockerKind`；非 waiting 不得带 `task_id`；
  - `complete` / `blocked` **只登记提案**（`record_terminal_proposal`），不改 Goal 状态；回执
    `{proposalRecorded, readyForVerification, goalLifecycleChanged: false, nextAction}`，
    `readyForVerification` 时 `terminateTurn: true`；重复阻断未满三轮时 `readyForVerification=false`；
  - `waiting`：`request_shell_wait` 成功后回 `WAITING_LLM_CONTENT` 并 `terminateTurn: true`；
  - 无 permit：`No active Goal is available for this turn`；permit 过期：`STALE_GOAL_TURN_MESSAGE`；
    同一轮已记录过提案：`recorded: false`、`already recorded`。
- **`propose_goal`**（参数 `objective`：1..1500 码点、必须单行、trim 后非空）：
  - 拒绝顺序（`propose_goal_blocker`）：`goal_model_proposed=disabled` → 无 turn → 已有 pending
    提案 → 运行时不可用 → 当前 Goal 仍 active（active 时请用户 `/goal edit` 或 `/goal set`）；
  - 需要用户批准：`tool_round` 先 `propose_goal_prompt_for_approval` 过同一套校验取 `ProposalPrompt`，
    再把它拼成 `engine::ask` 的两选项确认卡（`proposal_ask_args`：`批准` 项的 preview 放 objective
    全文），等用户作答后把结果作为回调传给 `execute_with_approval`（`approval` 为 `None` 仍按失败关闭）；
  - 批准后语义：批准即记 pending（`turn_key = run_id`、`reviewed_goal` 版本），
    **不立即 dispatch**；在提出它的 turn 正常结束时 `apply_pending_goal_proposal` 按 reviewed
    版本应用（有 Goal → `Replace` 且 `refuse_if_active = true`；无 Goal → `Create`）；目标此后变化
    则回 `PROPOSE_GOAL_CHANGED_MESSAGE`；run 被取消则丢弃。pending 注册表是模块内
    `OnceLock<Mutex<HashMap<session_id, PendingGoalProposal>>>`，上限 `MAX_PENDING_GOAL_PROPOSALS`（256），
    满了拒绝新提案不驱逐他人。

**下发与门禁**：`tools/assembly.rs::append_goal_defs`，判据 = `settings::goal_enabled` 且会话不是
子代理 / 队友（`subagent::can_dispatch`）；`propose_goal` 另看 `settings::model_proposed_allowed`
（`disabled` 时连定义都不下发，硬调也拒绝）。三工具**不在** `pipeline::MUTATING_TOOLS`（工作区只读
时仍可用）；`catalog::group_of` 归入 `"目标"`；`tool_names` 容错表（含 `proposeGoal` 等）；
`stall_guard` 豁免清单含 `PROPOSE_GOAL`；`prompt::roles::policy::HOST_INTRINSIC` 含目标工具。

> `goal_enabled=false`：目标三工具不下发；`/goal` 的 set/edit/resume 被 400 拒绝；`queue_continuation`
> 在入口直接返回（已 active 的目标停住、不再开新一轮）；status / pause / clear 与 `DELETE` 始终可用
> （停必须始终可行）。

## 8. `/goal` 命令与 HTTP 契约

### 8.1 命令解析（`command.rs`）

`parse_goal_command(args)`（允许带或不带 `/goal` 前缀；前缀后必须是空白或结束）：

| 输入 | 解析 | 说明 |
| --- | --- | --- |
| `/goal`（空白） | `Status` | 只看当前快照 |
| `/goal set <正文>` | `Set(正文)` | 缺少正文 → `Error("`/goal set` requires an objective.")` |
| `/goal edit <正文>` | `Edit(正文)` | 缺少正文 → `Error("`/goal edit` requires an objective.")` |
| `/goal pause` | `Pause` | 只认头词（带参数则按普通目标正文 → `Set`） |
| `/goal resume` | `Resume` | 同上 |
| `/goal clear｜stop｜off｜reset｜none｜cancel` | `Clear` | `CLEAR_KEYWORDS` 六个同义词 |
| 其它任意文本 | `Set(原文)` | 保留大小写与空白折叠后的整段原文（大小写不敏感的头词判断只对子命令） |

`plan_goal_control(parsed, snapshot)`：`Set` 有 Goal → `Replace(expectedGoalId/Revision)`、无 → `Create`；
`Edit` / `Pause` / `Resume` 无 Goal → `Error("Cannot <op>: no Goal is active.")`；`Pause` 的 `reason` =
`GOAL_PAUSE_REASON_COMMAND`（`"Paused with /goal pause."`）；`Clear` 无 Goal → `SnapshotOnly`（无需 dispatch）。

`format_goal_state(snapshot, cleared)`（命令回执 `notice`）：

- 无 Goal：`Goal cleared.`（`cleared = true`）或 `No Goal is set.`；
- 有 Goal：首行 `Goal <status>: <objective>`（`usage_limited` 写成 `usage limited`）；可选
  `Usage: …`（轮次 `X of Y turns` / `X turns`、活跃时间仅在**同时有预算**时给出 `A of B active`、
  token `X of Y tokens` / `X tokens`，以 ` · ` 连接）；非 active 且有 `lastReason` 时追加
  `Reason: <净化后文本>`（`strip_ansi_str` 去 ANSI、去裸控制字符与 bidi 覆盖字符）。

### 8.2 HTTP 面（`api/routes/goal.rs`）

| 方法 | 路径 | 响应 |
| --- | --- | --- |
| `GET` | `/api/sessions/:id/goal` | `{ snapshot: GoalSnapshotV2, cards: GoalCard[] }`；没有目标时 `snapshot.goal = null`（事实） |
| `POST` | `/api/sessions/:id/goal` | 请求体 `{ command: string }`（整条命令原文或裸目标）；返回 `{ snapshot, cards, notice }`（`notice` = `format_goal_state`） |
| `DELETE` | `/api/sessions/:id/goal` | 清除（幂等：本来没有目标也 200）→ `{ snapshot, cards }` |

- 会话不存在 → 404；`GoalRuntimeError::Conflict` / `InvalidTransition` → 400（可纠正）；
  `PersistenceUnavailable` / `Internal` → 500；解析 / 计划错误 → 400。
- `run_goal_command` 在 dispatch 之后调 `goal_host::bind_host`（这样 dispatch 里排的续跑会被
  放出来；先绑会在 Replace 场景替旧目标排一轮）。
- `POST /api/chat` 的兜底入口：正文命中 `is_goal_command_line`（`/goal` 整词，后跟空白或结束）
  时走同一个 `run_goal_command`（`/goalpause` 不是命令）；`POST /api/sessions/:id/queue` 对
  `/goal` 行返回 **400**「目标命令不能排队」（队列条目只会被当普通消息执行）。
- 前端 `Composer.tsx`：`text.startsWith('/goal ')` 的行直接 `api.goalCommand(session.id, text)`，
  回执用本地 `notice` 显示；裸 `/goal` 走 `/api/chat` → 后端兜底入口。

### 8.3 设置键（`engine/goal/settings.rs`）

| 键 | 缺省 | 归一化 | 上限 | 读库失败回落 |
| --- | --- | --- | --- | --- |
| `goal_token_budget` | `30_000_000` | 未设 → 30M；`0` / `-1` / 其它负数 / 非法串 → 无上限；正数夹到 cap | `300_000_000` | 有限 30M（保住消费刹车） |
| `goal_max_turns` | 无上限 | 未设 / `0` / `-1` / 负数 / 非法 → 无上限；正数夹到 cap | `10_000` | 无上限 |
| `goal_max_active_minutes` | 无上限 | 同上；分钟 → 毫秒（乘 60_000，先夹后乘） | `10_080`（7 天） | 无上限 |
| `goal_model_proposed` | `alwaysAsk` | 只有（大小写不敏感的）`disabled` 关闭 | — | `true`（允许提案） |
| `goal_enabled` | 开 | `0` / `false` / `off`（大小写与空白不敏感）关闭，其它值按开 | — | **关闭**（warn） |

- `GET /api/settings` 回显归一化后的读数：`goal_enabled: bool`、`goal_token_budget` /
  `goal_max_turns` / `goal_max_active_minutes`（`0` = 无上限；`display_budgets`）、
  `goal_model_proposed`（`alwaysAsk` | `disabled`，`model_proposed_wire`）。
- `PUT /api/settings` 字段：`goal_enabled: Option<bool>`、`goal_token_budget` /
  `goal_max_turns` / `goal_max_active_minutes: Option<i64>`（负数按 `-1` 落库，归一化在读取侧）、
  `goal_model_proposed: Option<String>`（只认 `disabled`，其余归一为 `alwaysAsk`）。
- 旧键 `goal_max_token_budget` 在 v4 迁移里删行，不再读取。

## 9. 前端

- **目标条**（`frontend/src/features/chat/GoalBar.tsx`，`Chat.tsx` 在输入区上方挂载）：
  - `snapshot.goal` 为 null 不渲染；读取失败显示「读取目标失败：… [重新读取]」（`notice--err`）。
  - 徽标 `目标 · <中文状态>`（active 按 `activity` 区分 检查中 / 运行中 / 进行中；paused 已暂停；
    blocked 已阻塞；usage_limited 额度用尽；complete 已完成）；目标正文（title 全文）。
  - 用量：轮次 `turns 轮` 或 `turns/turnBudget 轮`；tokens（`compactTokens`，有预算时 `used/budget`）；
    活跃时长（`fmtActive`，有预算时 `used/budget`）；以 ` · ` 连接。
  - 按钮：active → 「暂停」（`/goal pause`）；paused 或 blocked → 「恢复」（`/goal resume`）；
    「清除」（3 秒内二次确认 → `DELETE`）；操作失败行内 `notice--err`。
  - 非 active 或验证中显示 `lastReason`。
  - 历史卡：`<details>` 折叠列表，标签取 `GoalCardKind`（已设定 / 已达成 / 已清除 / 未能达成 /
    已中止 / 已暂停 / 检查中），显示正文与 `lastReason`。
- `useGoal(sid)`（`state/hooks.ts`）：`GET /api/sessions/:id/goal`，10s 轮询；SSE `goal_state`
  触发 effect `goal` → `reloadGoal()`。
- 设置 → 通用 → 「持久目标（/goal）」（`General.tsx` 的 `GoalSection`）：总开关、三档预算
  （token 默认 30M / 上限 300M；轮次上限 10,000；活跃分钟上限 10,080；`0` 或 `-1` = 无上限）、
  「模型可提议目标」下拉（`alwaysAsk` / `disabled`）。

## 10. 有界性与清理

- `GoalService` 的 `sessions` 表按 `session_id` 一会话一项（惰性创建 / 惰性恢复）；每个会话的
  `pending_ops` 在一次操作内排空（只有 `StopForSpentBudget` / `StartFailure` 两种，且各自有防循环）。
- `forget_session` 与持久层级联：`goal_state_records` 随 `delete_session_rows` /
  `truncate_from_message` 删除；`append_goal_state_record` 对已删会话静默丢弃；删会话与回退历史
  两条 HTTP 路由都调用 `GoalService::forget_session` 清掉内存态（permit / 队列 / pending 提案）。
- pending 提案注册表静态 `HashMap` 上限 256（满则拒新，不驱逐）；`settle_goal_turn` 在提出提案的
  那一轮 `done` 收尾时调 `apply_pending_goal_proposal`，非 `done` 终态清掉该轮 pending。
- 续跑轮是普通 run：受「每会话至多一个活跃 run」（`idx_runs_one_active`）与预算约束；mock 分支
  暂停目标防自激；无进展 3 轮暂停防静默空转。
- 三档预算 cap 防手滑多打零；`goal_state_records` 随会话 / 回退清除（不存在只增不删的路径）。

## 11. 差异与未移植清单

契约 D11（明确不移植 / 改写）：

1. OTel / usage statistics 遥测：不移植，用 `tracing` 记录状态迁移。
2. 实验性 Goal Stages（依赖 qwen team task 工具）：不移植。
3. `/goal-draft` bundled skill：不移植（coder 无 bundled skill 机制）。
4. `packages/harness` 变体：不移植（不是主实现）。
5. sidecar `<sid>.goal.json`：不移植（coder 会话列表有自己的 API）。
6. ACP / headless / stream-json / web-shell 多宿主形态：不移植。
7. `goal-legacy-cards`（旧 `goal_status` 卡）：不移植；`GoalStateCause` 仍保留遗留枚举值解析。
8. `goal-turn-context` 的 `AsyncLocalStorage`：改用显式 permit 查表（`turn_key` = run id；
   运行时内部键 `goal-runtime:<turnId>` 随后改挂 run id）。
9. deferred-tool / Code Mode 的 `tool_search` 发现行：续跑提示词跳过该可选行。
10. code-mode / `exec` 类 `execution_output` 区分：按 coder 映射（队友六工具 +
    `background_task` / `subagent_result` 消息 kind）。
11. `output-language.md` 的输出语言指令：跳过（coder 无该文件）。

代码注释里记录的其它差异：

- **verifier**（`verifier.rs` 模块头）：`temperature: 0` / `responseMimeType` / `responseJsonSchema`
  不能设（`LlmConfig` 无这些字段）；思考发送用 `Plan::default()`（不发送任何思考参数，对基线就思考
  的模型**不保证关闭**）；模型走 `Purpose::Chat { session_id }` 链（无「快模型」绑定）；单次尝试
  经 `chat_with_retry_budget(max_retries = 0)`；`serde_json` 未开 `preserve_order` 导致请求 JSON
  键按字典序（省略 / 字节长度规则不变）。
- **命令**（`command.rs` 模块头）：不移植 workspace trust 门禁；`Reason` 行净化用
  `strip_ansi_str` 删除 ANSI（不是转义成 `\u001b…`），其余两遍（裸 C0/C1、bidi 覆盖字符）对齐。
- **设置**（`settings.rs` 模块头）：settings 表是字符串 KV，值按十进制整数解析（无 `Number.isInteger`
  / `NaN` 判别）；越界与非法 token 预算 coder 统一成「正数夹 cap；`0` / `-1` / 非法 = 无上限」，上游
  会回落出厂默认 30M；读库失败各自安全默认（token 30M / 轮次与时间无上限 / 总开关关 / 提案开）。
- **coder 特有的总开关** `goal_enabled`：qwen 无此键；关闭时不下发工具、拒 set/edit/resume、不自动续跑（见 §7）。
- **events / 消息 kind**：`ChatEvent::GoalState { snapshot, cause }`（旧 `GoalUpdated` 已删）；
  合成续跑消息 `kind = 'goal_continuation'`；旧 `goal_resumed` / `goal_notice` / `goal_objective`
  不再使用；`ChatEvent::Notice` 仍保留线协议通道但 Goal 不再产生它。
- **接线（已接）**：`propose_goal` 的审批走 `engine::ask` 确认卡并绑定轮次（`tool_round` +
  `goal_host::settle_goal_turn`）；`forget_session` 接在删会话 / 回退路由；`goal_enabled=false`
  拦 `/goal` set/edit/resume 与自动续跑。
- **共享状态**：`AppState.goal`（`GoalSlot`）与 `AppState.active_todos`（`TodoSlot`）都是
  `platform::session_slot` 的不透明槽（`state` 不依赖 `engine`，避免成环）。
- `todo_write`：按 qwen `todoWrite.ts` 语义改写（三态、`blockedBy` 依赖保留、no-op、`planId`、
  active todo 提醒与 `TodoCreated` / `TodoCompleted` hooks）；**恒开**（qwen 默认关是它的 opt-in
  策略，不作移植）。细节见 `docs/CONFIGURATION.md` §6 与 `.coder/memory/`。

## 12. 验证与守护

用例名以当前代码为准（下列为锚点）：

| 用例 / 门禁 | 守什么 |
| --- | --- |
| `engine::goal::runtime::tests::token_预算花光先给wind_down再usage_limited` | wind-down 一次 + `usage_limited` + `limitKind` |
| `engine::goal::runtime::tests::连续三轮零进展暂停goal` | no-progress 计数与暂停 |
| `engine::goal::runtime::tests::目标工具不计证据而普通工具重置无进展计数` | 证据型 tool 结果判据 |
| `engine::goal::runtime::tests::verifier_accept_把goal置为complete` / `verifier_reject_续跑并带回feedback` / `verifier_失败暂停goal而不再续跑` | verifier 三路结果 |
| `engine::goal::runtime::tests::证据游标找不到按usage_limited停且不调用verifier` | 证据窗不可锚定分流 |
| `engine::goal::runtime::tests::blocked审计同一措辞连续三轮才送验` | blocked 审计 |
| `engine::goal::runtime::tests::edit使旧permit失效且旧permit的操作全被拒` | 版本失效 |
| `engine::goal::runtime::tests::restore_从verifier_reject恢复时把lastReason带给下一个续跑` / `restore_把旧blockedAudit指纹规范化为repeated前缀` | 恢复语义 |
| `engine::goal::runtime::tests::steer_把complete提案延后到下一个用户turn重检` / `验证期间到达的steer使accept延后终结` | deferred completion / recheck |
| `engine::goal::runtime::tests::shell_wait_在收尾时参与并把waitForShellId带给下一次续跑` | shell wait |
| `engine::goal::runtime::tests::objective_updated_按内容比较且未交付不提交公告` | 公告与 objective_updated |
| `engine::goal::runtime::tests::无验证器时ready提案进入pending由宿主取走` | 无 verifier 的测试路径 |
| `engine::goal::runtime::tests::宿主启动失败回滚许可并解除绑定` | `handle_start_failure` |
| `engine::goal::runtime::tests::forget_session_清内存态且惰性恢复仍可读回` | `forget_session` |
| `engine::goal::core_tests` / `engine::goal::evidence::tests` / `verifier::tests` / `tools::tests` / `command::tests` / `settings::tests` | 归约、证据窗、verifier 解析、工具回执、命令回执、设置归一 |
| `engine::agent::tests::goal_wiring::{目标轮结束后续跑新建run且消息带三列, 取消run把active目标暂停, 排队的用户消息优先于自动续跑, 目标轮遇mock分支暂停而不是自激}` | 宿主接线四件事 |
| `engine::agent::tests::unit::panic_收尾必须结算目标并推进队列` | panic 兜底结算 |
| `api::routes::tests::{目标设置写入并回显归一值, 目标命令端点返回快照卡片与回执}`；`routes::goal::tests::目标命令判据只认整词前缀` | HTTP 面与回执 |
| `engine::goal::tests::续跑正文判据与渲染首行同源` | `is_continuation_prompt` 与渲染首行 |
| `frontend/gates/sse.test.mjs` / `contract.test.mjs` / `routes.test.mjs` | SSE 归约、DTO 字段由后端下发、端点有前端调用点 |
| `platform::db::goals::tests` / `platform::db::tests::upgrade` | journal 落库与 v4 迁移 |
