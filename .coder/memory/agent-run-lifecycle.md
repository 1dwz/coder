---
description: agent 任务生命周期：反直觉事实与排查入口
---
# agent 任务生命周期：反直觉事实与排查入口

适用范围：排查「任务莫名中断 / 卡住不动 / 显示成功但没做事 / 停止按钮无效」这类问题。
以下均为实测结论；与代码冲突时以代码为准。

## 终态与事件日志（最容易踩）

- `db::finish_run`（`db/mod.rs`）在**同一个事务**里 `UPDATE runs`、删掉该 run 的
  **重型流式事件**（`delta`/`block_delta`/`tool_result`/`block_done`/`tool_start`/`block_start`），
  **并写入一条紧凑的 `outcome` 摘要**。
- 因此终态 run 的 `run_events` 恒为 **1 行**（那条摘要），不是 0 行。摘要约 84~100 字节，
  而被它取代的重型事件单条可达 129 KB（会把整份工具输出再存一遍，而同内容已在
  `messages.tool_result`）。故「只留摘要」既保住空间收益，又恢复取证能力。
- 摘要形状（与 `routes::terminal_payload_json` **同构**，两处共用同一映射，勿各写一份）：
  `{"type":"done|error|cancelled", "outcome":true, "terminal":true, "status":<真实状态>, "message":<原因或空>}`。
  - `outcome:true` 是**稳定的清理标记**：SQL 清理用 `json_extract(payload,'$.outcome')` 判定摘要，
    而**不用 `type`**（`type` 随终态取 done/error/cancelled，写在 SQL 里要枚举、易漂移）。
  - `terminal:true` 使这条摘要在 SSE 重放时**本身就是合法终态事件**。漏了它，重放该事件的
    客户端会因 `type` 不在 `done/cancelled` 而卡住不收尾。
- **排查入口**：想知道「某任务怎么结束的」，直接查它 `run_events` 的那一行摘要，无需从 `messages` 反推：
  `SELECT payload FROM run_events WHERE run_id='<id>'`。

## SSE 终态收尾（两条路径，缺一不可）

终态 run 的事件已被清成只剩摘要，因此订阅端有两种收尾情形，`routes::run_events` 都必须处理：

1. **重放到摘要**（`last != since`）：摘要带 `terminal:true`，客户端直接按既有契约收尾，不再补发。
2. **起点已越过摘要**（`last == since`，如 `Last-Event-ID` 已到末尾）：DB 里没有可重放事件，
   必须由 `routes::terminal_event_payload` **合成**一条终态事件，否则 SSE 以空 EOF 结束，
   浏览器 EventSource 会反复重连且前端**永远收不到 onEnd**。

合成文案：`done`/`cancelled` 留空；`interrupted` 带「中断」并透传 `runs.error`（缺失时给可读兜底）；
其它透传真实 `runs.error`。**不得硬编码「任务已结束」**——那会丢掉失败原因。

## 终态取值与前端契约

- 状态集合：`pending` → `running` → `done` | `error` | `cancelled` | `interrupted`。
- 前端 `subscribeRun` 判定「终态」的条件是 `type === 'done' || type === 'cancelled' || terminal === true`。
  **单看 `type === 'error'` 不终止**。
- 服务端合成终态事件时，`interrupted` 在协议层仍映射为 `type: "error"`，靠额外的 `status` 字段与
  `message` 文案区分；前端据此渲染「已中断：…」。
- `status='interrupted'` 的**唯一写入者**是 `subagent/mod.rs::recover_stale`，且只作用于**子代理子会话**。
  主会话的 run 不会自然变成 interrupted。
- **同一套终态判据在 `GET /api/runs/:id/status` 里复现过一次**（→ `terminal:true`）。
  改状态集合时两处都要改；漂移会让「回前台重对齐」把仍在跑的任务误判为已结束
  （详见 `.coder/memory/前端前台后台同步.md`）。

## 取消（停止按钮）语义：协作式，且工具执行期间必须可打断

**结论**：取消是**协作式**的——`RunManager::request_cancel` 只把 `watch` 标志置 true，
**不** abort future。因此「能不能停」完全取决于代码在哪些 await 点主动读这个标志。
**工具执行期间的 `.await` 曾是盲区**（`wait_task` 是纯 `sleep` 轮询、上限 `ASYNC_HARD_LIMIT` 即 24 小时），
信号发出后无人在等 → run 一直停在 `running`，用户看到的就是「停止无效、无法终止」。

**取消检查点必须齐备（三处，缺一不可）**：

1. `agent/mod.rs` 普通工具执行：`tokio::select! { biased; _ = sink.cancelled_changed() => …, r = <工具体> => r }`
   —— 取消即 drop 工具 future。`run_command` 有 `kill_on_drop(true)`，子进程随 drop 被杀。
2. `agent/mod.rs` 子代理 `join_next` 回收循环：同样 `select!`，取消时 `join_set.shutdown().await`。
3. `tools/tasks/mod.rs::wait_task`：`sleep` 换成 `select! { sleep / ctx.cancelled() }`，返回「等待已中止」文案。

**取消信号如何进工具层**：`RunSink::cancel_receiver()` → `ToolContext::with_cancel(rx)` →
`ToolContext::cancelled()`（`cancel == None` 时 `std::future::pending()`，即退化为只有另一分支有效）。
`ToolContext` 是**带外通道**，不进 args，外部 MCP / 插件工具拿不到它——它们只能靠上面第 1 条的
`select!` 被 drop 掉。

**语义边界（有意为之，勿改）**：

- 取消的是**本次 run 的等待**，**不是用户的后台任务**。`wait_task` 被取消后后台任务继续运行，
  返回文案明示「任务本身仍在运行，可用 get_task_output / kill_task」。
- 终态由 `finalize_run` 写 `cancelled`。

**前端配套**（`frontend/src/App.jsx::handleStop`）：`activeRunRef` 为空时先 `getActiveRun(sid)`
兜底解析 run id 再发取消；取消请求失败时**不**乐观复位 `busy`，并如实报错。
旧实现是 `if (runId) cancelRun(...)` + 无条件 `setBusy(false)`，runId 为空时静默什么都不做，
正是「点了没反应」的成因之一。

**回归护栏**：`tools::tests::wait_task_可被取消立即打断`、
`agent::tests::wait_task中取消run能及时终态化`。

## 「静默 done」缺陷（勿回退）

- 旧行为：`run_exec` 把所有「无工具调用」的一轮当最终回答（`return Some(text)`），`finalize_run` 写 `done`。
  模型只发出一句开场白（`tool_calls` 为空）时，任务以 `status=done` 结束，**日志一切正常、界面显示完成**，
  而实际什么都没做。
- **正确结束条件（现行为）**：本轮成功执行了内置工具 `finish_task`（结果 JSON 同时
  `ok:true` 且 `finished:true`）→ `return Some(...)` → `done`；
  或**追问过一次后模型仍以正文收尾** → 同样按 `done`（见下条）。
  - 非空 `summary` 作为终态正文；空 summary 回落到本轮 assistant 正文。
  - `persist_tool_results` 会 `to_string_pretty`，解析必须吃得下带换行的 JSON。
  - `finished:true` 但 `ok:false`（参数校验失败）**不得**收尾。
  - 同轮其它工具 + `finish_task` 混发：本轮工具全部跑完后结束（任一成功 finish 即可）。
