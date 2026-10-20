---
description: 运行中输入插入 与 任务队列
---
# 运行中输入插入 与 任务队列（实现事实）

适用条件：改动 agent 循环边界、`run_inputs` / `run_queue` 表、`/api/runs/:id/input`、
`/api/sessions/:id/queue`，或前端输入区（作曲区）时先读本文。

## 两个能力与各自语义

1. **立即插入**（任务纠偏/信息补充）——`POST /api/runs/:id/input`
   - 不打断正在流式生成的一轮 LLM 请求，而是在**当前一轮 assistant 请求完成后的边界**注入。
   - 与既有协作式取消同一节奏：代价是延迟一个 LLM 轮次，收益是注入点永远安全。
   - 任务已终态（无活跃 entry）→ 409，且**不入库**（避免留下永远无人消费的孤儿输入）。

2. **任务完成后插入（排队）**——`POST /api/sessions/:id/queue`
   - 会话忙时不再 409，而是 FIFO 入队；当前任务终态后自动提交下一个。
   - 会话空闲时入队即出队执行（`agent::promote_queued_now`）。
   - 撤销：`DELETE /api/sessions/:id/queue/:qid`。
   - 编辑（尚未开始前改正文）：`PATCH /api/sessions/:id/queue/:qid`，体 `{"content": "…"}`。
     **只改 `content`**：`images` 与 `mode`（只读标记）由服务端原样保留 —— 请求体刻意没有 mode
     字段，否则「编辑」就成了「改一次错别字即静默扩权」的入口（`QueuedRun::mode` 存在的理由）。
     校验复用 `validate_input`（空正文 400、超 1 MiB 413）。条目不存在 / 不属于该会话 /
     **已被出队**（并发）→ 404，且不凭空造条目；返回的是**服务端落库后**的那一份。
     护栏：`db::tests::编辑排队条目只改正文并保留模式与图片`、
     `routes::tests::编辑排队任务只改正文且校验归属`，前端 `queueScope.test.mjs::编辑接口的请求形状`
     （真调 API 层并 stub fetch，断言 PATCH + 请求体里只有 content）。

## 注入点（关键不变量）

注入只发生在 `agent/mod.rs::run_exec` 主循环顶，紧随 `sink.cancelled()` 检查、`stream_round` 之前
（调用 `inject_pending_inputs`）。**绝不可插在工具轮中间**——那会插进 assistant(tool_calls) 与
tool 结果之间，破坏配对，上游以 400「tool calls and tool results do not match」拒收。

**收尾边界也必须注入（2026-10-12 修，勿回退）**：`inject_before_finish!` 宏在三个「成功收尾」
出口（工具轮的 `last_finish_summary` / `last_goal_report`、以及 `finish_nudge_retried` 用尽后
按正文收尾）之前再查一次 `sink.has_pending_inputs()`，有则注入并 `continue`。

- 为什么必需：模型的收尾声明与用户的插入可能落在**同一轮**——「上一轮 LLM 请求完成之后」
  与「任务结束之前」在时间上是同一个点。只认循环顶那个注入点，这批输入就落在「从未进过模型
  上下文、也不再有轮边界」的夹缝里：界面已按「已插入」呈现，模型却从未看到它（静默失效）。
- 不会死循环：每条输入只被消费一次（`take_inputs` 真删除），条数上限 `Db::MAX_INPUTS_PER_RUN`。
- 取消优先：`sink.cancelled()` 时不再开新轮，那批输入按 `finish_run` 的既有路径转为
  `messages(kind='input')` 行留在历史里（用户主动停止，本就不该再跑）。
- 护栏：`agent::tests::收尾边界到达的补入输入仍会被注入`（用闸门把「请求在飞」做成确定窗口，
  `stub_llm_gated`）。**反向对照**：把宏里的 `if` 改成 `if false` → 该用例在
  「必须再开一轮」那条断言变红（实测 left=1 right=2）。

注入行为与首轮 user 消息完全同构：`insert_message` 落库（`kind='input'`）+ `messages` 与
`msg_ids` **同步 push**（二者严格等长是项目核心不变量，只改一侧会导致压缩时静默错位）。
内容过 `augment_user_content`（@文件 / /技能），DB 存原文。

