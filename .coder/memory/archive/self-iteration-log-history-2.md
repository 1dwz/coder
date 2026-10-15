# 自迭代日志（历史归档，2026-09-16 ~ 2026-10-04 轮次全文）

> **本文件是归档，不是工作记忆。** 日常不要把它读入上下文：它是「某一轮改了什么、
> 当时实测到哪些数字」的原始记录，其中**行号、测试用例数、体积读数都会随改动失真**。
> 权威结论在 `.coder/memory/` 顶层的专门文件里（按主题见 `self-iteration-log.md` 的
> 「结论去哪查」表）；本文件与那些文件或代码冲突时，**一律以代码与专门文件为准**。

> 上一段归档（第 1~40 轮，2026-09-14~09-15）见 `self-iteration-log-history.md`。

---

## 本轮（2026-10-04 续）：工具清单并入设置页（已完成并实测生效）

用户要求：「移除前端的工具显示，全部放到设置页面里面；继续优化设置页面，提高代码质量」。

侧栏底部原先有两个并列按钮：「工具」（带工具数徽标）+「设置」，前者打开的 `ToolsModalBody`
是一个**只读**清单弹窗。它占掉一个一级入口，而它展示的每一项又都由设置页管理
（工具清单受 `tools` 分区管辖、技能目录在 `general`、子代理类型与项目规则来自工作区文件）。

- **删除**：侧栏「工具」按钮、`showTools` / `setShowTools`、
  `sidebar.jsx::ToolsModalBody` / `CollapsibleSection`（sidebar.jsx 只剩两个侧栏行组件，
  不再 import toolPolicy）、CSS 里的 `.tool-card` / `.tool-section` / `.tool-head` / `.skill-desc`
  （`.dot.off` 保留：新清单仍用 `gateDotClass` 的 off 值）。
- **新增**：设置分区 `catalog`（📋 工具与能力），正文在 `frontend/src/settingsCatalog.jsx`，
  六节（内置 / MCP / 插件工具、技能、子代理类型、项目规则）各默认折叠（内置工具展开）。
  纯逻辑 `toolPolicy.js::splitTools` 按后端标记位 `mcp` / `plugin` 分类——**不按名字前缀猜**。
  按 cwd 取值的三项由 `App.jsx::refreshCatalogScope()` 按「进入分区 + cwd 变化」重拉。
- **顺带的质量改进**：折叠头从 `<div onClick>` 改 `<button>` + `aria-expanded`（键盘可达）；
  `navBadge` 不给 `catalog` 返回值（只读清单的条数不表达「需要处理什么」）；
  删除 4 个死样式类与 11 行重复定义。

**真实浏览器实测**（headless CloakBrowser，vite dev，非 harness）：新增会话指向一个**隔离**
工作区（`.tmp/catalog-verify-ws`，写完即删）来验「未启用」那一侧，另用本仓库工作区验「未收窄」那一侧。

- 8 个分区逐一点开：侧栏标签 == 内容区标题、内容非空、`panel.scrollWidth == clientWidth`、
  `.settings-page` 高度恒为 900（抖动 0）、`window.onerror` 与 `console.error` 全空。
- 隔离工作区（白名单只留 3 个工具）：`11 个未启用` 的抬头 + 11 条 `gated-off`（点暗 + 名字划掉 +
  「未启用」标注）+ 3 条 `可用`；协议工具 `update_plan` / `finish_task` 中性点、无标注。
- 切回本仓库工作区：子代理类型 `2 → 3`、项目规则 `0 → 7`（**跨工作区刷新有效**）。
- 窄屏 390×844：导航可横滚到末项且完整落在可视区、`documentElement.scrollWidth == 390`、
  无元素比父元素宽、无「内容被静默截断」的元素。
- 搜索：`技能` / `子代理` / `规则` / `catalog` 四个词都能命中新分区。

**新增护栏** `frontend/src/catalogTab.test.mjs`（8 例，已登记 package.json）钉住三类
「改一半也不会有检查变红」的形态：① 旧入口/弹窗标识符不得复活（残留即白屏）；
② 新分区必须真的接进 `settingsTab === 'catalog'` 渲染分支（只删不接 = 功能凭空消失）；
③ `splitTools` 的归类与「未标注不画绿点」这条纪律在搬迁后不得丢。

**验证**：`npm test` exit 0（含 4 项静态检查与新用例）、`npm run test:e2e` exit 0、
`npm run build` exit 0。结论去哪查：[[设置页布局]]、[[工具开关子系统]]。

## 本轮（2026-09-17）：全仓去重与模块化（已完成）

目标「对整个项目进行全面优化：提升代码质量、减少冗余、模块化」。**25 个提交**，
零行为变更（每步均跑 `cargo clippy` 零警告 + 全量测试）。

**去重（重复代码块 >=12 行：40+ → 0）**

- 19 处 `AppState` 测试装配 → `test_support.rs`（唯一构造点）
- 4 处 `tmp_db` / 3 处 `tmp_dir` 夹具 → 同上
- 3 处 `fn now()` 时间戳 + 3 处可读时间戳 → `clock.rs`
- 2 处 `db_lock` → 提升 `Db::lock` 可见性
- `mcp.rs` / `plugins.rs` 各复制一份的 `FileFingerprint` / `fingerprint_of` /
  `ReloadOutcome` / `config_eq` → `hot_reload.rs`