- 无工具 + 有正文：落库正文后追问一次（`FINISH_NUDGE_HINT`）；**第二次仍以正文收尾就按
  `done` 结束**（终态正文 = 最后一轮的正文），不再记 `error`。
  - 为什么改（2026-09-25 实测）：只读模式的两条真实任务都给出了完整正确的结论，只因为
    没调用 `finish_task` 就被记成 `error`「模型连续两轮都没有调用 finish_task，请重试」。
    那不是失败，而且「请重试」会诱导用户重跑一次已经成功的任务。
  - 追问这一轮**保留**：它确实能拉回只说了句开场白就停下的模型；拉不回来才按正文交付
    （与 codex 的 end-of-turn 语义一致）。
  - 复述的**显示**已在渲染层折叠（2026-09-25）：`messages` 里仍留两行同内容正文（审计事实
    不变、也不改流式），但 `frontend/src/messageDecorate.js` 会把除最后一条以外的逐字复述
    标 `dup_text`，`MessageView` 不渲染它们。为什么不在落库或流式侧动手：实时流已把两段
    都发给过用户，删一行会让「实时看到两条 / 刷新只剩一条」重新分叉。
    ⚠️ 判据允许**中间隔空正文的过程行**（实测形状是「复述 → 调一个工具 → 再说一遍」，
    纯相邻判据对它无效），而任何有正文的行（用户输入、摘要卡、带正文的工具轮）都打断链条。
- 无工具 + 无正文：先追问一次（`EMPTY_ROUND_HINT`），仍空轮则 `emit error` + 返回 `None`。
- 取消 / panic / 截断两次 / 空轮两次 **仍可**在没有 `finish_task` 的情况下终止为 `error`；
  `done` 的两条来源只有「本轮 finish 成功」与「追问过一次后仍以正文收尾」。
- **例外**：未配置 LLM 的 mock 路径仍直接 `return Some(reply)`（没有模型可调工具）。
- `run_exec` 内的标记变量语义各不相同，不要混用：
  - `RecoveryBudget { compact_used, retry_used, stream_continues }`：LLM 错误的两档恢复各自限一次
    + 流中断续写计数（**不是**单个 bool，见下文「终态错误的恢复分档」）
  - `continues_used`：输出未完成（截断 / 流中断 / 只有思考）时「续写」限次，上限 `MAX_CONTINUES`（=2）；
    流中断另有 `budget.stream_continues` 与 `MAX_STREAM_CONTINUES`（=3）——**两者分开计数、互不占用**
  - `empty_round_retried`：空轮追问限一次
  - `finish_nudge_retried`：有正文但未调 `finish_task` 的追问限一次
- 工具名是 `finish_task`（snake_case，与其它内置一致），容错匹配也认 `finish-task` / `FINISH_TASK`。
- 装配：`tool_catalog::append_conditional_defs` 恒追加；`GET /api/tools` 必须单独补上
  （条件性内置不在 `BuiltinTools::status()` 里）；前端 `TOOL_META` 必须有对应行。
- **终态结论必须落进 `messages`**（`agent::persist_finish_summary`）：模型常常只在
  `finish_task.summary` 里写结论、那一轮根本不吐正文。而 `finish_run` 在终态时会删掉该 run
  的全部重型事件、只留一条 `outcome` 摘要，前端对终态 run 一律改从 `messages` 加载
  → 不补这条 assistant 消息，**F5 之后用户在对话流里看不到答案**，只能在折叠的工具卡里找到。
  正文与 summary 相同时不补（否则同一段话两条气泡）。

## 结论只显示一次（`summary` = 唯一结论）

实测（2026-10-08，本机 7 次结束任务里 **6 次**）：模型在调用 `finish_task` 的**同一轮**
先写一段 1200~2500 字正文，再把措辞不同的同类内容写进 `summary`。库里两份都留（正确，
是审计事实），但**渲染层必须收敛成一份**，否则用户看到「正文气泡 + 工具行摘要 + 工具详情」
三份结论。

- **`summary` 是唯一结论**，渲染成默认展开的**结论卡**（`toolCards.jsx::FinishCard`）；
  同轮正文折叠成一行「过程叙述」可展开（`messages.jsx::ProcessNote`）。
- **两条渲染路径都要折叠**：本轮实时走 UI blocks（`finishCard.js::findCollapsibleLiveTextIndexes`），
  刷新后走 `messages`（`messageDecorate.js::findProcessTextIndexes`）。只做一条会重演
  「实时看到的与刷新后不一致」——本仓最忌讳的一类缺陷。
- 成功的 finish **不再渲染工具行**（结论就是那张卡）；失败/未收尾的照常渲染普通工具行。
  判据是 `ok:true` **且** `finished:true`，与后端 `last_finish_summary` 同口径
  （前端 `finishCard.js::isSuccessfulFinish`）。只认 `ok` 会把参数校验失败渲染成空结论卡。

### 折叠边界：`crossedTool`（三种真实形态逼出来的，别再简化）

判据必须**遍历每一次成功的 finish**（一个会话实测 1~3 次收尾；只看最后一次时 3 次收尾里
2 次没折叠）。每次从该 finish 往回走：

| 遇到的行 | 处置 |
|---|---|
| `tool` 结果行 | 置 `crossedTool = true`，继续 |
| `assistant` 空正文（工具调用行） | 继续 |
| `assistant` 有正文 且 `crossedTool === false` | **收下** |
| `assistant` 有正文 但 `crossedTool === true` | **停** |
| 其它 role（user / summary） | 停 |

三种实测形态（改了判据必须同时跑这三条）：

1. 正文 → 空 tool_calls 行 → finish（`120/121/122`）→ **要收**；
2. 过场自述 → 收尾正文 → finish（`148/149/150`，中间无工具轮）→ **两条都收**；
3. 过程简报 → 工具轮 → 收尾正文 → finish（`137…143/144/145`）→ **只收 143，137/140 不折**。

放宽成「上一条 user 为止」会在真实会话里误标 38 行；收紧成「只认紧邻的纯文本气泡」会一条
都折不到（实测 `process_text = 0`）。**本仓真实数据上正确值：逆向VIP 会话 finish=3 → 折叠 4 条。**

- 护栏：`frontend/src/decorateMessages.test.mjs` 第 16 组 + `finishCard.test.mjs` 的流式组。
  两条反向对照已实测会红：(a) 删掉 `crossedTool` 停判据 → 形态 3 红；
  (b) 只处理最后一次 finish → 多轮用例红。
- ⚠️ 测判据时**不要只断言第 0 条**：user 行被误标时界面看不出来（user 分支不读该字段），
  但它是错的。用 `every((m) => m.process_text !== true)` 这类全量断言。

## `summary` 必填，内容是 HTML `<body>` 内部内容

