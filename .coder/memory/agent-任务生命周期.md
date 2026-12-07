---
description: agent 任务生命周期（终态回收 / 取消 / finish 收尾与改动读数 / 队列 / run_background / 定时任务不补跑）与这几处的已知坑
summary: 终态 run 的 run_events 恒为 1 行 outcome 摘要；done 只有两个来源；所有 run 派发必须走 spawn_run；定时任务到点必推进排期、忙则跳过、不补跑
---

# agent 任务生命周期

适用条件：排查「任务莫名中断 / 卡在 running / 显示成功但没做事 / 停止无效 / F5 后正文丢失」时。
排查顺序：`GET /api/health` 的 `runs.active_entries` → `runs` 表里 `status='running'` 的 `updated_at` →
是否 panic → 是否进程被杀（`recover_runs` 会重新拉起）。

## 终态与事件日志

`db::finish_run`（`db/sessions.rs`）在**同一事务**里 `UPDATE runs`、删掉该 run 的**重型流式事件**
（按 `not outcome` 整段清，新事件类型自动覆盖）、**并写一条紧凑 `outcome` 摘要**。
所以终态 run 的 `run_events` 恒为 **1 行**（约 84~100 字节），而被取代的重型事件单条可达 129 KB
（内容已在 `messages.tool_result`）。想看「某任务怎么结束的」直接查那一行，不用从 `messages` 反推。

摘要形状与 `event::terminal_payload` **同构**（一处实现）：
`{type:"done|error|cancelled", outcome:true, terminal:true, status, message}`。
`outcome:true` 是**稳定的清理标记**（SQL 用它判定摘要，而不用随终态取值的 `type`）；
`terminal:true` 使它在 SSE 重放时**本身就是合法终态事件**。

**SSE 收尾有两条路径，缺一不可**：重放到摘要（直接收尾）；**起点已越过摘要**（DB 里没有可重放事件）
时必须由 `routes::terminal_event_payload` **合成**一条终态事件，否则 SSE 以空 EOF 结束、
浏览器反复重连且前端永远收不到 onEnd。合成文案不得硬编码「任务已结束」——那会丢掉失败原因。
`stream_error_payload`（**只用于 run 不存在**）也**必须带 `terminal:true`**（前端收尾判据是
`type==='done'||type==='cancelled'||terminal===true`，**单看 `type==='error'` 不终止**）。
**DB 读失败不是终态**：`routes::sse_end_state` 的 `ReadFailed` 发 `stream_retryable_error_payload`
（`retryable:true`、不带 `terminal`），前端保持 status 并重连；标终态会把「服务端暂时读不到」
说成任务失败，而后端 run 可能还在跑（2026-11-27 修复的假中断）。
**终态落库失败不再只记日志**：`finish_run_or_log` 把 `(run_id,status,error)` 入有界重试队列
（`MAX_FINISH_RETRIES=256`），周期维护 `retry_pending_finishes` 重试；run 已删除则放弃。
没有它时 run 停在 running，`idx_runs_one_active` 锁死会话直到下一次重启。
**「行已不存在」与「写库失败」在 `finish_run` 里必须分开**（2026-12-04）：删会话会级联删
`runs` 行，而任务协作式取消后仍会收尾一次；UPDATE 影响 0 行时直接记 info 返回 Ok（**不入队**，
行永不回来），不再让后面的 `SELECT session_id` 抛 `Query returned no rows` 冒充「写库坏了」。

**终态取值**：`pending → running → done | error | cancelled | interrupted`。
同一套终态判据在 `GET /api/runs/:id/status` 里复现过一次（`terminal:true`），改状态集合时两处都要改。

