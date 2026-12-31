---
description: agent 任务生命周期（三层并发上限 / 终态回收 / 取消 / finish 收尾与改动读数 / 队列 / 后台任务 / 定时任务）与已知坑
summary: 并发有三层且全局无上限（单会话 1 / 会话组 9 / 连接 64）；网关看到 2 并发不是被限住；真正天花板是单请求 87 万 token 的上下文体积
---

# agent 任务生命周期

适用条件：排查「任务莫名中断 / 卡在 running / 显示成功但没做事 / 停止无效 / F5 后正文丢失」时。
顺序：`GET /api/health` 的 `runs.active_entries` → `runs` 表 `status='running'` 的 `updated_at` →
是否 panic → 是否进程被杀（`recover_runs` 会重新拉起）。

## 并发上限（三层，各管一摊）

「网关只看到 2 个并发请求」这类现象，先分清是**被限住了**还是**本来就只这么多**：

| 层 | 常量 / 位置 | 管什么 | 超限行为 |
| --- | --- | --- | --- |
| 单会话 | `idx_runs_one_active` + `create_run_if_idle` | 一个会话至多一条活跃 run | `SessionBusy` → 409 |
| 会话**组** | `Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP` = 9 | 父会话自己那条 + 全部子会话合计 | `ConcurrencyFull` → 429 |
| 子会话 | `engine::subagent::MAX_ACTIVE_TEAMMATES` = 8 | 只看子会话，不含父会话那条 | 工具回执 `ok:false` |
| 连接 | `app::MAX_CONNECTIONS` = 64 | 同时打开的 TCP 连接 | **直接断开，不回 503** |

**全局没有 run 数上限**：N 个父会话各自 9 个名额，上界是 `9 × N`。
`/api/health` 的 `runs.active_entries` 与 `db.active_runs` 是真实在跑条数（两者应相等）。

**取证方法（不要靠猜）：**

1. `Invoke-RestMethod http://127.0.0.1:7610/api/health` 看 `db.active_runs`；
2. 日志里数同时在飞：`LLM 流式调用已建立`（+1）/ `LLM 流式调用完成`（-1）累加取峰值；
3. 两者对不上才说明有闸门在拦。

实测（2026-12-10，5 会话 + 子会话）：`active_runs = 5`，日志峰值也是 5 —— **网关看到的「2」
是它自己的采样/聚合口径，不是 coder 被限住了**。

## 真正的性能天花板不是锁，是上下文体积

同一时段实测单请求 `est_tokens` 达 **871914**（`messages=634`），`prompt_tokens=515485`。
单个请求就吃掉整条链路的时间，并发数再多也换不来吞吐——调并发上限之前先看 token。
超过 50 万 token 的请求是**上下文压缩没生效**的信号（压缩失败会降级为硬裁剪并记 WARN）。

## 终态与事件日志

`platform::db::finish_run` 在**同一事务**里 `UPDATE runs`、删掉该 run 的**重型流式事件**（按 `not outcome`
整段清）、**并写一条紧凑 `outcome` 摘要**。终态 run 的 `run_events` 恒为 **1 行**；想看「怎么结束的」
直接查它。摘要形状与 `event::terminal_payload` 同构（一处实现）：
`{type:"done|error|cancelled", outcome:true, terminal:true, status, message}`。
`outcome:true` 是稳定的清理标记（SQL 用它判定摘要，不用随终态取值的 `type`）。

**SSE 收尾两条路径缺一不可**：重放到摘要（直接收尾）；**起点已越过摘要**时必须由
`routes::terminal_event_payload` **合成**终态事件。合成文案不得硬编码「任务已结束」。
`stream_error_payload`（只用于 run 不存在）也**必须带 `terminal:true`**（前端收尾判据是
`type==='done'||type==='cancelled'||terminal===true`）。
**DB 读失败不是终态**：`routes::sse_end_state` 的 `ReadFailed` 发 `stream_retryable_error_payload`
（`retryable:true`、不带 `terminal`），前端保持 status 并重连。

**终态落库失败不再只记日志**：`finish_run_or_log` 把 `(run_id,status,error)` 入有界重试队列
（`MAX_FINISH_RETRIES`），周期维护 `retry_pending_finishes` 重试；run 已删除则放弃。
**「行已不存在」与「写库失败」必须分开**：删会话会级联删 `runs` 行，UPDATE 影响 0 行时记 info
返回 Ok（不入队，行永不回来）。