工具 description（`crates/app/src/finish.rs::body_html_contract`，`finish_goal.report` 共用同一份）
要求模型传入 **body 内容**（不是完整文档、不是 Markdown）。后端 `finish::normalize_body_html`
负责规范化：完整文档 / `<body>` 外壳取内部内容；`<style>/<link>/<script>/<iframe>` 移除；
无标签的纯文本转义后包成 `<p>`；缺失 / 空 / 非字符串直接 `ok:false`（任务不结束）。
可用内联 `style` + 主题变量 + 一套预定义类名。落地链：`marked.parse` →
`DOMPurify.sanitize` → **结论卡样式收口**。

- **DOMPurify 实测行为**（2026-10-08，真实 Chromium，marked 18 + DOMPurify 3.4.15）：
  内联 `style` **保留**（连 `position:fixed;inset:0;z-index:99999` 都留）、`var()` 可用；
  `<style>` 标签**剥掉**、`<script>` / `onerror` / `javascript:` 清除。
  即「安全」由 DOMPurify 负责，「不脱离卡片布局」必须**自己收口**。
- 收口实现 `frontend/src/finishCard.js::stripUnsafeStyleProps`：按属性名剥掉
  `position` / `inset` / `top|right|bottom|left` / `z-index` / `float` / `transform` /
  `animation` / `transition` / `filter` 等，其余声明与 `var()` 原样保留；去掉 `!important`。
  由 `markdown.jsx::MarkdownBody` 的 `styleGuard` 在渲染后调用。
- 类名清单**三方一致**（后端 description / `finishCard.js::CONCLUSION_CLASS_NAMES` /
  `styles.css` 的 `.conclusion-body .fcon-*`），`finishCard.test.mjs` 用**边界匹配**钉住。
  漂移是静默失效（界面不报错，只是类名没有样式）。
  ⚠️ 判据不能用 `css.includes('.fcon-kpis')`：改名成 `.fcon-kpis-REMOVED` 时子串判定
  **仍然通过**——反向对照当场抓到过这个假绿，必须用 `\.name(?![\w-])`。
- `summary` 上限 `finish.rs::MAX_SUMMARY_CHARS = 8000`（硬上限，**补出的结束标签也计入**）：
  HTML 比纯文本多占约 30%~60%，4000 会把正常规模的卡片拦腰截断。
  超限时走 `finish.rs::truncate_at_boundary` **按标签边界**截（回退上限 `TRUNCATE_BACKTRACK_CHARS = 4096`），
  得到结构合法的前缀而不是半截标签。上界仍必须有（该结果会随每轮请求重复进上下文）。