> **`interrupted` 的唯一生产写入者**（2026-11-27 修正，此前记「零写入」）：
> `runner::recover_one` 在**连续** `MAX_RECOVERIES + 1` 次进程重启之间都没有新消息进度时，
> 把它作为终态写入（`runs.error` 说明「连续 N 次无进展」）。普通重启仍然自动续跑，不写它。
> 读取侧（`event.rs` 拼「任务已中断：…」、`routes` 的 `is_terminal_status`、
> 前端收尾）照旧兼容历史行。
>
> **恢复计数按「进展」清零**：`recover_attempt:<run_id>` 存 JSON `{attempt, progress}`，
> `progress = messages.max(id)`；两次重启之间落过新消息就清零。没有这条，正常构建重启
> 会把长任务误判成崩溃循环（2026-11-26 实测：19:34–19:51 四次部署，任务每轮都落消息，
> 仍在第 4 次被强杀）。
>
> 两个控制键（`recover_attempt:*` / `cancel_requested:*`）都在 `finish_run` 的终态事务里删除，
> 周期维护另有 `prune_run_control_keys` 兜底清扫（settings 不得无界增长）。
> `request_cancel` 会先落 `cancel_requested:<run_id>` 再发信号——进程在 finalize 前被杀时，
> 重启恢复按 `cancelled` 收尾而不是把任务跑回来。

## 取消是协作式的

`RunManager::request_cancel` 只把 `watch` 标志置 true，**不** abort future——能不能停完全取决于代码在哪些
await 点主动读标志。**工具执行期间的 `.await` 曾是盲区**（`wait_task` 是纯 `sleep` 轮询、上限 24 小时），
信号发出后无人在等 → run 一直停在 `running`，用户看到「停止无效」。

取消检查点必须齐备：① 普通工具执行 `select! { biased; cancelled_changed() => …, r = 工具体 => r }`
（取消即 drop future，`run_command` 有 `kill_on_drop(true)`）；② `wait_task` 的 `sleep` 换成
`select! { sleep / ctx.cancelled() }`。取消信号经 `RunSink::cancel_receiver()` → `ToolContext::with_cancel(rx)`；
它是**带外通道**，外部 MCP / 插件工具拿不到，只能靠 ① 被 drop。
**语义边界**：取消的是**本次 run 的等待**，不是用户的后台任务（返回文案明示「任务本身仍在运行」）。

**`RunSink` 必须持有取消通道的保活端**（`cancel_keepalive`）：`RunEntry` 被提前移除
（`prune_stale_entries`、终态释放窗口）时 watch 通道不会关闭。没有它，`cancelled_changed()`
的 `changed()` 立刻返回 `Err`，而所有 `select!` 调用点都把「分支完成」当成取消——
agent 会在**没人点停止**时自行退出，终态写成无原因的 error。
护栏：`runs::tests::entry被移除不会伪造取消信号`（反向对照：去掉保活端 → 用例红）。

`finalize_run` 的取消状态**只读一次并冻结**：`after_run` 是 await 点，期间用户仍可能点停止；
旧实现读两次，会出现「事件 Cancelled / 库里 error」的分叉。

前端：`activeRunRef` 为空时先 `getActiveRun(sid)` 兜底解析 run id；取消请求失败时**不**乐观复位 `busy`。

## 任务何时算 done（勿回退）

- **只有两个来源**：本轮成功执行 `finish_task`（结果 JSON `ok:true` 且 `finished:true`）；
  或**追问过一次后**模型仍以正文收尾（终态正文 = 最后一轮正文）。
- **「无工具调用的一轮」不再是最终回答**：旧实现据此写 `done`，模型只说一句开场白时任务显示完成而实际没做。
- 无工具 + 有正文：落库后追问一次（`FINISH_NUDGE_HINT`）；第二次仍以正文收尾就按 `done`。
  为什么改（实测）：只读模式的两条真实任务给出了完整正确结论，只因没调 `finish_task` 就被记成
  「请重试」——那不是失败，还诱导用户重跑已成功的任务。
  **追问不得要求它重新交付**（操作者 2026-11 报的「同一个结果输出两遍」）：旧文案「调用 finish_task
  交付结论」让模型把已交付的那段正文原样写进 `blocks`，界面上一遍正文 + 一张相同结论卡。
  现在明说「那段正文已经交付、不要在 `blocks` 里重复」；工具描述那边同样要求交付走 `blocks`、
  正文只写过程。两处都写着这条的机械判据在 `desc_tests.rs::交付不得在正文与结论块里各写一遍`
  （用「同句共现」而不是全文 `contains`——后者曾被另一句「不要在结论里重复它」满足而假绿）。
