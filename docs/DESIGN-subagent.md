# 队友分发与执行

「队友」= 一个**常驻的独立会话 + 固定角色**。申请一次后可以反复派活；每次派活都是这个
子会话里的一个普通 run，跑完不会消失，**同一件事**的后续指令按它自己的历史继续。
**续接只限同一件事**：新任务与旧队友做过的任务无关时不能 `assign_task` 续接，
必须 `request_teammate` 新建一个干净队友。

本文只写**现在是什么样、为什么这样**；规则性约束在
[`../.coder/rules/`](../.coder/rules/) 与根 [`AGENTS.md`](../AGENTS.md)。

代码落点：`crates/app/src/engine/subagent.rs`（工具与生命周期）、
`crates/app/src/engine/subagent/report.rs`（名册与交付文案）、`crates/app/src/platform/db/subagent.rs`
（持久层投影、序号与交付认领）、`crates/app/src/api/routes/runs.rs::session_subagents`（读数端点）、
 `frontend/src/features/panels/Aside.tsx`（右栏「队友」块）。

## 1. 形态：队友就是「独立会话 + 普通 run」

| 事实 | 存在哪里 |
|---|---|
| 队友是一个会话 | `sessions.parent_session_id` 回指父会话；`sessions.title` 是自动名（`general-purpose-0001`） |
| 队友的角色 | `session_roles` 的会话绑定（申请时固定，续接不改变） |
| 每次任务 | `runs` 里一行，与主任务同形 |
| 执行 | `RunManager::spawn_run` 登记的回调（实现是 `engine::agent::spawn_run`，带 panic 兜底） |
| 终态 | `runs.status`，终态摘要沿用 `finish_run`（`run_events` 恒为 1 行 outcome） |

因此队友**没有**第二套生命周期：panic 收尾、`done` 的两个来源、取消语义、
`idx_runs_one_active` 的会话级约束全部复用。

**为什么必须给它一个独立会话**：`runs` 上有部分唯一索引 `idx_runs_one_active`
（每会话至多一个活跃 run）。同一会话里再开一个 run 会被数据库直接拒绝——这不是设计
偏好，是约束。副作用是队友天然有独立的历史与上下文（它看不到父会话的对话）。

**续接为什么能承接上下文**：续接只是用同一个 `session_id` 再建一个 run；
`run_loop` 每轮从 `load_history` 重建该会话的消息，所以上一轮的任务、工具结果、结论与
压缩摘要都在。角色绑定在首条消息后锁定，续接不会换身份。

## 2. 六个工具

| 工具 | 作用 | 立刻返回什么 |
|---|---|---|
| `request_teammate(role?, task?, name?)` | 申请队友（省略 `role` 缺省 `general-purpose`）；`task` 可选，带则同时派第一件活 | `teammate: {name, session_id, role, status, run_id, can_spawn}` |
| `assign_task(teammate, task, insert?)` | 给已有队友派同一件事的续接 / 补充；**新任务无关时改用 `request_teammate` 新建队友**；`insert=true` 改成**插话**（见 §2.1） | 同上（同一个 `teammate` 对象）；忙时 `ok:false, busy:true`（`teammate.run_id` 与 `teammate.status` 一定是真值，不是 `null`） |
| `wait_teammate(teammate?, timeout_secs?, full?)` | 有界等待（默认 600 秒，上限 1800 秒）；省略 `teammate`（或 `any` / `*`，且没有同名队友）= 等**任意一个**队友：谁先到终态就立即返回谁，不等全部完成。只认**本次等待开始之后完成**的终态（等待期间完成、已被回注认领的也返回，`already_delivered:true` 重读）；调用前早已结束的不重复返回。**首次交付（`delivered:true`）总是给全文、不截断**；正文超过 4000 字（`SUMMARY_MAX_CHARS`）时末尾附落盘路径；`full=true` 只影响「已交付过」那一档的重读 | `{ok, has_result, delivered, output, teammate: {name, session_id, run_id, status}}`；还在跑另带 `running:true, waited_secs`（任意队友模式另带 `teammates[]`）；此前已交付过则 `already_delivered:true, delivered:false`（`output` 默认只给一行摘要 + 总字数 + 取全文的调用形状，不再重复正文；`full=true` 显式重读给全文）；被运行中插入打断时提前返回 `ok:true, interrupted:true`（不是失败） |
| `get_teammate_transcript(teammate, run_id?, max_lines?)` | 只读：看队友的**过程**（指令、每次工具调用与结果、正文），不改任何状态 | `{ok, has_result, output, teammate, lines, truncated}` |
| `list_teammates(include_summary?)` | 名册：名字、角色、状态、run id、上限 | `{teammates[], active, limits}` |
| `dismiss_teammate(teammate, force?)` | 删除队友与全部历史；运行中要 `force` | `{ok, deleted, has_result, output, last_result, teammate}` 或 `{busy:true, run_id}` |

