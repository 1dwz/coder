# 架构总览

> **时效说明**：2026-11 已把前端落点按新树（`frontend/src/**`，React 19 + TypeScript）回写；
> 旧树（`frontend-legacy/`）已于 2026-10-29 整份删除。


**时效定位**：**现状描述**（不是历史记录）。写的是本仓代码此刻的骨架与运行时机制。
会随改动漂移的具体值（端点键名、常量数值、测试用例数、界面入口）一律**不在本文写死**，
以代码与 `.coder/memory/` 为准；本文只解释「为什么这么切、横向怎么连」。

读者：准备改本仓、或要判断「这个需求该落在哪一层」的人。只想配置或使用请看
[`CONFIGURATION.md`](./CONFIGURATION.md)。

---

## 1. 一句话骨架

Windows 上的**单进程服务器**：Rust（axum + SQLite）后端，React 前端经 `rust-embed`
编译进同一个 `coder.exe`。任务在**服务端**执行并全程落库，浏览器只是观察者与输入源。
因此「刷新页面 / 切会话 / 断网 / 进程重启」都不改变任务本身的状态机。

```
浏览器 ──HTTP/SSE──▶ axum 路由 ──┬─▶ 创建 run（落库，pending）──▶ 立即返回 202
                                  │
                                  └─▶ agent::spawn_run（后台，panic 兜底）
                                          └─ run_dispatch（入场：注册活跃 entry → 幂等插
                                             user 消息 → 恢复未消费补入输入）
                                                  └─ run_exec 轮次循环
                                                       ├─ LLM 流式调用（llm/）
                                                       ├─ 工具轮（tools/ + mcp/ + plugins/）
                                                       └─ 每步事件 → run_events 表 + 内存广播
                                                                                  │
                                             finalize_run（落终态 → 释放 entry → 推进队列）
浏览器 ◀──SSE（先重放 DB，再切实时广播）───────────────────────────────────────────┘
```

关键取舍：**任务生命周期与 SSE 连接解耦**。事件先落 `run_events` 再广播，所以连接断了
只影响订阅者，不影响任务；重连后按 `Last-Event-ID` 从库里补齐。这条不变式贯穿
`runs/`、`routes/runs.rs` 与前端 `src/api/sse.ts`，改动这三处时都要维持它。

---

## 2. 代码分层（改代码时先定位层次）

本仓按**关心点**分层，不按技术类型分层。新增功能请先判断它属于哪一层：

> 层表覆盖 `crates/app/src` 的每个顶层模块；新增模块必须在这里多一行。