- 模型仍可能把 HTML 包进 ```html 围栏 → `unwrapCodeFence` 剥掉外壳，否则渲染成一整块源码。

### 结论卡「渲染不完整」的三个真实成因（2026-10-08 修复，勿回退）

用户报「HTML 渲染有问题、不完整」时按这三条查，**都不是 Markdown 管线的问题**：

1. **`.conclusion-card` 曾是 `overflow: hidden`，静默裁掉超宽内容。**
   模型写出长路径（不换行）/ 宽表 / `white-space: pre` 的长代码时，超出卡片右边界的部分
   被直接裁掉，界面上**没有任何报错**——这正是「只渲染一半」的观感来源。
   现行为：卡片**不设** `overflow: hidden`（`min-width: 0` 让它可收缩），横向溢出交给
   `.conclusion-body` 的 `overflow-x: auto`，宽表另有 `.table-wrap` 的横向滚动。
   实测：注入超长路径 + 宽表 + 300 字符 `<pre>` + 14 个分节后，卡片外溢元素数 = **0**，
   宽表在 wrap 内滚动（720→770）、长代码在 pre 内滚动（718→1746），内容可滚到而非消失。
   护栏：`finishCard.test.mjs` 的「结论卡不再裁掉内容」组（5 条，逐条反向对照已实测变红）。

2. **摘要按字符截断后 HTML 标签不闭合，浏览器会静默补全 → 尾部整块消失。**
   后端现行为：`finish.rs::truncate_at_boundary` **按标签边界**截断（先从硬切点向前找 `>`，
   再从那里向前回退到标签栈能配平的位置，补上未闭合标签的结束符；回退上限
   `TRUNCATE_BACKTRACK_CHARS = 4096`，配不平就退回硬切点以保「有界」）。
   `MAX_SUMMARY_CHARS = 8000` 仍是硬上限，且**补出的结束标签也计入该上限**。
   历史：旧实现是 `chars().take(8000)`，切点几乎必然落在标签中间，实测把
   `<div class="fcon-section"><p>…`（未闭合）写入 DOM 后浏览器自动补 `</p></div>`，
   **DOM 里完全看不出缺失**——所以这条靠肉眼与 DOM 检查都发现不了。
   现行为：`finishCard.js::isTruncatedHtml` 在**渲染前**判定，命中时卡片头显示 `已截断` 徽标 +
   正文顶部一条 `fcon-note fcon-warn` 说明「完整结论请分段输出或写入文件后 read_file」。
   ⚠️ 判定必须容忍 `<br>` / `<img>` / `<hr>` / `<span />`，否则每张正常卡片都会被误报。

### `isTruncatedHtml` 的假阳性：两个反直觉根因（2026-10-08 实测修复，勿回退）

用户看到 `已截断` 徽标但卡片内容其实是完整的时，按这两条查：

1. **正则不能用 `y`（sticky）标志。** sticky 要求匹配**恰好从 `lastIndex` 开始**，
   所以 `exec` 返回 `null` 的含义是「此处没有标签」而不是「没有更多标签」。
   正文里夹一个汉字或空格（`用 </p>`）就会让它直接 `null` → 循环误以为扫完 →
   栈里留着 `<p>` → 完整配平的卡片被判「已截断」。**正确取值：用 `g`（非 sticky）**，
   它从 `lastIndex` 向后搜索，`null` 才是真的「没有更多标签」。
   实测取证：同一条正则 `g` 在 `'用 </p>'` 上匹配 `</p>@2`，`gy` 返回 `null`。

2. **`<p>用 Vec<String> 即可</p>` 不需要任何「泛型过滤」。** `<String>` 会被当成开标签 `string`
   压栈，但末尾合法的 `</p>` 用 `lastIndexOf` 的**隐式闭合**连同它一并弹掉，净效应为零。
   实测：专门为此写的「泛型字面量过滤」与「`<pre>`/`<code>` 内容整段跳过」两条机制删掉后，
   全部用例行为不变（反向对照：删机制后跑 `node frontend/src/finishCard.test.mjs` 仍全绿），属堆在堆上的无效复杂度，已删。
   教训：**先复现再去写补偿机制**，否则会写出没人能验证且实际不起作用的代码。

必须保留的两条（删掉即回归）：
- 闭合标签按 `lastIndexOf` 隐式闭合——`<li>` / `<p>` / `<td>` 省略结束标签是合法高频写法，
  严格按栈顶配对会把这类正常卡片全部误报（实测 3 例）。
- **隐式闭合不得跨过未闭合的 raw-text 元素**（`<div><pre>a < b</div>`，`</pre>` 漏写）：
  否则 `[div, pre]` 会被 `lastIndexOf('div')` 一并弹掉、损坏的卡片被判正常。

3. **这条保护本身又出过一次假阳性（2026-10-08 真实浏览器实测，Node 单测当时漏了）。**
   正文里**提及** `<style>` / `<script>` 是高频写法（禁词清单：`<p>不要写 <style> / <script></p>`），
   它们被当成开标签压栈，紧接着 `</p>` / `</div>` 的 `lastIndexOf` 之后恰好坐着这两项，
   保护就把**合法的闭合标签**也拦了 → 栈永远清不掉 → 一张完全配平的卡片被判「已截断」。
   修法 `finishCard.js::rawTextBlocksClose`：`pre`/`code` 一律保护（出现即真代码块）；
   `script`/`style` 只在**本行内能找到它自己的闭合标签**时才保护（说明是真元素）。
   取舍：「`<div><style>a{b:c}</div>`（style 自身漏闭）」与「提及 `<style>`」文本上不可区分，
   而 `<style>` 在本应用里是被禁用的标签（DOMPurify 剥掉、description 禁止），实际出现的是「提及」，
   因此选择不报后者——这是**有意的**，别当缺陷“修”回去。
   教训：**单测覆盖率不等于正确性**——同一份算法在 Node 与真实浏览器行为不一致时，
   要分别跑；本例两种环境的差异来自输入样本不同（模型实际写的是转义后的 `&lt;`）。

反向对照（已实测）：改回 sticky(y) → 7 条红；改回「闭合标签对不上栈顶即判截断」→ 2 条红；
去掉 raw-text 保护 → 2 条红；去掉「提及不拦」→ 1 条红。还原后 40/40 绿。

3. **超长卡片吃掉整条会话流（主观上的「看不全」）。**
   实测一张 6279 字符的卡渲染 3217px，视口仅 947px。
   **现行做法（2026-10-10 起）：结论卡正文不限高、不内滚**——卡片在 `.messages`
   （`overflow-y:auto`）里，纵向溢出交给会话流，读长结论就是往下滚对话。
   折叠态只需 `display:none`。旧做法 `max-height:70vh; overflow-y:auto`（窄屏 80vh）+
   折叠态 `max-height:none` 已废弃，勿回退：详情与反向对照见
   `.coder/memory/前端窄屏布局.md`「结论卡正文不限高」。

附带修复：`.conclusion-body .fcon-grid > * { min-width: 0 }`——网格子项默认 `min-width: auto`
会把整列撑破，两栏里放长路径是「缺一块」的高发位置。

**断言这类 CSS 的两个假绿陷阱（反向对照实测抓到，别再踩）**：
- 用 `css.includes('.trunc-badge')` 之类**子串**判定「样式存在」会被
  `-REMOVED` 改名 / 相邻兄弟选择器（`.trunc-badge + .meta`）骗过。必须定位**规则体**。
- 只取同一选择器的**第一条**规则体会漏掉真正生效的那条（`.conclusion-body` 被声明两次）；
  且 `max-height: <n>vh` 会被 `@media` 里的窄屏覆写满足——必须限定在基准规则块内取数。
- 写反向对照脚本时先确认**文件行尾**：用 `\n` 拼出的多行替换串在 CRLF 文件上永远不命中，
  脚本若只 `if (src.includes(needle))` 再替换、否则静默跳过，就会「对照成功」而根本没破坏任何东西
  （2026-10-09 实测命中一次：门禁照常绿，误判为「断言是假绿」，实际是变异没生效）。
  正确写法：匹配用 `new RegExp(needle.split('\n').join('\\r?\\n'))`，且**未命中必须 exit 非 0**
  （变异失败 ≠ 门禁通过）。
- 「`styles.css` 是全仓唯一的 CRLF 文件」这句**已过期**（现行清单见 `.coder/memory/前端视图拆分.md`，
  实测 2026-10-09 为 13 个文件含 CR）。且 `git checkout -- <file>` 在 `core.autocrlf=true` 下会把
  原本 LF 的工作区文件**换成 CRLF**，所以同一文件两次操作之间行尾会变：探测行尾必须在**动手那一刻**做。

## 用假 LLM 端到端驱动 `run_chat`（测试装配）

`agent/tests.rs` 末尾的 `stub_llm(...)` 是**唯一**能在不依赖外部网关的情况下跑进主循环的装配
（其余 `run_chat` 用例走未配置 LLM 的 mock 分支，不进循环）。要点与坑：

- 脚本是一个 `Vec<String>` SSE 应答队列，**脚本条数 = 断言里的请求条数**；耗尽后返回一句
  可辨识的正文，使「多发了请求」立刻变成可见的断言失败。
- 指向假 LLM 用 `settings::save_models`（`context_window: 0` ⇒ 不触发压缩，请求数才确定）。
- **必须先把会话标题改成非默认**（`db.rename_session`），否则首轮会后台派生一个*标题生成*
  LLM 请求，与本用例抢同一个脚本队列且时序不固定。
- **不要用 `list_run_events` 断言 `Done` 正文**：终态时重型事件已被 `finish_run` 清掉，
  只剩 `outcome` 摘要（只能断言 `status`）。终态正文的正确观测点是 `messages`。
- `spawn_run(state, run_id, true).await` 会等整个 run 收尾（含 panic 兜底），不需要轮询。

## 队列推进与终态的顺序（强制，勿回退）

`agent/mod.rs::finalize_run` 里三件事的顺序是**强制**的：

1. `db.finish_run(run_id, status, err)` —— 落 DB 终态
2. `state.runs.finish(run_id)` —— **释放内存活跃 entry**
3. `promote_queued_run(state, session_id, allow_subagents)` —— 推进队列

**`runs.finish` 必须早于 `promote_queued_run`**：后者的第一道守卫是「本会话已有活跃 run 就让位」，
而它读的是**内存 entry**（`active_run_for_session`）。若把推进提前，新任务会被这道守卫**静默跳过**：
队列永远不动、旧 run 的 entry 一直占着活跃位、侧栏标记永久亮着。

**正确做法**：保持上述顺序；「交接不空窗」交给**前端**的 `queued` 判据（见
`.coder/memory/run-input-and-queue.md` 与 `前端前台后台同步.md`），不要在服务端调换顺序。
DB 层测试 `runs::tests::终态后可立即创建同会话新run_交接无空窗` 钉住「finish_run 之后同会话可立刻插入新 run」。

**推进失败必须放回队列（2026-09-16 修正）**：`promote_queued_run` 用 `db.dequeue_run` 取队首
（「取出即删」，防并发/重启重复提交）。但若随后的 `create_with_mode` 失败，**必须把它重新
`enqueue_run` 回去**，绝不能直接 `return` 丢弃——`/api/sessions/:id/queue` 对用户的承诺就是
「当前任务完成后自动执行」，条目丢失即功能回归（任务凭空消失且无可察觉提示）。
失败只在两种窄窗口发生：① 并发 `/api/chat` 在「查活跃」与「建 run」之间抢占了活跃位（TOCTOU）；
② DB 瞬时错误。放回是安全的（原行已被原子删除，不会重复），代价仅是顺序可能变化。
放回自身失败（队列恰被灌满）只能记 error 日志，此时已无更好退路。
回归测试：`agent::tests::队列推进创建失败时把任务放回而不是丢弃`（已实测在旧行为下失败）。

## panic 隔离：所有 run 派发必须走 `agent::spawn_run`

**规则**：任何「启动一个 run」的调用点都必须用 `agent::spawn_run(state, run_id, allow_subagents)`，
不得裸 `tokio::spawn(async move { agent::run_chat(...) })`。

**为什么**：裸 `tokio::spawn` 下任务 future 一旦 panic，`finalize_run` 永不执行 →
① `runs.status` 永久停在 `running`；② `RunManager.active` entry 泄漏（`active_count()` 只增不减）；
③ `idx_runs_one_active` **永久**拦住该会话的后续任务（前端永远转圈、取消也无人接收）。
即「单点 panic 放大为会话永久不可用」。

**已覆盖的调用点**（改动时一并保持）：`routes/mod.rs::chat`、`main.rs::recover_runs`、
`agent/mod.rs::promote_queued_run`、`main.rs::make_subagent_runner`、`agent/mod.rs` 子代理 `join_set.spawn`、
`autopilot/mod.rs::execute_task` / `run_headless`（后者必须收尾——外部脚本按
`<数据目录>/autopilot/<id>.json` 轮询，不收尾会**永久阻塞**）。

**为什么不能只靠 `JoinHandle`**：无人观察时 `JoinError` 静默消失，必须 await 才能拿到 panic。

## 排查「任务卡在 running 不动」

按序查，不要靠猜：

1. `GET /api/health` → 看 `runs.active_entries` 与 `db.active_runs` 是否异常偏高。
2. 查 `runs` 表里 `status='running'` 的行及其 `updated_at`：长时间不推进即为僵尸。
3. 僵尸成因：**panic 未隔离**（见上节）；或进程被杀（看门狗重启、崩溃）→ 由启动恢复接住。
4. 僵尸 run 会**永久阻塞该会话**：`idx_runs_one_active` 限制每会话至多一个活跃 run，
   新任务会被 `create_run_if_idle` 拒绝。
5. 重启可解：`main.rs::recover_runs` 会重新调度 `pending`/`running` 的 run
   （`db::list_recoverable_runs` 已排除子代理子会话）。
   注意：`active_entries` 偏高**不一定**是僵尸——被看门狗重启打断的 run 会被重新拉起并继续跑，
   此时 entry 是**合理**的。先看 `updated_at` 是否在推进、`/api/sessions` 里对应会话是否真在执行。

## 上游流异常的表现

- 上游分片异常可能导致：正文与 `tool_calls` 都在，但 `finish_reason` 缺失；或 `arguments`
  分片未拼完、`name` 为空串。
- `llm/mod.rs::fold_stream_into` 对空串有保护（空 `id`/`name` 不覆盖已有值）；
  `ToolCallDelta.index` 超过当前长度时会补齐占位项。改动前先读该函数注释。
- 每轮 `content=None` 且无工具调用 = 空轮，由上述护栏接住。

## 流式请求的空闲上限（`SSE_IDLE_TIMEOUT_SECS`，2026-09-16 新增）

- 流式路径与工具执行都要 **有终止上限**。
- `llm/mod.rs` 的 `REQUEST_TIMEOUT_SECS`（300s）**只作用于非流式** `chat_full`；
  流式此前无任何总时长/空闲上限。现由 `spawn_stream_reader` 的
  `SSE_IDLE_TIMEOUT_SECS`（180s，两次 chunk 间最大间隔）兼底：超时投递 `LlmError::Upstream`
  并停流、释放连接；agent 侧走既有的「强制压缩后重试（仅一次）」恢复路径。
- 另一条兼底：`MAX_SSE_EVENT_BYTES`（16 MiB）限制单个未完成 SSE 事件的大小，
  防不换行的畸形事件让 `buf` 单调增长（长跑内存有界）。
- **不要**为了「看起来宽松」把空闲超时调得极大（等于取消该保护）；也不要调得
  比推理模型正常思考暂停还小，否则会误断正常长思考。180s 是这两者的折中。

## `redact_secrets`：错误片段入库前必须脱敏（2026-09-16 新增）

- 上游/网关错误页可能回显 `Authorization` / `sk-…` / `token=…`。
  `classify_http_error` 与 `emit_sse_event` 的错误文本会**落库并注入后续每轮请求**，
  因此上报前必须过 `llm/mod.rs::redact_secrets`。
- **实现要害（踩过死循环）**：循环内 `replace_range` 后必须把搜索起点推到
  **替换点之后**，否则「替换结果再次命中同一 pattern」会原地打转。
  调试期间曾因 `authorization:` 比 `authorization: bearer ` 短而无限循环；
  现每条 Authorization pattern 只处理首个命中即 `break`，其余两类循环均显式推进 `search_from`。
- 新增测试：`llm::tests::错误片段脱敏凭据`。若它「跑超 60 秒」即意味着又引入死循环。

## mock 回复的工具清单必须与真实下发同源

- mock 分支（未配置 LLM 时）列出的工具清单是用户核对「工具装配是否正常」的**第一处可见反馈**。
- 与真实下发各写一份装配逻辑会漂移（改一处忘另一处）。
  现两者共用 `agent/mod.rs::collect_available_tool_names`（内置 + MCP + 插件 + 条件性内置 → 去重排序）。
- 回归护栏：`agent::tests::mock回复的工具清单与真实下发同源`。

## 工具循环中断缺口的持久化（`backfill_dangling_tool_results`，2026-09-17 新增）

- **缺口从何而来**：工具循环里 `assistant(tool_calls)` 先 `insert_message` 入库、tool 结果
  **后**入库（`agent/mod.rs` 的两个调用点）。进程在两者之间被杀（本项目自迭代构建时
  看门狗重启正是这种情形）→ DB 永久留下「有调用无结果」。
- **旧行为（只有读取侧自愈）**：`heal_orphan_tool_calls` 在内存序列里补占位、**不写回 DB**。
  于是 ① 用户重开会话看到的仍是「助手说了要做但什么都没发生」（前端 `ToolRow` 的
  `done = !!msg.tool_result` 恒为假 → 那行永远显示「运行中」），无从判断是被中断；
  ② 缺口只能靠每次重放重新推断，属**隐性状态**。
- **现行为（写入侧落盘）**：`db::backfill_dangling_tool_results(session_id, reason)`
  把占位 tool 行**落盘**，使中断成为可持久化、可展示的事实。
- **两个调用点（缺一即漏），且闸门不同**：
  1. `agent/mod.rs::run_exec` **入口处**（拿到 cwd 后、任何 early-return 之前）——注意
     mock 分支（未配置 LLM）会在历史重建前就 `return`，所以**不能**放在 `load_history` 之前；
     入口处才能覆盖 mock 路径。此处**不**看活跃闸门：重启后续跑时 run 已是 running，
     缺口正是上一轮被杀留下的，必须补。
  2. `routes/mod.rs::list_messages`——用户重开会话查看历史（不发新任务）时也能落盘。
     **会话仍有 pending/running 时绝对不能补**（`Db::session_has_active_run`）。
     未返回的 tool 是进行中，不是中断。
- **假中断（2026-09-21 实测，勿回退）**：进程从 23:41 一直活着，主任务派了
  `spawn_subagent` 跑了十几分钟尚未返回。用户刷新会话 → `GET /messages` 无条件
  backfill，把三条进行中的调用写成
  「工具结果缺失：上次任务中断（进程重启/看门狗重启）」。随后真结果入库变成
  同一 call_id 两行，自愈留下假失败、丢掉真结果。用户看到的就是「任务中断了」。
  判据：文案写「进程重启」但 `Get-Process coder` 的 `StartTime` 早于该 run 的
  `created_at` → 不是真重启，是误标。
- 护栏：`db::tests::活跃会话不把进行中的工具调用写成中断`、
  `routes::tests::活跃会话拉历史不把进行中工具写成中断`、
  `agent::tests::恢复子代理结果覆盖误标的中断占位`。
- **实现要害**：
  - 扫描（声明集 − 已有结果集）与插入**必须同处一个事务**。早期草稿「先持锁扫描、
    释放后逐条插入」在并发下（多标签页 GET、或 run_exec 与 GET 并发）会各自扫出同一
    缺口、各自插一遍 → 同一 call_id 多行占位。单事务下第二个调用看到已补写的行而天然幂等。
  - 扫描过滤 `superseded_by IS NULL`：被压缩取代的历史声明**不补写**——那段历史不再进
    上下文，补了只会制造游离 tool 行（反被 heal 删除）。
  - 占位行用 `place_message_after_conn`（`db/mod.rs` 的自由函数，供事务复用）
    锚定在声明它的 assistant 之后；同一 assistant 多个缺失调用的后续占位锚定**刚插入的行**，
    保证按声明顺序严格递增落座。（旧的 `place_message_after` 非事务包装已删。）
  - 占位行的 `tool_args` 带入**原始参数**（供前端回放命令摘要，与 `backfillToolArgs` 同源逻辑）。
  - 只补缺失项、绝不改写已有结果；解析 `tool_calls` 失败的行跳过，不阻断其余补写。
- **回归护栏**（`db::tests`）：`中断缺口落盘_只补缺失且幂等在assistant之后`、
  `中断缺口_并发调用不重复插入`（护栏针对上述并发缺陷）、`中断缺口_多个缺失按声明顺序落座`、
  `中断缺口_被压缩取代的声明不补写`。
- **端到端实测（2026-09-17，隔离实例 `CODER_DATA_DIR` + `CODER_PORT`）**：
  构造真实缺口后，`GET /api/sessions/:id/messages` 与 `POST /api/chat` 两条路径
  都把缺口落盘为显式占位、参数原样保留、重复 GET 幂等。

## 「循环中断、没有原因」的第二类成因（2026-09-19 修复，勿回退）

除 panic（`runs.error` = 「任务执行内部错误（panic）: …」）外，还有一类**静默中止**：
`runs.status='error'` 而 **`runs.error` 为 NULL**——用户看不到任何原因。实测线上库
`error`/`interrupted` 计数为 0（该路径长期未被触发），但代码路径确定存在。

两条成因与修法：

1. **`RunSink::emit` 写事件日志失败时不留原因**（`runs/mod.rs`）。
   `emit` 在 `append_run_event` 失败时直接 `return false` 触发任务终止，而该路径
   **不是** `ChatEvent::Error`，因此不写 `last_error`；`finalize_run` 取
   `sink.last_error()` 得 `None` → `finish_run(run_id, "error", None)`。
   修法：DB 失败分支补 `set_last_error("事件日志写入失败（数据库故障），任务已中止：{e}")`。
   **一处覆盖全部无原因路径**（工具轮广播 / `persist_tool_results` / `stream_round` 各类 UI 事件）。
   护栏：`runs::tests::emit写库失败时记录错误原因`（删表制造真实 DB 故障；已变异证伪）。

2. **`persist_tool_results` 先广播后落库**（`agent/mod.rs`）。
   旧顺序下 `emit` 失败会立即 `return`，该轮 tool 结果**永不入库**，而 assistant 的
   `tool_calls` 已落库 → DB 永久「有调用无结果」缺口。
   修法：**先 `insert_message` 落库、再广播**两条事件。DB 配对始终完整，广播失败只损失
   一次 UI 通知（订阅端可从 DB 重放补齐）。
   护栏：`runs::tests::工具结果先落库后广播`（源码结构位置断言；已变异证伪）。
   `insert_message` 自身失败仍只告警不中断本轮，交由 `heal_orphan_tool_calls` /
   `backfill_dangling_tool_results` 自愈。

**注意（易误判）**：`run_exec` 里取消路径的 `return None` **属正常**（终态写 `cancelled`、
原因非必需），不要为它补 error 事件。判断某条 `return None` 是否缺陷，先看
`finalize_run` 会走 `Some` / `cancelled` / `error` 哪一支。

## SSE 流自终止错误事件必须带 `terminal:true`（2026-09-19 修复）

`routes/runs.rs::run_events` 有三处**自终止**错误事件（发出后服务端随即结束该流）：
run 不存在、查询 run 失败、重放事件失败。它们由 `stream_error_payload` 统一构造。

- **必须带 `terminal:true`**：前端 `subscribeRun` 的收尾判据是
  `type === 'done' || type === 'cancelled' || terminal === true`（`frontend/src/api.js`），
  **单看 `type === 'error'` 不终止**。漏了 `terminal`，浏览器会把「服务端正常关闭」
  当作可重连断线，反复重订阅同一条不存在的 run，输入框持续「Agent 执行中」并保留停止按钮，
  直到 15 秒心跳（`REVISIT_INTERVAL_MS`）兜底才恢复。
- 护栏：`routes::tests::流自终止错误事件带terminal标记`（已变异证伪）。
- 排查入口（实测可复现）：
  `GET /api/runs/<不存在的id>/events?since=0` → 应立即返回一条
  `{"seq":0,"type":"error","terminal":true,"status":"error","message":"任务不存在"}`。


## 终态错误的恢复分档（`LlmError::recovery()`，2026-09-25 修复）

适用条件：改动 `agent/compaction.rs::try_recover`、`RecoveryBudget`、或 `LlmError::recovery()` 时。
**两档配额必须各自独立**（`RecoveryBudget { compact_used, retry_used }`），不得合回一个 bool。

旧实现（单个 `recovered_once`）的后果：一次**网络抖动**（`RetryAsIs`）就把「溢出压缩」那份配额
吃掉，紧接着上下文真溢出时直接以 error 终止任务——而它本可以压缩后继续。
反向（先溢出再抖动）同样退化。「两个不同处置动作各一次」才是自然语义，
而分档依据就是 `LlmError::recovery()` 已经给出的分类，不需要新增判据。

护栏：`agent::tests::瞬时抖动不消耗溢出压缩的配额`（反向对照：改回共用一份 → 变红）。

**症状不是崩溃，是白付代价**：`agent::try_recover` 原先对**任何**终态 LLM 错误都执行
「强制压缩 → 失败则降级硬裁剪 → 重试一次」。而硬裁剪是**会落库**的（把历史行标记
`superseded_by`，替换语义），于是：

- API key 填错（`Auth`）→ 压缩调用同样 401 失败 → **会话活动上下文被永久改掉** →
  重试还是同一个 401 → 报错终止。上下文的代价付了，故障一模一样。
- `Upstream`（含上游内嵌的 `invalid_request_error`）、`Parse` 同理。

修法是把判据放回错误分类（`LlmError::is_retryable` 的注释其实早就写着
「Overflow（上层走上下文压缩）」，只是**上层从来没匹配过 Overflow**——该变体被构造出来
却无人消费，这本身就是线索）：

| 档 | 错误 | 动作 |
|---|---|---|
| `Compact` | `Overflow` | 强制压缩后重试（失败降级硬裁剪） |
| `RetryAsIs` | `Network` / `Timeout` / `RateLimit` / `Server` | **不压缩**，原样重试一次 |
| `GiveUp` | `Auth` / `Parse` / `Upstream` | 只发可读 error 事件，不重试 |

- `RetryAsIs` 的集合**复用 `is_retryable()`**，不再抄第二份：两处各写一份就会漂移到
  「既不可自动重试、又要求原样重试一次」的矛盾态。护栏：`llm::tests::恢复分档与可重试集合不冲突`。
- 护栏：`agent::tests::非溢出错误只报错不动上下文`（断言返回 false、两份配额都未被消耗、
  内存上下文一字未动、库里 `superseded == 0`、且发出了可读 error 事件）；
  `溢出错误仍会尝试压缩后重试` 守住「别把该救的那档一起关掉」。
  已做反向对照：把实现改回无条件压缩 → 前者变红。

### 「200 + 内嵌 api_error」曾被判成不可重试，任务当场死（2026-09-25 真实事故）

本地网关（127.0.0.1:3099）当天两次把上游抖动包成 **HTTP 200 +
`{"error":{"type":"api_error","message":"api_error"}}`**，两个 run 直接 `error`，一次退避重试都没有。
当时的分档是「5xx → `Server`（可重试）；其余 → `Upstream`（GiveUp）」，
于是**一次靠重试就能救回的抖动，变成了用户看到的任务失败**。
查的时候注意：网关的 `/v1/models` 全绿、手动 curl 一条短请求也全绿 ——
故障是瞬时的，只有翻 run 的 `status.error` 才看得到 `上游返回错误: api_error`。

修的是判据而不是重试次数。`classify_inband_error()` 成为内嵌错误的**唯一**来源，
流式（`extract_stream_error`）与非流式（`parse_reply`）共用。顺带挖出更糟的一条：
**非流式路径原先完全不看 `error` 字段**，而 `RespBody.choices` 是 `#[serde(default)]`，
所以 `{"error":…}` 会解析成 `Ok(空消息)` —— 上游失败被伪装成「模型回了个空」，
静默、不落错误、也不重试（这条路径被压缩摘要调用用着，坏了连任务失败都看不到）。
同理 `{"choices":[]}` 与只有 `id` 的 200 响应现在也报 `Server`，不再静默成功。