六个工具只在**主会话**且角色 `team_tools: true` 时下发（内置只有 `coder`；`engine::subagent::can_dispatch` + `tools::assembly::append_subagent_defs`）；
队友会话拿不到它们，执行侧还有 `MAX_DEPTH` 深度闸门。

**等待可被运行中插入立即打断**：模型正阻塞在 `wait_teammate`（含省略 `teammate` 的「等任意一个」）
时，用户往本任务插入一条消息（`Ctrl+Enter` / 「插入」按钮 / 队列条「立刻插入」；父代理
`assign_task(insert=true)` 插话同理）会立即打断这次等待——`wait_teammate` 提前返回
`{ok: true, interrupted: true, …}`（**不是失败**），主循环回到轮边界把插入的消息注入上下文，
模型马上处理。**队友继续跑**（被打断的只是等待，不是队友的 run），结论仍按库内认领
exactly-once 交付（`wait_teammate` 重读或终态回注，§5）。`background_wait` 同样可被打断
（后台任务继续运行）；后台任务结束 / 队友结论的自动回注（`kind=background_task` /
`subagent_result`）**不**打断等待；`run_command`、`ask_user_question`、MCP / 插件调用不打断。

六条容易误读的契约细节：

- **`teammate.can_spawn` 恒为 `false`，主语是那个队友**：它指的是「这个队友不能再带队」
  （队友会话在装配阶段就少了这六个定义），**不是**「调用方没有权限」。`request_teammate`
  本身只可能在能带队的会话里成功，所以顶层不再回这个字段——把 `false` 读成「这次申请被拒」
  会让调用方去重试一个结构上不可能成功的请求。
- **过程渲染是逐行文本**：首行 `[队友过程] 名字（会话 id，任务 run，状态 s）`，其后是
  `▶ 指令` / `→ 工具` / `← 结果` / `💬 正文` 四类行。`lines` 是**本次给出的行数**（与正文行数
  通常相等），窗口里还有更早的行没给时 `truncated: true`——展示器据此把「没读完」与
  「没内容」分开说，两个读数不能互相兼职。
- **名册的 `summary` 在工具侧只给一行（≤120 字符）**，`include_summary=true` 给 ≤4000 字的
  版本：名册回答的是「谁在、谁忙」，一次塞满全文会让它吃掉整段上下文。服务端读数端点（§6）
  每行最多 4000 字（结论卡截头一次 / 正文截尾一次）；工具侧只多一层「折行 + 120」。
- **结论只认本轮 run 窗口**：`Db::subagent_summary` / `Db::last_tool_result` 都带 `run_id` 参数，
  按 `run_transcript_rows` 同一窗口过滤（起点 `runs.user_message_id`、终点下一 run、
  `superseded_by IS NULL`）。四个出口（`on_child_finished` / `wait::deliver` / `report::list` /
  `dismiss`）都传本轮 `run_id`：续接过的队友第二轮若无产出，不得把上一轮结论当本轮交付。
- **`dismiss_teammate` 的 `output` 里已经写着删前最后一份结论**，`last_result` 是同一份文本的
  机读副本（配合 `has_result`）。展示器只画一条正文出口（`output`）：两段都铺上去，
  用户会看到同一份结论两遍。
- **续接只限同一件事**：`assign_task` 把新指令追加进既有子会话，队友按自己的历史继续——
  这只有在「同一件事」的返工、补充、澄清时才成立。新任务与旧队友做过的任务无关时必须
  `request_teammate` 新建队友：旧上下文（上一件事的报告与工具记录）会白白占 token、拖慢判断，
  还可能把上一轮的旧结论当成新任务的交付（2026-12-28 实测事故：`prompt-auditor` 的审计子会话
  被续接成了外部调研）。提示词与工具描述里这条是硬要求（`base/subagents.md`、
  `defs.rs`），护栏是 `prompt::builtin::tests::跨任务不得续接旧队友的判据随内置正文下发`
  与 `engine::subagent::tests::gates::队友工具描述要求续接前先判断同源`。