| 层 | 目录/文件 | 职责 | 不该做的事 |
| --- | --- | --- | --- |
| 进程装配 | `main.rs`（入口）与 `app.rs` / `boot.rs` / `watch.rs` / `runner.rs` / `cli.rs`、`state.rs`、`paths.rs`、`session_slot.rs`、`touched.rs` | 启动顺序、常驻任务、共享状态、路径解析；`session_slot.rs` 是会话级进程内小槽（`AppState` 持有，`goal` 只经 `goal::state` 存不透明载荷）；`touched.rs` 是本会话「上下文里的文件」的**唯一实现**（`agent` 与 `polish` 共用，确保优化时与真跑时看到的规则集同一批） | 不含业务判定 |
| HTTP 面 | `routes/`（按关心点分，**一个关心点一个文件**：`runs` / `sessions` / `agents` / `chat` / `files` / `tasks` / `schedules` / `settings` / `mcp_plugins` / `prompt` / `polish` / `goal` / `hooks` / `health` / `catalog` / `tool_registry` / `webassets` / `respond`；`mod` 与 `table` 是装配点，不是关心点） | 解析请求、状态码分流、组装 DTO | 不写 agent 逻辑、不直接操作别的模块内部 |
| 任务生命周期 | `runs/`、`agent/`、`context/`、`subagent.rs` | 活跃注册表、事件出口、轮次循环、上下文压缩（分组 / 摘要 / 硬裁剪）；`subagent.rs` 是**子代理**（`request_teammate` / `assign_task` / `wait_teammate` / `list_teammates` / `dismiss_teammate` / `get_teammate_transcript` 六个工具 + 终态回注）：子代理就是独立会话里的一个普通 run，生命周期 / 终态摘要 / `done` 判据全部复用本层，不另建一套 | 不解析 HTTP；`subagent` 不得直接依赖 `agent`（会成环），派发经 `RunManager::spawn_run` 的登记回调 |
| 模型调用 | `llm/` | 发请求、切 SSE、重试与错误分类（`LlmError`）、token 估算 | 不含业务规则；不认识会话与工具 |
| 领域能力 | `tools/`、`mcp/`、`plugins/`、`skills.rs`、`goal/`、`git/`、`memory.rs`、`thinking/` | 能做什么 | 不管权限（权限在 `pipeline`） |
| 跨模块收尾 | `background_inject.rs` | 后台任务终态 → 结果回注所属会话（任务层不可能持 `AppState`，故走回调登记，见 §6） | 不自己起进程、不自己做工具权限判定 |
| 定时任务 | `schedule/`（+ `db/scheduled.rs`） | 一条「路径 + 指令 + 排期」的到点触发：`schedule/cron.rs` 解析 5 字段表达式并算出下一次时刻，`schedule::run_due` 到点建一条专属会话 + 一轮**普通** run | 不自己执行任务（经 `RunManager::spawn_run` 交给执行器）；不抄 run 的状态（`runs` 是唯一作者，列表查询现取） |
| 交付读数 | `file_edits.rs`（+ `db/file_edits/`） | 写类工具（`write_file` / `edit_file`）执行前后的文件对比 → 增删行数；交付时装配 `finish_task` 的 `files` 块（只认本 run 的记账） | 不自己跑工具、不估算：读不出的文件（二进制 / 超上限）不计入并记日志；`run_command` 里写出的文件不在账上 |
| 交付门禁 | `verification.rs`（+ `db/run_execs/`） | **改了文件就必须真跑过**：成功的 `run_command` / `run_background` 落 `run_execs`，`finish_task` 在解析参数前据此判一次（只认本 run）；`status=blocked` 放行，读不出读数时降级放行并告警 | 不解析结论文本、不猜意图：只回答「跑没跑过」，不问「跑通了没有」（后者由模型在 `checks` 块里按真实结果陈述） |
| 能力门禁 | `pipeline.rs` | **能不能做**（工作区只读回退） | 不实现工具本身 |
| 秘钥遮蔽 | `tokens/` | **本地认证 token 的虚拟标识**：读 `<数据目录>/tokens.txt`（三段一行）、由真实值派生 `前缀-<sha256 前 12 位>\|展示名`、双向替换与递归兜底清洗。真实值只留配置与实际执行，工具结果 / 消息 / 事件 / 日志 / 上游上下文只出现虚拟标识 | 不认工具、不认会话：接入点（工具有限漏斗、工具轮收尾、上游请求体）自己调用它；判据只有这一份 |
| 生命周期钩子 | `hooks/`（`config` / `matcher` / `exec`） | 在**提示词提交、每次工具调用前后、收尾**四个时机跑用户自己的脚本，并按它的回答改变宿主行为（拒绝 / 改写参数 / 追加上下文 / 本轮不许收尾）。配置读 claude `.claude/settings.json` 与 codex `.codex/hooks.json` 的**同一个形状**，工具名与参数在两个方向上互译（`Bash` ↔ `run_command`、`file_path` ↔ `path`） | 不实现工具、不解析工具语义：只回答「允许 / 拒绝 / 改参数 / 补一句事实 / 继续本轮」；配置每个 run 读一次，不常驻、不注册表 |
| 持久化 | `db/`（含 `admin` `snapshots`） | SQL、事务、回收 | 不含业务规则 |
| 提示词 | `identity.rs`、`roles.rs`、`session_roles.rs`、`system_prompt.rs`、`prompt_render.rs`、`prompt_builtin.rs`、`rules/`（含 `rules/builtin/base/`） | 模型看到什么 | 装配只有一条路径：`prompt_builtin::SYSTEM_TEMPLATE` 把基础规则 / 身份 / 规则 / 记忆 / 能力清单 / 环境编排成 system。**基础规则住 `rules/builtin/base/`**（`BASE_SYSTEM_RULES`，进 `base` 段、先于角色，任何角色都在场）；身份优先级：会话角色（`Agents/*.md`）> 内置 Coder（id `coder`）；`.coder/append_system.md` 追加在末尾（工作区身份文件 `.coder/system.md` / `.pi/system.md` 已删除）。身份正文（`Default.md`）只装人格与工程准则 |
| 可观测性 | `health/`、`resident.rs`、`clock.rs` | 真实读数 | 不硬编码、不参与业务判定 |
| 外部配置 | `hot_reload.rs`、`settings.rs`、`auth.rs` | 配置指纹、模型配置、访问口令 | — |
| 跨层契约（底层） | `contracts.rs`、`event.rs`、`http_respond.rs` | 只被依赖、不依赖业务：`contracts.rs` 是工具定义与执行结果的形状（`ToolDef` / `ExecuteResponse` / `ImagePart`，2026-12 从已删除的 `crates/common` 并入），`event.rs` 是 run 事件契约的唯一来源，`http_respond.rs` 收口**业务层**响应形状（`error_response` / `bad_request` / `server_err`），**抽取器与传输层**的错误由 `app.rs::jsonify_extractor_errors` 统一改写成同一份 JSON 契约（带 `error` 人读文案 + `detail` 抽取器原文） | 不得长出任何业务依赖（`archEdges` 的契约层判据守这条：`contracts -> db` 会直接报红） |

**判据**：如果一段逻辑同时需要 HTTP 类型和 agent 类型，那它多半放错了——本仓
用 DTO 与事件契约把两侧隔开（`event.rs` 是唯一的事件契约来源）。

---

## 3. 一次任务的完整链路

### 3.1 提交（同步、极短）

`POST /api/chat` → `validate_input`（正文/图片上限）→ 校验会话存在 →（残留的 `mode`
字段**400**，不静默降级）→ `RunManager::create_with_images` → `db::create_run_if_idle`
（**单事务**内「检查活跃 + 插入」，外加部分唯一索引 `idx_runs_one_active` 兜底并发）
→ `agent::spawn_run` → 返回 **202**。

**工作区目录不存在 ⇒ 只读**不再落库：执行期 `run_exec` 每轮用 `CapabilitySnapshot`
（两次 `metadata`，不读盘）确认目录存在性，工具门禁 [`crate::pipeline::Pipeline`]
按同一份 `dir_exists` 拒绝写类工具；因此队列出队与重启恢复都读到同一份实时事实，
不存在「创建时冻结的能力快照」。

### 3.2 后台执行（`agent::spawn_run` → `run_dispatch` → `run_exec`）

