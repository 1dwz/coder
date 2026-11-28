# 架构：Orchestrator 编排（内置名册 + 外部子代理）

> 时效定位：**现状描述**（2026-11-28 角色系统内置化）。
>
> 本文描述内置角色的分工、Orchestrator 的名册、成员子会话、委派与结论回注、工具下发边界。
> 权威实现：`crates/app/src/roles/`（一个角色一个 `rs`）、`crates/app/src/team/`（`def` /
> `runtime` / `tool`）、`db/team_tasks/`、`identity.rs::team_layer`、`routes/agents.rs`；
> 前端 `features/composer/RoleSwitcher.tsx`、`features/team/TeamBar.tsx`、
> `features/settings/sections/Role.tsx`。可执行动作与口径见 `.coder/rules/多角色团队.md`。

## 0. 全景

```
用户 ──► Orchestrator（主代理，sessions.team_id = "orchestrator"）
            │ 团队工具：team_list_members / team_delegate_task / team_wait_tasks
            ├──► worker 子会话           做只读分析，回报
            ├──► worker 子会话           按计划实现并自测，回报
            ├──► task-acceptance 子会话  只读验收（PASS / FAIL + 缺陷清单），回报
            └──► 外部子代理子会话（Agents 目录）   可选的外部专家
            ◄── team_report(result)      结论落 team_tasks 并作为公开消息回注编排者
            ▼
        决策：返工 / 交付（给用户最终报告）
```

角色分工由**代码**定义（`roles/{worker,orchestrator,task_acceptance}.rs`），工作流写在
Orchestrator 的 `BODY` 里；运行时只提供 `team_*` 原语，不替模型做决策。

## 1. 角色与名册（`roles` + `team/def`）

| id | 文件 | 可否作主代理（`SELECTABLE`） | 职责 |
| --- | --- | --- | --- |
| `worker` | `roles/worker.rs` | 是（新会话默认） | 通用执行者；被派发时分析 / 实现 / 自测并 `team_report` |
| `orchestrator` | `roles/orchestrator.rs` | 是 | 与用户交流、分析、计划、派发、验收决策 |
| `task-acceptance` | `roles/task_acceptance.rs` | **否** | 只读验收，不与实现者协商降标准 |
| `<id>` | `<数据目录>/Agents/<id>.md` | 由 `agent-option` 决定 | 用户自定义的外部子代理 |

- **一个角色一个 `rs` 文件**：`ID` / `NAME` / `DESCRIPTION` / `WHEN_USE` / `SELECTABLE` / `BODY`。
  这是外置 frontmatter 的代码等价物，`when-use` 供 Orchestrator 选人，`SELECTABLE` 对应
  `agent-option`。
- **外部文件契约**（`<数据目录>` 下的 Agents 外部子代理）：

  ```text
  ---
  name: Example
  description: 一句话说明
  when-use: 什么场景该派给它
  agent-option: true
  ---
  角色正文
  ```

  文件名（去 `.md`）就是 id；与内置 id 冲突、正文为空、二进制、读失败都**跳过并告警**。
  `agent-option` 缺省 `true`，`false` 时只能被委派。
- **名册 = Orchestrator + 其它全部角色**（内置在前，外部按 id 排序）。成员的职责取
  `description` 与 `when_use`（`team::def::roster_role`）。没有 `team.json`，没有团队创建 / 编辑 /
  删除端点。
- 启动时只播种 `roles::seed_example`（已存在则一个字节都不动）。

## 2. 会话绑定（`team/runtime` + `session_presets`）

| 层 | 存哪 | 作用 |
|---|---|---|
| 全局默认 | `settings.agent_role` | 只决定新会话从哪个**可选**角色起步（缺省 Worker） |
| 会话绑定 | `settings.session_presets`（`{sid: agent_id}`，空串 = 明确 Worker） | 首条 user 消息落库时快照 |
| 协作标记 | `sessions.team_id` | 由角色派生：角色是 Orchestrator（或成员子会话）时值为 `"orchestrator"` |
| 会话归属 | `sessions.parent_session_id` | `identity::load` / 工具下发 / 列表过滤的判据 |

- **一旦开始就锁**：判据是库里的 user 消息（`session_presets::is_locked`），
  `POST /api/agents/select` 对已开始的会话返 409（文案会原样回显当初绑的 id）。
- 绑定角色不可用（外部文件被删、旧值指向已删除的 `Models/` 目录）→ 回落当前全局默认可选角色并告警。
- 成员子会话的父列是**它自己的事实**：`bind_on_first_message` 对成员直接返回，不把父列清成 NULL。