- 技能与子代理各写一份的 frontmatter 解析 → `frontmatter.rs`（子代理那份含
  **字符边界 panic 修复**，技能那份没有；合并后两者都安全）
- 同步/后台命令的进程启动配置 → `tools/exec.rs::build_process`
- 同步/后台的命令参数解析 → `parse_command_args`
- 3 处「取坐标对 + i32 窄化」→ `tools/computer.rs::req_point`
- `db.rs` 两处 `Run` 构造 + INSERT SQL + mode 归一化 → `Run::pending` /
  `INSERT_RUN_SQL` / `normalize_mode`
- `autopilot` 两处 `Task` 构造 → `Task::pending`
- 工具集合装配（真实下发 vs 仅列名）→ `agent::build_tool_defs`
- `pins`/`workspaces` 各一份的工作区路径归一 → `paths::normalize_workspace_path`
- `ToolDef` ← `ToolSchema` 的三份等价转换 → `common::ToolDef::from_json`

**模块化**

- 后端：13 个模块目录化（`x.rs` → `x/mod.rs` + `x/tests.rs`）；
  `routes/` 再拆出 `mcp_plugins.rs`(211 行) 与 `runs.rs`(448 行)
- 前端：`App.jsx` 4009 → 2590 行，抽出 10 个模块（icons/images/format/fuzzy/
  markdown/toolCards/settingsCards/messages/sidebar/mention）
- 超长函数：仅剩 6 个 >150 行；`run_exec` 848 → 364（抽出
  `persist_tool_results` / `execute_tool_round` / `rebuild_messages_from_history` /
  `replay_history`），`edit::run` 237 → 60（抽出 `apply_file`）
- 新增 14 个前端单测（`mention.test.mjs`），已接入 `npm test`

**验证**：`cargo clippy --workspace --all-targets` 零警告；`cargo test -p app --bins`
463 passed / 0 failed；前端 `npm run build` + `npm test` 均通过。
拆分均以**函数集合逐名比对**确认无遗漏（如 routes 拆前 79 个 fn、拆后 83 =
79 + 本轮新增的 4 个响应辅助函数）。
文档与记忆中的 97 处旧文件路径引用已同步更新（见提交 `docs: 同步…`）。

## 本轮（2026-09-17）：修掉线上 6 次 panic 的真因（edit 工具 CRLF 偏移）

用户报「修复运行中找到的问题」。从**线上库实测**入手（不是猜）：

- `runs` 表有 **6 个 run 因 panic 被强杀**（最新 14:08），`runs.error` 全为
  `任务执行内部错误（panic）: start/end of range should be a character boundary`。
- **关键突破**：写最小 harness 逐一试字符串操作，确认该文案**只能**来自 `replace_range`
  （切片报的是 `byte index N is not a char boundary`）→ `rg replace_range` 列出全仓 6 处，
  逐个看偏移来源，锁定 `tools/edit.rs` 的 `exact` 分支。
- **根因**：匹配在 `norm(old, Fuzzy::Off)` 上做（`\r\n` → `\n`，每处少 1 字节），
  但替换长度用**未折叠的 `e.old.len()`** → 范围右端被推出匹配区间，
  落在汉字内部时 `replace_range` panic。数据形态：`oldText` 含 CRLF 且其后紧邻汉字
  （`crates/` 下 .rs 多为 CRLF，极易命中；线上真实样本见 `msg 18595`）。
- **修复**：① 长度改用 `needle.len()`（与匹配同口径）；② 替换循环补 `is_char_boundary` 校验
  （越界/切断多字节字符时拒绝写入、回滚计数并如实报告该文件未写入）。
- **可观测性（本次排查的最大障碍）**：panic 落库此前只有消息文本、没有位置，
  只能靠猜（曾误归为 frontmatter 切片）。新增 `agent/mod.rs::install_panic_location_hook`
  （进程启动装一次）在 panic 瞬间记 `文件:行:列`，`spawn_run` / autopilot / subagent
  三处 catch_unwind 收尾统一写进 `runs.error`。
- **验证**：新增 2 个护栏（edit 的 CRLF 用例 + panic 位置捕获），已**反向验证**
  （还原修复后测试正好在 `replace_range` 处 panic，文案与线上一致）；
  全量 508 passed / 0 failed、clippy 零警告；已 `build.ps1` 部署（看门狗重启，新 PID、
  hash 一致、健康端点 ok）。
- 排查手法已固化进 `agent-iterations-and-终止取证.md`（文案 → API 对应表 + 从线上库导真实参数复现）。

## 本轮（2026-09-17）：工具循环中断缺口落盘（已完成）

用户报「循环中断 bug」。工作区里已有一份**未提交的半成品**——`db/mod.rs::backfill_dangling_tool_results`
（因引用未定义的 `parse_tool_call_ids`、循环外引用 `after_id` 而**编译不过**，且无任何调用点，
注释还引着旧名 `backfill_tool_results`）。本轮把它补完并接入真实路径。