- **必须走 `spawn_run`，不得裸 `tokio::spawn(run_chat)`**：`spawn_run` 用
  `catch_unwind` 包住整个 run，panic 时补一次终态收尾（emit error → 写 `runs.error`
  → 释放活跃 entry）。裸 spawn 下一次 panic 会让 `runs.status` 永久停在 `running`，
  并被 `idx_runs_one_active` **永久**锁死该会话。全部派发点（`routes::chat`、
  `runner.rs::recover_runs`、`promote_queued_run`）都遵守这条。
- **`run_dispatch`** 负责入场：注册活跃 entry（`ensure_active`，幂等）→ 幂等插入 user
  消息 → 恢复「重启前未消费的补入输入」→ 调 `run_exec` → `finalize_run` 收尾。
- **`run_exec`** 是轮次循环。每轮大致：自动压缩检查 → 取消检查 → 在**轮边界**注入运行中
  补入的输入（绝不插进工具轮中间，那会插进 assistant(tool_calls) 与 tool 结果之间、破坏
  配对）→ 用 `CapabilitySnapshot` 重确认能力边界（工作区变了就重建下发集合，
  见 §3.1）→ 调 LLM 流式 → 有工具调用则 `execute_tool_round`，否则走「空轮/正文收尾」判定。
  **循环本身数轮次，但不按轮次掐断**：2026-11-26 删除了 `MAX_ROUNDS`（当时 120），
  因为它把一次正常的多文件文档精简截断在第 121 轮、`error` 终态随即把 `/goal` 迁成 `blocked`。
  成环由空轮追问 / `reasoning_only` 追问 / 断流续写各自有界，停下靠取消、`finish_task`
  与目标的六个状态。护栏：`agent::tests::主循环不得设轮次上限`。
- **收尾边界也是轮边界**（`inject_before_finish!`）：模型在某一轮声明收尾
  （`finish_task` / 追问后按正文收尾）时，若 inbox 里还有**尚未注入**的补入
  输入，必须先注入再继续本轮，不得直接结束任务。「运行中插入」的语义是「加入本次任务」
  （要另开任务用排队），而模型恰恰会在这一轮声明收尾——只认循环顶那个注入点，那批输入就
  落在「从未进过模型上下文、也不再有轮边界」的夹缝里：前端已按「已插入」呈现，模型却从
  未看到它。不会因此死循环：每条输入只被消费一次，条数另有上限（`Db::MAX_INPUTS_PER_RUN`）。

**结束条件是显式的**：只有成功调用 `finish_task` 才算 done；无工具调用但只吐正文时
先追问一次，第二次仍以正文收尾才按 done 结束（否则模型说句开场白就停了，任务会以
`status=done` 静默结束）。完整判定表与全部「限一次」标记见
`.coder/memory/agent-任务生命周期.md`——那段是排查任务异常的第一入口。

### 3.3 工具轮（`execute_tool_round`）三阶段

1. **广播**：为每条调用发 `ToolStart` + `BlockStart`（块里带 `run_id`，前端提问卡片
   靠它回投答案）。
2. **执行**：**全部工具顺序执行**。每条执行都与
   `sink.cancelled_changed()` 用 `select! { biased }` 竞速——这是「停止按钮真的能停下」
   的所在（取消即 drop 工具 future，`run_command` 的 `kill_on_drop` 随之杀子进程）。
3. **落库**：`persist_tool_results` **先写 `messages` 再广播**。顺序不可颠倒：反过来的话
   广播失败会让该轮结果永不入库，而 assistant 的 `tool_calls` 已落库 → DB 留下永久
   「有调用无结果」缺口。

**门禁只有一处判据**：`pipeline.rs::Pipeline::check`，装配期（决定下发哪些工具）
与执行期（决定放不放行）**共用**它。历史事故是两处各写一份，留下「不下发但照样执行」
的旁路且不报错。判据只有一层：工作区只读回退（目录不存在时拒绝写类）。

**本函数不含任何工具特例**。历史：2026-10-19 之前这里曾有一个「目标活跃 + 目标工具则
早退放行」的例外，那等于给白名单开了一个隐式后门，且把「追加先于过滤」这一顺序变成了
没写下来的契约（追加的名字被 roster 静默裁掉，只能靠那个例外保命）。长期目标子系统
已于 2026-11 整份删除，该例外随之消失。

### 3.4 收尾（`finalize_run`）顺序是强制的

```
goal::engine::after_run(...) → 终态事件 → db.finish_run_or_log(...)
  → runs.finish(run_id) → promote_queued_run(...) →（队列为空且目标仍 active）
    goal::stop::kickoff_or_defer(...) → goal::stop::flush_pending_kickoff(...)
```

`runs.finish` 必须早于队列推进：后者第一道守卫读的是**内存 entry**（«本会话已有活跃
run 就让位»），提前推进会让新任务被静默跳过，表现是「队列永不动、侧栏标记常亮」。

目标记账要先于终态事件：它也会往本 run 的事件流里写 `GoalUpdated`，而 `finish_run`
会把重型事件裁掉、只留 outcome 摘要——终态之后写目标事件会落在「终态已宣告、事件还在
继续」的非法时序上。续跑则相反，必须在活跃 entry 释放**之后**、且队列真没动时才建。
收尾前的 Stop 判定（`goal::stop::stop_decision`）是另一条路径：目标仍 active 时它返回
`deny`，让 `run_exec` 在同一 run 内继续下一迭代——不经过 `finalize_run`。
停止按钮会把 active 目标迁成 `paused`（`routes/runs.rs::cancel_run` 直接迁 + 发原文提示，
`after_run` 按请求开头的快照兜底；判据与全部迁移表见 `docs/DESIGN-goal.md` §2.3）。