- **追问文案第三段点名「进度汇报」句式**（2026-11，操作者要求「一次做完」）：最常见的敷衍不是答错，
  而是写一段「已完成 A、还剩 B」然后停下问要不要继续——追问只拉回一次，拉不回来那段汇报就成了
  最终结果。所以 `FINISH_NUDGE_HINT` 与 `coder-task-commitment.md`「进度不是交付」同口径点名那批句式，
  并把「允许停下来问人」收窄为不可逆删除 / 凭据 / 对外发布。两处同在场的判据：
  `desc_tests.rs::进度汇报不得当交付`（双向反向对照已实测：删任一侧标记即红并点名该侧）。
- 无工具 + 无正文：追问一次（`EMPTY_ROUND_HINT`），仍空轮则 error。
- `finished:true` 但 `ok:false` **不得**收尾。同轮混发其它工具时，本轮全跑完再结束。
- **终态正文必须落进 `messages`**（`agent::round_support::persist_carry`）：`carry` 里那几段被截断 /
  断流时已流式交付、但没有自己的 assistant 行的半截正文，必须在收尾时补成一条消息——前端对终态 run
  一律从 `messages` 加载，不补就 **F5 之后丢一段**。结论本身由 `finish_task` 的工具行承载，不另落气泡。
  改这块时两条不变量：① 补出来的行经 `Db::place_message_before` 落在**本轮 assistant 行之前**
  （新行 id 最大，按 id 追加会得到「本轮正文 → 结论卡 → 更早的半截」，与流式期相反）；
  ② 落库失败 / 纯空白 carry 也**照常走 `stop_check!()`**——早期 `None => return` 会让 `/goal`
  在 DB 写失败时被静默终止（没有 error、日志一切正常）。
- **正文不折叠、不藏**（2026-11 删除）：过程叙述折叠与结论回声的判据与渲染都已移除，旧数据照常全文显示
  （见 `.coder/memory/前端流式与消息流.md`）。

**五个恢复配额必须分开计数**（`RecoveryBudget` 是结构体不是 bool）：`compact_used`（溢出压缩）、
`retry_used`（抖动重试）、`stream_continues`（流中断续写，3）、`continues_used`（截断续写，2）、
`reasoning_continues_used`（只想不写，3）。**共存型预算不能互相吃**：实测同一 run 两次 `reasoning_only`
就把共用的计数器打到 2/2 耗尽，此后一次真截断只能失败退出。理由：截断/断流是**环境**故障
（模型输出是好的、只是没送完），`reasoning_only` 是**行为**故障，处置相似但预算必须独立。
护栏 `agent::tests::只想不写不消耗截断续写的配额`。

## `finish_task` 的结论契约

- **没有 summary**（2026-11 删除）：一段浓缩摘要既不是正文、又会与结论卡抢位置；`blocks` 的第一块就是开头。
- 结果形状 `{status, blocks[]}`（v4）：块 `t ∈ text|list|checks|files|kv|table|code|md|note`
  （白名单 `finish.rs::BLOCK_TYPES`，**未知 `t` 放行**，前端降级渲染并标「未识别的块」）。
- **任何字段都不限长度**（见 `.coder/memory/前端展示.md`）。**唯一校验点** `finish.rs::validate_blocks`；
  空块（空正文 / 空条目）**保留**，静默丢块曾导致正常正文一起消失。
- **旧形状**：v3 的 `{summary, status, report:{blocks}}` 传到 `report` 里时**救它的 blocks**（不丢交付物），
  但带 `summary` 的调用明确拒绝并给改写指引；`report.sections`、顶层 `report.md` 同样返回 `ok:false`。