- 修复：定义 `parse_tool_call_ids`（返回 call_id/工具名/参数三元组）、抽出
  `place_message_after_conn`（供事务内复用中值落位）、重写 `backfill_dangling_tool_results`。
- 关键设计：扫描与插入**同处一个事务**（早期草稿分两次持锁，并发下会重复插入——已加护栏）；
  过滤 `superseded_by IS NULL`；占位行锚定在声明它的 assistant 之后。
- 调用点两处：`agent::run_exec` **入口**（不能在 `load_history` 前——mock 分支会早退）、
  `routes::list_messages`。
- 验证：4 个新单测（含并发幂等）；隔离实例（`CODER_DATA_DIR`+`CODER_PORT`）端到端实测
  `GET /messages` 与 `POST /chat` 均落盘、参数原样、重复 GET 幂等；全量 506 passed。

## 本轮（2026-09-17）：工具开关与命令预拦截整体删除（已完成）

应用户要求「确实打算删除这两套子系统」，两个独立子系统整体移除（此前仅记忆文件声称已删，代码仍在；本轮真正落地）：

- **工具开关（tool_policy）**：删 `tool_policy.rs`(1939 行)、`/api/tools/policy`、
  `/api/tools/reload`、`spawn_tool_policy_watch` + `TOOL_POLICY_WATCH_INTERVAL_SECS`、
  `AppState.tool_policy` 字段、health 的 `tool_policy` 段、前端设置页「工具」分区与相关 state/函数/api。
  另删 `tool_catalog::conditional_builtin_tool_names`（其唯一消费者就是 tool_policy）。
- **命令预拦截（guard）**：删 `tools/guard.rs`(1547 行) 及 `exec.rs`/`tasks.rs` 内的 7 处调用。

**保留（非本子系统）**：`GET /api/tools` 与工具查看弹窗——它是 MVP 就有的**视图功能**
（早于 tool_policy），已重建为不含策略字段的版本；`compose()` 顺势移除 `had_input` 参数。

**验证**：`cargo test -p app --bin coder` 448 passed / 0 failed（原 508；差额 60 =
 tool_policy 29 + guard 23 + agent 3 + tool_catalog 5，已逐项核对无其它损失）；
clippy 零警告；前端 `npm test` 与 `npm run build` 均通过。

**记忆与文档同步**：删 `工具开关子系统.md` / `工具开关字段.md` / `破坏性命令防护.md`，
修正 `代码质量基线.md`、`配置路径与生效方式.md`、`工作区卫生.md`、`数据库丢失取证.md`、
`评审规范.md`、`电脑控制工具.md`、AGENTS.md、docs/CONFIGURATION.md 中的功能表述。

## 本轮（2026-09-16）：活跃 run 事件日志有界化（已完成并实测生效）

**问题（实测发现，非推断）**：`run_events` 的流式帧（`delta` / `block_delta`）**逐 token
写入且只增不减**——`finish_run` 只管终态，`prune_stale_run_events` 显式排除活跃 run。
线上两个活跃 run 分别积累 **23,832 行 / 2.5 MB** 与持续增长中（全库 `run_events` 23,745 行，
其中 23,661 行属于这两个活跃 run）。违反 7x24 标准的「磁盘有界」。

**修复**：`db/mod.rs` 新增 `ACTIVE_RUN_STREAM_CAP`(2000) /
`STREAM_PRUNE_STRIDE`(64) / `cap_active_run_events`，由 `append_run_event` 按 seq 节流调用；
只裁 `delta`/`block_delta` 旧行，保留全部结构性事件。
并把 `prune_stale_run_events` 接入 `maintain_storage`（清理不得只挂启动期）。

**为何安全**：`block_done` 携带整段完整正文，前端**覆盖式**写入，故重连错过旧 delta
不影响最终内容。仅影响「正在逐字打字时的观感」。

**实测验证（线上，非仅单测）**：部署后活跃 run 由 **23,832 → 3,088 行**（流式帧 2,052），
45 秒后再测流式帧 **2,003**（回到上限），总行数仅 +38（是真实的结构性工作产物）。
结构性事件全部健在：287 `block_start` / 286 `block_done` / 154 `tool_start` /
153 `tool_result` / 154 `usage`。详见 `database-schema.md` 与 `7x24-long-running.md`。

**测试**：`cargo test -p app --bins` 448 passed / 0 failed（新增 3 个回归测试）；
`cargo clippy --workspace --all-targets` 零警告。

## 本轮（2026-09-16）：子代理记录与子会话有界化（已完成并实测生效）

**问题（实测发现）**：每次 `spawn_subagent` 写一条 `subagent_runs` 并建一个**真实子会话**
（含 messages / runs / run_events），两者**都无删除路径**（全仓库无 `DELETE FROM subagent_runs`）。
实测 31 行里 **26 行的父会话已被删除**（纯死重），且这些孤儿子会话仍在库里。