`finalize_run` 同时用 `sink.last_error()` 落 `runs.error`，所以**任何**终止路径都必须
先 emit 一条带原因的 error 事件，否则用户看到的是「任务莫名中断、没有原因」。

### 3.5 提问超时的分档

提问（`ask_user_question`）的等待时限由构造 `ToolContext` 的唯一位置
（`execute_tool_round`）按上下文写入：取设置项 `ask_timeout_secs`
（`ask::setting_ask_timeout`，钳制在 `ask::ASK_TIMEOUT_MIN_SECS..=ASK_TIMEOUT_MAX_SECS`）。
跨会话唤醒轮曾把它额外钳到 120 秒；该子系统已移除，现在只有这一个上限。

---

## 4. 事件流（前后端契约）

- **唯一契约来源**：`event.rs::ChatEvent`（`#[serde(tag = "type")]`）。
  agent、`runs`（落库）、`routes`（SSE 重放）三方共用它，改事件形状只改这一处。
  终态帧（`terminal_payload` / `stream_error_payload`）同住这个模块：它同时被
  「落库摘要」（`db`）与「SSE 兜底合成」（`routes`）需要，放在任何一侧都会造成反向依赖。
  **契约模块只依赖 `serde`**，不得引入业务实现——这是它留在 crate 根的理由。
- **顺序**：`RunSink::emit` = 写 `run_events`（拿 seq）→ 更新 `runs.phase` → 回写带 seq 的
  payload → 内存广播。写库失败**必须同时记 `last_error`**，否则终态 `runs.error` 为 NULL
  （第二类「无原因中断」的成因）。
- **订阅端**：`GET /api/runs/:id/events` 先重放 DB（`since` 游标），再切广播增量；广播
  `Lagged` 时回 DB 补齐；无活跃 entry 时退化为 DB 轮询。
- **终态收敛**：`finish_run` 在**同一事务**里删掉该 run 的重型事件、只留一条紧凑
  `outcome` 摘要（带 `terminal: true`，使重放本身就能收尾）。前端对终态 run 一律改从
  `messages` 加载——所以终态正文**必须**也落进 `messages`（`agent::round_support::persist_carry`
  负责把 `carry` 里那几段没有自己历史行的半截正文补成 assistant 行，并经
  `Db::place_message_before` 定位在**本轮正文行之前**：那段内容属于更早的一轮，按自增 id
  追加会让 F5 后的顺序与流式期相反）。
- **结论只交付一次**：`finish_task` 的结果（`{status, blocks[]}`）由工具行承载，渲染成结论卡
  （`frontend/src/features/thread/FinishCard.tsx`；历史 v3 卡的 `summary` 由
  `legacySummaryOf` 单独兜底显示）；没有 summary、没有 report 包装层，
  第一块就是用户读到的开头。结论是**结构化 DSL**（九种块，见 `finish.rs::report_contract`），
  前端按块渲染；`md` 块做净化后再显示。用户文档见 `CONFIGURATION.md`。
  **其中 `files` 块不归模型写**：写类工具的改动由 `file_edits.rs` 在工具执行处记账
  （`db/file_edits` 表的 `run_file_edits`，同一 run 同一路径累加），交付时装配并替换掉
  模型那一份——模型看不到真实行数，它写的只能是估算。
  判据与实测见 `.coder/memory/agent-任务生命周期.md`。
- **正文不折叠、不藏**（2026-11）：模型的每段正文都原样进入对话流；没有「过程叙述折叠」，
  也没有「结论回声」。这两条判据与对应渲染已删除，旧数据照常全文显示。
- **呈现意图是服务端事实**（`agent::message_view`）：`GET /api/sessions/:id/messages` 给每行
  附一个 `render`（`{view?}`，缺席即无意图），声明「这次工具调用用哪种展示器」。依据在
  服务端（工具名归一），客户端只消费声明，不得再从内容反推。
  运行期同名字段走 `block_start.data.view`（同一归一化实现），因此流式期与 F5 之后选中同一张卡。
  **投影在读时算而不是落库**：它是「当前可见行集合」的函数，压缩与 `include_superseded`
  会改变可见集，写死的标记会变成过期事实。

---

## 5. 共享状态与生命周期

`AppState`（`state.rs`）经 `Arc` 共享，字段都是**进程级单例**：
`db`、`runs`（RunManager）、`tools`、`mcp`、`plugins`、`http`、`tool_schema_cache`、
`residents`、`data_dir`。

反向的约定同样重要——**每请求/每任务**创建、不进 `AppState` 的东西：
`RunSink`（每 run 一个事件出口）、`ToolContext`（每工具调用的带外上下文）、
`messages`/`msg_ids`（每 run 的上下文序列）、`CapabilitySnapshot`（每工具轮重新确认
工作区存在性与 MCP 代次，变更立即生效）。

`RunManager` 与三个取 sink 的函数语义不同，**不要混用**：

| 入口 | 语义 |
| --- | --- |
| `ensure_active` | 注册活跃 entry（幂等）；entry 已存在则返回 `None`。执行入口用 |
| `sink_for_session` | 按会话取**已存在** entry 的旁路出口，携带**真实** cancel 接收端 |
| `sink_for_run` | 按 run_id 精确取；用于异常收尾，**不新建** entry |