**终态取值**：`pending → running → done | error | cancelled | interrupted`。
`GET /api/runs/:id/status` 复现同一套判据（`terminal:true`），改集合时两处都要改。

> **`interrupted` 的唯一生产写入者**：`runner::recover_one` 在**连续** `MAX_RECOVERIES + 1` 次
> 进程重启之间都没有新消息进度时写入。**恢复计数按「进展」清零**：`recover_attempt:<run_id>` 存
> `{attempt, progress}`，`progress = messages.max(id)`；落过新消息就清零。没有这条，正常构建重启
> 会把长任务误判成崩溃循环。
>
> 两个控制键（`recover_attempt:*` / `cancel_requested:*`）在 `finish_run` 的终态事务里删除，
> 周期维护 `prune_run_control_keys` 兜底。`request_cancel` 先落 `cancel_requested:<run_id>` 再发信号
> ——进程在 finalize 前被杀时按 `cancelled` 收尾。

## 取消是协作式的

`RunManager::request_cancel` 只把 `watch` 标志置 true，**不** abort future。取消检查点必须齐备：
① 普通工具执行 `select! { biased; cancelled_changed() => …, r = 工具体 => r }`（取消即 drop future，
`run_command` 有 `kill_on_drop` + Job/KillTreeOnDrop 守卫回收进程树）；② **`background_wait` 例外**：
外层不抢取消，由 `background_wait` 自己监听 `ctx.cancelled()` 并 **先撤销 WaiterGuard 再 settle**
（`finish` 才看得到 waiters=0 去注入；否则终态从工具结果与会话注入两个出口一起丢）。
取消信号经 `RunSink::cancel_receiver()` → `ToolContext::with_cancel(rx)`；外部 MCP / 插件拿不到，
只能靠 ① 被 drop。**语义边界**：取消的是本次 run 的等待，不是用户的后台任务。

**`RunSink` 必须持有取消通道的保活端**（`cancel_keepalive`）：`RunEntry` 被提前移除时 watch 通道
不会关闭。没有它，`cancelled_changed()` 立刻返回 `Err`，所有 `select!` 把它当成取消——agent 会在
**没人点停止**时自行退出。护栏 `runs::tests::entry被移除不会伪造取消信号`。
`finalize_run` 的取消状态**只读一次并冻结**（`goal_host::settle_goal_turn` 是 await 点，读两次会出现事件/库分叉）。

## 任务何时算 done（勿回退）

- **只有两个来源**：本轮成功执行 `finish_task`（`ok:true` 且 `finished:true`）；或**追问过一次后**
  模型仍以正文收尾。**「无工具调用的一轮」不再是最终回答**。
- 无工具 + 有正文：落库后追问一次（`FINISH_NUDGE_HINT`）；第二次仍以正文收尾就按 `done`。
  **追问不得要求它重新交付**：明说「那段正文已经交付、不要在 `blocks` 里重复」，否则界面一遍正文
  + 一张相同结论卡。判据 `desc_tests.rs::交付不得在正文与结论块里各写一遍`（同句共现）。
- 提示层口径（2026-12-31）：`finish.rs::PURPOSE` 的 description、`FINISH_NUDGE_HINT` 末句、内置规则
  `prompt/rules/builtin/base/rules.md`「Output and delivery format」三处都写「只输出正文、不调用 finish_task
  不算收尾」；**不再**把「第二次仍只输出正文则以正文收尾」写给模型看——那等于告诉它可以跳过 finish_task
  （实测模型常先写正文、被追问后才调工具）。宿主机制（追问一次后仍以正文按 `done`）没变，只是不再向模型描述它。
- 追问文案点名「进度汇报」句式（「已完成 A、还剩 B」不是交付）；「允许停下来问人」收窄为
  不可逆删除 / 凭据 / 对外发布。判据 `desc_tests.rs::进度汇报不得当交付`（双向反向对照）。
- 无工具 + 无正文：追问一次（`EMPTY_ROUND_HINT`），仍空轮则 error。
- `finished:true` 但 `ok:false` **不得**收尾。同轮混发其它工具时，本轮全跑完再结束。
- **终态正文必须落进 `messages`**（`engine::agent::round_support::persist_carry`）：被截断 / 断流时已流式
  交付、但没有自己 assistant 行的半截正文，收尾时补成一条消息，否则 **F5 之后丢一段**。两条不变量：
  ① 经 `Db::place_message_before` 落在本轮 assistant 行**之前**；② 落库失败 / 纯空白也**照常走完
  本轮收尾**（`stop_hooks!` 与返回；终态与目标结算由 `finalize_run` 统一做）——早期 `None => return`
  会让 `/goal`（旧实现）在 DB 写失败时被静默终止。

