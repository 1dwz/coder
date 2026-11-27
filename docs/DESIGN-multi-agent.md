# 架构：Orchestrator 编排（内置名册 + 外部子代理）

> 时效定位：**现状描述**（2026-11-28 角色系统内置化）。
>
> 本文描述内置角色的分工、Orchestrator 的名册、成员子会话、委派与结论回注、工具下发边界。
> 权威实现：`crates/app/src/roles/`（一个角色一个 `rs`）、`crates/app/src/team/`（`def` /
> `runtime` / `tool`）、`db/team_tasks/`、`identity.rs::team_layer`、`routes/agents.rs`；
> 前端 `features/composer/{RoleSwitcher,TeamSwitcher}.tsx`、`features/team/TeamBar.tsx`、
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
  启动同步跑完后**只在该任务仍 queued 时**补写 `run_id`，不得用 `running` 覆盖终态。
- **完成必须带结论**：`complete_team_task` 拒绝空结论；成员 run 结束却没回报 → `failed`
  并如实回注队长（`on_member_run_finished`，由 `agent::finalize_run` 调）。
- **结论回注**走 `RunManager::request_input`（与后台任务回注同一机制，`kind = team_report`）：
  队长有活跃 run → 并入本轮上下文；没有 → 只落任务表，不另开一轮。
- **有界**：一个队长会话最多 200 条任务（`MAX_TASKS_PER_SESSION`），满了淘汰最老的终态；
  全是活跃任务时拒绝新委派（`TeamTaskFull` → 409）。
- **重启恢复**（`boot::recover_after_restart`）：`running` 的标 failed（成员 run 已不在内存），
  `queued` 的重新拉起。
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

## 6. 依赖方向

```
agent    ──► roles
identity ──► roles / team::def
agent    ──► team::runtime ──► db::team_tasks
routes   ──► roles / team::{runtime,def}
team ✗→ agent（启动成员 run 经 RunManager::spawn_run 回调；收尾由 agent::finalize_run 调入）
```

`db` 是基础层不依赖 `team`，所以 `team_tasks` 的 SQL 住 `db/team_tasks/`。

## 7. 端点

- `GET  /api/agents[?session_id=]` → `{ root, selected, agents[] }`（带会话时含 `locked` /
  `session_selected`）
- `POST /api/agents/select` → `{ selected }`（不存在或不可选 400、已开始 409、会话不存在 404）
- `GET  /api/agents/:id/body` → `{ id, name, description, when_use, selectable, builtin, source, body }`
- `GET  /api/sessions/:id/agents` → `{ team, is_lead, members[], tasks[] }`（非编排会话 `team: null`）

## 8. 历史

- 2026-11-26：首版落地，团队定义住在 `Models/<团队>/team.json`，角色住在 `Models/<角色>/system.md`。
- 2026-11-28：**角色系统内置化**——内置三角色改为 `roles/*.rs`；`Models/` 目录及其
  `system.md` / `skills/` / `team.json` 读写全部删除；外部扩展只认 `<数据目录>` 下的 Agents 外部子代理；
  `/api/models`、`/api/teams`、`/api/sessions/:id/team` 删除，改为 `/api/agents` 系列与
  `/api/sessions/:id/agents`。数据面不变（`settings.session_presets` 与 `sessions.team_id` 继续复用）。
