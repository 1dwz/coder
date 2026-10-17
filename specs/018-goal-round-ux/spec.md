# Feature Specification: goal 轮的「提示音」与「提示词消息卡」

**Feature Branch**: `018-goal-round-ux`

**Created**: 2026-10-17

**Status**: Draft

**Input**: 用户需求（2026-10-17，附界面截图，原话）：
「goal模式 没有完成目标情况下 不要发出提示音 还有这个消息气泡改为一个卡片默认折叠」

截图里的「这个消息气泡」= `【长期目标 · 第 3 轮】（最多 50 轮）…` 那一整块——即宿主每轮注入给
模型的 goal 提示词（`goal::first_round_prompt` / `continuation_prompt` / `resume_prompt` 的产物）。
它在界面上是一条 `role='user'` 的普通消息，于是渲染成右侧的大气泡，内容含目标全文 + 上一轮收尾
总结（实测 3195 字符），一屏装不下、把真正的对话内容挤下去。

澄清结论（`ask_user_question`，2026-10-17）：
提示音的判据 = **目标进入终态时才响**（推进中的中间轮一律不响；达成 / 失败 / 受阻 / 被停止都算
「目标结束了」，这四种都要响）。

## 背景（已查证的事实，非推测）

| 事实 | 查证方式 |
|---|---|
| 现在**每一轮**都会响：`handleRunEnd` 无条件 `playCue(CUE.DONE)`，而 goal 的每一轮都是一个普通 run | `frontend/src/App.jsx:2177`；`crates/app/src/goal/mod.rs` 头注释「一个 goal 轮 = 一个普通 run」 |
| 实测目标已跑到第 3 轮、`max_turns = 50` → 一次目标会响几十次 | 会话 `8d6aec4f-20261017-170815839-0000` 的消息列表（第 1 轮 id=163776、第 2 轮 id=166118 …） |
| goal 提示词以 `role='user'`、`kind=NULL` 落库（与普通提问无法区分） | `crates/app/src/agent/mod.rs:191-193`（`NewMessage::user(&run.user_content)`，未带 kind）；`GET /api/sessions/…/messages` 实测 `kind=` 为空 |
| `messages.kind` 是**既有**的结构化标记机制（`context` / `input` / `tool_image` / `background_task`），前端按它分流渲染 | `crates/app/src/db/mod.rs:69-96`；`frontend/src/messages.jsx:300-330` |
| 后台任务回注那条已经用「默认折叠卡片」解决了同类问题（6000 字符正文淹掉对话） | `frontend/src/messages.jsx:103-160`（`BackgroundTaskCard`）；`styles.css:1239-1290` |
| 终态事件的发出**早于** `supervise` 处理 goal：`finalize_run` 里 `sink.emit(Done)` → `runs.finish` → `supervise` | `crates/app/src/agent/mod.rs:398-430` |
| 因此前端在 `handleRunEnd` 的那一刻**读不到**「目标是否已终态」——`goalCtl.goal` 还是 supervise 之前的快照 | 同上；`frontend/src/App.jsx:2252` 的 `goalCtl.refresh(sid)` 正是为了补这一步 |

## User Scenarios & Testing

### User Story 1 - 目标还在推进时不要响提示音（Priority: P1）

我开一个目标、关掉页面去做别的事。它跑到第 7 轮，我不该听 7 次「任务完成」；只有目标真的
有了结局（达成 / 失败 / 受阻 / 被停止）时，我才该被叫回来一次。

**Why this priority**：这是用户报的第一个诉求，也是最吵的那个——一个 50 轮的目标现在是 50 次提示音。

**Independent Test**：不发真实请求，直接对判据纯函数 + `handleRunEnd` 的接线做断言：

- `goalRoundContinues({status:'active', current_run_id:'r9'}, 'r9') === true`（目标会继续 → 不响）
- `goalRoundContinues({status:'active', current_run_id:'r9'}, 'r8') === false`（历史轮 / 普通对话 → 响）
- `goalRoundContinues({status:'completed', current_run_id:'r9'}, 'r9') === false`（目标已终态 → 响）
- `goalRoundContinues(null, 'r9') === false`（没有目标 → 响，普通对话不退化）

并断言 `App.jsx::handleRunEnd` 里 `playCue(CUE.DONE…)` **在 `goalCtl.refresh(sid)` 的 `.then` 内**、
且被 `goalRoundContinues(...)` 门控（静态读源码）。

**Acceptance Scenarios**：

1. **Given** 一个 `active` 目标跑到第 7 轮收尾（后端 `supervise` 已推进到第 8 轮），**When**
   前端收到终态事件并收尾，**Then** **不**播放完成提示音；目标条照常刷新为「第 8 轮」。
2. **Given** 目标在第 9 轮里 `finish_goal(outcome=complete)` 收尾，**When** 前端收尾，
   **Then** 播放完成提示音一次（`goal.status` 已是 `completed`）。
3. **Given** 目标因连续 3 轮同一阻塞判 `blocked`、或因连续 2 轮 error 判 `failed`、或用户点了停止
   （`cancelled`），**When** 该轮收尾，**Then** 播放完成提示音一次。