**呈现位置 = 真实时间线（2026-10-11 修，勿回退）**：插入消息作为**普通追加**落库
（`surface_seq` 为 NULL、按 id 排序），位于「上一轮全部输出之后、下一轮之前」——
注入点在轮边界，这恰好就是用户插入消息的时刻。旧实现用 `surface_seq` 中值把它锚到
「最后一条真实 user 消息（首轮提问）之后」（`insert_message_after` /
`last_user_message_id`，已随本次修复删除；`place_message_after_conn` 保留，仍服务
`backfill_dangling_tool_results`），后果是任务跑了很多工具轮后插入的纠偏在历史重建时
**跳到会话顶部**（用户报 bug：插入消息显示在上下文卡片下方）。实时视图的位置由前端
`insertAnchor`（提交时 block 数）独立负责，与落库顺序无关。护栏：
`agent::tests::补入消息注入后消息与id表仍等长`（断言 surface_seq 为 NULL 且历史顺序在
tool 行之后；反向对照：恢复锚定 → 顺序变 `[提问, 插入, 工具…]`、用例红）。

## 持久化（重启不丢）

- `run_inputs(run_id, content, images, consumed, message_id, created_at)`：内存队列的权威副本。
  `RunManager`/`RunEntry` 的 `inbox`（`Arc<Mutex<Vec<PendingInput>>>`）只是**副本**——
  `sink_for_session` 派生的旁路 sink 必须共享同一 `Arc`，否则旁路收到的输入进不了主循环。
- 消费是「取 + 标记」两步：`take_pending_run_inputs` 原子标记 `consumed=1`，插消息后回填
  `message_id`。崩溃窗口（已标记未回填，`message_id IS NULL`）在下次启动由
  `take_pending_run_inputs` 的条件 `(consumed=0 OR message_id IS NULL)` 重新取出，不丢输入。
- `run_queue(session_id, content, images, created_at)`：`dequeue_run` 单事务「取出即删除」，
  保证并发/重启下同一条不会被提交两次。

## 事件与前端

- 新增事件 `input_inserted { message_id, input_id, content, images }`：前端把乐观插入的气泡
  对齐到真实 message id。SSE 上可见其位置确实落在工具边界之后。
- **两档状态必须分开（2026-10-12 修，勿回退）**。界面上的区分就是「模型到底看到了没有」：
  - `pending`：已落库 `run_inputs`、等轮边界 → 「⏳ 已提交，等待生效」（虚线灰边）；
  - `inserted`：已并入上下文（只由 `input_inserted` 事件确认）→ 「↩ 任务执行中插入」。
  旧实现从提交那一刻就打 `inserted`，于是这段**可能长达一整轮 LLM 请求**的等待期里，界面
  陈述的是一件尚未发生的事。`handleInsert` 现在只打 `pending: true`，`input_inserted` 分支
  才置 `inserted: true, pending: false`。
- **上面两档只属于 `kind='input'`（用户自己插的话）**。后台任务结果回注（`kind='background_task'`）
  虽然走**同一个注入点**，但三档统一渲染成折叠卡片（待生效档在卡片头部标「等待生效」），
  不得退回这两档气泡——那会把宿主代写的结果说成用户插的话（2026-10-19 修，口径见
  `任务管理子系统.md` 的「kind 有三个出口」条）。
- **`insertAnchor` 必须在 `input_inserted` 那一刻取，不能取提交时**：两者之间隔着一整轮 LLM
  请求，那一轮产生的 block 在 DB 里排在插入消息**之前**（实测：请求角色序列
  `system,user,assistant,user,user`）。用旧锚点会让实时视图把这轮输出排在插入气泡**之后**，
  刷新（按 DB 重建）后又变样——而本仓铁律是「流式期顺序必须与 F5 后一致」。
  取当下 block 数用 `blocksCountRef`（`handleRunEvent` 是普通函数，闭包捕获的 `blocks` 恒为
  订阅时那一份）。