判据的边界（放宽时最容易越线的地方，每条都有测试）：
- `invalid_request_error` 仍是 `Upstream`/`GiveUp`（重试必然还是同一个错）；
  **未知类型同理** —— 不得因为「大概也是瞬时」就顺手重试；
- 溢出关键词优先于内嵌 code：部分网关把溢出也报成 `api_error`，判成 `Server` 只会原地重试，
  判成 `Overflow` 上层才会去压缩上下文；
- 文案：`Server` 的 Display 从「上游服务错误(5xx)」改成「上游服务错误」——
  内嵌故障不是 5xx，写死数字等于对用户撒谎（`Server` 现在有两个来源，注释里写明了）。

护栏 `llm::tests::内嵌api_error在真实重试循环里被救回`：真 axum mock 网关 + 真 `chat_with_retry`，
断言的是**请求次数**（抖一次 = 2 次请求后拿到正文；请求不合法 = 1 次请求），
因为单测只能证明「分类函数怎么说」，证明不了「抖动之后回答真的回来了」。
反向对照：删掉新加的两个分支 → 该 E2E 与两条单测同时红（`25 passed; 3 failed`），
而「不可重试那一侧仍然守住」用例保持绿色（放宽判据时它必须变红才算真守住，实测没红 = 没越线）。