### 2.1 运行中插话（`assign_task(insert=true)`）

队友正在跑时有两种送话方式，语义完全不同，不能合并：

| 方式 | 效果 | 什么时候用 |
|---|---|---|
| `assign_task(teammate, task)` | 忙时 `ok:false, busy:true`，不写入任何东西 | 要它做**同一件事**的新一轮：等这一轮结束再派（无关新任务改用 `request_teammate` 新建队友） |
| `assign_task(teammate, task, insert=true)` | 把 task **并进它当前那一轮**，在下一个轮次边界生效 | 它跑偏了要补一句约束、或补一个它现在就需要确定的值 |

契约要点：

- **判据是内存里的活跃 entry**（`RunManager::active_run_for_session`），不是 `runs.status`：
  输入要被消费，必须有主循环在轮边界排空 inbox；`pending` 的 run 没有 entry，插进去没人读，
  而库里看起来「有活跃 run」。
- **不新建 run、不参与交付认领**：这一轮的终态出口与结论归属一概不变（`claim_subagent_delivery`
  不在这条路径上）。
- 三条失败路径都必须**如实报失败**并给出路：队友没在跑（`inserted:false` + 「去掉 insert
  直接派活」）、判活跃与落库之间那一轮刚好收尾（`Ok(None)` →「这段话没有被写入」）、
  待注入队列满（`InputFull`，别重发同一段）。
- 落库的 `kind` 是 `input`：插进来的话在队友会话里渲染成「↩ 任务执行中插入」，与用户自己
  补入的那句同形——这是「执行中插入」这一事实，不是「谁说的」。
- 插话是**主会话模型的工具调用**（`assign_task(insert=true)`），不是用户界面入口：
  用户没有「往队友里插话」的框——那是主输入框的事，而它只作用于当前打开的会话。
  插话对用户可见的只有两处：工具卡上的「插话 / 已插入」，以及队友会话里那条
  「↩ 任务执行中插入」消息（消息 `kind` 是 `input`，与用户自己的补入同形）。

## 3. 名字与上限

- 自动名：`<role>-0001`，例如 `general-purpose-0001`。
- **`name` 是别名，不是身份**：可以带上自己的名字，但只有满足全部约束才被接受——
  ① 2~24 字符、只用 `[a-z0-9_-]`；② **不能长得像自动名**（`<role>-<四位序号>` 这种形态
  一律拒）。第二条不是洁癖：旧上下文里的 `general-purpose-0001` 是一个已经指向过某个队友的句柄，
  允许别人再叫这个名字，就等于让同一个名字同时指两个队友，而两边的历史都不会报错。
- 序号按**父会话 + 角色**存在 `settings`（`team_seq:<parent>:<role>`），单调递增；
  删除后不复用——旧上下文里的 `general-purpose-0001` 不会突然指向新队友。
- **会话组 9**（`Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP`）：同一会话组（父 + 全部队友）同时最多 9 个
  `pending`/`running` 的 run（父会话自己占一条），**先于**下面的队友上限判定。
- **并发 8**（`MAX_ACTIVE_TEAMMATES`）：所有子会话里 `pending`/`running` 的 run 总数。
- **名册 16**（`MAX_TEAMMATES`）：含空闲；`dismiss_teammate` 回收。
- 队友忙时 `assign_task` 直接拒绝并返回当前 `run_id`；不做任务队列（一期）。
  要往**正在跑的那一轮**里送话用 `assign_task(insert=true)`（§2.1）——那不是排队，
  也不新开一轮。

## 4. 角色参数（`request_teammate(role=…)`）

- 内置角色池只剩两个：`coder`（唯一入口、默认；`dispatchable: false`、`team_tools: true`、
  `tools=read, edit, command, mcp, ask`）与 `general-purpose`（非入口；`dispatchable: true`、
  `team_tools: false`、`tools=read, edit, command, mcp`）。`request_teammate` 省略 `role` 时
  缺省派 `general-purpose`。用户角色（`<数据目录>/Agents/*.md`）恒为入口角色；
  领域专用角色（ahk / python / 提示词工程）不内置，用户可在 `Agents/` 下按需添加。