- 渲染器按 `t` 渲染；旧卡（v3）的块列表由前端 `blocksOf` 一处兜底读出。

## 「改动」块由宿主算，不由模型估算（v11）

适用条件：改 `finish_task` 的 `files` 块、写类工具（`write_file` / `edit_file`）、或排查
「卡片上的改动比实际少 / 数字对不上」时。

- **模型看不见真实行数**，它写的 `add` / `del` 只能是估算（实测常差一个量级）。改动量因此
  由宿主在**工具执行处**测量：`agent::execute_tool_round` 里执行前后各拍一次文件快照
  （`file_edits::snapshot` / `record`），差异落 `run_file_edits`（主键 `(run_id, path)`，
  同一 run 同一路径**累加**）。交付时 `file_edits::attach_files_block` 把它装成 `files` 块，
  并**整块替换**模型写的那一份（不并存、不忽略）。
- **口径**：累计改动（先加 5 行再删 5 行 = `+5 −5`，不是净 0）；只统计这两个工具——
  `run_command` 写出的文件不在账上；内容没变（`dryRun` / 未命中 / 被拒）**不产生记录**，
  读不出内容（二进制 / 超 4 MiB）不计入并记 debug。行级差异先剥公共前后缀再做 LCS
  （`MAX_DIFF_CELLS` = 4000000 格），避免「整篇重写只改两行」被报成 `+800 −800`。
- **为什么落库而不是内存账本**：本仓每次部署都重启进程，任务会续跑；内存账本一重启就清零，
  症状是「改动比实际少」且没有任何报错。
- **坑**：`add` / `del` 是 SQLite 关键字（`ALTER TABLE … ADD COLUMN`），拿它当列名建表直接
  `near "add": syntax error`（整库建表失败 = 进程起不来）。库里叫 `add_lines` / `del_lines`，
  对外 JSON 仍是 `add` / `del`。
- **临时产物不计入**（`file_edits::is_scratch_path`，2026-11-29 加）：判据住 **`snapshot` 拍快照处**
  而不是装配处——`.tmp/` 的写根本不产生记账行，`record` / 入库 / 交付三处都不需要知道这条规则。
  判据是「**展示路径的根下第一段** ∈ {`.tmp`, `tmp`, `.tmp-iso`}」，与 `.gitignore` 同源：
  版本库不收的东西，交付里也不该出现。
  - 按「根下第一段」而非「路径包含」：`src/tmp/a.rs` 是合法源码，不得排除。
  - **不按 `starts_with('.')` 泛化**：`.coder/` 与 `.github/` 是要进版本库的，一刀切会把真实规则
    与 CI 改动从交付里抹掉。
  - 只在写目录名上判，`a.tmp` 这种**文件名**带 `.tmp` 的照常入账。
  - 副作用是好的：验证门禁（`verification.rs`）读同一份读数，于是「只写了 `.tmp/` 脚本、没跑任何
    命令」不再被误判成「有改动却没验证」——那次冒烟实测它因 `.tmp/` 之外的写而拦下，报错正文
    只列了 1 个文件（`.tmp/smoke-probe.txt` 已被排除）。

## 队列推进与终态的顺序（强制）

`finalize_run` 里三件事顺序不可换：① `db.finish_run` → ② `state.runs.finish`（释放内存活跃 entry）→
③ `promote_queued_run`。把推进提前会被「本会话已有活跃 run 就让位」的守卫**静默跳过**——
队列永远不动、侧栏标记永久亮着。
`promote_queued_run` 用 `dequeue_run`（取出即删，防重复提交），但随后 `create_with_mode` 失败**必须重新
`enqueue_run` 回去**——`/api/sessions/:id/queue` 对用户的承诺就是「自动执行」，条目丢失即功能回归。
护栏 `agent::tests::队列推进创建失败时把任务放回而不是丢弃`。