**四个恢复配额各管一件事**：`compact_used` / `retry_used`（`RecoveryBudget`）/
`continues_used`（截断与断流续写）/ `reasoning_continues_used`（只想不写）。
**共存型预算不能互相吃**：截断/断流是**环境**故障，`reasoning_only` 是**行为**故障，
处置相似但预算独立。断流续写不再另设计数器（它与 `continues_used` 是同一事件的同一处置）。
护栏 `engine::agent::tests::只想不写不消耗截断续写的配额`。

## `finish_task` 的结论契约

- 形状 `{status?, blocks[]}`（`status` 可省，缺省 done；同义词归一到 done/partial/blocked）
  与自然语言回退 `{status?, result}`（或整串 args / 数组 args）：块 `t ∈ text|list|checks|files|kv|table|code|md|note`
  （白名单 `finish.rs::BLOCK_TYPES`，**未知 `t` 放行，前端降级文本/表格**）。**任何字段都不限长度**。
- **唯一校验点** `finish.rs::parse_finish`（内部 `validate_blocks`）；空块保留，静默丢块曾导致正常正文一起消失。
- 块形状宽容（`type`/`kind`、`text`/`content`、`t` 别名、字符串块、单字符串 items、缺失 t 推断）；
  **解不开的 JSON 字符串仍报错**（不静默当成功）；每次失败同时给 `SIMPLE_HINT` 与 `SHAPE_HINT`。
- 验证门禁读同一份 status 归一（`finish::requested_status`）；缺省 status 也按 done 受门禁约束。

## 「改动」块由宿主算

- 模型看不见真实行数，它写的 `add`/`del` 只能是估算。改动量由宿主在**工具执行处**测量：
  `engine::agent::execute_tool_round` 执行前后各拍一次快照（`file_edits::snapshot` / `record`），差异落
  `run_file_edits`（主键 `(run_id, path)`，同一 run 同一路径**累加**）。交付时
  `file_edits::attach_files_block` 装成 `files` 块并**整块替换**模型的估算。
- 口径：累计改动（+5 再 −5 = `+5 −5`）；只统计 `write_file` / `edit_file`；内容没变不产生记录；
  二进制 / 超限不计入。行级差异先剥公共前后缀再做 LCS（`MAX_DIFF_CELLS`），避免「整篇重写只改两行」
  被报成 `+800 −800`。
- **落库而不是内存账本**：每次部署都重启，内存账本一重启就清零。
- **坑**：`add` / `del` 是 SQLite 关键字，列名必须 `add_lines` / `del_lines`（对外 JSON 仍是 add/del）。
- **临时产物不计入**（`file_edits::is_scratch_path`）：判据住 **snapshot 拍快照处**，按「展示路径的
  根下第一段」∈ {`.tmp`, `tmp`, `.tmp-iso`}；不按「路径包含」，也不按 `starts_with('.')` 泛化
  （`.coder/` 与 `.github/` 要进版本库）。验证门禁读同一份读数，所以「只写 `.tmp/` 没跑命令」
  不再被误判。

## 队列推进与终态的顺序（强制）

`finalize_run` 三件事顺序不可换：① `db.finish_run` → ② `state.runs.finish` → ③ `promote_queued_run`。
推进提前会被「本会话已有活跃 run 就让位」的守卫静默跳过。`promote_queued_run` 用 `dequeue_run`
（取出即删），随后 `create_with_mode` 失败**必须重新入队**。护栏
`engine::agent::tests::队列推进创建失败时把任务放回而不是丢弃`。

## panic 隔离：所有 run 派发必须走 `engine::agent::spawn_run`

裸 `tokio::spawn` 下任务 panic 后 `finalize_run` 永不执行 → `runs.status` 永停 `running`、
entry 泄漏、`idx_runs_one_active` **永久**拦住该会话：单点 panic 放大成会话永久不可用。
调用点：`routes/chat.rs::chat`、`runner.rs::recover_runs`、`promote_queued_run`、`boot::run` 收尾路径。
**不能只靠 `JoinHandle`**：无人观察时 `JoinError` 静默消失，必须 await。

## 「没有原因」的两类成因（勿回退）