- **「存在」不等于「能当队友」**：能否派发是角色文件 frontmatter 的 `dispatchable`（缺省 **false**，
  只有显式 `true` 才可派发；唯一解析实现 `roles::dispatchable_of`）。内置 `coder` 与没写
  `dispatchable: true` 的用户角色都不可派——队友会话不下发队友工具、也没有提问通道，
  派下去只会产出一份没人执行的计划。`<capabilities>` 的角色清单只取
  `roles::dispatchable()`，与派发校验同源。入口可选与可派发**互不蕴含**：内置 `coder`
  能选不能派，`general-purpose` 能派不能选。
- **能力组随角色走**：`tools`（`read` / `edit` / `command` / `mcp` / `ask`，取代旧 `groups`，
  旧键不再解析）在装配期裁剪工作区工具与提问，执行期再拒一次；键缺省 = 不限制，显式空 =
  没有工作区工具。宿主内在工具（`finish_task` / `todo_write` / 目标）不受影响；队友六工具
  由 `team_tools` 单独控制（缺省 false，显式 true 才下发；内置只有 `coder` 为 true）。
  `ask_user_question` 属于 `ask` 组。
- **三套校验分开**：`roles::find` 管「id 存不存在」（无解析层别名）；
  `roles::dispatchable`（读角色文件 frontmatter）管「能不能派成队友」；设置页的
  `roles::selectable_id`（只收入口）管「能不能选成会话身份」。任意两条混成一套两边都错：
  要么非入口角色出现在下拉里，要么派发被拒（清单成空承诺），要么把不可派发的角色列进清单
  叫模型白跑一轮。
- **未知 id 与不可派发都不静默回落**：返回 `ok:false`；未知 id 列出全部 id，不可派发列出
  **可派发**的 id 加替代动作。回落会变成「我申请了某个角色，实际却以另一个身份跑」，两边都看不出异常。
- 角色绑定在建 run 之前写入（`general-purpose` 也显式绑定，不跟随全局默认变化）；
  失败就不建任务（否则会留下一个 pending run，重启后被恢复调度捡起时会以全局默认身份跑）。
- **角色的 `model`（可选，队友专用）**：frontmatter 的可选 `model` 键（`Role.model`；解析唯一
  实现 `roles::model_of`，`role_at` 与 `builtin_roles` 共用）。`request_teammate` **建子会话之前**
  校验：对模型列表精确匹配（大小写敏感）且可用（Base URL 非空）；不在列表 / 已停用直接 `ok:false`
  并列出可用模型名（不建空会话、不静默回落）。合法则写进该子会话的 `session_models`。
  **模型 / 思考等级对无条目的队友会话读时回落父会话**（`settings::resolve_model` /
  `thinking_plan_for`，只回落一层、不写快照）：有效优先级 = 子会话显式绑定（含 `role.model`
  写入的那一层）> 父会话读时回落 > 全局默认。

### 4.1 什么信号让模型真的去派

工具存在、清单也列出，模型仍然会一个人干到底——这不是能力问题，是指令形态问题。三处载体
各有分工，改一处不能替代另一处：

| 载体 | 段 | 回答什么 |
|---|---|---|
| 基础规则 `crates/app/src/prompt/rules/builtin/base/subagents.md` 的「Team gate: write the decision before you touch the workspace」与「队友协议」 | base（任何角色都在场） | **什么时候派、怎么走完整个协议**：Team gate 只约束工具含 `request_teammate` 且具备 `edit` 或 `command` 的会话；只读会话（无 `edit`/`command`）豁免、按自身读取回答、M1 只读上限不适用，只读角色确需派仍先写判定行。可见回复首行写固定记号 `组队判定：` 的中文模板判定行（`组队判定：派 — 角色：一句分工` / `组队判定：不派 — 类别：一句理由`，改判 `组队判定（改判）：派 — 角色：一句分工`）；闭合最小活类别 M1/M2/M3/U；超限改判；终局留痕。「队友协议」五节（创建 / 分配 / 下发 / 收集 / 删除）给出决策与顺序，参数细节与上限数字留给工具描述；输出契约唯一留 base |
| `crates/app/src/prompt/builtin/Default.md`「双模式运行规则」 | role（可被角色文件整份替换） | **默认动作与节奏**：先判定再动手，派完接着干自己那部分 |
| `<capabilities>` 的「可派发的角色」清单 | capabilities（只对能派发的会话注入） | **派谁**：每行的 id + 一句话适用场景 |