## panic 隔离：所有 run 派发必须走 `agent::spawn_run`

裸 `tokio::spawn` 下任务 panic 后 `finalize_run` 永不执行 → `runs.status` 永停 `running`、
`RunManager.active` entry 泄漏、`idx_runs_one_active` **永久**拦住该会话的后续任务：单点 panic 放大成会话永久不可用。
已覆盖的调用点：`routes/chat.rs::chat`、`runner.rs::recover_runs`、`agent/mod.rs::promote_queued_run`、
`boot::run` 的收尾路径（任何终止路径都必须先 emit 一条带原因的 error 事件）。
**不能只靠 `JoinHandle`**：无人观察时 `JoinError` 静默消失，必须 await 才能拿到 panic。

## 「没有原因」的两类成因（都修过，勿回退）

1. **`RunSink::emit` 写事件日志失败不留原因**：DB 失败分支补 `set_last_error(...)` 一处覆盖全部无原因路径。
2. **`persist_tool_results` 先广播后落库**：旧顺序下 emit 失败即 return，该轮 tool 结果永不入库而
   `tool_calls` 已落库 → DB 永久「有调用无结果」。修法：**先落库再广播**（配对始终完整，广播失败只损失一次 UI 通知）。

注意：取消路径的 `return None` **属正常**（终态写 `cancelled`），要判它是否缺陷先看 `finalize_run` 走哪一支。

## 工具循环缺口的持久化

缺口从何而来：`assistant(tool_calls)` 先入库、tool 结果**后**入库，进程在两者之间被杀即留下「有调用无结果」。
`heal_orphan_tool_calls` 只在内存里补、不写回 DB，于是用户看到的仍是「助手说了要做但什么都没发生」。
`db::backfill_dangling_tool_results` 把占位行**落盘**，两个调用点缺一即漏：`run_exec` **入口处**（覆盖 mock 路径）
与 `routes/sessions.rs::list_messages`（重开历史时）。

**会话仍有 pending/running 时绝对不能补**（`Db::session_has_active_run`）：未返回的 tool 是进行中，不是中断。
实测教训：主任务派了长耗时工具尚未返回，用户刷新 → 三条进行中的调用被写成「工具结果缺失：上次任务中断」，
随后真结果入库变成同一 call_id 两行。
**实现要害**：扫描与插入**必须同事务**（否则多标签页 GET 各自扫出同一缺口、重复插入）；
占位行锚定在声明它的 assistant 之后（同 assistant 多个缺失按声明顺序递增落座）；只补缺失项、绝不改写已有结果。

**唯一例外：那次调用正在等用户作答**（2026-11-27 实测事故）。提问挂起在进程内注册表上，
重启后它同样「有声明无结果」，但缺失的语义是「用户在作答」而不是中断——补占位等于宣告提问
结束，模型随即自问自答继续跑。故 `run_exec` 入口**先** `agent::ask_resume::resume_pending_ask`
再补写：判据是历史（`Db::dangling_tool_calls`，与补写同一实现 `scan_dangling_calls`），
接着等、拿到结论后 `Db::settle_dangling_round` 落真实工具行（同轮其它调用按声明顺序补占位）。
顺序颠倒这一条，就是「问题卡片还在，后台已经在跑下一条命令」。

## 上游流异常与空闲上限

- 分片异常可能表现为：正文与 `tool_calls` 都在但 `finish_reason` 缺失；`arguments` 分片未拼完；`name` 为空串。
  `llm/stream.rs::fold_stream_into` 对空串有保护，`ToolCallDelta.index` 超长会补齐占位项。
- **`SSE_IDLE_TIMEOUT_SECS`（180s）** 是两次 chunk 之间的最大间隔（`REQUEST_TIMEOUT_SECS` 只作用于非流式）。
  不要为了「看起来宽松」调大（等于取消保护），也不要小于推理模型正常思考暂停（会误断长思考）。