取消是**协作式**的：`request_cancel` 只置 `watch` 标志，不 abort future。所以「能不能停」
取决于代码在哪些 await 点读它——三级检查点（循环边界 → 每条工具执行前 → 工具执行中
`select!`）缺一不可，`ToolContext::cancel` 是把它带进工具层的**带外通道**
（外部 MCP/插件工具拿不到，只能靠 `select!` 被 drop）。

---

## 6. 启动与常驻任务

### 6.0 进程装配的物理布局（P5 起）

`crates/app` 同时有 lib 与 bin：`lib.rs` 是模块根（全部 `mod` 声明、全局重导出与 `run`），
`main.rs` 只剩 `#[tokio::main]` 调 lib 入口（测试随 lib 编译，`--lib` 是单测入口）。
启动主体在 `boot.rs::run`，请求体边界搬进 `app.rs`：

| 文件 | 关心点 |
|---|---|
| `app.rs` | `http_app`（路由合并 + 三层中间件）、`MAX_REQUEST_BODY_BYTES`、`jsonify_extractor_errors`、`serve_swappable`、`lan_bind_addr` / `server_port`、防火墙放行 |
| `boot.rs` | `run`（进程主体）、`bootstrap`、`recover_after_restart`、`spawn_maintenance` + `maintenance_round`、常驻任务名与间隔常量 |
| `watch.rs` | `spawn_mcp_watch` / `spawn_plugin_watch`（指纹差量对账）、`spawn_lan_supervisor` + `LanListener` / `lan_listener` |
| `runner.rs` | `recover_runs`（重启后恢复未完成任务） |
| `cli.rs` | `wants_version` / `wants_help` / `print_help` |

**这里与目录里的 `mod.rs` 规则不同**：`lib.rs` 是 crate 的**根**，它的子模块是彼此的
**兄弟**而不是后代，所以没有 `use super::*` 这条链。每个子文件显式 `use crate::*;`，
`lib.rs` 用 `pub(crate) use self::<文件>::*;` 把整段重新导出到 crate 根
（逐项 `pub(crate) use self::x::Y;` 会被判 `unused import`，实测 1 条警告）。
外部（`routes/settings.rs` 的 `crate::server_port`）因此照旧可达。

### 6.1 启动顺序（`boot::run` → `bootstrap`）

`bootstrap()` 依次：打开 DB → 记录进程起始时刻 → 清历史命令输出落盘 → 建共享 HTTP
client → 建内置工具集 → 加载并连 MCP → 加载并连插件 → 装配 `AppState` →
**登记后台任务终态回调**（`background_inject::deliver`，见 §6.4）→
拉起三个常驻任务（维护 / MCP watch / 插件 watch）。

回到 `main` 后：`recover_runs`（续跑重启前未完成的任务）→ `goal::stop::resume_active_goals`
（与 Qoder 一致是**空实现**：目标不随重启自动续跑，只能由用户 `/goal resume` 或再发一句话驱动）→ 绑监听 → `ensure_token`（口令）
→ 合并路由并挂鉴权门 → `spawn_lan_supervisor`（第四个常驻任务）→ `serve_swappable` 进入 accept 循环。

### 6.2 非典型的 HTTP 服务：`serve_swappable`

不用 `axum::serve`，而是自己跑 accept 循环，因为**「局域网开关立即生效」要求运行期整体
替换监听地址**，而 `axum::serve` 只接受固定 `TcpListener`。做法：

- 监听器放在进程级 `LanListener = Arc<Mutex<Option<TcpListener>>>`，supervisor 替换它；
- accept 循环每轮在**锁内只非阻塞地取一次连接**（`accept().now_or_never()`），
  随即释放锁再把连接交给 hyper 的 auto builder（复用 axum 的 HTTP/1+HTTP/2 栈）；
- 绝不能在锁内 `accept().await`——那会让 supervisor 永远拿不到锁，开关等于没生效；
- 切换时**先绑定新地址成功再替换**，失败保留旧监听重试（严禁先解绑）；
- 对端地址由这里手工注入 `ConnectInfo`，鉴权门靠它区分本机与同网段设备（漏注入会让
  本机也 401，是响亮的失败而非静默放行）。

### 6.3 四个常驻任务（都经 `resident::drive`）

| 任务 | 职责 | 间隔 |
| --- | --- | --- |
| maintenance | 回收过期落盘文件（命令输出、粘贴）、孤儿活跃 entry、DB 空间与 WAL | 分钟级 |
| mcp_watch | `mcp.json` 指纹热重载（差量对账） | 秒级 |
| plugin_watch | `plugins.json` 指纹热重载 | 秒级 |
| lan_supervisor | 读 `lan_enabled` 并就地切换监听器 | 秒级 |

**心跳与周期可以不同**：心跳只回答「到期了没」，到期才真发请求。
心跳必须明显小于周期——否则退避算出的「更短时间内重试」要等到下一个周期才被执行。

**一律经 `resident::drive`，不得再写裸 `tokio::spawn(loop {…})`**：`drive` 把每轮循环体
包进 `catch_unwind`，单轮 panic 只记数、下一轮照常执行；心跳取「**成功完成**」（按「开始
执行」记的话，一个每轮都 panic 的循环会永远显示健康）；停摆判据是
「连续 3 倍间隔没有成功完成」，任一停摆即 `/api/health` 降级为 `resident_stalled`。
注册表挂 `AppState.residents` 而非进程级 static（同 `Db` 完整性读数的理由：测试会并发
装配多个 `SharedState`，进程级读数会互相覆盖）。