1. **`RunSink::emit` 写事件日志失败不留原因**：DB 失败分支补 `set_last_error(...)`。
2. **`persist_tool_results` 先广播后落库**：emit 失败即 return，该轮 tool 结果永不入库而 `tool_calls`
   已落库 → 永久「有调用无结果」。修法：**先落库再广播**。

## 工具循环缺口的持久化

`assistant(tool_calls)` 先入库、tool 结果**后**入库，进程在两者之间被杀即留下「有调用无结果」。
`heal_orphan_tool_calls` 只在内存补；`platform::db::backfill_dangling_tool_results` 把占位行**落盘**，两个调用点
缺一即漏：`run_exec` 入口处与 `routes/sessions.rs::list_messages`。

**会话仍有 pending/running 时绝对不能补**（`Db::session_has_active_run`）：未返回的 tool 是进行中。
**扫描与插入必须同事务**；占位行锚定在声明它的 assistant 之后；只补缺失项、不改写已有结果。
**唯一例外：那次调用正在等用户作答**：`run_exec` 入口**先** `engine::agent::ask_resume::resume_pending_ask`
再补写，否则会宣告提问结束、模型自问自答。

## 上游流异常与空闲上限

- 分片异常：正文与 `tool_calls` 都在但 `finish_reason` 缺失；`arguments` 未拼完；`name` 为空串。
  `llm/stream.rs::fold_stream_into` 对空串有保护，`ToolCallDelta.index` 超长会补占位项。
- **`SSE_IDLE_TIMEOUT_SECS`（180s）** 是两次 chunk 之间的最大间隔（`REQUEST_TIMEOUT_SECS` 只作用于
  非流式）。不要调大（等于取消保护），也不要小于推理模型正常思考暂停。
- `MAX_SSE_EVENT_BYTES` 限制单个未完成 SSE 事件，防不换行的畸形事件让 `buf` 单调增长。

## 工具输出与结果入库

- 每轮工具结果入库前必须过 `llm/util.rs::redact_secrets`（上游错误页会回显 `Authorization` / `sk-…`，
  这些文本会落库并注入后续每轮）。实现要害：`replace_range` 后搜索起点必须推到替换点**之后**。
- mock 分支的工具清单必须与真实下发**同源**（`engine::agent::collect_available_tool_names`）。
- 假 LLM 端到端驱动 `run_chat` 用 `engine/agent/tests.rs::stub_llm`：脚本条数 = 断言里的请求条数；
  `context_window: 0` 避免压缩；先把会话标题改成非默认；**不要用 `list_run_events` 断言 Done 正文**
  （终态只留摘要），观测点是 `messages`。

## 运行中补入的输入（`run_inputs`）

- `message_id IS NULL` **只有一个含义**：这条输入还没落成消息。落消息与回填关联必须在**同一事务**
  （`Db::insert_message_confirming_input`）。
- 重启恢复只**取**不删：`take_pending_run_inputs` 重放即可。**禁止按 `message_id IS NULL` 删行**——
  它同时命中「用户刚敲、还没轮到注入」的行，每次部署都会静默吞掉在飞的纠偏。
- 行只以两种方式消失：本事务回填关联，或 `finish_run` 先把未落成的条目转成 `messages` 再回收。
- 护栏：`platform::db::inputs_tests::补入插入与回填必须同时成立`、`恢复路径不得删除尚未落成消息的补入输入`
  （结构断言；原子性在行为上不可观测）。

## 后台任务的计时与交付契约

- **两个出口只能交付一次**：同步等待返回与异步完成通知，同一任务只能交付一次。
- **默认等待 120s，不是「任务整个剩余超时」**：超时返回**进展读数**（输出增长字节数）。
  轮询指数退避（初始 5s，翻倍封顶 60s）。
- **真卡住不在 `background_wait`，而在 LLM 连接建立阶段**。顺序：模型是否在建立连接、取消信号是否送达、
  工具 future 是否被 `select!` 包着。
- **计时基准必须用 `started_at`，不得用 `created_at`**（后者是入队时刻）。
- 三个陷阱：`done` 通道存在但等待者没订阅；`read_mode` 拼错静默按 `tail` 给出另一端输出；
  输出只有行数没有字节上限。

## 定时任务