**为何不能盲删**：`list_sessions_with_runs` 靠 `subagent_runs.session_id` 引用把子会话从
主侧栏剔除；只删记录会让子会话失去标记、**冒到主侧栏**（功能回归）。

**修复**（`db/mod.rs`）：
1. `delete_session` 级联：先删「本会话派生 / 本身是」的子会话自身
   （两处引用 `session_id=?1 OR parent_session_id=?1` 都要收），**再**删记录行。
   抽成 `delete_session_rows` 复用（并顺手删掉了不再需要的 `clear_session_inputs_and_queue`，
   它原先独立加锁、不在同一事务里）。
2. `prune_orphan_subagent_runs`（`Db::open` + `maintain_storage` 调用）：只回收
   **父会话已不存在**的终态记录并连子会话一起删，上限 200/轮。
   只收孤儿的理由：父会话还在时删记录会让 `subagent_token_totals` 的历史统计凭空变小。

**实测验证（线上）**：部署后 `subagent_runs` **31 → 5 行**、孤儿父引用 **26 → 0**、
孤儿子会话 **0**、`sessions` **38 → 12**；库文件 **31.5MB → 19.5MB**、WAL **4.45MB → 2.67MB**。
侧栏主列表仍为 7 条真实会话、**零 `[子代理]` 泄漏**（过滤器完好），
`?include_subagents=1` 仍返回 12 条。

**测试**：`cargo test -p app --bins` 450 passed / 0 failed（新增 2 个回归测试）；
`cargo clippy --workspace --all-targets` 零警告。详见 `7x24-long-running.md`。

## 本轮（2026-09-16）：`messages` 的逻辑增长变为可观测（已完成）

**发现（用 sqlite3 实测线上库）**：5640 行消息中 **4027 行（71%）** 已被压缩取代
（`superseded_by IS NOT NULL`），正文+工具结果合计 6.67 MB；单会话最多 3752 行 / 3.3 MB。
这是**设计如此**——压缩是替换语义，被摘要的行标记后仍供 UI/审计查看全量
（前端三处取消息都带 `includeSuperseded: true`），故**不能改成删除**（那是功能回归）。

**真正的问题是可观测性**：这个增长在物理读数上**看不见**——`db.main_bytes` 会因
空闲页交还而回落，于是「历史只增不减」长期逃过所有监控点。7x24 标准要求资源占用可观测。

**改动**：新增 `Db::message_stats()`（行数 / 被取代数 / 正文+工具结果字节数），
暴露为 `/api/health` 的 `messages` 段。**不参与 status 判定**（容量趋势 ≠ 当前故障），
避免把长期趋势误报成瞬时故障而触发无谓重启。

**验证**：`/api/health` 实测返回 `messages.total=5739`、`superseded=4188`（73%）、
`bytes=6.96 MB`，与独立 sqlite3 读数吻合（真实值，非硬编码）；
`cargo test -p app --bins` **454 passed / 0 failed**；clippy 退出码 0、零警告。
结论固化进 `database-schema.md` 新增节「messages 的压缩是替换语义」。

**同轮附带**：修正了一条我自己的危险操作习惯——清理探针时曾用拼接线上路径的
`Remove-Item` 指向 `%APPDATA%\coder\data.db-wal`（侥幸未命中，库完好无损已复核）。
已写入 `工作区卫生.md` 新节「绝不删除/移动线上数据文件」，禁止拼接活动数据目录路径做删除。

## 本轮（2026-09-16）：队列推进失败时任务被静默丢弃（已完成）

**问题（代码审查发现）**：`agent::promote_queued_run` 用 `db.dequeue_run` 取队首
（「取出即删」），随后若 `create_with_mode` 失败就**直接 return 丢弃该条**。
`/api/sessions/:id/queue` 对用户的承诺是「当前任务完成后自动执行」——条目丢失即违约
（任务凭空消失，且没有任何可察觉的失败提示）。失败窗口真实存在：并发 `/api/chat`
在「查活跃」与「建 run」之间抢占活跃位（TOCTOU）、或 DB 瞬时错误。

**修复**（`agent/mod.rs`）：失败分支改为重新 `enqueue_run` 放回队列
（连图片一起），放回失败才记 error。放回是安全的——原行已被原子删除，不会产生重复。

**验证（不仅通过，还证明是真实护栏）**：临时把失败分支还原成旧行为后，
新增测试 `队列推进创建失败时把任务放回而不是丢弃` **确实失败**
（`创建失败时该条必须放回队列: []`，left=0/right=1），恢复修复后通过。

**测试**：`cargo test -p app --bins` **453 passed / 0 failed**（新增上述用例，
并把 agent 测试的 `AppState` 装配抽成 `test_state(tag)` 消除重复）；
`cargo clippy --workspace --all-targets` 退出码 0、零警告。
结论已固化进 `agent-run-lifecycle.md`「队列推进与终态的顺序」节。

## 本轮（2026-09-16）：`run_inputs` 运行中补入输入的副本回收（已完成）