三条实测出来的教训：

- **门槛式措辞等于默认关闭。** 旧正文写「仅当任务明确需要…时才按需派发队友」，而那句话的
  自我评估永远为假：任何任务都能说成「我自己也能做」。判据必须写成「满足任一即派」的清单，
  并把「不派」也变成需要说明的决定，而不是无标记的默认值。
- **最大的心理障碍是「等它 = 阻塞」。** 派发是异步的（结论回注、超时不是失败），但这层机制
  不写进 base 与 role，模型会把它当成同步调用从而不敢派。`wait_teammate` 的 tool description
  只说工具怎么返回，改不了这个判断。
- **正文提到的角色必须真能派。** `Default.md` 曾写「多写域并行拆解（`orchestrator`）」，而
  `orchestrator` 当时是入口角色、`dispatchable: false`（2026-12-31 起连同其余旧内置角色已删）——
  模型照正文派一次就拿到报错，之后往往不再尝试，现象就是「几乎不主动申请队友，一个人苦干」。护栏住
  `crates/app/src/prompt/roles/tests.rs` 的「内置正文提到的角色必须真能派发」用例：正文里反引号包裹的
  token 若等于某个不可派发角色 id，同一行必须写明它不可派发（已做反向对照，改回
  不可派发角色即红并点名行号）。
- **2026-12-28：把措辞升级成「时刻 + 可见产物 + 举证责任」。** 前一轮改成「满足任一即派」后问题仍复现——
  判定依旧只发生在脑子里。现在：第一次调用工作区工具**之前**必须在可见回复第一行写固定记号
  `组队判定：` 的判定行（`派 — 角色：一句分工` / `不派 — 类别：一句理由`）；只有 M1 单点查询 /
  M2 单点改动 / M3 单条命令 / U 操作者豁免四类可写不派（可数上限）；超限写
  `组队判定（改判）：派 — …`；全程无队友参与时最终交付末行复述同一条 `不派` 行。记号常量
  `prompt::builtin::TEAM_GATE_MARKER` 供 `prompt::system` 的 roles_section 导语与 `request_teammate`
  的 description 共用；护栏 `prompt::builtin::tests::{组队判定记号同源,最小活类别码只在base子代理标准出现,旧逃生口措辞不得回潮}`
  与 `engine::subagent::tests::gates::请求队友工具描述要求先写组队判定`。
- **2026-12-28 第二轮收敛。** gate 只约束工具含 `request_teammate` 且具备 `edit` 或 `command` 的会话：
  只读会话（无 `edit`/`command`）豁免、按自身读取回答、M1 只读上限不适用；只读角色确需派仍先写判定行；
  判定行模板统一中文（`组队判定：派 — 角色：一句分工`
  / `组队判定：不派 — 类别：一句理由`，改判 `组队判定（改判）：派 — 角色：一句分工`）。`base/subagents.md`
  当时订正了入口角色事实（2026-12-31 起内置池只剩 `coder` + `general-purpose`，旧六个内置角色全删），队友机制
  压成 4 条不变量（细节归工具描述），输出契约只留 base（四要素报告 + 不自包含说「见上文」）。`mechanism.md`
  反斜杠全改 `/`、AGENTS 段落与同名覆盖回指 base、`GET /api/rules` 注明「由操作者查看」，并纳入无红线测试；
  护栏同步（G6 追加「结论放最后一段」「结论置于最后一段」，知识库落点断言移到 `MECHANISM`）。
  `roles_section` 导语用中文完整模板并补只读豁免括注；技能清单省略提示
  写明 `name` 取 frontmatter、全局层 `<数据目录>/skills` 可被 `skills_dir` 整体覆盖。
- **2027-01-02：把队友协议写全（创建 / 分配 / 下发 / 收集 / 删除）。** 之前 base 只有 Team gate
  与 4 条不变量：怎么创建（`role` 填 id 还是名称、缺省派什么、`name` 别名的约束）、什么时候该
  `dismiss_teammate`、`insert=true` 是插话不是新任务——全散在六个工具 description 里。
  `base/subagents.md` 新增「队友协议」一节（五个 `####` 小节：创建 / 分配 / 下发 / 收集 / 删除，
  加 3 条不变量；上限数字仍归工具描述），`dismiss_teammate` 的 description 补「该删 / 不该删」，
  `Default.md` §2 补「结论已拿到且不再续接的旧队友用 `dismiss_teammate` 回收名册」。
  护栏：`prompt::builtin::tests::队友协议五环节齐备并钉住关键判据`（五节齐备 + 顺序 + 负锚点
  不得回到 `only when the teammate is no longer needed`）与
  `engine::subagent::tests::gates::删除队友工具描述写明时机与前提`。

