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
            │ 团队工具：team_list_members / team_delegate_task（派一批 + 等到这批结束）
            ├──► planner 子会话          只读分析：影响面、拆解、风险（不改文件）
            ├──► worker 子会话           按计划实现并自测，回报
            ├──► debugger 子会话         复现、根因与证据链
            ├──► security-auditor 子会话 只读审计（只看不修）
            ├──► doc-writer 子会话       文档、规则与契约同步
            ├──► release-engineer 子会话 构建、部署、冒烟与回滚验证
            ├──► task-acceptance 子会话  只读验收（PASS / FAIL + 缺陷清单），回报
            └──► 外部子代理子会话（Agents 目录）   可选的外部专家
            ◄── team_report(result)      结论落 team_tasks 并作为公开消息回注编排者
            ▼
        决策：返工 / 交付（给用户最终报告）
```

角色分工由**代码**定义（`roles/*.rs`，一个角色一个文件），工作流写在 Orchestrator 的 `BODY` 里；
运行时只提供 `team_*` 原语，不替模型做决策。

内置名册共**八个**角色（3 个身份 + 5 个专家成员）；Orchestrator 的工作流按阶段推进
（复述目标 → 只读分析 → 计划 → 分批实现 → 独立验收 → 返工决策 → 交付报告）；只读角色的
工具白名单在装配期由服务端裁剪，执行期以同一判据再拒一次。

## 1. 角色与名册（`roles` + `team/def`）

| id | 文件 | 可否作主代理（`SELECTABLE`） | 职责 |
| --- | --- | --- | --- |
| `worker` | `roles/worker.rs` | 是（新会话默认） | 通用执行者；被派发时实现 / 自测并 `team_report` |
| `orchestrator` | `roles/orchestrator.rs` | 是 | 与用户交流、分析、计划、派发、验收决策 |
| `task-acceptance` | `roles/task_acceptance.rs` | **否** | 只读验收，不与实现者协商降标准 |
| `planner` | `roles/planner.rs` | **否** | 只读规划：事实分析、影响面梳理与任务拆解（工具白名单：read_file / search_code / list_dir / todo_write / use_skill） |
| `debugger` | `roles/debugger.rs` | **否** | 排查定位：最小复现、根因与证据链（白名单空 = 不限，要跑命令） |
| `security-auditor` | `roles/security_auditor.rs` | **否** | 安全审计：凭据、越权、注入面与危险动作，只看不修（read_file / search_code / list_dir / run_command / use_skill） |
| `doc-writer` | `roles/doc_writer.rs` | **否** | 文档同步：规则、docs 与契约一致性（read_file / search_code / list_dir / write_file / edit_file / use_skill） |
| `release-engineer` | `roles/release_engineer.rs` | **否** | 构建、部署、真机冒烟与回滚验证（白名单空 = 不限） |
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

- **委派是「派一批 + 等到这批结束」**：`team_delegate_task` 一次可带 1～8 个任务（`tasks`
  数组，或单任务简写 `member`+`task`），建任务 + 建（或复用）成员子会话 + 启动成员 run，
  **然后阻塞到这一批全部进入终态**才返回：不同成员**真并行**，同一成员按车道排队。
  返回里每项带 `status` / `result` / `tools`（这次执行调用过的工具）。
  旧形状是「派发立刻返回 + 另调 `team_wait_tasks` 等」，代价是模型要自己维护账本、用户看到
  两张互不相干的卡片（委派那张只有一行 ok，等待那张只有「已等 3s」）；等待并入委派后，
  一次调用就是一段完整工作，卡片三层展开就能答完「派了什么 / 谁做到哪 / 每个人调了什么」。
  等待有界（`wait_secs`，默认 900s、上限 3600s）：**`timed_out: true` 不是失败、不取消任何任务**。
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
  并如实回注队长（`finish_member_run`，由 `agent::finalize_run` 调；内部按「任务终态 →
  释放活跃 entry → 推进车道」执行）。
  **收尾判据是 `run_id`**（`team_task_of_run`），不是「这个成员当前最活跃的任务」：
  车道忙时新委派的任务停在 `queued`，它比 `running` 那条建得晚，「取最新活跃」必然认错对象，
  会把排队那条判失败、真正跑完那条永远 `running`（该成员车道就此永久卡死）。
- **结论回注**走 `RunManager::request_input`（与后台任务回注同一机制，`kind = team_report`）：
  队长有活跃 run → 并入本轮上下文并标 `delivered_at`；没有 → **不另开一轮**，
  结论留在 `team_tasks` 且 `delivered_at` 仍为 `NULL`（= 未读）。
  **队长正在 `team_delegate_task` 里等时不注入**（`runtime::is_waiting`）：那条结论会随该工具的
  结果一起返回，同一份事实不该有两条通路（对话流里多一张卡、模型多读一遍）。
  未读结论由两处补齐：委派等待结束时它自己那一批会被标已投递；
  队长下一轮开口时 `take_undelivered_reports` 把剩下的并进上下文。
- **执行进度可见**（v10）：成员每个工具轮开跑前把「正在执行 X」写进
  `team_tasks.progress` / `progress_at`（每 3 秒最多一条）。它只服务**模型上下文之外**的读数
  （名册条、任务面板显示「在干什么、多久没动静」），**不再作为 `team_progress` 注入对话流**：
  一轮实现十几个工具，注入会让界面上堆出一串 `[团队进度]` 卡片而里面没有一条是结论。
  成员过程在另一条会话的 run 里、前端也订不到第二条流，所以要「看过程」看的是下面这份流水。
- **工具调用流水**（两段来源、一个投影）：
  - 运行中：`GET /api/sessions/:id/agents` 的成员条目带 `run_id` 与 `tool_calls`——
    `Db::recent_tool_calls(run_id)` 从该 run 的 `run_events` 里**读时投影**出最近
    `RECENT_TOOL_CALLS_CAP`(12) 次调用（`block_start` / `block_done` 按 `block_id` 折叠成
    一条：工具名、展示目标、`running/ok/fail`、耗时）；
  - 收尾后：`agent::finalize_run` 在 `finish_run`（把该 run 的事件收敛成一条摘要）**之前**调
    `runtime::capture_member_tool_calls`，把同一份投影写进 `team_tasks.tools_json`（v13）。
    这一步不能省：事件一旦被回收，「这个成员到底读了哪些文件、跑了什么命令」就永久丢失。
  读取入口只有 `Db::team_task_tools`（快照优先、否则读事件日志），卡片第 3 层与结果里的
  `tasks[].tools` 都走它。**不带参数与结果正文**——那是卡片的事，这份流水是「一行一条」的读数。
  - **原文走按需详情端点**：`GET /api/sessions/:id/team-tasks/:task_id/tools`
    （`team_task_tool_details`，按 `call_id` 对齐；单字段超 16000 字符截断并追加尾巴文案）。
    名册是 3 秒轮询、一位成员可能十几条调用，把原文塞进轮询会让「看一眼」变成持续搬几十 KB；
    所以卡片第 3 层**点开单条调用时才取**（`MemberToolDetail` → `state/query` 的
    `useTeamTaskTools`，`staleTime: 3_000` / `retry: 0` / 不设轮询）。三态必须分开显示：
    `null` = 还没落库，空串 = 这次调用没有参数（或工具没有输出），非空才是原文——
    压成同一片空白就是「默认值冒充事实」。
- **匹配必须一对一，骨架行只借 `progress`**（2026-11-28 修）：名册成员条的 `id` 是**成员名**
  （`"id": s.title`），`task_id` 只给该成员**当前活跃**的那一条任务。派两个同名成员
  （一条 running、一条 queued）时，排队那条的 `task_id` 对不上，若按成员名回退就会命中正在跑
  的那位、把它的流水整份盖到自己头上——界面上两行渲染同一批调用。判据三层（`mergeAgents`）：
  ① 按 `task_id` 精确匹配，命中才整份合并（流水 / 状态 / 真实任务 id）；② 只有骨架行
  （`TeamAgent.draft`，结果还没到、`id` 只是成员名）才允许按成员名兜底，且该名字在本次委派里
  只有一条；兜底**只借 `progress`**（`mergeDraft`）——`status` / `tools` / `result` / `error` /
  `task_id` 属于该成员当前活跃的任务，可能是**另一次执行**（上一轮委派 `timed_out` 返回后它还在
  跑），一概不得借用，`taskId` 恒为空（不可点开、不发详情请求）；③ 其余情况保留这条任务自己的
  快照。宁可少显示，也不显示别人的数据。
- **委派卡片是三层**：折叠行一行压缩状态（几个成员 / 几个完成 / 耗时）→ 展开列出每位成员
  （任务首行或此刻的进度）→ 每条成员再展开看它调用过的工具与发布的结论（`TeamView`）。
  成员还在跑时，第 3 层用 `/agents` 的 3s 轮询覆盖成更新的一份；刷新后由 `tools_json` 重建，
  形状一致、只是时刻不同。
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
| `team_delegate_task` | 派 1～8 个目标并**阻塞到这批全部结束**；返回每项的结论与工具流水 | 仅队长 |
| `team_get_task` | 读任务状态与已发布结果 | 全体（成员只能看自己的） |
| `team_cancel_task` | 取消一项委派（停掉成员 run） | 仅队长 |
| `team_list_members` | 名册：id、生效职责、忙碌状态 | 全体 |
| `team_report` | 发布结论；**唯一能让任务 completed 的途径** | 仅成员 |

**谁能调哪个由下发集合决定**（`append_team_defs` 按会话归属裁剪），不由执行期拒绝决定：
对模型而言看不到的工具完全不可见。执行期仍再判一次，兜住幻觉出的同名调用。
`team_delegate_task` 是唯一 async 的工具，`agent` 工具轮把它分流到 `delegate_async` 并与
取消信号竞速（用户点停止 → 立刻返回 `cancelled: true`，任务本身不受影响）。
**旧的 `team_wait_tasks` 已删除**：等待并进了委派，`WAIT` 常量、定义、容错表条目、
`wait_async` 一并移除——留着它只会让模型继续「派完再等」的老路。

`team_delegate_task` 的可选参数 `scope` 是**交付物身份**：同一目标重派时必须复用同一个值，
否则每次都是一份新预算（返工上限失效）。`tasks` 里个别任务被拒（额度满 / 返工预算用尽）时，
其余任务照常跑，结果里的 `rejected` 逐条给出原因。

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
  **该版新增的 `team_wait_tasks` 已在第四版删除**（并入委派），此段保留历史原样。
- 2026-11-28（第四版）：**委派自带等待 + 过程可见**。`SCHEMA_VERSION` 12 → 13
  （`team_tasks` 加 `tools_json`）。三件事：① 删掉 `team_wait_tasks`，`team_delegate_task`
  改为一次派 1～8 个任务并**阻塞到这批全部结束**（可被打断，超时不算失败）；
  ② 成员 run 收尾时把工具流水落进 `tools_json`（清事件之后仍可重建）；
  ③ 进度不再注入对话流，成员过程改为「委派卡片三层展开」里看（折叠行 / 每位成员 / 每条成员的
  工具与结论）。
- 2026-11-28（第三版）：**纪律从提示词搬到服务端**。`SCHEMA_VERSION` 11 → 12。四件事：
  ① `finish_task` 增加交付验证门禁（改过文件就必须有一次成功执行，`run_execs` 是证据）；
  ② 任务**认领**显式化并前移到 `spawn_run` 之前（`claimed_at`，删掉事后补写 `run_id`）；
  ③ 返工预算按 `scope` 独立计数且非重置（`acceptance_rounds`，达上限拒绝委派）；
  ④ 角色元数据加工具白名单与可委派白名单（`Roles` 字段 + `tool_assembly::apply_role_tools`
  + `delegate` 处校验）。四条都由「模型自觉」改为「服务端拒绝」。
- 2026-11-28（第五版）：**内置团队扩容 + 工作流阶段化**。内置角色 3 → 8：新增五个纯专家成员
  `planner` / `debugger` / `security-auditor` / `doc-writer` / `release-engineer`，
  全部 `SELECTABLE = false`（只能被委派，不进主代理选择器）。`roles::builtin_member` 让成员
  角色可以声明工具白名单（`finish_task` 与全部 `team_*` 工具仍不受裁剪，所以裁掉 `team_report`
  这种事不会发生）；只读的规划者与审计者因此拿不到写类工具——边界由服务端裁剪，不写在提示词里。
  Orchestrator 正文改写为七阶段工作流（复述目标 → 只读分析 → 计划 → 分批实现 → 独立验收 →
  返工决策 → 交付报告）+ 成员选择 + 反模式；Worker 补齐被委派时的六要素与结论四要素；
  Task-Acceptance 升级为红队审阅。护栏 `内置角色正文与元数据满足契约` 逐条钉住标题、
  反斜杠、时间词、description / when_use 长度、白名单工具名真实性、不可选角色必须在名册里。
- 2026-11-28（第六版）：**边界真正落到执行期**。`agent::execute_tool_round` 增加 `role_verdict`：
  角色工具白名单此前只在装配期裁「模型看得到什么」，执行期只问 `Pipeline`（工作区只读回退），
  于是模型照规则 / 技能正文 / 历史里的名字直调一个没被下发的工具时会被真的执行——「只读角色」
  只是提示词承诺。现在两条判据在同一出口并列，例外仍只有 `finish_task` 与全部 `team_*`。
  只读角色（planner / security-auditor / doc-writer / task-acceptance）的白名单补上 `use_skill`
  ——它只读技能正文，漏掉等于「只读」被误解成「连手册都看不了」。
  另修两件事：① `team::runtime::heal_queued_tasks` 接进 `boot::maintenance_round`——任务的推进
  只有委派尾部 / 成员收尾 / 取消三个触发点，「建行成功但启动没发生」那条路径无人负责，任务会
  永久停在 `queued`（实机抓到：建行 12 分钟后另一条任务被取消才偶然推进）；② Orchestrator
  正文加一条等待纪律（`wait_secs` 不超过 600 秒，超时是常态、先做别的）。