本仓是 7x24 长跑服务，**有界性与自愈是硬要求**：新增任何长期存活结构、落盘文件或
常驻任务，都要接入对应的回收/观测路径。清单与判据见 `.coder/rules/7x24服务器标准.md`。

### 6.4 后台任务的归属与回注（`background_inject.rs`）

后台任务（`run_background`）此前是**一条断头路**：模型启动它、拿到 task_id，而任务结束的
那一刻**没有任何人知道结果该送到哪**——用户只能过一会儿自己回来问。现在：

- **归属**：`ToolContext.session_id` → `Task.session_id`（由 `run_background` 写入）。
  `ToolContext` 是带外上下文（与 `cwd` / `vision` 同理），**不进工具参数**——
  进了会被外部 MCP / 插件工具原样收到（server 的 `zod.strict()` 拒未知键）。
- **终态收敛点**：`TaskManager::finish(task, status, exit_code)` 是**唯一**的终态写入点
  （原先三处各写一遍：结束回收 / 看门狗超时 / `kill()`）。新增「终态时注入」后，
  三处各写一遍必然漂移——症状是「某种终态不注入」，不报错。`finish` 自带幂等闸
  （非 running → `None`），返回的快照供回调使用。
- **依赖倒置**：`TaskManager` ⊂ `BuiltinTools` ⊂ `AppState`，它**不可能**反过来持 `AppState`
  （循环依赖）。因此 `TaskManager` 只暴露 `set_finish_hook`，由 `bootstrap` 在 `AppState`
  建好后把 `background_inject::deliver` 登记进去。未登记时终态不注入（单测 / 未接入路径）。
- **投递两条路**（判据唯一：当前有没有活跃 run）：有 → `RunManager::request_input`，
  并入当前轮上下文；无 → **先落 `kind='background_task'` 的消息**，再 `create_with_images`
  + `spawn_run` 开新一轮（工作区缺失时执行期仍强制只读）。
  先落消息是刻意的：建 run 可能失败，先建 run 会让那些失败路径上的结果**永久消失**。
  落消息后用 `set_run_user_message` 回填，`run_exec` 据此**幂等跳过**再插一遍。
- **kind 必须跟随输入**（不得硬编码 `input`）：`run_inputs.kind` 与 `PendingInput.kind`
  一路带到 `inject_pending_inputs`。写死 `input` 会让前台把「系统回注的任务结果」
  陈述成「用户中途插入」——界面说一件不实的事。
- **kind 有三个出口，共用同一回落判据** `db::resolve_message_kind`：轮边界注入
  （`inject_pending_inputs`）、终态收尾补写（`Db::finish_run`）、以及「已提交未生效」的
  历史回读（`routes::pending_run_inputs_json`）。少一个出口就少一种形态：实测回读那条
  写死 `input` 时，同一条结果在待生效档是气泡、在已落库档是卡片。
- **`input_inserted` 事件必须带 `kind`**：它是前端实时视图唯一的身份来源。事件不带 kind 时
  前端只能无条件写 `kind:'input'`，于是实时渲染成插入气泡、F5 后由 DB 重建才变回卡片——
  同一个事实两种形态，违反「流式期渲染必须与 F5 后一致」铁律。
  护栏：`agent::tests::后台任务回注的kind贯通到落库与事件`。
- **前端三档统一为卡片**：待生效档头部标「等待生效」。切点判据
  （`frontend/src/features/thread/cut.ts`）把 `background_task` 与 `input` 同等对待——
  两者共用同一个轮边界注入点，不跳过它会让 F5 后历史切点前移、切点之前的工具行被
  blocks 再渲染一遍（实测旧判据切点 4、新判据 1）。
- **删会话级联**：`delete_session` 在取消 run **之前**调
  `kill_background_tasks_of_session`（按 `session_id` 精确匹配，不误杀别的会话）。
  顺序理由：先杀库会在 `kill` 触发的注入里查一个已不存在的会话，与「本来就没会话」
  不可区分，排障时看不出真相。

### 6.5 鉴权门
`auth::gate` 挂在**合并后的整体路由**上、`with_state` 之前（挂在单个子路由会留下
「另一个子路由忘了挂」的缺口）。判据：回环永远放行；其余来源必须出示口令
（`Authorization: Bearer` 或会话 Cookie）。`/api/auth` 是唯一放行的 `/api` 路径
（否则无从登录），非 `/api/` 的静态资源不鉴权（前端要先能渲染出口令输入框）。
取不到对端地址时 **fail-closed**。

---

## 7. 数据与配置的落点

**数据目录**（默认 `%APPDATA%\coder`，`CODER_DATA_DIR` 覆盖）：
`data.db`（SQLite，含 `-wal`/`-shm`）、
`mcp.json`、`plugins.json`、`skills/`（全局层）。

**项目级配置**（`<工作区根>/.coder/`，优先级高于全局同名）：`mcp.json`、`rules/`、
`memory/`、`commands/`、`skills/`。项目级 system 定制只剩 `.coder/append_system.md`
（追加在末尾）；身份只能选角色（`<数据目录>/Agents/<id>.md`）。其余要求走
`AGENTS.md` 或 `rules/`。

**按会话 cwd 解析**是一条纪律：规则/记忆/MCP 都以**当前会话的
cwd** 为工作区根。判断方法——一个「按项目」的配置若在启动时加载成单例，
它实际上就是全局级，换目录开会话时会被完全忽略。`CODER_PROJECT_DIR` 已不再参与任何解析。