**问题（代码审查发现）**：`run_inputs` 只在活跃 run 的崩溃恢复窗口有消费者
（`take_pending_run_inputs` 供 `run_dispatch` 重放），但 `mark_run_input_consumed`
只置 `consumed=1`、**从不行删**；`finish_run` 只清 `run_events` 不管它。
于是每个长命会话「插入过几次输入」就永久累积几行。终态后两类条目都是死重：
已注入的正文已在 `messages`（副本冗余），未注入的该 run 再也不会恢复。

**修复**（`db/mod.rs::finish_run`）：终态事务内加
`DELETE FROM run_inputs WHERE run_id=?1`——与既有的重型事件回收同一处、同一事务，
不需新增定时器。**回收的是副本，不是消息**（`messages` 里 `kind='input'` 那条不受影响）。

**测试**：`cargo test -p app --bins` **452 passed / 0 failed**（新增
`终态回收运行中补入的输入副本`，含「活跃期内未回填条目仍可重取」的假阳性护栏）；
`cargo clippy --workspace --all-targets` 退出码 0、零警告。
结论已固化进 `7x24-long-running.md` 与 `database-schema.md`（新增「run_inputs 的生命周期」节）。

## 本轮（2026-09-16）：`subagent_runs` 的 `pending` 残留（已完成）

**问题（代码审查发现，未在线上命中是因为窗口窄）**：`subagent::recover_stale` 只收
`status='running'`，漏了 `pending`。`run_single` 是「先 INSERT(pending) → 再
UPDATE(running)」，中间窗口恰是看门狗强杀进程的高发点（本项目自迭代正是这个模式）。
残留的 `pending` 行没有任何恢复路径，又因非终态而不被 `prune_orphan_subagent_runs` 回收
（放宽判据会误删仍在排队的活口）→ 永久占位、单调累积。

**修复**（`subagent/mod.rs`）：判据改为 `WHERE status IN ('pending','running')`。
测试装配同时抽成 `test_state(tag)` 消除三处重复的 `AppState` 构造。

**测试**：`cargo test -p app --bins` **451 passed / 0 failed**（新增
`启动恢复收掉pending与running记录`，三态各一条 + 幂等断言）；
`cargo clippy --workspace --all-targets` 退出码 0、零警告。
结论已固化进 `7x24-long-running.md`（同节新增「`pending` 行是同一条边界上的坑」）。

## 维护轮次：记忆目录整理（已完成）

**目标**：按 `.coder/rules/规则与记忆时效性.md` 对 `.coder/memory/` 做一次时效性整理。

**结论（防止后来者重复排查）**：

- **17 个顶层记忆文件全部有效**，无过期/矛盾条目；事实性内容与现行规则
  （`build-test.md`、`系统指令构建.md`、`mcp配置字段.md`、`7x24服务器标准.md`）**一致**，
  无需改写。已同时核对 `crates/app/src/{hard_facts,core_directives}.rs` 的存在，
  确认「三层架构」结论未失真。
- **发现并清理唯一一处越界**：`.coder/memory/` 下曾混入一个粘贴文件
  `paste1789384464828755200.txt`（1234 字节，工具产物而非记忆）。已移至 `.tmp/`
  （该目录由 `.gitignore` 忽略）。memory 顶层现已**只剩 `*.md` 与 `archive/`**。
- **未新建记忆文件**：本轮没有产生新主题——只把两条既有事实钉进了已有文件
  （记忆条目数保持 17，符合「并进现有主题文件而非新建」的取向）。
- 归档策略确认有效：`archive/` 子目录**不被注入收录**（`collect_memory_index` 只读顶层），
  且两个归档文件顶部都写明了「日常不要读 + 权威结论去向」。

## 前端回归：拆分时漏掉的导入（已修复）

**现象**：用户在浏览器看到白屏 + `ReferenceError: IcoSearch is not defined`。

**根因**：模块拆分时用「全文出现次数 ≤1」判定 import 未使用并删除。
但一个符号**恰好只被使用一次**时，该启发式同样命中 → 误删仍在使用的 import，
留下必炸的代码。本次共误删 3 个：`IcoSearch`、`IcoChevron`（toolCards）、
`useRef`（toolCards，函数组件 hook，直接把 React 树炸掉）。

**为什么没被发现**：`vite build`、`esbuild`、`npm test` **全部绿色**——
JS 里未定义标识符不是构建错误，只是运行时 `ReferenceError`，
且只在走到那条分支时才炸（搜索框、工具卡展开）。

**修复**：补齐 3 个导入；新增两个静态护栏并接入 `npm test`：
`scripts/check-imports.mjs`（用了没导入）与 `scripts/check-unused-imports.mjs`（导了没用）。
顺带清掉 `App.jsx` 中 11 个真死导入，并把 `RUN_PHASE_LABEL` 从 `sidebar.jsx` 导出收为模块私有。

**验证**：`npm test` 29 passed + 两项检查各 0；重新 `build.ps1`（含前端）后
用真实浏览器加载 `http://127.0.0.1:7610` → 0 console/uncaught 错误、
`#root` 685k+ 字符、342 个消息元素、`.sa-ico` 内 1 个 SVG（IcoSearch 真实渲染）、
工具卡可展开（388 个 SVG 含 IcoChevron）。

