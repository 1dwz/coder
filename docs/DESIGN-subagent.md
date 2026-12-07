# 子代理分发与执行（实验性）

「子代理」= 把一件自包含的活派给**另一个会话**里的一个普通任务，自己继续干别的，
或者有界地等它的结论。本文只写**现在是什么样、为什么这样**；规则性约束在
[`../.coder/rules/`](../.coder/rules/) 与根 [`AGENTS.md`](../AGENTS.md)。

代码落点：`crates/app/src/subagent.rs`（工具与回注）、`crates/app/src/db/subagent.rs`
（持久层投影与交付认领）、`crates/app/src/routes/runs.rs::session_subagents`（读数端点）、
`frontend/src/features/panels/Panels.tsx`（右栏「子代理」块）。

## 1. 形态：子代理就是「独立会话里的一个普通 run」

| 事实 | 存在哪里 |
|---|---|
| 子代理是一个会话 | `sessions.parent_session_id` 回指派发者；`team_id` 保持 `NULL`（不复用已删除的团队编排标记） |
| 子代理的任务 | `runs` 里一行，与主任务同形 |
| 子代理的执行 | `RunManager::spawn_run` 登记的回调（实现是 `agent::spawn_run`，带 panic 兜底） |
| 子代理的终态 | `runs.status`，终态摘要沿用 `finish_run`（`run_events` 恒为 1 行 outcome） |

因此它**没有**第二套生命周期：panic 收尾、`done` 的两个来源、取消语义、
`idx_runs_one_active` 的会话级约束全部复用。`subagent` 模块自己不派发 execution，
也不写 `runs.status`。

**为什么必须给它一个独立会话**：`runs` 上有部分唯一索引 `idx_runs_one_active`
（每会话至多一个活跃 run）。同一会话里再开一个 run 会被数据库直接拒绝——这不是设计
偏好，是约束。副作用是子代理天然有独立的历史与上下文（它看不到父会话的对话）。

## 2. 两个工具

| 工具 | 作用 | 立刻返回什么 |
|---|---|---|
| `dispatch_subagent` | 建子会话 + **绑定身份** + 建 run + 派发 | `subagent: {session_id, run_id, title, status}` |
| `wait_subagent` | 有界等待（默认 120 秒，上限 900 秒） | 终态 → 结论正文；未结束 → `running: true` + 进展读数 |

## 2.1 可选参数 `role`（2026-12）

`dispatch_subagent(role="reviewer")` 让子代理以**指定角色**跑：入口角色只有 `worker`（缺省）
与 `orchestrator`，专业角色（`architect` / `reviewer` / `researcher`）**只能**这样进入。

- **校验走 `roles::exists`**（含非入口），与设置页的 `selectable_id`（只收入口）是两套——
  混成一套两边都错：要么专业角色出现在新建会话下拉里，要么派发被拒。
- **未知 id 不静默回落**：返回 `ok:false` 并列出可选 id。回落会变成「我派给了 reviewer，
  实际是 worker」，两边都看不出异常。
- **缺省 = `worker`，不继承父会话角色**：继承会让「编排者派出的子代理也自以为在编排」，
  而深度上限只拦得住第二轮。
- **写入时机在建 run 之前**：绑定失败就不建任务（否则会留下一个 pending run，重启后被
  恢复调度捡起时会以全局默认身份跑）。`worker` 存空串 = 「明确用内置默认、不跟随全局变化」
  （`session_roles` 的三种状态之一），与「没有绑定行」不同。
- 写入副作用在**调用方**（`subagent::dispatch`），不塞进 `Db::create_subagent_session`：
  `db` 是基础层，让它去调 `session_roles`（领域层）会把拓扑反过来。
- **清单住 `<capabilities>`**（「可派发的角色」段，每行给 id），注入判据与工具下发同源
  （`can_dispatch` + `dispatch_subagent` 的工具门），子代理会话不列——它不能再派。

`wait_subagent` 的 `subagent` 参数**会话 id 与 run id 都认**：模型手上可能只有其中一个，
在两个键之间让它猜是白丢一轮。两者都必须属于调用方会话——否则一个会话就能读到别人的
子代理结论。

等待超时**不是失败**：它返回 `ok: true` + `running: true`，与 `wait_task` 同一语义
（把控制权交回模型，而不是诱导它原地重试）。

## 3. 四个出口，结论只交付一次

| 出口 | 触发者 | 谁看到 |
|---|---|---|
| `wait_subagent` 的工具结果 | 模型主动等 | 父任务上下文 |
| 终态回注（`messages.kind = subagent_result`） | 子代理跑完、没人等 | 父会话历史（`notice` 折叠卡，标签「子代理交付」） |
| 维护轮自愈（`subagent::heal_undelivered`，每 `MAINTENANCE_INTERVAL_SECS`） | 终态了但前两个出口都没跑过 | 父会话历史（同上一条形态） |
| 右栏「子代理」块 | 用户 | 只读投影，**不参与交付** |

前两者**只能发生一个**。裁定在库里：`Db::claim_subagent_delivery` 是对
`settings`（键 `subagent_delivery:<child_run_id>`）的一次原子 `INSERT OR IGNORE`，
主键冲突即已被别人认领。