- 重拉必须**继承**运行期标记：`mergeServerHistoryWithInflight` 回填 `mid_turn` / `insertAnchor`,
  并把正 id 的服务端行一律归一为 `pending: false`（正 id = 真的落成消息了），
  而**负 id 行仍保持 `pending`**（它是 `mergePendingInputs` 追加的尚未落成消息的补入输入，
  后端以 `-run_inputs.id` 下发——「在列表里」对它不等于「已落库」）。
  不补 `mid_turn` → `ThreadPane` 把它当「本轮用户输入」而截断本轮输出；不补 `insertAnchor`
  → 它漂到 blocks 末尾。护栏：`contextHistory.test.mjs` 四条新用例。
- 两档状态的转移与落位集中在纯模块 `frontend/src/insertStage.js`（`pendingInsertMessage` /
  `applyInputInserted`），`App.jsx` 只在 `handleInsert` 与 `input_inserted` 分支各调一次。
  判据抽出来的理由与 `turnMessages.js` 同：内联在 `.jsx` 里就只能靠静态扫描来守，
  而「阶段写反」「锚点取错时刻」这类错误静态扫描挡不住。护栏：`insertStage.test.mjs`（10 例）。
  **反向对照**（两条都实测过）：把 `pendingInsertMessage` 的 `pending` 改成 `inserted` →
  阶段用例红；把 `applyInputInserted` 的锚点改回 `copy[optimistic].insertAnchor` → 锚点用例红。
- `mergePendingInputs` 给待生效项同时打 `mid_turn`（它们是**本轮之后**的上下文，见上条同一理由）。
- **终态收尾的第三档判据：本轮插过东西就必须回拉 DB**（2026-10-15 修，用户报「插入的气泡位置不对，
  多个移到最前面、或点停止后全部移到最后面」）。`streamFinalize.js::needsAuthoritativeReload(
  terminalStatus, authoritativeText, hasMidTurn)` 里 `hasMidTurn` 恒优先返回 `true`，
  与终态是 `done` / `error` / `cancelled` / `interrupted` 无关。
  - **为什么必须回拉**：插入气泡在实时视图里靠 `insertAnchor` 钉位，但本地乐观气泡是
    `setMessages((m) => [...m, newItem])`——**追加到数组末尾**；一旦 `busy` 变 false，
    `threadPane` 就退出 blocks 分支改走 `delayed: decorated.map(...)`，**纯按数组顺序**渲染。
    于是同一条气泡在终态后换了位置，而 DB 才是权威基准（`run_inputs` 行的真实位置）：
    回拉走既有 `reloadSessionMessages`，与 F5 后逐项一致。
  - 调用点在 `App.jsx::handleRunEnd`：`messagesRef.current.some((m) => m && m.mid_turn)`。
    必须有 `messagesRef`（与 `blocksCountRef` 同一手法）——`handleRunEnd` 是普通函数，
    闭包里的 `messages` 恒为订阅时那一份，读 state 永远拿不到本轮插入。
  - 第三参缺省 `false` ⇒ **既有调用点行为不变**（不插入的回合不多发一次请求）。
  - 护栏两条缺一不可：`streamFinalize.test.mjs` 的「本轮插过 → 四终态都要回拉」+ 负向的
    「没插入时不多发请求」；`insertStage.test.mjs` 的**接线守卫**（`App.jsx` 调用点必须真的传
    第三个实参，且该实参扫 `mid_turn`）——判据住在纯模块里、调用点在 App.jsx，
    **漏传实参时判据永不生效而单测照旧全绿**，这是本仓反复出现的静默失效形态。
- 终态 `applyFinalize` 清 `pending` 并置 `inserted`：`db::finish_run` 的终态事务会把未注入的
  `run_inputs` 补写成 `messages(kind='input')` 行再删副本——回合结束后库里它已是真实消息，
  不清就出现「实时说『等待生效』、F5 后说『已插入』」。
注入消息落位 = 真实时间线：`input_inserted` 分支里对**没有本地乐观气泡**的情形
（另一台设备插入 / 本端刚恢复）也要带上 `insertAnchor`，否则它会漂到 blocks 末尾。
- `mid_turn` 消息的**实时渲染定位**：`threadPane.jsx` 按 `insertAnchor` 钉在对应 block 之后
  （`midsAfter(n)`），anchor 为空或超界的归入 `midsTail` 兜底排在 blocks 之后。