## 5. 结论交付与自愈

| 出口 | 触发者 | 谁看到 |
|---|---|---|
| `wait_teammate` 的工具结果 | 模型主动等 | 父任务上下文 |
| 终态回注（`messages.kind = subagent_result`） | 队友跑完、未被 `wait_teammate` 认领（父会话有活跃 run 时并入待注入队列，空闲时落消息并开新轮） | 父会话历史（当前前端渲染为 `NoticeRow` 折叠卡，标签「子代理交付」；在活跃 run 里还没到轮次边界时显示「待生效」） |
| 维护轮自愈（`engine::subagent::heal_undelivered`） | 终态了但前两个出口都没跑过 | 父会话历史 |
| 右栏「队友」块 | 用户 | 只读投影，**不参与交付** |

前两者**只能发生一个**。裁定在库里：`Db::claim_subagent_delivery` 是对
`settings`（键 `subagent_delivery:<child_run_id>`）的一次原子 `INSERT OR IGNORE`。
每一轮 run 都有自己的认领键，所以续接不会吞掉上一轮结论，也不会重复交付。

**`already_delivered` 不等于「这次没有结论」**：认领键约束的是**交付**，不是**重读**。
但正文不许重复（2026-12 复盘 P2-4：`[队友结束]` 回注消息 + wait 的 already_delivered 全文 =
长文双倍 token）：这一档（`has_result:true` / `already_delivered:true` / `delivered:false`）
默认只回一行摘要（≤120 字符）+ 总字数 + `wait_teammate(teammate=<run_id>, full=true)` 的
取全文形状；`full=true` 是显式重读，照给全文。把它做成空壳会让「重读」变成不可能，
而「重复交付」与「重复阅读」是两件事——前端也必须让这一档的展开体与正常交付同形。

**结论不截断，长文另落盘**（2026-12 复盘 P0-2 的最终修法）：`wait_teammate` 首次交付、终态回注、
`dismiss` 的 `last_result` 三处共用 `render_result_text`，正文一律全文；只有正文超过
`SUMMARY_MAX_CHARS`（4000 字）时把整份渲染文本经
`tools::spill::write_full(…, "teammate_conclusion")` 落盘，并在末尾附
「完整原文已落盘：<path>；用 read_file 分段读，或 search_code 定位」；落盘失败如实写
「落盘失败，以上即全部内容」。`full=true` 只在「已交付过」那一档是显式重读全文，首次交付
不受它影响。

**`dismiss_teammate` 无论队友是否活跃都先终止它的后台任务**：后台任务生命周期独立于 run，
空闲队友也可能还挂着跑着的后台任务（原来只在 active 分支杀）。

写终态的路径有六条，而回注只挂在 `engine::agent::finalize_run` 一处；其余五条会绕开回注。
所以「终态 + 无交付认领」被当成一份待办清单交给维护轮补齐
（`Db::undelivered_subagent_runs`，单轮 `HEAL_BATCH` 条）。自愈窗口必须与标记保留窗口
**同值**。

**交付文案里的「结论」有两个来源，顺序固定**：先取结论卡（`finish_task` 的 `blocks`，
由 `engine/subagent/report.rs::render_finish_blocks` 渲染成纯文本），没有再退到最后一条 assistant
正文。队友常建完东西直接 `finish_task`、不写正文，只搬正文会让父代理自己再核一遍。

## 6. 服务端读数：`GET /api/sessions/:id/subagents`

载荷全部由服务端算：`status` 取 `runs.status`、`name` 取 `sessions.title`（如
`coder-0001`）、`role` 取该会话的角色绑定、`summary` 取**这一轮**（`brief` 的 run id）的结论
（**只有终态才给**，运行中给 `null`——那是过程稿）、`error` 取该轮 `runs.error`（非空才给，
否则 `null`；读库失败降级 `null` 并 warn）、`active` 是正在跑的条数。
`limits` 给 `max_active` / `max_teammates` / `max_depth`。前端只做投影。