## 手动压缩上下文（`agent/manual_compaction.rs`，2026-10-07 新增）

压缩此前只有两个触发点，都在 run 内部：阈值触发（`needs_compaction`）与溢出错误自恢复。
两者都要求「提交一个新任务」，而用户想在不发任务的时刻整理上下文（刚结束一轮、
或明知接下来要读一大堆文件）时没有入口——走 `run_exec` 等于把「再跑一轮 agent、可能改文件」
当成整理上下文的代价，不成立。

**共用实现，绝不另写一套**：摘要走 `compact_with_llm`、落库走 `commit_compaction`
（自动/溢出/手动三条路径同一个入口）。三条路径的检查点因此逐字节同构
（同一信封、同一 `role="summary"` 行、同一 `superseded_by` 标记），`load_history` 重建时
无法也无需区分来源。写第二套压缩是这里最容易腐烂的方式：信封字段会漂移，
而漂移要到「重启后重建历史」时才暴露。

**三条边界，每条对应一类「用户丢历史」**：

| 边界 | 理由 |
|---|---|
| 有活跃任务时**直接 `Err` 拒绝**，且在调用摘要**之前**拒 | agent 手里握着内存 `messages`/`msg_ids`，此刻改库会让两者分叉（下一轮把已取代的行又发给模型）。判据用 `Db::session_has_active_run`（查 DB 的 pending/running），**不用内存注册表**——LAN 上另一台设备提交的任务同样要挡 |
| 压不动时 `compacted=false` + 原因，**不降级硬裁剪** | 自动路径「压不动就硬裁剪」是对的（它必须继续发请求）；手动路径照搬就成了「用户点一下按钮，早期对话被无声删掉」 |
| 摘要失败时**一条都不改库** | `apply_compaction` 是单事务；半途而废（历史已标记、摘要没写进去）等于直接丢历史 |

