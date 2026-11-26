# 架构：多角色团队（队长 + 专家成员协同）

> 时效定位：**现状描述**（2026-11-26 落地）。
>
> 本文描述团队的定义载体、会话绑定、成员子会话、委派与结论回注、工具下发边界。
> 权威实现：`crates/app/src/team/`（`def` / `runtime` / `tool` / `seed`）、`db/team_tasks/`、
> `identity.rs::team_layer`、`routes/teams.rs`；前端 `features/composer/TeamSwitcher.tsx`、
> `features/team/TeamBar.tsx`。可执行动作与口径见 `.coder/rules/多角色团队.md`。

## 0. 全景

```
用户 ──→ 队长会话（sessions.team_id = 团队；role = 队长角色 system.md + 团队任务书）
            │ team_delegate_task(member, task)   ← 异步，立即返回 task id
            ├──→ 成员 A 子会话（parent_session_id = 队长；role = A 的 system.md + A 的任务书）
            ├──→ 成员 B 子会话
            └──→ …
            ←── team_report(result)   结论写进 team_tasks + 作为公开消息回注队长 inbox
```

复刻对象是 open-vetta 的 agent-teams（模型见其 `docs/product/agent-teams.mdx`）。本地化取舍三条：

| 上游 | 本仓 | 为什么 |
|---|---|---|
| `agent-teams/agents/` 与 `agent-teams/teams/` 两棵目录树 | 都放 `Models/` 下，**用文件名区分**（`system.md` = 角色，`team.json` = 团队） | 用户已按 `Models/<角色>/` 建好角色；团队只是「在它们之上再编个组」，另起一棵树会让同一个人设出现两个家 |
| 成员绑定有「引用 / 复制」两种 | 只做**引用**（`members[].id` = 角色目录名） | 单人自托管没有「团队私有副本」的真实需求，少一种状态就少一处漂移 |
| 团队会话有独立工作空间、N+1 条对话、事件总线、共享检查点 | 复用既有 `sessions` / `messages` / `runs` / `RunManager`：成员各一条子会话，结论经 `request_input` 回注 | 不另起一套执行引擎；本仓的 run 生命周期、事件日志、重启恢复全部直接复用 |

## 1. 定义载体（`team/def`）

```
Models/
  <角色>/            system.md（角色正文）+ agent/skills/（可选）
  <团队>/            team.json
                     { "lead": "主控", "description": "…",
                       "members": [ { "id": "编程专家", "role": "团队内职责", "instructions": "任务书" } ] }
```

- **队长也是成员**：`lead` 必须恰好在 `members` 里出现一次；成员 id 不得重复。
- **任务书是增量**：`role`（进全队名册）与 `instructions`（只给它自己）留空就回到角色档案；
  它们**追加**在角色 `system.md` 之后，不替换它。
- **流程写在队长的 `instructions` 里**，不写死在代码里：改流程就是改 `team.json` 的那段文字。
- 读写：`read_team` 走 `encoding::decode_file_bytes`（UTF-8 BOM / UTF-16 都认）；`save` 原子写、
  UTF-8 无 BOM、两空格缩进、末尾换行（可 diff、可进版本管理）；`validate` 不过**不写盘**。
- 坏掉的团队在 `list` / `load` 里**跳过并告警**，不让一个坏文件拖垮整个列表。

## 2. 会话绑定（`team/runtime`）

与角色预设**同一套口径**（见 `DESIGN-system-instruction.md` §7.2.1）：

| 层 | 存哪 | 作用 |
|---|---|---|
| 全局默认 | `settings.team_default` | 只决定新会话从哪支团队起步 |
| 会话绑定 | `settings.session_teams`（`{sid: team_id}`，空串 = 明确单 agent） | 首条 user 消息落库时快照，同时写 `sessions.team_id` |
| 会话归属 | `sessions.team_id` / `sessions.parent_session_id` | `identity::load` / 工具下发 / 列表过滤的判据 |

**一旦开始就锁**：判据是库里的 user 消息（`session_presets::is_locked`），`POST /api/teams/select`
对已开始的会话返 409。绑定的团队被删 → `effective_team` 回落单 agent 并告警（不让一次装配失败）。