### 【P1】刷新后插入气泡消失/错位：`mid_turn` 与 `insertAnchor` 都只活在内存（2026-10-18 修）

用户报：插入的文本气泡**F5 刷新或切换会话后不显示**。根因是**同一个断层踩了两次**：
运行期两个定位标记 `mid_turn` 与 `insertAnchor` 都是 `insertStage.js` 在乐观插入时打上的
内存字段，**DB 不存**（`messages` 表只有 `kind`）。重载后历史由 DB 重建，两个标记一个都不在。

- **第一半（气泡消失）**：`threadPane` 用 `!m.mid_turn` 找「本轮用户输入」算历史切点，
  那条 `kind='input'` 行丢了标记就被当成提问 → 切点前移到它之后 → **它之后的所有输出
  被 slice 掉**。实测该会话最后一条插入行之后有 149 条真实消息，全被截。
- **第二半（位置错）**：气泡找回后，5 条全挤在对话末尾（`firstInsertedRatio=0.993`）。
  `insertAnchor` 同样丢了 → 全落进 `midsTail` 兜底排到 blocks 之后。而它们在 DB 里的
  真实位置是散在整条时间线上的（idx 475/770/786/794/801）。

修法（判据全部收敛到 `frontend/src/turnCut.js`，纯函数 + 单测，`threadPane` 只调它）：
- `isMidTurnMessage`：`mid_turn`（内存态）与 `kind==='input'` / `kind==='background_task'`
  （**DB 权威**）**同等对待**——三个来源谁在场认谁；只认一个就会在另一半缺席的路径上丢身份。
  为什么 `background_task` 也算（2026-10-19 补）：后台任务回注与用户插入走**同一个轮边界注入点**
  （`inject_pending_inputs`），它同样不是本轮提问。不跳过它 → F5 后切点前移到它之后，
  而 blocks 从本轮第一个块开始编号 → 切点之前的工具行被**渲染两遍**（探针实测旧判据 end=4、
  新判据 end=1）。**`kind='goal_round'` 不得算进来**：目标轮提示词就是本轮的 user 输入（切点本身）。
- `historyEndIndex`：历史切点跳过插入行（否则截断其后输出）；切点之外的插入行
  若 `idx < end` 就交给 `decorated.slice`（DB 顺序即真实时间线，**不要挪**）。
- `inferAnchorFromTools`：无 `insertAnchor` 时按「该插入行之前**本轮内**执行过几个工具」映射到
  blocks 的同序号 tool 块之后。**为什么能这么映射**：`messages` 与 `blocks` 的 id 不能互查
  （前者 DB 自增，后者 `run:<runId>:tool:<callId>`），但 DB 里每条 `role='tool'` 行与
  blocks 里每个 `type='tool'` 块一一对应且同序，工具序号是两者共用的时间线锚点。
  **第四个参数 `turnStart`（= `historyEndIndex` 的返回值）必须传**（2026-10-20 修，勿回退）：
  两侧统计范围必须对齐——`blocks` 只含本轮块，因此只能数本轮的工具行。旧实现从
  `messages[0]` 数起，前几轮的工具行被算进来 → N 远大于本轮工具块数 → 落到「工具块比 DB 少」
  兜底 → **一律返回末尾**。用户报的症状就是「任务执行中插入 / 任务结束卡片固定在会话底部」。
  实测（会话 3eb4…，运行中 F5）：插入行之前全表 336 个工具行、本轮只有 6 个，本轮共 32 个
  工具块；旧口径钉在 DOM 553/556（末尾），新口径回到真实位置。
  真实快照对比（同一份 DB 数据，旧锚点 → 新锚点）：插入行 418 `86(末尾)→16`、
  插入行 661 `47(末尾)→11`、后台任务卡 682 `47(末尾)→29`（本轮块数 47）。