`summary` 最多 ≤4000 字（`SUMMARY_MAX_CHARS`）：结论卡优先，`clip_chars` 截头**一次**；没有卡才
退回该轮最后一条 assistant 正文，`tail_chars` 截尾**一次**（修了此前两分支共用一次 clip 的双截断）。
`list_teammates` 工具侧再把它折成一行 ≤120 字符（`LIST_SUMMARY_MAX_CHARS`），`include_summary=true`
才给 ≤4000 字的同一份——浏览器与模型读同一份投影，只是模型侧多做一层折行。

`GET /api/sessions` 也带回队友会话（`parent_session_id` 非空）；侧栏按它过滤顶层项，
缩进与过滤是**呈现**决定。

## 7. 前端呈现

| 位置 | 内容 |
|---|---|
| 右栏「队友」块 | `Aside.tsx`：名字（点开子会话）+ 中文状态徽标（`src/text/teammate.ts` 的 `teamStatusLabel` / `teamStatusTone`，右栏与工具卡共用）+ 停止（`pending`/`running` 且有 `run_id` → `api.cancel`，重拉名册看真实终态）/ 删除（`api.deleteSession`，3 秒内二次点击确认，与侧栏删会话同口径）+ 终态 `summary` 可展开（`<details>`）+ `status=error` 行显示失败原因（`error` 字段）；纯函数投影在 `features/panels/teammate-row.ts`（门禁 `gates/teammate-row.test.mjs`） |
| 顶栏（子会话） | `App.tsx`：会话有 `parent_session_id` 时显示「队友会话」徽标 +「返回父会话」按钮 |
| 回注消息 | `kind=subagent_result` → `NoticeRow` 折叠卡，标签「子代理交付」（不是用户气泡） |
| 工具行 | 当前前端 `frontend/src/features/chat/ToolCard.tsx` 按后端下发的 `view` 通用渲染；队友视图的映射在 `features/chat/tool-team.ts`（状态映射从 `src/text/teammate.ts` 复出；旧树的专用展示器与 `assign_task(insert=true)` 的「插话」专用文案已随 2026-12 重写删除） |

旧树过程卡（`get_teammate_transcript`）的折叠行给「**多少行 + 那个队友什么状态**」，展开体是
过程正文；被截断时读数里会有「· 已截断」。这三件事都取自载荷（`lines` / `truncated` /
`teammate.status`），不在前端自己数：`lines` 是本次给了几行，`truncated` 才是「还有没给的」
——两者互换就会把一份未读完的过程说成完整。当前前端没有这套过程卡展示器（仅通用 `ToolCard`），
`get_teammate_transcript` 的工具结果原文仍可见。

运行中的队友不展示结论（`summary` 为 `null`）；终态行才可展开摘要。删除走 `DELETE /api/sessions/:id`
（`api.deleteSession`），服务端先取消活跃 run、终止该会话的后台任务、再级联删除，并即时剔除
父/子会话的 `session_models` / `session_thinking` / `session_roles` 残留。

**删父会话会一并删掉它的队友会话**（`Db::delete_session`），并取消队友会话里的 run。
队友会话不进侧栏；用户可以在右栏「队友」块删除它（`api.deleteSession` 走同一端点）。
深度上限是 1，所以级联只做一层。

## 8. 已知边界（刻意不做）

- **没有队友间通信**：它们互相看不到，只能各自向父会话汇报。
- **不指定 cwd**：队友与父会话在同一个工作区（允许模型指定别的目录等于给它一个越出授权的写入面）。
- **没有提问通道**：队友会话**根本不下发** `ask_user_question`（装配阶段就少了这个定义），
  而不是「调了会如实拒绝」——后者要模型先写一次必然失败的调用，再从错误里学到这件事。
- **不做忙时任务队列**：忙时拒绝，由编排者等待或换人。要往忙着的队友那一轮里送话用
  `insert=true`（§2.1）——它是**插话**（并进当前轮），不是排队（等这一轮结束后当新任务跑），
  两者不共用一条路径。
- **不做结构化结论再加工**：父会话拿到的是结论卡的纯文本渲染 + 「去哪看全文」。
- **不把模型选择写成子会话快照**：队友会话没显式绑定时读时回落父会话（§4），父会话换了
  模型 / 思考等级，队友的下一次调用跟着变。