## 3. 身份装配（`identity::team_layer`）

`identity::load` 在解析完 `role` / `append` 后再叠一层**团队层**（只在本会话 `team_id` 有值时）：

| 会话 | `role` | `append` 追加 |
|---|---|---|
| 队长会话 | 队长角色的 `system.md` | `leader_prompt_append`：协作纪律 + 全队名册 + 队长任务书（工作流） |
| 成员子会话 | 该成员角色的 `system.md`（成员 id 存子会话 `title`） | `member_prompt_append`：成员纪律（必须 `team_report`）+ 它的任务书 |

团队段进 `append` 变量（与 `.coder/append_system.md` 同一语义：工作区段在前、团队段在后），
**不替换**队长/成员的人设；工作区的 `.coder/system.md` 仍优先。

## 4. 任务与执行（`team/runtime` + `db/team_tasks`）

```
queued ──→ running ──→ completed     （只有 team_report 带非空结论才能进）
  │           │
  │           ├──→ failed            （成员 run 以 error/cancelled 结束，或成员回报失败，或没回报）
  └───────────┴──→ cancelled         （队长取消）
```

- **委派异步**：`team_delegate_task` 建任务 + 建成员子会话 + 立即启动成员 run，马上返回任务 id。
  互相独立的任务可以一次全派出去再 `team_wait_tasks` 统一等——不同成员**真并行**。
- **一成员一车道**：同一成员的任务按顺序来。「车道忙」= 子会话有活跃 run 或有 `running` 任务
  （**不能**用「有活跃任务」判——刚委派的 `queued` 本身就是活跃的，那会死锁）。
- **完成必须带结论**：`complete_team_task` 拒绝空结论；成员 run 结束却没回报 → `failed`
  并如实回注队长（`on_member_run_finished`，由 `agent::finalize_run` 调）。
- **结论回注**走 `RunManager::request_input`（与后台任务回注同一机制，`kind = team_report`）：
  队长有活跃 run → 并入本轮上下文；没有 → 只落任务表，不另开一轮。
- **有界**：一个队长会话最多 200 条任务（`MAX_TASKS_PER_SESSION`），满了淘汰最老的终态；
  全是活跃任务时拒绝新委派（`TeamTaskFull` → 409）。
- **重启恢复**（`boot::recover_after_restart`）：`running` 的标 failed（成员 run 已不在内存），
  `queued` 的重新拉起。
- 成员子会话**不进侧栏**（`list_sessions_with_runs` 过滤 `parent_session_id IS NULL`），
  由 `list_member_sessions` 按队长取。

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
identity ──→ team::def ──→ models
agent    ──→ team::runtime ──→ db::team_tasks
routes   ──→ team::{runtime,def}
team ✗→ agent（启动成员 run 经 RunManager::spawn_run 回调；收尾由 agent::finalize_run 调入）
```

`db` 是基础层不依赖 `team`，所以 `team_tasks` 的 SQL 住 `db/team_tasks/`。

## 7. 内置阵容（`team/seed`）

启动时**只在缺失时**落盘（不覆盖、失败不阻塞启动）：四个角色（主控 / 编程专家 / 设计专家 /
审查专家）+ 一支「设计工作流」团队（主控为队长，工作流写在主控的任务书里：
设计 → 实现 → 审查 → 有 blocking 缺陷回到实现，最多 3 轮 → 交付）。

## 8. 端点

- `GET /api/teams[?session_id=]` → `{ root, selected, teams[] }`（带会话时含 `locked`）
- `POST /api/teams/select` → `{ selected }`（不存在 400、已开始 409）
- `PUT /api/teams/:id` → 保存（校验不过 400）
- `DELETE /api/teams/:id` → 只删 `team.json`，不动角色目录
- `GET /api/sessions/:id/team` → `{ team, is_lead, members[], tasks[] }`

## 9. 历史

- 2026-11-26：首版落地。数据面随 `SCHEMA_VERSION 8 → 9` 就地迁移（见 `DESIGN-db-upgrade.md`）。