- `MAX_SSE_EVENT_BYTES`（16 MiB）限制单个未完成 SSE 事件，防不换行的畸形事件让 `buf` 单调增长。

## 工具输出与结果入库

- 每轮工具结果入库前必须过 `llm/util.rs::redact_secrets`（上游错误页会回显 `Authorization` / `sk-…` / `token=…`，
  而这些文本会**落库并注入后续每轮请求**）。实现要害：`replace_range` 后搜索起点必须推到替换点**之后**，
  否则「替换结果再次命中同一 pattern」原地打转（曾经的死循环）。
- mock 分支（未配置 LLM）的工具清单必须与真实下发**同源**（`agent::collect_available_tool_names`），
  各写一份必然漂移——它是用户核对「工具装配是否正常」的第一处可见反馈。
- 用假 LLM 端到端驱动 `run_chat` 的唯一装配是 `agent/tests.rs::stub_llm`：脚本条数 = 断言里的请求条数；
  `context_window: 0` 避免触发压缩；**必须先把会话标题改成非默认**（否则首轮会派生一个后台标题生成请求
  与用例抢同一个脚本队列）；**不要用 `list_run_events` 断言 Done 正文**（终态只留摘要），观测点是 `messages`。

## 运行中补入的输入（`run_inputs`）：只在两种情形下消失

**适用**：动 `agent::context_assembly::inject_pending_inputs`、`run_dispatch` 的恢复段、
或 `db/inputs.rs` 时。

- `message_id IS NULL` **只有一个含义**：这条输入还没落成消息。落消息与回填
  `input ↔ message` 关联必须在**同一事务**里（`Db::insert_message_confirming_input`），
  否则崩溃窗口会留下 `consumed=1 且 message_id IS NULL` 的行。
- 重启恢复只**取**不删：`run_dispatch` 用 `take_pending_run_inputs` 重放即可，不重也不漏。
  2026-12 前那里有一条「按 `message_id IS NULL` 删行」——它同时命中「用户刚敲、还没轮到
  注入」的行，于是每次部署都会静默吞掉在飞的纠偏（不在 `messages`、不在 `run_inputs`、
  无日志），而它宣称的「前端 pending-input 提示重发」从来不存在。
- 行只以两种方式消失：本事务回填关联，或 `finish_run` 先把未落成的条目转成 `messages`
  再统一回收（终态不丢）。
- 护栏：`db::inputs_tests::补入插入与回填必须同时成立`（行为）、
  `恢复路径不得删除尚未落成消息的补入输入`（结构：`inputs.rs` 不得出现 `DELETE FROM run_inputs`）。
  **原子性在行为上不可观测**（改回两步写法，库状态一模一样），只能由结构断言把守。

## 后台任务的计时与交付契约（原 `后台任务计时契约.md`，2026-12-05 合并）

适用条件：改 `tools/tasks/**`、`wait_task` / `get_task_output` 的等待语义，或排查
「任务明明结束了却没收到结果 / 一直等到超时 / get_task_output 读不到开头」时。

- **两个出口只能交付一次**：同步等待返回 与 异步完成通知是两条路，同一个任务只能交付一次，
  否则模型会把同一份结果当两轮输入。
- **默认等待 120s，不是「任务整个剩余超时」**：超时返回**进展读数**（输出增长字节数）并交回控制权。
  增长读数才是「在干活」与「挂死」的唯一依据；轮询用指数退避（初始 5s，翻倍封顶 60s）。
- **真卡住不在 `wait_task`，而在 LLM 连接的建立阶段**（`ASYNC_HARD_LIMIT` / `SSE_IDLE_TIMEOUT_SECS`
  之外那段）。排查「任务永不结束」按这个顺序看：模型是否在建立连接、取消信号是否送达、
  工具 future 是否被 `select!` 包着。
- **计时基准必须用 `started_at`，不得用 `created_at`**：后者是入队时刻，排队期间不计入执行时长，
  拿它算耗时在长队列下读数离谱。这是最容易被「顺手改一下」打回的反直觉点。