护栏：`frontend/src/turnCut.test.mjs`（23 例，已登记进 npm test）。反向对照逐条实测过：
删 `|| m.kind === INPUT_KIND` → 切点用例红；删 `|| m.kind === BACKGROUND_TASK_KIND` →
「后台任务回注行不得成为切点」红；把 `goal_round` 也加进去 → 防修过头那条红；
把 `splitMidTurnMessages` 改成一律进 live → 红；把 `inferAnchorFromTools` 改成直接退末尾 → 红。
浏览器实测修复后 5 条气泡回到 354/538/554/562/568。
2026-10-20 补两条对应 `turnStart` 的反向对照（都实测转红后还原）：把 `from` 退回常量 0 →
「只数本轮的工具行」「后台任务结束卡同样按本轮工具序号落位」「本轮内没有工具」三条红；
把 `threadPane` 调用点的第四个实参 `end` 删掉 → 接线守卫那条红。
- `handleSend` 收到 409「已有任务在运行」时**自动降级为排队**，这是「依次提交多个任务」的主路径。
- 输入区按钮：busy 时并列「插入(↩)」+「排队(≡)」+「停止」；空闲时「排队(≡)」+「发送」。

## 队列条的前端归属门禁（`queue-bar`，2026 修复）

**状态形状与判据集中在纯模块 `frontend/src/queueState.js`**：`EMPTY_QUEUE` /
`queueFor(sessionId, items)` / `isQueueForSession(queueState, sessionId)`。
`App.jsx` 不得自己造 `{ sessionId: null, items: [] }` 字面量（有静态用例钉住）。

两条硬规矩：

- **`refreshQueue(sid)` 必须由调用方显式传目标会话**，不得读 `currentIdRef.current`。
  ref 是在**渲染期**赋值的，所以切会话路径上 `setCurrent(s)` 之后紧接着读它拿到的仍是
  **上一个**会话的 id；F5 恢复会话时它甚至还是 `null`（于是直接早退，队列从未被拉过）。
- **渲染处用 `isQueueForSession(queue, current?.id)` 强制归属**，与撤销条
  （`runChanges.isUndoForSession`）同一手法。只靠「切换时清空」挡不住：清空发生在请求**之前**，
  被污染的响应是之后才到的。

修的两个用户可见 bug（同源）：

1. 「待执行 N」提示条在**切换会话或 F5 刷新后消失**——队列其实还在服务端，只是从没被拉过。
2. 提示条**跨会话显示**——旧会话的队列渲染在当前会话上。

回归用例 `frontend/src/queueScope.test.mjs`（9 例，随 `npm test` 运行）：归属判据真值表 +
静态不变量（不许出现无参 `refreshQueue()`、不许自造队列字面量、门禁必须紧贴 `.queue-bar`）
+ 编辑提交的会话归属与请求形状（真调 API 层 stub fetch）。
两个 bug 各自做过变异还原，均转红。

- Enter 绑定：busy 时 **Enter = 排队**（`handleQueue`）、**Ctrl+Enter = 插入**（`handleInsert`）；
  空闲时 Enter = 发送。排队队列显示在输入区上方的 `queue-bar` 面板，可逐条
  **撤销**（✕）与**编辑**（✎ → 行内 textarea：Enter 保存 / Shift+Enter 换行 / Esc 取消；
  编辑只改正文，图片与只读标记由服务端保留）。

## 验证队列相关 UI 的前提：把「会话保持忙」变成确定性条件

队列只在会话**忙**时堆积（空闲时 `promote_queued_now` 立刻出队），所以任何「队列条显示」的
浏览器验证都必须先让会话忙起来并**保持**忙。靠真实模型不够确定——它一返回任务就终态。

可行的确定性做法（已实测）：
1. 起一个**黑洞 TCP 服务**（`TcpListener` 接受连接后不读不写不回）；
2. 把实例的 LLM `base_url` 指向它（`PUT /api/settings` 的 `llm_models`），
   于是 `startChat` 的那次请求**永远挂着** → 会话稳定处于忙态；
3. 此时 `POST /api/sessions/:id/queue` 才真的入队（`GET` 回读到的 `queue` 长度即断言的依据）；
4. 浏览器里就能稳定观察到 `queue-bar` 的显示/隐藏。