- **形态**：一条任务 = 工作目录 + 指令 + 排期。到点**新建一条会话**（每次触发都新建，
  旧会话只读保留、不再续写）、提交一轮**普通 run**。
  表 `scheduled_tasks` 读写住 `db/scheduled.rs`，领域逻辑住 `schedule/`，常驻循环
  `spawn_schedule_runner`（间隔 20 秒，单轮最多 20 条）。前端**没有任何定时器**。
- **五条触发语义**：① **到点必推进排期**（成功/跳过/失败都算下一次）；② **不叠加、不排队**
  （该任务上一次的 run 仍是 `pending`/`running` → 跳过，原因进 `last_skip_reason`；判据在
  `last_run_id` 上，不是会话上）；③ **停机期间错过的不补跑**；
  ④ **坏排期自动停用**（`enabled=0` + 原因进 `last_error`）；⑤ **路径必须已存在**。
- **并发与记账**：每次触发各建新会话后，`idx_runs_one_active` 不再串行化同一任务——
  `trigger` 用进程内锁 `trigger_lock` 把「重读最新任务行 → 判忙 → 新建会话 → 建 run →
  `record_schedule_fired`」收进同一临界区（guard 不跨 await）；`next_run_at` 参数
  `run_due` 传 `Some(next)`、立即运行传 `None`（均基于锁内重读的 fresh 行，不拿旧快照写回）。
- **服务器权威**：`last_run_status` / `last_run_error` 是列表查询 `LEFT JOIN runs` **现取**的投影，
  不落库成列。`next_run_at` / `last_run_at` / `last_skip_at` 是**整数纪元秒**，不是 RFC3339。
- **cron 口径**：5 字段、本机时区；支持 `*` / `n` / `a-b` / `*/n` / `a-b/n` / `a/n` / 逗号枚举；
  周字段 `0` 与 `7` 都是周日；**日与周都限定时取「或」**（Vixie 语义）。窗口 `MAX_SCAN_DAYS` 取 8 年。
- **界面不让人写 cron**：六个预设由 `schedulesModel.ts::composeSpec` 拼 spec，`formFromSchedule` 回填；
  手写表达式认不出来时原样进 `custom`。「下次什么时候跑」由 `POST /api/schedules/preview` 现算
  （同一个 `next_run_at` 判据）；预览「非法」是 `200 + valid:false`，不是 4xx。
- **表单体验**：排期默认收起成一行摘要；缺项时按钮不置灰，点了才在对应字段标红并送焦点。
- **会话归属**：**每次触发都新建会话**（标题 `定时 · <标题>`，cwd 取任务当前值），旧会话
  保留为历史、不再被续写；`scheduled_tasks.session_id` 只记最近一次触发新建的会话
  （向后兼容字段，不参与选择）。`delete_session_rows` 把 `session_id` 置 NULL。
- **改动完整性**：改 DDL 同提交升 `SCHEMA_VERSION`；新端点必须接前端（`routeCoverage`）；
  设置分区数由 `settingsContract` ④ 对着 `SETTINGS_TABS` 钉住。

## 会话队列：推进点不止「终态路径」

`promote_queued_run` 是唯一出队实现。调用点：`finalize_run`、`finalize_panicked_run`、
`POST /api/sessions/:id/queue`、`run_dispatch` 两条早退，外加**维护轮兜底**
`Db::sessions_with_stalled_queue`（每轮把「有排队条目但无活跃 run」的会话各推一次）。

- **兜底为什么必须有**：新增一条终态路径就会漏。实测「取消一个还没注册内存 entry 的 pending run」
  之后队列**永久停住**，重启也不自愈。兜底判据只看库里事实；单轮上限 `STALLED_QUEUE_SWEEP_LIMIT`，
  漏掉的下一轮继续。**别改成只看内存**。
- 新增终态路径仍要自己调一次 `settle_after_run`（兜底最多晚一分钟）。

## 队列条目的归属：唯一判据在 `enqueue_run`

- `Db::enqueue_run` 的 `INSERT … SELECT … WHERE EXISTS(SELECT 1 FROM sessions WHERE id=?)` 是**唯一
  作者**：0 行即 `SessionGone`。路由层「先查会话、再入队」两步不同事务，中间删会话会插出孤儿行。
- **孤儿行会永久打转**：维护轮捞进 `promote_queued_run` → `SessionGone` → 又放回。护栏
  `platform::db::tests::入队对已删除会话不得留下孤儿行`、`engine::agent::tests::队列任务所属会话已删时必须丢弃而不是放回`。
- **`promote_queued_run` 里不要再加 `SessionGone` 早退**：那是没有独立判据的双保险。