MCP 的项目层因此是一张**根注册表**（不是启动期那一个根）：会话首次用到某个工作区时
`McpManager::ensure_root(cwd)` 登记它，读路径（`tool_defs(cwd)` 等）按 `cwd` 过滤；
周期任务把注册表收敛到 `mcp::active_roots`（有活跃任务的会话 cwd ∪ 置顶工作区），
无引用的根连同其连接一起回收——内存不随历史会话数增长。全局条目只有一条连接，跨会话共享。

---

## 8. 参考面：扩展点在哪

| 想做的事 | 落点 | 别忘了 |
| --- | --- | --- |
| 加一个内置工具 | `tools/<模块>` 的 `defs()` + 分发分支 | 同步 `pipeline.rs::MUTATING_TOOLS` 分类（有测试守着）、前端工具展示注册表（`features/thread/toolview/`） |
| 改主 agent 的系统提示词 | 身份：角色文件 `<数据目录>/Agents/<id>.md`；追加：`.coder/append_system.md`；随版本发布的内置正文：`prompt_builtin.rs` 的常量 | 身份只换 `role` 变量，规则 / 记忆 / 环境照常注入；加新段 = 加变量 + 改 `SYSTEM_TEMPLATE` 位置（不在 Rust 里拼） |
| 加一个 HTTP 端点 | `routes/` 下按关心点分子模块 | 状态码分流用 `respond.rs`；未知 `/api/*` 必须 404 JSON（不落 SPA 回退） |
| 加一个 MCP server / 插件 | 配置文件，热重载自动接管 | 两条轴各自独立解析，写错一条不影响另一条 |
| 加一个事件类型 | `event.rs` + 前端 `subscribeRun` | 终态必须是 `type=done/cancelled` **或** `terminal:true`，否则前端不收尾 |
| 加一个落盘文件 | 接入 `boot.rs::spawn_maintenance`（`main` 经 `pub(crate) use` 重导出） | 只挂 `bootstrap` 等于没有回收（不重启的进程永不清理） |

---

## 9. 前端

`frontend/` 是 **React 19 + TypeScript**（vite 8），**唯一**的前端树。
产物经 `rust-embed` 的 `#[folder = "../../frontend/dist"]` 编进 exe，
所以**改前端必须重跑 `build.ps1`（不带 `-SkipFrontend`）**，否则服务端仍伺服旧 bundle。
旧树（`frontend-legacy/`，JS/JSX）已于 2026-10-29 整份删除。

### 9.1 四层与依赖方向

| 层 | 目录 | 约束（由 `frontend/gates/archBoundary.test.mjs` 机械把守） |
| --- | --- | --- |
| 原子件 | `src/ui/` | **只接受 props**：不 import `state/ api/ features/ live/ app/` |
| 特性 | `src/features/` | 不直接 import `api/**` 的**运行期值**（`import type` 允许，编译后被擦除） |
| 数据层 | `src/api/` | 不 import react（纯 fetch + 类型，可在 node 里直接跑） |
| 状态 | `src/state/` | 不 import `.tsx`（状态层不认识组件） |

状态的三个来源不许互相复制：**URL** = 当前视图（`src/app/routes.ts`）、
**Query** = 服务端事实（`src/state/query.ts`）、**Zustand** = 纯 UI
（`src/state/ui.ts` 草稿与折叠态、`src/state/notify.ts` 提示条）。
写服务端状态的动作集中在 `src/state/actions.ts`——「谁在改服务端状态」只有一处可回答，
失效点也不会散到几十个组件里。

### 9.2 设置是**覆盖式大弹窗**，不是视图

设置（`src/features/settings/`）渲染成 `<Modal size="xl">` 覆在会话之上，URL 仍是
`/settings/<tab>`（URL 是唯一真相，刷新/前进后退都落回同一分区）。
| 八个分区（键 → 显示名）：`"general"` 通用、`"role"` 角色、`"models"` 模型、
`"extensions"` 扩展、`"integrations"` 集成、`"schedules"` 定时、`"runtime"` 运行、`"preview"` 预览。
这些键名只住在前端（`settingsModel.ts::SETTINGS_TABS`），本档用引号包裹而不是写成裸
标识符：本节的门禁会拿反引号里的裸名字去 `crates/app/src` 里找，前端专有名字写进去会
变成假红。未知 tab key 一律落 `"general"`。

- **形状**：三段式 flex（头 / 唯一滚动区 / 常驻底），弹窗高度恒定。
  只写 `max-height` 而没有固定高度会让切分区时高度跟着内容跳（实测抖 300px）。
- **写回**：每个改动当场落盘，没有保存条；`PUT /api/settings` 带
  `deny_unknown_fields`，写错字段名立刻 422 而不是静默丢掉。
- **提示**：全局一条（`state/notify.ts` → `features/panels/NoticeHost.tsx`），
  字段级只有数字框的越界提示。`aborted`（用户自己取消）不弹。

细则与反向对照见 `.coder/memory/前端布局与可读性.md`。

### 9.3 会话级读数必须带归属（跨实现仍然成立）

「当前回合长什么样」的几项读数——`busy` / `phase` / `retry`——**是一个东西**：
都由「这一条 run 现在到哪一步」决定，且都只允许出现在它自己的会话里。
它们曾经是各自独立的 state，归属靠四套判据分别维持，**漏一处的后果一律是
「上一个会话的读数被画到当前会话上」**（撤销条、只读标记、待执行队列都各自漏过一次）。