验证环境一律**另起一个实例**（`CODER_DATA_DIR` + `CODER_PORT` 都换个值，用
`dist/coder/coder.exe` 同一个二进制）——不要拿 7610 的线上库做实验（会留下假会话与队列）。

浏览器侧的判据（本轮实跑过）：
- 刷新（`location.reload()`）后 `.qb-label` 仍在，且条数与服务端一致；
- 切到别的会话 → `document.querySelectorAll('.queue-bar').length === 0`；
- 切回来 → 恢复；
- 逐条点 ✕ 撤到空 → 条子消失（证明它真的是由队列驱动的，不是卡住的渲染）。
- 注意 `wait_until: 'networkidle'` 会超时：会话在跑时 SSE 长连接不断，永远不 idle，用 `'load'`。

## 验证「两档插入状态」的前提：把「请求在飞」做成**外部可控**窗口

两档状态的断言天然依赖一个精确事实：「插入发生在请求在飞期间」。真实上游的响应时间不可控，
靠 sleep 猜必然间歇失败。可行做法（2026-10-12 实跑）：

1. mock 上游在收到 `/v1/chat/completions` 后**先落盘请求体**，然后就**轮询等一个文件出现**
   才应答（探针脚本自己写：收到请求即落盘请求体，然后轮询等一个放行文件，配一个放行超时上限）；
2. 脚本等到 `req-001.json` 出现即「请求已在飞」→ 此刻提交插入 → 断言 ① 待生效；
3. 写 `release.txt` 放行 → 断言 ② 已插入。

界面侧的判据（本轮浏览器实跑，**两档都看了**）：
- 在飞窗口（`#root` 里有 `.send.stop` 即 busy）：`.msg-user.pending-input` 且角标文案
  含「等待生效」，**不得**含「任务执行中插入」；
- 放行后：`.msg-user.inserted` 且角标为「↩ 任务执行中插入」；
- 实时视图的子节点顺序 = `[提问, 首轮正文, 插入气泡, 下一轮正文]`，与 F5 后**逐项相同**
  （权威基准是 DB：实测 `/api/sessions/:id/messages` 的 user 行依次是
  `原始任务(kind=null)`、`纠偏(kind=input)`）；
- 上游侧旁证：第二次请求的角色序列是 `system,user,assistant,user,user` —— 插入消息在
  assistant 输出**之后**，证明注入确实发生在轮边界。

真跑 UI 路径（不是页内 fetch）的按键注入：用原生 setter 写 `textarea.value` 再派发 `input`
事件（React 受控组件必须走 setter，直接赋值 `value` 不触发 `onChange`），再派发
`KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true })`。

## 易踩的坑

- 队列深度有上限 `Db::MAX_QUEUE_PER_SESSION = 100`（**按会话**，非全局）。`enqueue_run` 超限返回
  类型化错误 `db::QueueFull`（`Display` 给出中文原因），`queue_run` 路由映射为 **429** +
  `{"error": "该会话的待执行队列已满（上限 100 条）…"}`。**不要**按错误字符串匹配来分支——
  用 `e.is::<crate::db::QueueFull>()`（字符串匹配会因改文案而悄悄退回 500）。
  计数与 INSERT 在同一持锁区间内完成，并发入队不会双双越界。
- 运行中补入输入有上限 `Db::MAX_INPUTS_PER_RUN = 100`（**按 run**）。`push_run_input` /
  `RunManager::request_input`（inbox 先拦）超限返回 `db::InputFull`，`input_to_run` 映射 **429**。
  判据同 `QueueFull`：`e.is::<crate::db::InputFull>()`。计数含该 run 全部 `run_inputs` 行
  （含已消费未终态的），终态由 `finish_run` 清掉。护栏：`db::tests::补入输入有上限_*`、
  `runs::tests::补入输入inbox有上限`、`routes::tests::补入输入超上限返回429`。
- 会话**空闲**时入队即出队（`promote_queued_now`），所以连续入队看不到队列堆积；
  要观察「稳定在上限」必须让会话保持忙。