`rebuild_visible` 刻意**少做三件事**：不注入上下文段、不归位夹层/不补占位、不恢复子代理结果。
多做一件就是在库里造出用户没要求的行（尤其第一条：顺手注入会让「点了压缩」凭空多出一条消息）。
`heal_orphan_tool_calls` 只在内存里补，不落盘。

**先决条件的判断顺序也是有语义的**（被路由层用例当场抓到）：`messages.len() <= 1`
（没内容）必须排在 `llm_config_for`（解析模型）**之前**。反过来的话，一个空会话会先撞上
「未配置可用的模型」，用户于是跑去配模型——而这跟他按的按钮毫无关系（空会话配好模型照样压不动）。
一般化：**多条前置检查并存时，把「与用户动作最相关的那条」放最前**，
否则错误信息会把用户引到错误的排查方向。

**反直觉但必须保住的一条**：**被取代的上下文段仍算「已注入」**。`has_context_message`
数的是全量（含 `superseded_by` 非空的行）而不只可见行——一个会话一辈子只注入一条上下文段，
只数可见行的话，压缩把那条取代掉之后就会「再注入一次」，用户在历史里看到两遍工作区上下文。

**工作区根目录清单注入为「一次 `list_dir` 工具调用 + 结果」，不是上下文文字段**
（`agent/mod.rs::inject_workspace_files`，本轮改动）：
- 落库两行：`assistant`（带 `tool_calls`，`function.name="list_dir"`、`arguments='{"path":"."}'`，
  该行 `kind='workspace_files'`）+ `tool`（清单正文，`tool_call_id` 配对，用固定 id `ws-files-list-dir`）。