现在的判据只有一条：**读数的键必须含 `sessionId`**（`state/live.ts` 的 `owner` 就是
``${sessionId}:${runId}``）。推论：**不要**再加「切换会话时记得清一下」这类复位行——
那种约定每多一条切换路径就会漏一次。

### 9.4 显示「还有多久」只认绝对时刻

`run_events` 会 `since=0` **全量重放**（切会话 / F5 / 断线重连都走它）。
若前端按「事件到达时刻 + `delay_ms`」推算到期，一条几分钟前的历史重试事件就会
凭空造出一个未来（阶梯末档 300s）——表现为「切到别的会话还在说正在重试」。
所以契约里给**绝对**到期时刻（`ChatEvent::Retry.next_at`），
前端只做差；缺该字段（旧服务/旧事件）时**不 arm** 阶段，交回后端 `phase`。

同一条判据的另一半在恢复路径：恢复 run 时必须原样保留后端的 `phase='retrying'`。
两侧一起修才算修好：一个不许把历史当现在，一个不许把现在当历史。

### 9.5 门禁与验收

`npm test` = `node frontend/gates/run-all.mjs`（7 个纯 node 脚本，~0.4s，不引测试框架）。
门禁地图与每道门的判据见 `.coder/memory/前端总览.md`；与本节直接相关的两道：

- **`routes.test.mjs`**：前端每个 `/api/...` 都必须在 `crates/app/src/routes/table.rs` 里，
  反向每条后端路由要有调用点或写进带理由的 `EXEMPT`（白名单不得指向已删路由）。
- **`contract.test.mjs`**：每张前端 DTO 类型钉到一个后端符号（struct 的 `pub` 字段或那个
  函数的 `json!` 键），要求 TS 声明的字段 ⊆ 后端真的下发的字段。
  存在的理由：手写 DTO 写错字段名既不编译错也不 404，只会让界面某块空白（2026-12 重写过
  后真实发生过两起：定时列表整块空白行、队友点击无反应）。

纯逻辑的用例与门禁合居：`schedule.test.mjs` 直接 `import` `src/lib/schedule-draft.ts`
（Node 26 在 import 时剥类型），跑计划任务控件 ⇄ cron 的真实实现。

**验收口径是「真实浏览器里做了一遍」**，不是「构建通过」：构建绿 + 静态门禁绿都不代表
界面能起来、更不代表点得动。真实浏览器验收用 `node tools/cdp-shot.mjs <url> <out.png>`
（CDP 直连本机 Chrome/Edge，不依赖 browser MCP；可在页内执行 JS 完成多步操作）。

**TypeScript 是唯一静态类型门禁**：`tsc --noEmit` 覆盖「用了没导入」（`noUnusedLocals`）、
「未声明的标识符」、「同作用域内先引用后声明」。旧树那四道 JS 静态检查与 22 道 JS 门禁
已随 2026-12 重写删除。

---

## 10. 构建、门禁与部署

- `pwsh ./check.ps1` —— 门禁（步骤表在 `gates.ps1`，**唯一实现**；清单与各步守什么见
  `docs/CONFIGURATION.md` §9 的表）。**退出码 = 失败步骤数**，0 为全绿。
  `-Fast` `-Backend` `-Frontend` `-E2E` 可缩小范围。只验证，不部署。
- `pwsh ./build.ps1` —— **先跑同一份门禁**（失败即中止，不编译），再编译并写出
  `dist/coder/coder.exe.new`。**不覆盖正在运行的 `coder.exe`，也不重启进程**。
  唯一被排除的门禁步骤是「前端构建（vite）」——它随后自己会跑（排除按名字字面量匹配，
  名字不存在即抛错，防静默排除 0 项）。
- 替换与重启由**仓库外**的 AutoHotkey 看门狗（`C:\ProgramData\Autohotkey\Scripts\hotkey\hotkey.ahk`，
  跑在 `AutoHotkey64.exe` 里）完成。活服务跑在 **`C:\files\programs\coder\coder.exe`**，
  `dist\coder\coder.exe` 是分发的**源**。判据：运行中进程的 `Path` 指向该路径、
  `dist\coder` 里 `.new` 已消失、进程启动时间比该 exe 的 mtime 晚 1~3 秒。
  **不要手工替换或重启**（会与看门狗抢文件）。重启会打断正在跑的任务，而 `recover_runs`
  会把它们接着跑完。

---

## 11. 三条贯穿全局的不变式

改任何模块时，这三条都适用；它们的详细判据分散在 `.coder/rules/` 与 `.coder/memory/`。

1. **失败不得静默**。落库失败、广播失败、回收失败都要留下可读原因。生产路径上
   `let _ = db_xxx(...)` 是禁止的；`/api/health` 的读数不得硬编码，读不到就是 `null`
   而不是 0。判定口径：一个失败若会让「状态/读数」与实际不符，就必须至少记日志，
   能上报就上报（如 `finish_run_or_log` / `Db` 的完整性读数那样）。
2. **终态与回收同处一个事务/临界区**。`finish_run` 同时做：落终态、清重型事件留
   `outcome` 摘要、清 `run_inputs` 副本。任何「先落终态、稍后再清」的写法都会留下
   中间态窗口。
3. **有界**。长期存活的集合要有上限或回收路径，上限是显式常量并注明理由；
   清理必须挂周期任务而非只挂启动期。新增落盘、新增常驻任务、新增注册表时逐条自查。