- `promote_queued_run` 必须是**同步**函数：它与 `run_dispatch` 互相调用，任何一方是 async 都会让
  编译器在 auto trait 边界处陷入类型循环（E0391）或推断不出 Send（tokio::spawn 要 Send）。
- `validate_input` 是 `/api/chat`、`/runs/:id/input`、`/sessions/:id/queue` 三入口共用的上限校验，
  新增输入入口必须走它，否则会绕过 1 MiB 正文 / 8 MiB 图片上限。
  **这两个上限此前是「声明了但永不生效」**：axum 默认请求体上限 2 MiB 在业务校验之前就拦掉
  了请求，所以 8 MiB 图片上限实际是 2 MiB。2026-10-21 起 `main.rs` 显式抬到
  `MAX_REQUEST_BODY_BYTES` = 12 MiB，业务上限才真正到达业务层（线上实测 3 MB 请求 → 404
  「会话不存在」，即已进入 handler）。新增**任何**接收 body 的端点时，其上限必须 ≤ 12 MiB。

## 侧栏「运行中」标记（`frontend/src/sessionRunning.js`）

判定口径**集中在纯模块** `frontend/src/sessionRunning.js`（`isSessionRunning` / `sessionRunningPhase` /
`hasAnyRunningSession`），`App.jsx` 的 `SessionRow` 与轮询节奏 `anyRunningRef` 共用它——
**不要在两处各写一遍**，口径漂移会表现为「标记亮着但用慢节奏轮询」。

**判据必须包含 `queued`，不能只看 `active_run`**：
`isSessionRunning(s) = active_run.status ∈ {pending, running} || s.queued > 0`。

为什么（这是用户报的真实症状「任务完成后标记还亮着/闪一下」的根因）：后端在任务交接时先
`finalize_run`（旧 run 落 done、释放 entry）**再** `promote_queued_run`（dequeue 使 `queued` 减一、
随后创建新 run）。这两个动作之间，会话摘要会短暂满足「无活跃 run」；若只看 `active_run`，
标记会在交接瞬间熄灭/闪烁。`queued > 0` 是同一事实的**先行可见信号**，用它兜住窗口。
**别把 `queued` 从判据里删掉**（有单测钉住，见 `sessionRunning.test.mjs`，随 `npm test` 运行）。

## 队列条的宽度与触摸热区（手机端「点不到 ✕」的根因，2026-10 修）

**`.queue-bar` 必须有确定的 `width`**：写 `width: 100%` + `max-width: 900px`。
根因与 `.undo-bar` 完全同一条：`.main` 是 `display: flex; flex-direction: column`，而
`margin: 0 auto` 在交叉轴上会**顶掉** flex 子项默认的 stretch → 条子改成按内容定宽；
`.qb-text` 是 nowrap（省略号），min-content 由此变成「一整行不折行文字」的宽度 →
360px 屏上条子撑出屏幕，被 `.main` 的 `overflow-x: hidden` 裁掉。
**被裁的恰好是右端**，也就是 ✎（编辑）/ ✕（撤销）按钮所在处：样式照画（部分可见），
手指落在屏外 —— 用户报的「待执行点不到 ✕」就是这个。`.plan-flag` / `.ws-missing-flag`
属同一族，一并补了 `width: 100%`。

触摸目标：条目按钮统一用 `.qb-act`（基础 26×26、窄屏 32×32）。**不要把 `.qb-del` 加回来** ——
它只有 12px 字号 + 2px padding（约 20×16px），触屏点不中。静态护栏在
`frontend/src/narrowLayout.test.mjs`（直接读 `styles.css`）。

底部发送区同理：窄屏 `.composer-bar { flex-wrap: wrap }`，按钮组包在 `.cb-actions`
（`margin-left: auto`）里整组换行右对齐。**不这么做**时，「附件 + 只读 + 模型 + 插入 + 排队 + 停止」
一行在 360px 屏上放不下，末位的「停止/发送」落到屏幕外点不到 —— 与 ✕ 是同一种横向溢出。
输入区占位提示按屏选词在 `frontend/src/composerHint.js`（窄屏短文案，只砍解释不砍操作键名），
其 `700px` 判据必须与移动端样式断点一致。