## 本轮（2026-09-29）：`/api/rules`、`/api/agents` 的单源查询参数（已完成并实测生效）

上一轮做工具开关的真浏览器点验时撞见的一处旧缺陷（先于本轮存在，非本次改动引入）：
`RulesQuery` 的 `cwd` 与 `session_id` **两个字段都是必填 `String`**，序列化层在进 handler 之前
就把只带其中一个的请求判成 400；而前端恰恰是单源的（`getRules(cwd)` / `getAgents(sessionId)`），
于是「🧰 工具」弹窗的**项目规则 / 子代理类型两栏恒为 0**，`.catch()` 又把错误吞了——
界面显示「没有」，实际是「读不到」。连带 `resolve_query_cwd` 的双源分支与「会话不存在 404」
全成了死码。

修：两字段改 `#[serde(default)]`，让已写好的判据真正可达（缺省不是宽容，是把死码变活码）。
前端把「读不到」与「没有」分开：`wsRules` / `wsAgents` 用 `null` 表示失败，弹窗显式提示而非空列表。

**测试教训（值得记住）**：第一版用例直接在 Rust 里构造 `RulesQuery` 字面量，
**摘掉 `#[serde(default)]` 后照样绿**——那是假测试。改成用 `router().oneshot()` 发真实
query string，才让缺陷形状被测到；变异验证现在会红（①只带 cwd 与②只带 session_id 都 400）。

**验证**：`check.ps1 -Backend` 三步全绿 + `npm test` / `npm run build` exit 0；
`build.ps1` 部署后线上 7610 实测——`?cwd=` 与 `?session_id=` 单源均 200，两者皆空 400，
弹窗两栏从 `0 / 0` 变成 `项目规则 6 / 子代理类型 3`，控制台零错误。
探测用的空会话已删除，未在线上留下残余。

## 本轮（2026-09-29）：工具开关重建为项目级白名单（已完成并实测生效）

用户要求：工具配置放到**项目级别**，全局只作为**聚合调度**，默认只有读文件 / 写文件 / 列目录
三个工具。`461e8f3` 删掉的旧子系统不复活原形状——两处形状改动是有理由的重写：

- **只有白名单**。旧实现有 blacklist 模式，实测只禁 `run_command` 时模型改用
  `run_background` + `wait_task` 跑同一条命令；白名单才是能落地的语义。
- **只有项目级**。旧实现有 `scope: global` 与 `POST /api/tools/reload`，本轮都不恢复：
  全局若持有一份可覆盖/合并的策略，「改 A 项目、B 项目跟着变」无从排查。
  全局层改为 `GET /api/tools/workspaces`（置顶 ∪ 别名 ∪ 历史会话 cwd 的概览）+
  写回路由到各项目文件。

落点（判据与两道闸门的完整清单见 `工具开关子系统.md`，不要在此重述）：
`tool_policy.rs`（新增）、`tool_catalog::apply_tool_policy`（下发侧）、
`agent/mod.rs` 的执行期 `deny_reason` 与「工具白名单」提示段、
`routes/tool_switch.rs`（新增三端点 + `/api/tools?cwd=` 标注 enabled）、
`hard_facts.rs`（改为向模型描述该配置，旧禁令测试随之反转）。

**已验证**：`pwsh ./check.ps1 -Backend` 三步全绿（rustfmt / clippy / app 测试）。
两道闸门各做过变异验证——注释掉下发过滤会让两条 agent E2E 在下发断言处红，
只注释执行侧拒绝会让「被拒绝的命令绝不能留下痕迹」那条红（真的落了盘）。
真上游 A/B（隔离实例 `CODER_DATA_DIR` + `CODER_PORT`，网关 3099，A→B→A2 交错）：
默认三工具时 `echo TOOLRAN > ab-proof.txt` **没有**落盘且模型如实报告能力缺失、
用 `list_dir` 自证没有伪造；`PUT /api/tools/policy` 放开 `run_command` 后同一提示词
真的执行并回读文件内容；再关回三工具后再次不落盘——效果跟着配置走，不是上游漂移。

**前端**（设置页「工具」分区 + 弹窗标注）：纯逻辑收在 `frontend/src/toolPolicy.js`，13 条单测
接入 `npm test`；`npm test` 与 `npm run build` 均 exit 0。

**真实浏览器点验**（隔离实例 + 新产物，非 harness）抓到两处缺陷并当场修掉：
1. 工具弹窗在未标注时仍给每个内置工具画**绿点**（绿点＝可用），与同一屏「不代表模型当前能不能
   调用它」自相矛盾——默认白名单只有三个工具，把没标注渲染成可用等于宣称全开。
   改为 `gateDotClass`：只有 `on` 才 `dot ok`，未标注走中性点，并补单测。
2. 分区保存按钮与底部模型设置的「保存」同名，同一屏两个「保存」保存的是不同东西 → 改名
   「保存工具开关」。
点完的闭环：勾选→保存→该项目 `.coder/tools.json` 落盘→来源提示由「尚无 tools.json」切成
「配置：<路径>」→弹窗逐条显示 可用/未启用（9 个未启用），协议工具不带标记。
顺带清掉过时表述：内置工具不再「永远在线 / 恒在线」（`tools/mod.rs` 注释与文档 §6）。