## 3. 身份装配（`identity::team_layer`）

`identity::load` 在解析完 `role` / `append` 后再叠一层**团队层**（只在本会话 `team_id` 有值时）：

| 会话 | `role` | `append` 追加 |
|---|---|---|
| Orchestrator 会话 | `roles/orchestrator.rs` 的 `BODY` | `leader_prompt_append`：协作纪律 + 全量名册（含 `when-use`） |
| 成员子会话 | 该成员角色正文（内置或 `Agents/<id>.md`；成员 id 存子会话 `title`） | `member_prompt_append`：成员纪律（必须 `team_report`） |

团队段进 `append` 变量（与 `.coder/append_system.md` 同一语义），**不替换**人设；工作区的
`.coder/system.md` 仍最优先。取不到角色正文时回落 `roles::default_body()`（Worker），
不再回落旧的 “You are Coder”。

## 4. 任务与执行（`team/runtime` + `db/team_tasks`）

```
queued ──► running ──► completed     （只有 team_report 带非空结论才能进）
  │           │
  │           ├──► failed            （成员 run 以 error/cancelled 结束，或成员回报失败，或没回报）
  └───────────┴──► cancelled         （队长取消）
```

- **委派异步**：`team_delegate_task` 建任务 + 建（或复用）成员子会话 + 启动成员 run，马上返回
  任务 id。互相独立的任务可以一次全派出去再 `team_wait_tasks` 统一等——不同成员**真并行**。
- **一成员一车道**：同一成员的任务按顺序来。「车道忙」= 子会话有活跃 run 或有 `running` 任务
  （**不能**用「有活跃任务」判——刚委派的 `queued` 本身就是活跃的，那会死锁）。
- **认领是原子的**（v12）：`claim_team_task` 用一个条件 `UPDATE` 同时写
  `queued → running` / `run_id` / `claimed_at`（`WHERE id AND status='queued' AND claimed_at IS NULL`），
  判据是「行是否真的变了」。拿到 0 行的调用方**取消自己刚建出的 run**、不启动。
  这一步在 `spawn_run` **之前**完成，因此旧实现里「同步跑完后要判断是否仍 queued 才能补写 `run_id`」
  那段已经整个删掉——不再有任何补写。
- **返工预算按 scope 计数**（v12）：`team_delegate_task` 的 `scope` 参数声明「这是同一个交付物」，
  `team_tasks.scope_id` 记下归一化键（`<队长会话>:<scope>`）。**失败消耗一轮**
  （唯一实现 `fail_team_task` 内的 `bump_rounds_on`：任务变成 `failed` 就是「这一轮不可用」，
  覆盖成员回报失败 / run 出错 / 重启起不动全部路径；取消不消耗）。达
  `MAX_ACCEPTANCE_ROUNDS`（3）后委派返回 `AcceptanceExhausted` → 工具层给出
  `acceptance_exhausted` / `scope` / `rounds`。**按 scope 独立、非重置**：轮次只增不减，
  别的目标用不完的额度挪不过来，一次「通过」也不回滚。
- **完成必须带结论**：`complete_team_task` 拒绝空结论；成员 run 结束却没回报 → `failed`
  并如实回注队长（`on_member_run_finished`，由 `agent::finalize_run` 调）。
  **收尾判据是 `run_id`**（`team_task_of_run`），不是「这个成员当前最活跃的任务」：
  车道忙时新委派的任务停在 `queued`，它比 `running` 那条建得晚，「取最新活跃」必然认错对象，
  会把排队那条判失败、真正跑完那条永远 `running`（该成员车道就此永久卡死）。
- **结论回注**走 `RunManager::request_input`（与后台任务回注同一机制，`kind = team_report`）：
  队长有活跃 run → 并入本轮上下文并标 `delivered_at`；没有 → **不另开一轮**，
  结论留在 `team_tasks` 且 `delivered_at` 仍为 `NULL`（= 未读）。
  未读结论由两处补齐：`team_wait_tasks` 每次都把「未投递的终态结论」一起返回；
  队长下一轮开口时 `take_undelivered_reports` 把它们并进上下文。
  旧实现两条路都只推不存，队长那一刻不在活跃 run 里结论就再也没人读到——
  而 `team_wait_tasks` 的快照基线取调用时刻，早已完成的结论不算「变化」，
  于是它白等满超时并返回「这段时间内没有新变化」。