- 注入位置：与上下文段一样在 `rebuild_messages_from_history` 里、**`replay_history` 之前**
  （即紧跟 system），因此同样带有上面那条「已知缺口」的排序特征（历史之后/`surface_seq` 问题）。
- 幂等判据同源：查 `kind='workspace_files'`（`Db::has_kind_message`），**不做正文嗅探**；
  只看全量（含被压缩取代的行），理由与上下文段逐字相同。
- 目录不存在/不可读 → `collect_root_files` 返回空 → 不注入（该场景另有「工作区目录不存在」段）。
- 新增 `Db::has_kind_message(session_id, kind)`：`has_context_message` 现在转发它，
  新的一次性注入段各用自己的 `kind` 常量。
- 护栏：`agent::tests::工作区文件清单_注入为工具调用与结果`（断言 assistant+tool 相邻配对、
  两端落库、二次重建只注入一次）；反向对照=把注入幂等判据写成恒 false，该用例即红（已实测）。
  另一条 `重建_夹层历史归位且不丢真实结果` 传空 cwd 以隔离注入，避免角色序列断言被额外一对消息打乱。

护栏（`agent::tests` 共 9 条，走真 stub LLM + 真落库，不只测纯函数）：
`手动压缩真的落库_可见历史变短而原文仍在库里`、`有任务在跑时拒绝压缩且一条都不改库`、
`摘要不缩小时报错且历史完好`、`压不动时如实返回未压缩且不烧摘要调用`、
`空会话压缩返回未压缩且不向库里注入任何东西`、`会话不存在时报错而不是panic或静默成功`、
`预览只估算不写入且如实报告窗口与活跃状态`、`未配置模型时报错并说清是模型的问题`、
`手动压缩的检查点与自动路径同构_重建后不重复不丢失`。

两条装配要点（下次写同类测试直接抄）：
- 造「压得动」的数据必须**算 token**：`context::est_tokens` = (字符数+4)/2，
  `keep_recent_tokens` 默认 20000 且从尾部按组回退。12 轮 × 每条 4000 字 ⇒ body ~48k，
  尾部最多留 9 条 ⇒ 必有 ~15 条前缀可丢。1 轮 40 字 ⇒ 全被保留 ⇒ 压不动（用于反例）。
- `context_window` 必须自己传：现成的 `point_at_stub` 把窗口写死为 0（= 永不自动触发），
  而 `preview` 的 `auto_threshold_reached` 要测真/假两值，得能调窗口。两处共用一份就有一处测不到。

**已知的一个真实缺口（本轮未修，别当已解决）**：`rebuild_messages_from_history` 把新注入的
上下文段排在**历史之后**，所以 `replay_history` 的那一轮可能再注入一份，且 `surface_seq`
会把它排到当前用户消息之后（F5 后顺序是「上下文卡排在提问之前」，与运行期不一致）。
修法要动注入幂等（判据是 `Db::has_context_message`），超出本轮范围。

### 反向对照必须自己收尾（本轮实测踩到）

用「把源码改坏 → 看测试是否变红」验证护栏时，**探针被中断（kill / 超时 / 报错退出）
会把变异留在工作树里**，而后续探针会把这份**已污染**状态当作 baseline 备份，
于是所有结论都建立在坏代码上。本轮实测：`empty_outcome` 被留在 `compacted: true`
（= 未压缩也谎称压缩成功），下一次探针的 baseline 直接非绿才暴露。

三条硬要求：
1. 探针**跑完再读结果**，不要中途 kill；`finally` 里恢复备份。
2. baseline 非 0 就**立刻停手**（本轮脚本已内置该退出分支），否则每条变异都「看起来被抓住」= 假绿。
3. 过滤范围严格限定在自己的用例名。工作树里有别人的半成品时跑全量，
   别人的红会算进我的 baseline，同样造成假绿。

本轮还抓到两条**测试自身的漏洞**（都是变异 ②⑧ 实测暴露的，改前「看起来守得很严」）：

1. **「条数对得上」证明不了「位置对得上」**（变异 ②：落库区间整体平移一格）。
   原断言只检查「被标记的行数 == dropped_count」+「每一行都真实存在」，
   平移一格时这两条全部照过，而被折叠的其实是「最近一段的开头」、留下的是「最老的一条」——
   用户看到的上下文顺序直接错乱。补上
   `assert_eq!(superseded, ids[..dropped_count])`（被取代的必须是会话**最早** N 行）才真正守住。
   改库类断言必须钉住**具体行集合**，不能只钉条数。
2. **`unwrap_or(兜底值)` 那类分支，「有对象但字段为 0」永远测不到**（变异 ⑧：兜底值改成
   凭空猜的 999999）。`active_model_for_session(..).map(|m| m.context_window).unwrap_or(0)`
   里，`unwrap_or` 只在**解析不到模型**时才走到；只配一个「窗口=0 的模型」拿到的是 `Some(0)`，
   碰不到兜底值，于是该分支改坏了照样全绿。必须另造一条**一个模型都没有**的用例。
   一般化判据：断言 `x.unwrap_or(D)` 的结果时，要分别构造
   「`x=Some(D 之外的值)`」「`x=Some(与 D 恰好相同的值)`」「`x=None`」三种，
   第二种尤其关键——它证明你测到的真是兜底而不是巧合。
3. 顺带一条前提性缺陷：预览那条用例原先用**压不动的小数据**，于是「预览不得写入」
   是因为前提不成立而恒真。改成真的压得动的体量后，变异 ⑨（preview 里多手调一次压缩）才变红。

反向对照的实际结论（逐条改坏 `manual_compaction.rs` 的 9 个判据，**9/9 全部被抓住**）：
① 去掉活跃任务守卫、② 落库区间整体平移一格、③ 未压缩也返回 `compacted=true`、
④ 空会话不短路、⑤ `reason` 永远 None、⑥ 摘要失败也照样标记取代（半途而废丢历史）、
⑦ `tokens_after` 谎报成 `tokens_before`、⑧ 窗口兜底值改成凭空猜的数、⑨ preview 顺手真的压缩。
其中 ② 与 ⑧ 是**变异跑出来才知道测试本身有洞**的（见上面两条教训），补强后才变红。

探针纪律（本轮踩实的三条）：
1. **不许中途 kill**：kill 会把变异留在工作树里，而下一次探针会把这份**已污染**状态当 baseline 备份。
   本轮就因此得到一轮假结论（`empty_outcome` 被留在 `compacted: true`）。
2. **baseline 非 0 立刻停手**，否则每条变异都「看起来被抓住」。
3. 过滤参数**不要经 shell 拼接**（中文 filter 会被转义破坏，导致「没有 test result 行」被误判成
   编译错误）；用 `spawnSync('cargo.exe', argv)` 直传，并在「非 0 且无 FAILED 行」时**贴原始输出**，
   别用退出码猜原因（cargo 的 101 = 有测试失败，不等于编译失败）。