第三行不是冗余：写终态的路径有六条，而回注只挂在 `agent::finalize_run` 一处。panic 兜底、
首轮 user 消息落库失败、重启恢复的 `cancelled`/`interrupted`、无活跃 entry 的取消、
`spawn_run` 回调未登记——这五条会绕开回注，子代理结论**静默丢掉**（没消息、没日志）。
所以「终态 + 无交付认领」被当成一份待办清单交给维护轮补齐（`Db::undelivered_subagent_runs`，
单轮 `HEAL_BATCH` 条）。自愈窗口必须与标记保留窗口**同值**：窗口更宽时标记回收后会把同一条
结论再交付一遍。

**为什么裁定不进内存**：本仓每次部署都会重启进程，内存标记一重启就清零，症状是同一份
结论在历史里出现两遍——而两边都不报错。标记的回收走周期维护
（`prune_subagent_delivery_on`，窗口 24 小时）：删早了第二次交付就会成功。

回注本身复用 `background_inject::inject`：会话有活跃 run 就并入它（`request_input`），
空闲就先落消息、再建 run 并派发。**判据只有一条**，两条回注路径（后台任务 / 子代理）
共用同一份实现。

**交付文案里的「结论」有两个来源，顺序固定**：先取子代理的**结论卡**
（`finish_task` 的 `blocks`，由 `render_finish_blocks` 渲染成纯文本），没有再退到它最后一条
assistant 正文。为什么必须这样（2026-12 真实任务实测）：子代理常常建完东西**直接
`finish_task` 交付、不写正文**，只搬正文时父代理拿到一句「没有正文结论」，只好自己把
产物再核一遍——而那份交付物一直躺在库里。

## 4. 上限

| 项 | 值 | 常量 |
|---|---|---|
| 每个父会话同时在跑的子代理 | 4 | `subagent::MAX_CHILDREN` |
| 深度 | 1（子代理不得再派） | `subagent::MAX_DEPTH` |
| 任务正文 | 8000 字节 | `subagent::MAX_TASK_BYTES` |
| 等待 | 默认 120 秒 / 上限 900 秒 | `subagent::WAIT_DEFAULT_SECS` / `WAIT_MAX_SECS` |

深度同时由两侧把守：**下发侧**（`tool_assembly::append_subagent_defs` 不给子代理会话
追加这两个工具，判据 `subagent::can_dispatch`）与**执行侧**（`dispatch` 读
`ToolContext::subagent_depth`）。两层都要有：只拦执行会让模型看到并反复尝试一个注定被拒
的工具，只拦下发挡不住模型幻觉出的调用。

## 5. 服务端读数：`GET /api/sessions/:id/subagents`

载荷全部由服务端算：`status` 取 `runs.status`、`title` 取 `sessions.title`、
`summary` 取子会话最后一条 assistant 正文（**只有终态才给**，运行中给 `null`——那是过程稿）、
`active` 是正在跑的条数。前端只做投影。

`GET /api/sessions` 现在也带回子代理会话（`parent_session_id` 非空），判据是
`parent_session_id IS NULL OR team_id IS NULL`：
- 不带回它们，点开子代理会话时 cwd / 存在性读数会退化成「会话不存在」——把一条真会话
  说成不存在；
- 侧栏按 `parent_session_id` 把顶层项过滤出来（`workspaceModel::groupByWorkspace`），
  缩进与过滤是**呈现**决定，数据层不做取舍。

## 6. 前端三处呈现

| 位置 | 内容 |
|---|---|
| 右栏「子代理」块 | 标题（可点开子会话）+ 状态词 + 相位 + 「停止」（真调 `/api/runs/:id/cancel`）+ 结论折叠 |
| 回注消息 | `kind=subagent_result` → `notice` 折叠卡，标签「子代理交付」（不是用户气泡） |
| 工具行 | `dispatch_subagent` / `wait_subagent` 的专属展示器（`toolview/presenters/protocol.ts`） |

运行中的子代理**不展示结论**（即使载荷里带了正文）——把过程稿当结论会让用户以为它做完了。

**删派发者会话会一并删掉它的子代理会话**（`Db::delete_session`）。子代理会话不进侧栏，
用户没有单独的删除入口；父会话被删后它们会变成「既看不见也删不掉」的孤儿，库只涨不缩。
同一步还必须**取消子代理会话里的 run**（`routes/sessions.rs::delete_session` 逐个
`cancel_session_runs`）：`cancel_session_runs` 只按 `entry.session_id` 匹配，不逐个取消
就会出现「父会话删了、子代理继续改文件」，而它的停止入口已经随父会话消失。
深度上限是 1，所以级联只做一层。

## 7. 已知边界（刻意不做）

- **没有子代理间的通信**：它们互相看不到，只能各自向派发者汇报。
- **不指定 cwd**：子代理与父代理在同一个工作区（允许模型指定别的目录等于给它一个越出
  授权的写入面）。
- **没有提问通道**：子代理的 `ToolContext.ask` 为 `None`，`ask_user_question` 会立刻
  如实拒绝——需要用户拍板的事必须留在父会话里做。
- **没有开关**：工具恒下发（并发与深度上限是硬的）。做成设置项需要设置页、写回路径与
  门禁三处同步，当前收益不抵这份复杂度；需要关掉它时应当整体移除该能力而不是留一个开关。
- **不做结构化结论的**再加工**：父会话拿到的是**结论卡的纯文本渲染**（`render_finish_blocks`）
  ＋「去哪看全文」，不是原始 JSON。子代理的卡片本身留在它自己的会话里，不重复搬一份结构化载荷
  ——同一张卡在父会话里被重新渲染一次，样式与判据都会多出一份实现。