- **执行进度可见**（v10）：成员每个工具轮开跑前把「正在执行 X」写进
  `team_tasks.progress` / `progress_at`（每 3 秒最多一条），并作为 `kind = team_progress`
  注入队长会话的活跃 run。这是「队长在 `team_wait_tasks` 里阻塞时界面一片空白」的唯一通路：
  成员的过程在**另一条会话**的 run 里，而前端按会话单流订阅（`state/live.ts` 的 `owner`），
  结构上看不到第二条流。
- **工具调用流水**：`GET /api/sessions/:id/agents` 的成员条目额外带
  `run_id` 与 `tool_calls`——`Db::recent_tool_calls(run_id)` 从该成员 run 的 `run_events`
  里**读时投影**出最近 `RECENT_TOOL_CALLS_CAP`(12) 次工具调用（`block_start` /
  `block_done` 按 `block_id` 折叠成一条：工具名、展示目标、`running/ok/fail`、耗时）。
  为什么走读时投影而不是再开一条写路径：工具块事件本来就是「这次调用确实发生过」的权威
  记录，另立一列 / 一张表就要两处写、两处清理，而两者之间总会有一个时刻对不上。
  **不带参数与结果正文**——那条流水是一行一条的读数，不是卡片；完整内容在成员会话历史里。
  终态 run 的重型事件由 `finish_run` 收敛成摘要，因此成员一完成流水就自然清空（面板改看任务
  状态与结论）。前端只做展示映射（`TeamBar` 的展开态），不自己汇总、不自己造进度。
- **重启恢复就地续跑**（不丢任务）：`running` 的任务**保持 `running`**，由
  `resume_running_task` 用同一个成员子会话（历史都在）新建一个 run 接着做，并把
  `team_tasks.run_id` 换绑到新 run（收尾判据跟着换绑）；`queued` 的照旧拉起。
  成员 run 自身由 `runner::recover_one` 收成 `interrupted` 释放车道——它的 sink、取消通道、
  inbox 随进程消失了，留着 `running` 会让 `active_run_for_session` 一直认为车道被占。
  只有「成员角色已删 / 子会话不在」才标 failed 并回注。旧语义是「重启即作废、由队长重派」，
  代价是一次部署就把所有在跑任务作废。
- **有界**：一个队长会话最多 200 条任务（`MAX_TASKS_PER_SESSION`），满了淘汰最老的终态；
  全是活跃任务时拒绝新委派（`TeamTaskFull` → 409）。
- **重启恢复**（`boot::recover_after_restart`）：`running` 的**就地续跑**（同一个成员子会话、
  同一段任务正文、换绑新 run），`queued` 的重新拉起。旧 run 由 `runner::recover_one`
  收成 `interrupted` 释放车道。**不丢任务**：只有成员角色已删 / 子会话不在才标 failed。
- 成员子会话**不进侧栏**（`list_sessions_with_runs` 过滤 `parent_session_id IS NULL`），
  由 `list_member_sessions` 按队长取；cwd 与队长相同。

## 5. 工具（`team/tool`）

| 工具 | 作用 | 谁能用 |
|---|---|---|
| `team_delegate_task` | 把有边界的目标派给成员，立即返回任务 id | 仅队长 |
| `team_wait_tasks` | 有界等待（默认 120s，上限 600s）；**超时 ≠ 失败、不取消** | 全体 |
| `team_get_task` | 读任务状态与已发布结果 | 全体（成员只能看自己的） |
| `team_cancel_task` | 取消一项委派（停掉成员 run） | 仅队长 |
| `team_list_members` | 名册：id、生效职责、忙碌状态 | 全体 |
| `team_report` | 发布结论；**唯一能让任务 completed 的途径** | 仅成员 |

**谁能调哪个由下发集合决定**（`append_team_defs` 按会话归属裁剪），不由执行期拒绝决定：
对模型而言看不到的工具完全不可见。执行期仍再判一次，兜住幻觉出的同名调用。
`team_wait_tasks` 是唯一 async 的工具，`agent` 工具轮把它分流到 `wait_async` 并与取消信号竞速。

`team_delegate_task` 的可选参数 `scope` 是**交付物身份**：同一目标重派时必须复用同一个值，
否则每次都是一份新预算（返工上限失效）。

## 5.5 交付验证门禁（`verification`）

`finish_task` 在解析参数**之前**先过 `verification::gate`：

```
本次交付范围内有写类改动  ∧  没有任何一次成功的 run_command / run_background  ⇒  拒绝
```