**顺手发现、下一轮已修**（先于本轮存在，非本次改动引入）：`GET /api/rules` / `GET /api/agents`
只带单源参数时后端直接 400（`missing field session_id`）。修法与验证见下一节
「`/api/rules`、`/api/agents` 的单源查询参数」。

## 本轮（2026-10-04）：工具开关恒对当前会话工作区 + 工作区目录被删则只读（已完成并实测生效）

用户要求两件事：①「工具控制模块 当前在哪个工作区就改哪个工作区配置 无需切换 更加稳定直观」；
②「工作区文件夹被删除了，这个时候工作区的会话应该是只读的」。

- **去掉工作区选择器**：删 `GET /api/tools/workspaces` + `tool_policy::overview` +
  前端 `getToolWorkspaces` / `pickInitialWorkspace` / `workspaceOptions`。理由是它会**改错项目**：
  选中值是可以忘记的状态，用户按「保存」就把白名单写进了别人的 `.coder/tools.json`，
  而那份文件决定的是「这个项目能不能跑命令」。现在目标工作区 = 当前会话的 cwd，
  切会话即换目标（`useEffect` 依赖 `current?.cwd`，少了它会显示旧项目的勾选、写进新项目）。
- **目录不存在 ⇒ 只读**：`RunMode::effective(cwd)`（判据 `workspaces::dir_exists`）用在创建时
  （`RunManager::create_with_mode` → `runs.mode`）与执行时（`agent::run_exec`）两处。
  驱动这件事的实测行为是 `write_file` 会 `create_dir_all(parent)`——目录被删后一条相对路径写入
  就把目录骨架**静默重建**出来。界面同步：只读开关常亮禁用、聊天区常驻告警条、侧栏 🗂 记号，
  判据是会话 DTO 的 `cwd_exists`（服务器上的路径，浏览器 stat 不到）。

结论去哪查：[[工具开关子系统]]、[[运行模式与只读门禁]]、`docs/CONFIGURATION.md` §2.9 / §2.9.5。
后端新增 5 个用例（run_mode / runs / agent ×2 / tool_switch）+ tool_policy 一条改写，
前端新增 `toolsTab.test.mjs` 静态护栏。

## 本轮（2026-10-04 续）：MCP 工具白名单（静态开关，默认全禁）

用户要求：「有一个勾选静态 mcp 的选项，勾选后只能使用勾选的 mcp 工具（默认勾选并且不勾选任何
mcp 工具），如果不勾选默认可用所有 mcp」。

实现为 `.coder/tools.json` 的**第二条轴** `mcp: { static, tools[] }`：`static` 默认 `true`
且清单默认空 = 默认一个 MCP 工具都不可用；`static:false` 时所有已连接 MCP 工具可用
（清单被忽略但保留，切回来不丢）。判定落在两处：下发侧 `apply_tool_policy`（判据
`is_allowed` → 新增 `McpState::allows`）、执行期 `deny_reason`（按**规范名与原始全名各问一次**，
因为 MCP 分发按原始名精确路由）。

**同批必须改本仓配置**：MCP 默认从「全开」翻成「静态空清单」，若不同时把仓库自身
`.coder/tools.json` 写成 `mcp.static=false`，正在跑的自迭代会话会立刻失去全部 MCP 工具。
这是「默认值变更必须同批改仓库配置」的真实实例，已加测试钉住。

一处易漏点：`is_restrictive()` 必须计入 MCP 轴。少了它，「内置全开 + MCP 静态空清单」时
下发侧会提前 return，白名单形同不存在。

一条静默数据丢失路径也已封住：MCP 工具只在 server 连接时出现在枚举里，而保存是整份覆盖——
界面必须把「已保存但当前不可用」的名字并回草稿（`GET /api/tools/policy` 的 `mcp_unavailable`）。
实测：断开 server → 保存 → 文件里的名字仍在。

结论去哪查：[[工具开关子系统]]（含五条硬要求与测试锚点）、`docs/CONFIGURATION.md` §2.9.5 / §7。
后端新增 11 条用例 + 前端新增 7 条，变异验证一条（把 `is_allowed` 的 MCP 分支改成恒 true →
端到端用例红）。

## 本轮（2026-10-04 续）：工具开关默认改为「全面开放」+ 新增 search_code（已完成）

用户要求两条：①新增代码搜索工具；②`.coder/tools.json` 的默认逻辑改为**全面开放、不限制**
（所有工具 + MCP + 插件）。默认语义因此**反转**：缺文件 / 缺 `tools` 字段 / 缺 `mcp` 段 /
整个文件不是 JSON → **不收窄**（`ToolPolicy::default_open()`，内置轴用 `Option<BTreeSet>` 的
`None` 表达）；写了 `tools` 数组才是白名单，`mcp.static: true` 才收窄 MCP。

反转后必须记住的两条反直觉事实：