- 三个陷阱：① `done` 通道存在但等待者没订阅 → 走到超时那条路，看起来像「跑得慢」；
  ② `read_mode` 拼错静默按 `tail` 给出另一端输出（模型据此断言「开头没有报错」）；
  ③ 输出只有 `max_lines` 没有字节上限 → 每行几千字符的构建日志能产出几 MB（见 `工具层与输出上限.md`）。
- 改这里的检查清单：两出口仍 exactly-once；等待有界且可被打断；计时用 `started_at`；
  字节与行数预算并存；「没读到」与「真的是 0」可区分。

## 定时任务（原 `定时任务.md`，本次合并）

适用条件：改 / 排查定时任务（设置页「定时」分区、`/api/schedules`、`schedule::run_due`、cron 解析）。

- **形态**：一条任务 = 工作目录 + 指令 + 排期。到点时服务端开一条**专属会话**、提交一轮**普通 run**
  ——与手工提交走同一套事件、终态、恢复、交付。没有第二种执行方式，也没有第二套状态机。
  表 `scheduled_tasks`（schema v15）读写住 `db/scheduled.rs`，领域逻辑住 `schedule/`
  （`cron.rs` 只管表达式，`mod.rs` 管校验与触发），常驻循环 `spawn_schedule_runner`
  （`boot.rs`，resident 名 `schedule`，间隔 20 秒，单轮最多 20 条，`/api/health` 可查）。
  前端**没有任何定时器**：浏览器关掉照跑。
- **五条触发语义**（改实现时要一起守住）：① **到点必推进排期**（成功/跳过/失败都算下一次，
  否则那一行每 20 秒被捡起一次）；② **不叠加、不排队**（同任务会话已有活跃 run → 跳过，
  原因进 `last_skip_reason`）；③ **停机期间错过的时刻不补跑**（重启后从「现在」重算）；
  ④ **坏排期自动停用**（`enabled=0` + 原因进 `last_error`，不再每轮重试）；
  ⑤ **路径必须已存在**（创建时校验绝对路径 + 目录存在：没人看着它失败）。
- **服务器权威**：`last_run_status` / `last_run_error` 是列表查询 `LEFT JOIN runs` **现取**的投影，
  不落库成列（抄一份就是 run 失败后表里还写着「运行中」，两边都不报错而界面说错）。
  触发本身失败才是 `last_error`。`next_run_at` / `last_run_at` / `last_skip_at` 是**整数纪元秒**，
  不是本仓其它表用的 RFC3339。
- **cron 口径**：5 字段 `分 时 日 月 周`、本机时区；支持 `*` / `n` / `a-b` / `*/n` / `a-b/n` / `a/n` /
  逗号枚举；周字段 `0` 与 `7` 都是周日；**日与周都限定时取「或」**（Vixie 语义）。
  窗口 `MAX_SCAN_DAYS` 取 8 年（`0 0 29 2 *` 最远要等 8 年）；按天扫描再在命中的天里遍历时/分。
- **界面不让人写 cron**（2026-12 按操作者反馈重做）：六个预设（每天 / 工作日 / 每周 / 每月 /
  每隔 N / 自定义）由 `schedulesModel.ts::composeSpec` 拼成固定形状的 spec，
  `formFromSchedule` 反向回填；手写表达式认不出来时**原样**进 `custom`，不猜也不改写。
  「下次什么时候跑」由 `POST /api/schedules/preview` 现算（**同一个** `next_run_at` 判据，
  前端不另写一份 cron 解析；两次实现分叉的表现是「界面说明天 9 点、实际今晚就跑」）。
  预览的「非法」是 `200 + valid:false + message`，不是 4xx——用户正在打字，那不是错误。
  列表行改成两行排版（「是什么 / 什么时候跑」+「现在怎样」），三类「没跑成」分开展示。