4. **Given** 一个**没有**长期目标的普通对话回合，**When** 收尾，**Then** 播放完成提示音
   （与今天完全一致——本次改动不得让普通对话静音）。
5. **Given** 收尾时 `refresh` 拿不到目标（后端不可达 / 会话已删），**When** 判据求值，
   **Then** **响**（不知道就不静音：漏掉「任务真的结束了」比多响一次更糟）。

---

### User Story 2 - goal 提示词消息渲染成默认折叠的卡片（Priority: P2）

每轮注入的那段提示词（目标全文 + 上一轮收尾总结）现在是一条右侧大气泡，占掉整屏。
我要它变成一张**默认折叠**的卡片：折叠时一行摘要（第 N/M 轮 · 目标摘要 · 上一轮结果），
点开才看全文。

**Why this priority**：它损害的是「读对话」这件事本身——一个 50 轮的目标会往会话里塞 50 块
一两千字符的宿主提示词气泡，真正的对话被彻底稀释。

**Independent Test**：`parseGoalPrompt(真实正文)` 的解析契约（纯函数单测，不启浏览器）+
`messages.jsx` 的渲染分派（静态断言：`kind === 'goal_round'` 走 `GoalPromptCard`，
且组件的折叠初值是 `false`）。

**Acceptance Scenarios**：

1. **Given** 一条 `kind='goal_round'` 的消息（首轮 `【长期目标 · 第 1 轮】（最多 50 轮）`），
   **When** 渲染，**Then** 出现一张**折叠**卡片：标题「长期目标 · 第 1/50 轮」、目标摘要单行省略、
   右侧展开箭头；**不**渲染成右侧 user 气泡。
2. **Given** 续跑轮（`【长期目标 · 第 3 轮】（最多 50 轮）` + `# 上一轮结果`），**When** 渲染，
   **Then** 折叠态额外显示「上一轮结果」段的一行摘要；点开后能看到全文（Markdown 渲染）。
3. **Given** 恢复轮（`【长期目标 · 恢复执行 · 第 1 轮】（最多 {M} 轮）`），**When** 渲染，
   **Then** 标题标明「恢复执行」，且不误当首轮。
4. **Given** 一条**正文形状对不上**的 `kind='goal_round'` 消息（旧格式 / 手改过的历史行），
   **When** 渲染，**Then** 退化为可折叠卡片（标题用「长期目标」、正文原样展开可见），
   **不得**丢内容、**不得**渲染坏卡片。
5. **Given** 一条**普通用户提问**（`kind=NULL`），**When** 渲染，**Then** 仍是原来的右侧气泡
   （本次改动不得改变普通消息的观感）。
6. **Given** 本次改动**之前**就已存在的 goal 轮提示词消息（数据库里 `kind` 为 NULL），
   **When** 升级后打开会话，**Then** 它们同样以折叠卡片呈现（一次性回填）。

---

### Edge Cases

- **回填的误判面**：回填按正文前缀认领历史行。用户**真的**手打一段以 `【长期目标 · 第` 开头的
  文本发给我 → 它会被标成 `goal_round` 并折叠成卡片（内容不丢，可展开）。这是可接受的代价，
  且只发生一次（回填只处理 `kind IS NULL`）。
- **压缩**：被取代（`superseded_by`）的 goal 提示词行不回填也不渲染——回填语句同样只处理
  `superseded_by IS NULL` 的可见行？**不**：`kind` 是消息属性，与可见性无关；回填覆盖全量
  （含被取代行），这样压缩后重新拉全量历史（审计）也不会出现「同一形态一半卡片一半气泡」。
- **`activeRunRef` 已空**（例如收尾由心跳/重同步触发而非事件流）：此时 `endedRunId` 为 null，
  `goalRoundContinues(g, null)` 必须为 `false` → 照常响，不静默。
- **目标刚好在本轮结束后被用户点了「停止」**：停止走 `POST /api/goals/:id/cancel`，`refresh` 拿到
  `cancelled` → 响。这与「用户自己按的按钮」不冲突（他按停止时已经知道结束了；再响一次不算噪声，
  且与 scenario 3 一致）。
- **`kind='goal_round'` 与 `kind='input'` 同时适用于一条消息**（goal 轮里用户插入的纠偏）：
  二者语义不同，**插入消息仍必须是 `input`**；本特性的 kind 只打在宿主生成的 round 提示词上。

## Requirements

### Functional Requirements

- **FR-001**: goal 提示词消息 MUST 带结构化标记 `messages.kind = 'goal_round'`，由后端在
  **插入 user 消息时**写入（判据 = 「本 run 是某活跃目标的当前轮」，与 `run_exec` 里
  `goal_active` 同一判据来源）；**不得**由前端按正文前缀现判。
- **FR-002**: 升级时 MUST 一次性回填历史行：`role='user'`、`kind IS NULL`、正文以
  `【长期目标 · ` 开头且含「轮】（最多」的行 → `kind='goal_round'`。回填 MUST 幂等
  （重复执行不改变结果）、MUST NOT 改任何其它列；回滚路径 = 把这些行的 `kind` 置回 NULL。