- **判据来源**：`run_execs` 表（`Db::record_exec`），写入点在 `agent::execute_tool_round`
  ——与改动统计同一位置（那一层同时拿到归一化工具名、原始参数、真实结果与 run id）。
  **只记 `ok:true` 的调用**：失败的执行不证明任何事。
- **范围与 `files` 块同口径**（本 run + 本次任务期间成员子会话）：两个判据必须同源，
  否则编排模式下队长交付会被自己的门禁拦下（成员跑过、队长没跑）。
- **三条边界**：没有写类改动不要求执行（纯问答/调研）；`status=blocked` 放行
  （如实报告阻塞是正确行为）；库读失败时**降级放行并 `warn!`**——门禁的价值是挡
  「明知没跑却交付」，不是让一次读库失败把任务永久卡死。
- **`run_execs` 有界**：主键 `(run_id, tool, detail)` 去重即天然上界，`detail` 截到
  `MAX_DETAIL_CHARS`（200）；回收走 `prune_run_execs_on`（孤儿行 + 保留窗口），挂周期维护。

## 6. 依赖方向

```
agent        ──► roles
agent        ──► verification ──► db::run_execs / db::file_edits
identity     ──► roles / team::def
tool_assembly ──► identity::tool_whitelist / roles / team::tool
agent        ──► team::runtime ──► db::team_tasks / db::acceptance_rounds
routes       ──► roles / team::{runtime,def}
team ✗→ agent（启动成员 run 经 RunManager::spawn_run 回调；收尾由 agent::finalize_run 调入）
```

`db` 是基础层不依赖 `team`，所以 `team_tasks` 的 SQL 住 `db/team_tasks/`。

## 7. 端点

- `GET  /api/agents[?session_id=]` → `{ root, selected, agents[] }`（带会话时含 `locked` /
  `session_selected`）
- `POST /api/agents/select` → `{ selected }`（不存在或不可选 400、已开始 409、会话不存在 404）
- `GET  /api/agents/:id/body` → `{ id, name, description, when_use, selectable, builtin, source, body }`
- `GET  /api/sessions/:id/agents` → `{ team, is_lead, members[], counts, tasks[] }`（非编排会话 `team: null`；
  `members[]` 逐成员给 `status` / `progress` / `progress_at` / `since` / `run_phase`，
  `counts` 给「进行中 / 排队」两个数——名册条与车道面板都读它）

## 8. 历史

- 2026-11-26：首版落地，团队定义住在 `Models/<团队>/team.json`，角色住在 `Models/<角色>/system.md`。
- 2026-11-28：**角色系统内置化**——内置三角色改为 `roles/*.rs`；`Models/` 目录及其
  `system.md` / `skills/` / `team.json` 读写全部删除；外部扩展只认 `<数据目录>` 下的 Agents 外部子代理；
  `/api/models`、`/api/teams`、`/api/sessions/:id/team` 删除，改为 `/api/agents` 系列与
  `/api/sessions/:id/agents`。数据面不变（`settings.session_presets` 与 `sessions.team_id` 继续复用）。
- 2026-11-28（第二版）：**编排可见性与存活性**。`SCHEMA_VERSION` 9 → 10（`team_tasks` 加
  `delivered_at` / `progress` / `progress_at`）。修三件事：① 收尾判据改为 `run_id`
  （排队任务被误判失败 → 车道永久卡死）；② 队长不在活跃 run 时的结论改为「未读」，由
  `team_wait_tasks` 与轮首注入补齐（此前永久丢失）；③ 重启恢复由「标 failed 等重派」
  改为「就地续跑」（此前一次部署作废全部在跑任务）。前端加成员车道面板与「等成员」读数。
- 2026-11-28（第三版）：**纪律从提示词搬到服务端**。`SCHEMA_VERSION` 11 → 12。四件事：
  ① `finish_task` 增加交付验证门禁（改过文件就必须有一次成功执行，`run_execs` 是证据）；
  ② 任务**认领**显式化并前移到 `spawn_run` 之前（`claimed_at`，删掉事后补写 `run_id`）；
  ③ 返工预算按 `scope` 独立计数且非重置（`acceptance_rounds`，达上限拒绝委派）；
  ④ 角色元数据加工具白名单与可委派白名单（`Roles` 字段 + `tool_assembly::apply_role_tools`
  + `delegate` 处校验）。四条都由「模型自觉」改为「服务端拒绝」。