- **表单两条体验判据**（第二版按截图反馈再改）：排期**默认收起**成一行摘要（「每天 09:00 ·
  下次 …」+「修改排期」），首屏只填标题 / 目录 / 指令；缺项时**按钮不置灰**，点了才在
  对应字段下标红并把焦点送过去（灰按钮没有反馈路径）。回归测试在
  `frontend/src/features/settings/Schedules.test.tsx`（真渲染、api 用桩）。
- **会话归属**：首触发时 `create_scheduled_session` 建会话（标题 `定时 · <标题>`），之后复用；
  用户删了那条会话 → 下次到点重建。`delete_session_rows` 把 `session_id` 置 NULL
  （本库没开 `PRAGMA foreign_keys`，不清就留下指向不存在会话的悬空 id）。
- **改动完整性**：改 DDL 必须同提交 `SCHEMA_VERSION += 1` 且 `CREATE INDEX` 只许在**链尾**；
  新顶层模块要进 `docs/DESIGN-architecture.md` 层表、新 `routes/*.rs` 要进「HTTP 面」那行；
  新端点必须接前端（`routeCoverage`）；设置分区数由 `settingsContract` ④ 对着 `SETTINGS_TABS`
  钉住（当前 8 个，`visualPolish` ⑦ 的图标数同步）；设置分区里不得裸 `setError`。

## 会话队列：推进点不止「终态路径」

`promote_queued_run` 是唯一的出队实现（`dequeue_run` 单事务删除保证不重复提交）。
它的调用点：`finalize_run`、`finalize_panicked_run`、`POST /api/sessions/:id/queue`、
`run_dispatch` 的两条早退（启动前已 `cancelled`、首轮 user 消息落库失败），
外加**维护轮兜底** `Db::sessions_with_stalled_queue` → 每轮把「有排队条目但该会话
没有任何 pending/running run」的会话各推一次。

- **兜底为什么必须有**：前几处都是「某条特定路径」，新增一条终态路径就会漏。实测
  「取消一个还没注册内存 entry 的 pending run」之后，`run_dispatch` 读到 `cancelled`
  直接返回，该会话队列**永久停住**——界面照旧显示「排队中」，重启也不自愈
  （`recover_runs` 不碰队列），用户只能再排一条才会被动推一次。
- 兜底判据只看库里事实，与收尾路径无关；单轮上限 `STALLED_QUEUE_SWEEP_LIMIT`（200），
  漏掉的下一轮继续。**别把它改成只看内存**（那又回到路径依赖）。
- 新增终态路径时仍要自己调一次 `settle_after_run`（兜底最多晚一分钟，用户此刻看到的是卡住）。

## 队列条目的归属：唯一判据在 `enqueue_run`

队列行没有外键（本仓未开 `PRAGMA foreign_keys`），「这条排队属于哪个会话」只能靠写入侧自保。

- `Db::enqueue_run` 的 `INSERT … SELECT … WHERE EXISTS(SELECT 1 FROM sessions WHERE id=?)` 是**唯一作者**：
  0 行即 `SessionGone`。路由层是「先查会话、再入队」，两步不在同一事务，中间被
  `DELETE /api/sessions/:id` 删掉就会插出孤儿行。
- **孤儿行不是一条冗余数据**：`sessions_with_stalled_queue` 每轮把它捞进 `promote_queued_run`
  → `create_with_images` 回 `SessionGone` → 又 `enqueue_run` 放回 → 下一轮再来，永久打转
  （每轮一条假 `warn!`、常驻占一个扫描名额、`queued_total` 虚计）。
- **`promote_queued_run` 里不要再加一个 `SessionGone` 早退**：实测加了之后把 db 侧判据改坏，
  用例照样绿（双保险），删掉早退也不红——那一层没有独立判据，只按放回结果分档日志即可。
- 护栏两条，反向对照都在 db 侧：`db::tests::入队对已删除会话不得留下孤儿行`、
  `agent::tests::队列任务所属会话已删时必须丢弃而不是放回`（把 `WHERE EXISTS` 去掉 → 两条都红）。