- 配置写坏**不再清空能力**，而是「不收窄 + 记一条 problem」（随 `GET /api/tools/policy` 的
  `problems` 上界面）。旧口径是回落到三个工具。
- `mcp.static` **两个方向都显式落盘**（`skip_serializing_if` 已移除）：读取端对「缺字段」的
  推断是「有清单即收窄」，不显式写会让「留着清单但关着收窄」的配置在存盘读回后自己变成
  收窄态——本轮实测到这个 bug（`不裁剪时全部mcp放行且清单仍保留`）。

同批必须改的关联位置（本次已全部改）：本仓 `.coder/tools.json`（补 `search_code`，仍是显式
清单）、API 去掉 `default_enabled` / `catalog[].in_default`、前端「仅默认三工具」按钮换成
「全部启用 / 全部取消」、`hard_facts.rs` 的工具开关段、`docs/CONFIGURATION.md` §2.9.5/§6.1/§7、
`.coder/memory/` 三份文件。权威结论：[[工具开关子系统]]（已按新口径重写）、
[[代码搜索工具]]（新增，含「新增内置工具的同步清单」）。

---

## 2026-10-15 轮：多层规则与记忆（规则加全局层 + 记忆库三层与索引注入）

用户拍板三项，全部落地：

1. **规则加全局层** `<数据目录>/rules/`（`paths::rules_dir`）：与工作区规则同一套 frontmatter 与解析
   （`read_rule` 复用）。层叠 **内置 < 全局 < 工作区**，同名时更具体的一层胜出——实现分两处：
   收集期 `read_rule_dir` 用工作区那份**替换**同名低层条目（位置留在原处，顺序不抖动），
   渲染期 `render_for_prompt` 丢掉与任一自定义规则同名的内置规则。`Rule.builtin: bool` 改成
   `Rule.layer: RuleLayer`（配 `is_builtin()` 助手）；`GET /api/rules` 每条加 `layer` 字段。
2. **记忆库三层**：新增 `crates/app/src/memory.rs`。层与目录：模式容器 `.coder/memory/`
   > 工作区 `<工作区>/.coder/memory/` > 全局 `<数据目录>/memory/`（`paths::memory_dir`）。
   模式层目录由**模式定义文件的父目录**推出（与 `skills::mode_skills_dir_of` 同一口径；
   内置模式无定义文件 → 无模式层）。同名只留最具体那层；只收顶层 `*.md` / `*.txt`（archive 天然不入）；
   上限 60 条 / 名 80 字符 / 描述 120 字符。
3. **记忆只注入介绍行**（层 + 名称 + 描述 + 路径），正文一律按需 `read_file`。

**这是对旧口径的有意更改**：`bc3547d` 把「工作区记忆」段整份移除后，行为是「记忆一个字都不进提示词」；
现在**介绍行进 system、正文仍不进**。判据随之改写：旧用例 `agent/tests.rs::工作区记忆不再注入提示词`
→ `记忆只注入介绍行正文按需读取`（断言从「文件名不出现」变成「文件名与路径在场、正文标记不在场」。
反向对照：删掉追加那段则介绍行断言红，改成渲染正文则正文标记断言红）。

装配单点在 `rules::render_project_context`（`render_for_prompt` + 记忆段），
`agent::render_template` 只调它；为拿记忆的模式层目录，`render_template` / `mode_template` 各加一个
`Option<&Mode>` 参数，三个调用点都改成**先解析一次模式定义**再传入（避免同一 run 重复扫模式目录）。

新增/改写测试：`memory/tests.rs`（8 条：三层优先级与同名去重、模式层落点、只收顶层 md/txt、
GBK 不乱码、条数上限、二进制跳过、介绍行渲染、空 cwd）、`rules/tests.rs`（全局层参与 + 同名覆盖、
自定义覆盖内置、`render_project_context` 把记忆接在规则之后）+ 6 条既有用例补 `pin_data_dir` 隔离
（否则断言取决于本机 `<数据目录>/rules/` 攒了多少条——典型的「单跑绿、全量红」）。
顺带修正 `配置路径与生效方式.md` 里已失效的 `MAX_MEMORY_FILES`（该常量早已随 `collect_memory_index` 一起删除）。

同批必须改的关联位置（本次已全部改）：`crates/app/resources/rules/{engineering-facts,rule-maintenance}.md`
（运行时必达的摘要版）、`.coder/rules/{系统指令构建,规则与记忆时效性}.md`、根 `README.md`、
`docs/CONFIGURATION.md`（§5.1 加全局层来源、§5.2 指向 §5.6、§5.4 记忆索引改口径、**新增 §5.6 记忆库**、
开头导航表登记）、`docs/DESIGN-system-instruction.md`（载体清单 / 渲染 / 规则系统 / 验证四节）。

**未验证项**：内置规则文本改动是 `include_str!`，需重建并等看门狗重启才生效；
`docs/CONFIGURATION.md` §5.6 无自动化把守（靠人工核对与前端门禁的 docs 登记）；
前端设置页仍把这段规则清单叫「项目规则（当前工作区）」，而列表现在含全局层条目——
纯文案偏差，未改（改前端要跑完整 vite 构建）。