- **FR-003**: 前端 MUST 把 `kind='goal_round'` 的消息渲染成**默认折叠**的卡片；
  折叠态 MUST 给出一行可辨识的摘要（轮次 + 目标摘要 + 是否有上一轮结果），展开态 MUST 完整呈现
  正文（Markdown 渲染，不截断内容）。
- **FR-004**: 解析 MUST 由纯函数模块承担（可被 node 单测导入），MUST 覆盖三种头部形态
  （首轮 / 续跑 / 恢复）；形状对不上时 **MUST 退化为通用卡片**（不丢内容、不抛错）。
- **FR-005**: 普通用户消息 MUST 保持既有渲染（右侧气泡），不得被本特性影响。
- **FR-006**: 「任务完成」提示音 MUST 仅在以下情况播放：本回合**不是**某个仍在推进（`active`）
  的目标的当前轮。判据 MUST 由一处纯函数回答（`goalRoundContinues(goal, runId)`）。
- **FR-007**: 判据求值 MUST 发生在后端 `supervise` 之后（即前端 `refresh` 拿到最新 goal 之后），
  不得使用收尾前的本地快照（那会把「目标达成的最后一轮」误判成「还会继续」而静音）。
- **FR-008**: 拿不到目标状态（`refresh` 失败 / 无 `runId` / 拉取期间切走会话）时 MUST 视为
  「不继续」→ 照常播放，不得静音。
- **FR-009**: 提问提示音（`ask_user_question`）MUST NOT 受本特性影响（它是「在等你」，
  与目标是否推进无关）。

### Key Entities

- **goal 轮提示词消息**：`messages` 表里 `kind='goal_round'` 的 user 行。它的正文由
  `goal::{first_round_prompt, continuation_prompt, resume_prompt}` 生成，形状是三段
  （头部 `【长期目标 …】（最多 M 轮）` / `# 目标` / 其余分段）。
- **「目标会继续」判据**：`goal.status === 'active' && goal.current_run_id === 刚结束的 run id`。

## 非目标（明确不做）

- **不改桌面通知与未读徽标**：`unseen.js` / `Notification` 的判据（「没在前台」）与目标是否推进无关，
  本次只动提示音。若日后要「目标推进中不打扰」，那是另一条需求。
- **不改提示词的正文**：三支提示词的内容、长度、格式契约一律不动（模型侧行为零变化）。
- **不改 `runs` 表结构**：不新增列；判定复用 `goals.current_run_id`（已有）。
- **不改「本轮用户输入」的切点判据**（`turnCut.js::historyEndIndex`）：goal 提示词**就是**本轮的
  用户输入，它不该像 `⟦ctx⟧` 那样被跳过。
- **不改提问提示音的判据**，也不把 goal 轮排除在提问提示音之外。
- 不新增设置项/开关（用户没要，多一个开关就是多一个要解释的东西）。

## Success Criteria

### Measurable Outcomes

- **SC-001**: 纯函数判据四条真值表（US1 的 Independent Test）全部符合；反向对照：把
  `goalRoundContinues` 改成恒 `false` → 门禁红（说明它真的在门控）。
- **SC-002**: `handleRunEnd` 的提示音接线静态断言通过：`playCue(CUE.DONE…` 出现在
  `goalCtl.refresh(sid)` 的 `.then` 回调内，且被 `goalRoundContinues(` 判据包裹。
  反向对照：把 playCue 挪回 `refresh` 之前 → 门禁红。
- **SC-003**: 后端测试：goal 轮插入的 user 消息 `kind='goal_round'`；普通对话插入的仍是 NULL；
  回填函数对「已标记行」幂等、对「普通提问」不误伤、对「被取代行」同样生效。
- **SC-004**: `parseGoalPrompt` 对三种真实头部的解析断言（轮次 / 上限 / 目标文本 / 分段标题）
  与两条退化输入（空正文 / 乱正文）全部符合。
- **SC-005**: `cd frontend && npm test` 与 `cargo test -p app --bins` 全绿；
  `pwsh ./check.ps1` 退出码 0。

## Assumptions

- 「目标进入终态」= `goals.status ∈ {completed, failed, cancelled, blocked}`（既有五态，`active` 之外
  的四种）。这与「未达成」不是同义词（`blocked` / `cancelled` 也未达成）——用户已明确选择「终态就响」，
  因为那四种都需要人回来看一眼。
- 回填的前缀判据（`【长期目标 · ` + 「轮】（最多」）由宿主生成、形态稳定；三支提示词共用该前缀
  （本特性把它抽成一处常量，避免只有两支被回填到）。
- `messages.kind` 是既有的、对外开放的结构化判据（`GET /api/sessions/:id/messages` 直接返回该字段），
  前端按它分流无需新接口。
- 用户已确认：本次只改这两件事（提示音判据 + 提示词卡片），不做提示词瘦身、不改模型侧行为。
