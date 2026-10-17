# 任务清单：仓库级冗余清理

**特性目录**：`specs/014-repo-cleanup/` ｜ **基线**：`pwsh ./check.ps1` 6/6，退出码 0（2026-10-15）
**重复块基线**：`pwsh .tmp/dupfind.ps1 -MinLines 12` = **78 块**

约定：`[ ]` 未做 ｜ `[~]` 进行中 ｜ `[X]` 已完成（附验证记录）｜ `[!]` 阻塞（附原因）


## T001 白名单校验与通配判定收敛为单一实现 `[US1]` ✅

**目标**：`tool_catalog.rs` 成为「工具名白名单校验」的唯一出处。

- [X] T001.1 在 `tool_catalog.rs` 新增 `pub fn wildcard_prefix(name: &str) -> Option<&str>`
      —— 从 `modes_admin.rs` 迁入，文档注释一并迁（含三条「为什么收紧」的理由与反向对照说明）
- [X] T001.2 在 `tool_catalog.rs` 新增 `pub fn validate_whitelist(tools: &[String]) -> Result<(), String>`
      —— 合并两份实现，取**信息更全**的那份拒绝文案（`modes_admin` 版）
- [X] T001.3 `routes/modes_admin.rs`：删除本地 `fn validate_tools` 与 `fn wildcard_prefix`，
      调用点（`put_mode` / `render_mode_file` 链）改调共享实现
- [X] T001.4 `routes/agents_admin.rs`：删除本地 `fn validate_tools` 与 `fn is_external_wildcard`，
      调用点改调共享实现
- [X] T001.5 更新受影响测试：语法组迁到 `tool_catalog.rs`；两处路由只留各自层级的断言
- [X] T001.6 新增防复发断言（A3）：两个路由源码里不得再出现本地定义

**验证判据**

| 判据 | 命令 | 期望 | 实测 |
|---|---|---|---|
| 全仓无本地副本 | `search_code "fn validate_tools"` | 0 命中 | ✅ 0 命中（`tool_catalog.rs` 的 `fn 白名单校验与通配判定不得再长出副本` 是另一回事） |
| 共享实现单测 | `cargo test -p app --bins tool_catalog::` | 全过，含通配语法组 | ✅ **18 passed; 0 failed** |
| 两个既有测试语义不变 | `cargo test -p app --bins routes::` | 全过 | ✅ **100 passed; 0 failed** |
| 反向对照 | 把副本塞回任一路由 → `cargo test -p app --bins tool_catalog::` | **必须红** | ✅ **FAILED，退出码 101**，报错 `routes/modes_admin.rs 里又出现了本地方案 fn wildcard_prefix(` |

- [X] T001.7 全量门禁 `pwsh ./check.ps1` 退出码 0
      —— ✅ **6/6，退出码 0**（首跑 rustfmt 红，`cargo fmt --all` 后复跑绿）

---

## T002 重复块计数下降并复测 `[US2]` ✅

- [X] T002.1 重跑 `pwsh .tmp/dupfind.ps1 -MinLines 12`：**78 → 72 块**（扫描 254 文件）
- [X] T002.2 生产代码侧确认：`Select-String -Pattern 'agents_admin'` 在扫描输出里**无命中**
      —— 那组 `agents_admin ⇄ modes_admin` 重复块（原 6 个小块）已归零

**结论**：块数 72 ≤ 78 ✅；目标那组归零 ✅。

---

## T003 交付留痕 `[US3]` ✅

- [X] T003.1 更新 `.coder/memory/代码质量基线.md`：重复块读数（78→72）、
      三档分类处置、三条反直觉判据（零引用导出/CSS 类名/CSS 重复选择器）、
      `validate_whitelist` 单一实现与护栏
- [X] T003.2 `spec.md` 的验收表逐条回填现状 + 反向对照实测记录
- [X] T003.3 `git commit`（`c75787a`，提交后 `git status --porcelain` 为空）

---

## 后续批次待办（本轮不做，逐条附判据与理由）

| # | 项 | 规模 | 判据/理由 | 风险 |
|---|---|---|---|---|
| B1 | 前端 41 个测试文件的执行器样板抽成共享模块 | 恒等部分 ~530 行 | ✅ **本轮已完成**（`testRunner.mjs`；守卫同步改造 + 反向对照三组，见下） | — |
| B2 | `routes/respond.rs` 的 `resolve_query_cwd` ⇄ `resolve_query_cwd_opt` 前两段 | ~16 行 | ✅ **本轮已完成**（见下方「后续批次已完成」，反向对照实测过） | — |
| B3 | 3 份 `with_data_dir` 测试夹具（`commands.rs` / `spec_kit.rs` / `identity.rs` 变体） | ~40 行 | ✅ **本轮已完成**（见下方；收敛时差点丢 thread id，已对照复现并修回） | — |
| B4 | `goal/tests.rs` 的 18 处 `Goal` 字面量（原估 7 处插入样板） | 2022 → 1770 行 | ✅ **本轮已完成**（`mk_goal` + 结构体更新语法；46 passed 与基线同数） | — |
| B5 | `.tmp/` 61.3 MB 过程产物 | 401 文件 | ✅ **本轮已完成**（→ 0.04 MB / 17 文件；判据脚本保留） | — |
| B6 | 1 条 CSS 死声明（`.conclusion-head .meta` 的 `margin-left`） | 1 行 | ⏳ 未做——需真实浏览器复核排版，收益 1 行 | 低（需浏览器） |
| B7 | `settingsAgents.jsx ⇄ settingsModes.jsx` 的相似段 | 本期已从 9 块降到 6 块 | ✅ **本轮已部分处理**：共用件（`ConfirmDeleteRow` / `NoMatchHint`）已抽出；**剩下 6 块是 JSX 结构碎片**（同一段 JSX 的两个调用点 + 闭合标签），见下方定论 | — |
| B10 | `agent/tests.rs` 的 3 处 `try_recover` 调用 | 11 行 × 3 | ✅ **本轮已完成**（宏 `recover!`；闭包版本撞生命周期，已记录教训） | — |
| B11 | 悬空引用扫描 | 全仓 | ✅ **本轮已完成**（删掉 §94 与 D6 考古引用；其余 4 个章节号逐个核实有效） | — |
| B12 | 剩余 6 块 JSX 结构碎片 + `goal/mod.rs` SQL params | — | ⏳ **定论：不做**（判据见下方） | — |
| B13 | `mcp` ⇄ `plugins` 的 `split_full_name`（dupfind 看不见的 10 行重复） | 2 × 10 行 | ✅ **第四轮已完成**（`tool_catalog::split_external_full_name`；反向对照 4 组） | — |
| B14 | 两个 admin 模块的 `Target` / `resolve_target` / `require_cwd` | 3 个函数 × 2 份 | ✅ **第四轮已完成**（`respond: Target/resolve_write_target/require_cwd`；新增 3 条单测） | — |
| B15 | 「跨模块同名定义」扫描 | 全仓 | ✅ **第四轮新增手段**（`.tmp/probe_name_collisions.mjs`；补 dupfind 的短重复盲区） | — |
| B16 | `finishCard` / `markdownCache` 的本地 `test()` 执行器 | 2 × 13 行 | ✅ **第四轮已完成**（并入 `runCases`；用例数 45/11 不变） | — |
| B8 | `agent/tests.rs` 三簇装配块（本轮新识别并已处理） | 5433 行 | ✅ **本轮已完成**（`mock_cfg` / `mk_msg` / `ask_script`） | — |

---

## 第八轮（2026-10-17）：模块化 —— 从 App.jsx 抽出三组纯逻辑

**为什么是这三组**：`App.jsx` 3687 行，是第二大前端文件（941 行）的 4 倍。整体拆 hook 风险大
（单组件内 72 个 `useState` / 46 个 `useRef` / 21 个 `useEffect` 互相咬合），故按
「**纯数据变换、零 React 依赖、可被 `.test.mjs` 直接 import**」这一判据筛出可安全抽出的部分。
每一组都满足：① 抽出后行为逐条等价；② 抽出前**零测试覆盖**或同一结构重复多份。

### T201 `tokenUsage.js` —— 三份重复的 token 结构收敛为单一实现 `[US6]` ✅ ✅ ✅

- **判据**：同一份「空 token 面板」结构在 `App.jsx` 里写过**三遍**（`useState` 初值、
  `emptyTokens()`、`tokensFromApi()` 的 `subagent` 兜底），另加 `usage` 事件的逐字段累加
  与顶栏的合并汇总 = 共 5 个手写点。三份副本的失效方式**全部静默**：新增一个用量字段时
  漏改其中一份，症状只是「某个数字恒为 0 或漏算子代理」，不报错、不变红。
- **处置**：新增 `frontend/src/tokenUsage.js`：
  `emptyTokens` / `emptySubagent` / `tokensFromApi` / `addUsage` / `tokenTotals` / `tokenPanelVisible`。
  App.jsx 的 5 个手写点全部改为调用（组件内已无 `prompt_tokens_billed: 0` 字面量）。
- **关键语义（抽出时才写清、并由测试钉住）**：`current_prompt_tokens` 是**瞬时读数**不是累计量，
  所以 `addUsage` 取新值而不是相加（相加会让「上下文占用」越用越大）；
  `hasSubagent` 判据是「真的花了」而不是「字段存在」（空子段恒存在）。
- **验证**：新增 `tokenUsage.test.mjs` **8 例全过**。
- **反向对照 7/7 全红**：subagent 共享单例 / current 改成累加 / 去 `prompt_tokens` 别名 /
  hasSubagent 只看字段 / 汇总不合并子代理 / 可见性忽略 current / 缺 subagent 不兜底。

### T202 `composerInput.js` —— 提交内容拼装 + 可提交判据 `[US6]` ✅

- **判据**：这段逻辑原先内联在**三个提交入口**（发送 / 运行中插入 / 排队），三处必须同口径，
  而此前**零测试覆盖**。三处不同口径的症状是「排队那条丢了附件」或「插入那条少了 @引用」。
- **处置**：新增 `frontend/src/composerInput.js`：`composeSubmitContent` / `hasSubmittableInput`。
  两条容易写错的规则单独写进文档：① 大文本附件以 `@路径` **另起一行**附加（不把几万字塞进正文）；
  ② 只贴附件没打字时正文回落「请阅读以下附件」（空正文会被后端当空消息拒掉）。
- **验证**：新增 `composerInput.test.mjs` **8 例全过**。
- **反向对照 7/7 全红**：@引用不另起一行 / 只贴附件时正文留空 / 图片带本地预览字段 /
  正文不 trim / 判据只看正文 / 纯空白算有内容 / 入参缺失时抛。

### T203 `settingsModel.js::effectiveModel` / `navBadgeCount` —— 零覆盖的内联派生 `[US6]` ✅

- **判据**：这组判据原先内联在 App.jsx 组件体里，**零测试覆盖**。错一次的症状全静默：
  顶栏显示错的模型名、`/api/chat` 按错的上下文窗口算占用、「会话级覆盖」标记该亮不亮。
- **处置**：并入 `settingsModel.js`（该文件已是「模型配置纯逻辑」的归属地，有 42 KB 测试）。
  `effectiveModel` 的取用顺序与会后端 `resolve_model` 同口径：
  会话级指定 > 全局 `llm_active` > 列表第一条。
  `navBadgeCount`：`modes`/`agents`/`storage` 在 0 时返回 `null`（不挂空徽标），
  `catalog` **永不**挂（只读清单不表达「需要你处理什么」）。
- **验证**：`settingsModel.test.mjs` **44 → 51 例**（+7），全过。
- **反向对照 7/7 全红**：忽略会话级指定 / 不回落第一条 / 同名也算覆盖 / contextWindow 不归零 /
  modes 0 给 0 / catalog 挂徽标 / label 只用 name。

#### 本轮抓到的两个「自己骗自己」

1. **反向对照的还原手段失效**：`tokenUsage.js` 是**未跟踪的新文件**，`git checkout` 对它
   完全无效——第一版脚本 7 组改坏里 4 组残留，于是「还原后复跑」仍 6 例红。
   改用**备份副本 + 逐组断言还原 hash 与前一致**后，7/7 干净通过。
   *教训：反向对照的还原必须**自证成功**（hash/内容比对），不能假定命令成功就等于还原了。*
2. **`label` 的 `model.model` 回落曾经假绿**：第 ⑦ 组改坏「label 只用 name」时**测试照绿**
   ——因为样例里每个模型都有 `name`，`model.model` 那一级从未被覆盖。补一条
   「只填 Model ID、没起 name」的用例后真的变红。
   *这是「断言跑绿 ≠ 断言有效」的又一次应验。*

**读数**：`App.jsx` **3687 → 3643 行**；前端 `ok` 行 **940 → 963（+23）**；
Rust `991 passed` **不变**；`check.ps1` **6/6**。

### T204 `taskStatus.js::terminalNotice` —— 终态文案分流 `[US6]` ✅

- **判据**：原先是 `App.jsx` 组件体内联函数，**零测试覆盖**。后端在 run 终态且事件日志已回收时
  合成一条 terminal 事件，其中 `status === 'interrupted'` 表示任务被**中断**（进程重启清理僵尸 run），
  与「模型/上游报错」是两回事——混成一句用户无法判断该**重发**还是该**改配置**。
- **归宿**：并入 `taskStatus.js`（该文件已是「运行状态语义」的唯一定义点：
  `RUN_STATUS` / `isTerminalRun` / `fileBadge`，且有跨语言门禁解析后端源码比对）。
- **验证**：`taskStatus.test.mjs` **+3 例**（分流 / 缺 message 默认文案 / 事件对象缺失不抛）。
- **反向对照 4/4 全红**：两者合并 / interrupted 缺 message 留空尾巴 / 报错缺 message 留空 / 不兜底事件对象。

### T205 记忆库铁律编号撞号 `[US4]` ✅

- **判据**：`代码质量基线.md` 里「**铁律 4**」与「**铁律 10**」各出现**两次**，且指**不同内容**。
  该文件有多处靠编号交叉引用（「同铁律 11」/「照铁律 6」/「同本文件的铁律 8」），
  有重复编号时这些引用无法唯一定位——这是**编号失效**，不是排版问题。
- **处置**：改为 `4′` / `10′` 区分；并把 `10′` 的开场白从「代码 vs 原文」改成它真正的主题
  （「剥壳前 / 剥壳后扫哪一份文本」）——两处本就不是同一件事，撞号掩盖了这一点。
- **验证**：13 个编号各出现 **1 次**（`1,2,3,4,4′,5,6,7,8,9,10,10′,11`）；
  `cargo test -p app --bins memory::` **8 passed**（记忆库仍可正常收集与渲染）。
- **另一处疑似「拼接痕迹」经核实是表格对齐空格**（`子代理子系统.md:329`），**不改**。

### T206 `wsName.js::makeDisplayName` 的生产接线（**真缺陷**）`[US6]` ✅

- **判据（本轮最有价值的一条）**：`makeDisplayName` 有**两条通过的用例**，但**零生产调用**
  ——`App.jsx` 的 `wsDisplayName` 另写了一份等价逻辑
  （`hit?.name || wsLabelOf(cwd) || wsBasename(cwd)`）。测试一直是绿的，因为它测的是
  **那个没人调用的函数**。两份判据哪天分叉也不会有任何症状。
- **处置**：`wsDisplayName` 改为调用共享实现。闭包**惰性建、只建一次**：`wsLabelOf`
  在本函数之后才声明，立即求值会踩 TDZ——**`check-tdz.mjs` 当场抓到**
  （`wsLabelOf 在声明之前被立即求值`），这是该门禁第一次拦住本轮的改动。
- **新增断言本身也被反向对照校准过**：初版只做裸文本匹配
  （`assert.match(app, /makeDisplayName\(wsNames, wsLabelOf\)/)`），
  用 `if (false)` 包起来**仍照绿**——改为「解析 `wsDisplayName` 函数体 + 禁死分支 +
  禁回落链」。第 ③ 条还曾误伤 `beginRenameWs` 里的正当用法
  （重命名输入框的预填值），已收窄到函数体内。
- **验证**：`wsName.test.mjs` **9 → 12 例**；四道前端静态门禁全过。
- **反向对照 4/4 全红**：副本复活 / 去 import / `if(false)` 假装调用 / 函数体删掉调用行。

**本轮合计**：`App.jsx` **3687 → 3641 行**；前端 `ok` 行 **940 → 967（+27）**；
Rust `991 passed` **不变**；`check.ps1` **6/6**；反向对照 **29 组**全部实测变红再还原。


---

## 第九轮（2026-10-17）：模块化 —— 切 `agent/mod.rs`（3699 行，全仓最大生产文件）

**为什么是这三刀**：`agent/mod.rs` 是全仓最大的生产文件。本轮不碰「agent 执行循环」
（`run_exec` / `execute_tool_round` / `stream_round` 咬合太紧），只抽**与研究循环无关、
有明确边界**的整组逻辑。每一刀都满足：① 抽出的东西不依赖 `run_exec` 的状态；
② 有既有测试；③ 抽出后行为逐条等价。

### T301 `panic_guard.rs` —— panic 位置捕获 `[US7]` ✅

- **判据**：`install_panic_location_hook` / `take_panic_location` / `panic_message` +
  `PANIC_LOCATION` 被 **5 处** `catch_unwind` 收尾路径消费（`agent::spawn_run`、`main.rs` 两处、
  `resident.rs`、`autopilot` 两处），与 agent 执行循环毫无关系——它是**进程级诊断基础设施**。
- **顺手修一处真重复**：`spawn_run` 收尾里直接
  `PANIC_LOCATION.with(|c| c.borrow_mut().take())`，而 `take_panic_location()` 就定义在
  同一文件 54 行之后、做的正是同一件事。**改走唯一实现**——两处各写一次必然分叉
  （一处忘了 `take`，位置就会串到下一轮）。
- **删重复用例**：`agent/tests.rs` 里那条 `panic位置可被捕获并取出` 与新模块的测试
  （同一个 hook、同一组断言）重复，**移**而不是复制——守它的人该跟实现同住一处。
- **反向对照**：把 `take()` 改成 `clone()` → `panic位置可被捕获并取出` **红、退出码 101**；
  还原后 3 passed。

### T302 `subagent/recover.rs` —— 子代理结果回填 `[US7]` ✅

- **判据**：`recover_subagent_results` 是「历史重建时修补一次数据」的**纯搬运**
  （入参消息数组、出参改过的数组，只依赖 `state.db`），与 agent 执行循环无关。
  抽出来后与真正读库取结果的 `subagent::recover_tool_result` **同住一层**，
  「谁负责恢复子代理结果」不再需要跨 3000 行去找。
- **模块注释记下两个容易写错的点**（原文只在函数体注释里）：
  ① 插入点**不能固定 `assistant + 1`**（那样同一 assistant 的多条子任务会**倒序**，
  且只处理历史里第一条，后续轮次全漏恢复）；② 已有结果**只有「误标的中断占位」才覆盖**。
- **一处必要放宽**：`resolve_builtin_tool` 从 `pub(super)` → `pub(crate)`
  （新增唯一消费者；否则那边得照抄一份容错匹配规则）。
- **反向对照**：把副本塞回 `agent/mod.rs` → 新增的防复发断言 **红、退出码 101**；还原后 hash 一致。

### T303 `agent/tool_calls.rs` —— 工具调用序列自愈 `[US7]` ✅

- **判据**：`hoist_tool_block_interlopers` / `heal_orphan_tool_calls` / `splice_placeholders` /
  `build_placeholders` 共 **213 行**，**只操作 `Vec<ChatMessage>`**——不碰 `AppState`、
  不碰 DB、不碰 LLM 客户端，是一整组「把上游会 400 拒收的历史修成合法块」的逻辑。
- **模块注释把上游硬约束写清了**：`assistant(tool_calls)` 之后必须紧跟**每一条**调用的
  `tool` 结果，缺一条或多一条游离 `tool` 都会被 400 `tool calls and tool results do not match`；
  以及三种真实破损来源（缺结果的孤儿 assistant / 游离 tool / 夹在工具块中间的非 tool 消息）
  与**两条不变量**（messages 与 ids 严格等长；只修内存不写回 DB）。
- **9 条既有回归用例一字未改**（它们通过 `use` 转出继续覆盖）。
- **反向对照**：把 `heal_orphan_tool_calls` 副本塞回 → 防复发断言 **红、退出码 101**；还原后 hash 一致。

**本轮读数**：`agent/mod.rs` **3699 → 3366 行（减 333）**；新增三个模块
111 / 134 / 278 行；Rust 用例 **997 → 999**（删 1 条重复 + 新增 3 条）；
`check.ps1` **6/6**；防复发断言 2 条（`include_str!` 读源码，均反向对照过）。

---

## 第七轮（2026-10-17）：无用记忆 / 无用规则 / 无用测试

前六轮把**代码层**扫干净了（重复块 78→12、顶格死代码 0、`impl` 方法 0、rustdoc 断链 0）。
本轮按目标里尚未系统处理的三个维度取证，逐项给出机器判据与反向对照。

### T101 `self-iteration-log.md` 的逐轮叙述移入归档（无用记忆）`[US1]` ✅

- **判据**（规则原文，`.coder/rules/规则与记忆时效性.md`）：
  「禁止当追加式日志(只增不减的转录移入各层记忆库的 archive/,子目录不被收录),顶层只留当前状态与结论索引」。
- **实测**：该文件「当前状态」段 **209 行**里堆着 **14 段**逐轮叙述，且每段结尾都写着
  「结论已固化进 XXX.md，**本文件不重述**」——即这些叙述**按自己的声明就是冗余的**。
- **处置**：按精确行号切分（逐行读过原文 + 20 处 `assert` 钉住边界），移入新归档
  `archive/self-iteration-log-history-3.md`；顶层 291 → **124 行**。

---

## 第十轮（2026-10-17）：五个维度系统取证 —— 结论「有据确认无清理目标」

前九轮已把能清的都清了。本轮不再为凑数而动，而是**逐维度建判据、跑读数、
把「为什么这里没目标」写下来**，避免下一轮重复劳动。

### D1 Rust 测试的重复用例 `[US3]` ✅（无目标）

- **判据演进**（记录两次判据本身出错，这是本轮的主要产出）：
  - v1「断言集合严格子集」→ 报 56 组，**全是假阳性**。根因是断言提取器的
    花括号/括号配平把跨用例的断言错归到同一条用例上（例如让
    `记账损坏时按空记账处理` 「拥有」25 条断言）。
  - v2「跨用例逐字相同的完整断言 + 断言的是具体事实（含字面量、不依赖 `resp/r/out` 等局部名）」
    → 252 处，**逐条核实后全部是正当样板**（`(msgs.len(), 3)`、`(state.db…status, "done")`
    这类在每个场景里各断言一次是必要的——它们属于不同前提下的同一个结论）。
- **唯一看似相同的两组**：`test_compact_fallback_hard_trim` 与 `test_compact_preserves_tool_groups`
  都断言 `dropped_count == 3` / `superseded_range == Some((1,3))`。**核实后并非重复**：
  前者走**硬裁剪兜底**（摘要通过校验但超预算，裁掉 `user1` + 兜底丢弃的 `asst/tool`），
  后者走**正常摘要路径**（裁掉 `user1+asst1+tool1` 一整组）。**两种机制不同**，数值相同是巧合。
  **不改**——合并会让「兜底路径」失去独立证据。
- **同名不同义的清单**（不得合并，逐组给出判据）：
  `分层精确寻址能区分两层同名定义` / `精确寻址不向生效层回落`（`agents::find` ⇄ `modes::get` 两个函数）、
  `身份文件不禁用模式`（`run_mode` ⇄ `modes` 两层各测一遍）、
  `注入判据看模式指令`（`commands` ⇄ `spec_kit` 两条不同的注入判据）。

### D2 `docs/` 孤立文档与职责重叠 `[US8]` ✅（无目标）

- **读数**：18 篇，**全部**登记在 `docs/README.md` 的定位表里并按 `frontend/src/architectureDoc.test.mjs`
  的门禁校验（该门禁要求每篇 `DESIGN-*` 已登记且写明时效定位、表内不留死链）。**孤立 0 篇**。
- **`research/` 三篇**（`pi-reference` 290 行 / `mode-system-survey` 1018 行 /
  `mode-systems-design-patterns` 117 行）被引用 1 / 5 / 2 次，且各自开头明确写着
  「本文件是调研存档，不是本仓现状说明，本仓代码为准」。**不是冗余**——它们是
  「为什么这样设计 vs 第三方怎么做」的唯一记录。**不删**。
- **`CONFIGURATION.md` 2243 行**被引用 **55 次**，是用户配置的唯一权威；文件名与 §号是
  交叉引用锚点（`uiCopy.test.mjs` / `runChanges.test.mjs` 把守）。**不拆不改名**。

### D3 规则引用的代码符号 `[US4]` ✅（无目标）

- **判据**：把 7 个规则文件（`.coder/rules/*.md` + `AGENTS.md` + 宪法）里所有
  `` `路径式符号` ``（含 `::` 或 `.rs`）抽出来，叶子名在 `crates/app/src` +
  `crates/app/resources` + `frontend/src` + `frontend/scripts` 里检索；
  排除所在行含「已删/曾/历史/旧称/作废/取代/推翻/已修」的历史叙述。
- **读数**：**失效 0 处**。第九轮修的那 6 处符号引用之后，规则层已干净。

### D4 规则里的常量值与代码一致 `[US4]` ✅（无目标）

逐个核对 7 个被规则点名的常量（**这一条最容易静默漂移**——规则说「上限 400」而代码改成 25，
没有任何门禁会红）：

| 常量 | 规则/预期 | 代码实际 | 位置 |
|---|---|---|---|
| `VACUUM_FREELIST_RATIO` | 25% | `0.25` | `db/mod.rs` |
| `MAINTENANCE_KEEP_SECS` | 24h | `24 * 3600` | `main.rs`（**不在 `db/mod.rs`**，首版探针写错路径） |
| `TERMINAL_KEEP_MS` | 终态驱逐窗口 | `60 * 60 * 1000` | `tools/tasks/mod.rs` |
| `MAX_TASKS` | 上限 | `400` | `tools/tasks/mod.rs` |
| `STALL_TICK_MULTIPLE` | ×3 | `3` | `resident.rs` |
| `LAN_WATCH_INTERVAL_SECS` | 2 秒 | `2` | `main.rs` |
| `BINARY_SNIFF_BYTES` | 8192 | `8192` | `text.rs` |

**7/7 一致**。

### D5 `specs/` 是否为无用产物 `[US1]` ✅（无目标）

- **读数**：15 个特性目录 / 44 个文件 / 约 6900 行，**全部是 `.md`**。
- **判据**：宪法与 `docs/README.md` 都写明「历史 spec 只做修订，不覆盖、不改名、不删除」——
  它们是「当时的意图与验收」的唯一记录（`docs/DESIGN-*` 讲设计，`specs/` 讲意图与收敛证据）。
  `010`~`015` 虽只有 1~2 个文件（bug 修复类特性），但每个都带着四段式缺陷记录。**不删**。

### D6 前端测试登记一致性 `[US3]` ✅（无目标）

- **读数**：64 个 `*.test.mjs`，**全部**已登记进 `package.json` 的 test 链（`check-imports.mjs` 把守）。
  未登记 0 个。

### D7 终极验收：目标六个方向的判据全仓重跑 `[US9]` ✅（11/11 PASS）

不再按「维度找目标」，而是**把目标原文的每个方向各建一条可重跑的判据**，一次性验收：

| 方向 | 判据 | 读数 | 判定 |
|---|---|---|---|
| 无用代码 | 非测试目录里的顶格 `fn`，在全仓（**含 tests**）只出现 1 次 | 880 个定义，候选 **0** | ✅ |
| 无用代码 | `#[allow(dead_code)]` 项中「零引用且无用途说明」的 | 18 处标注，真候选 **0** | ✅ |
| 模块化 | 最大生产文件行数 | **3366**（`agent/mod.rs`，起点 3699） | ✅ |
| 模块化 | 第九/十轮抽出的自包含模块仍在位 | **3/3** | ✅ |
| 无用测试 | 前端 `*.test.mjs` 是否全登记进 `package.json` | 64 个，未登记 **0** | ✅ |
| 无用测试 | 恒真断言（`P || !P` / `assert!(true)`） | **0** 处 | ✅ |
| 无用测试 | Rust 用例总数 | **999**（连贯可用） | ✅ |
| 无用记忆 | 顶层记忆单文件行数 | 49 个，超 900 行 **0** 个 | ✅ |
| 无用记忆 | 顶层是否仍是追加式轮次日志 | 超 3 处轮次叙述的文件 **0** | ✅ |
| 无用规则 | 规则引用的代码符号是否全部存在 | 7 文件，失效 **0** | ✅ |
| 简化 | 跨位置重复块 | **12**（基线 78） | ✅ |

**FAIL 计数：0**。

#### 本轮探针自己的三处误判（都靠「逐个核实」纠正，不靠调阈值）

1. **把测试用例当生产函数**：v1 按**文件名**排除测试（`if 'tests' in p.name`），
   而 `routes/tests/bgtask.rs` 的**文件名**不含 "tests"（只有目录名含）——
   于是两条 `#[tokio::test]` 用例被报成「死代码」。改为**看路径**。
2. **把测试专用函数当死代码**：v1 排除了 `tests.rs` 再统计引用次数，
   于是 `trim_hard` / `ensure_started` / `active_model` / `set_runner_override` /
   `runner_test_guard` 这些**只被测试调用**的函数被判「仅自现」。
   它们是单测的公开接口面（FR-4：不得拆护栏）。改为**在含 tests 的全量文本里统计**。
3. **用固定阈值判 `allow(dead_code)`**：v1 拿「≤15 处」当判据，实际 18 处。
   阈值不是判据——逐项核实后：多数是测试专用（`paths::EnvGuard` / `ENV_LOCK`）、
   平台条件编译（`system_prompt::Low`）、或**有意兼容字段**
   （`mcp::idle_timeout`，代码注释写着「避免 pi 配置里的 idleTimeout 被丢弃」，
   `.coder/rules/mcp配置字段.md` 也写明「容错字段，不生效」）。真死代码 **0**。

**三处误判的共同形态**：探针报 FAIL 时，先怀疑探针（尤其「期望 N 实得 0/少数」这种）。
这与第七轮记下的那条经验是同一条。

---

| 维度 | 判据 | 读数 | 判定 |
|---|---|---|---|
| D1 Rust 测试重复 | 断言子集 / 逐字相同的具体事实断言 | 56（v1，假阳性）→ 252（v2，逐条核实为正当样板） | **无目标** |
| D2 docs 孤立 | 是否登记进 `docs/README.md` | 18 篇，孤立 **0** | **无目标** |
| D3 规则符号 | 叶子名在源码中的存在性 | 7 文件，失效 **0** | **无目标** |
| D4 规则常量 | 逐常量比对代码 | **7/7 一致** | **无目标** |
| D5 specs 产物 | 是否只含 md、是否算过程记录 | 44 文件全 md，属正当记录 | **无目标** |
| D6 前端测试登记 | `package.json` 链覆盖 | 64/64 已登记 | **无目标** |
| 重复块 | `dupfind -MinLines 12` | **12**（基线 78） | 已逐块定论 |

**本轮没有改任何产品代码**——因为五个维度都拿不出「有机器判据支撑且收益为正」的目标。
按 `skills.md` 原则 5「Scope to What Changed」与「不要为扫而扫」，
**在没有目标时如实报告无目标，比硬凑改动更有价值**。本轮唯一的实质产出是
**两条判据脚本 + 上面这份逐维度定论**，它们让下一轮不必重查这五个方向。

---

### T102 `db/mod.rs` 的 `QueuedRun` 行映射三处收敛为 `queued_run_row`（无用代码）`[US2]` ✅

- **判据**：三处 `|r| { Ok(QueuedRun { … }) }` 闭包**逐字相同**（9 行 + 两处无意义空行），
  列清单与顺序完全一致。这正是记忆「待办池」列过、至今未做的那一条。
- **处置**：新增 `fn queued_run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<QueuedRun>`，
  出队 / 单条读取 / 列表三处改调它。净删 55 行 → 27 行。
- **验证**：`cargo test -p app --bins db::` **52 passed; 0 failed**。
- **反向对照**：把共享实现的 `mode`/`created_at` 列序对调 → **2 个用例红、退出码 101**，
  报错 `编辑不得改动只读模式 —— 那是静默扩权`（`left: Some("2026-10-17T…") right: Some("plan")`）
  与 `Invalid column type Null at index: 4, name: mode`；还原后复绿。
  —— 证明既有测试**真覆盖**该路径，不是靠「跑绿了」自证。

### T103 后端 4 处冗余/恒真断言删除（无用测试）`[US3]` ✅

逐条给出「为什么它零信息量」的判据（不是手感）：

| 位置 | 形态 | 判据 | 处置 |
|---|---|---|---|
| `tools/edit/tests.rs:237` | `assert!(similar(base,"zzz").is_none() \|\| similar(base,"zzz").is_some())` | **恒真式**（P ∨ ¬P），任何实现都通过 | 改为 `let _ = similar(...)`，保留「不 panic」的原意 |
| `run_mode.rs:550` | `assert!(!RunMode::Default.blocked("run_command"))` | 紧接其后的 `for name in builtin_tool_names()` 循环**完全覆盖**它（`run_command` 确在 `builtin_defs` 里，见 `tools/mod.rs:481-504`） | 删除该行 |
| `routes/agents_admin/tests.rs:774` | `assert!(render_agent_file(…).is_ok())` | 下一行同参数 `unwrap()` 已蕴含 `is_ok()` | 删除该行，注释并入 |
| `title.rs:289-293` | `默认标题判定_与创建会话同口径` 整个用例 | 与 `默认标题判定_带尾斜杠的cwd也算默认` 同一函数、同一构造方式（`cwd_basename(cwd)`），而输入集是其**严格子集** | 删用例，理由并入保留那条的文档注释 |

**验证**：`cargo test -p app --bins -- run_mode:: title:: tools::edit:: routes::agents_admin::`
**74 passed; 0 failed**。

### T104 前端 3 组跨文件重复断言收敛（无用测试）`[US3]` ✅

| # | 重复 | 保留方 | 删除方 | 判据 |
|---|---|---|---|---|
| 1 | `settingsSplit.test.mjs:178-180` ⇄ `toolPreview.test.mjs:288-291` | toolPreview（含面板本体 + `effectiveSummary(` 断言） | settingsSplit 的「导入 + 渲染」两行 | 两侧扫**同一对文件、同一正则、同一消息**，逐字相同 |
| 2 | `toolPolicy.test.mjs:83-91` ⇄ `catalogTab.test.mjs:105-110` | catalogTab（多一条「判据是后端标记位不是名字前缀」） | toolPolicy 的坏输入兜底段 | 同一 export、几乎相同的输入集 |
| 3 | `finishCard.test.mjs:129-151` ⇄ `narrowLayout.test.mjs:306-323` | narrowLayout（扫**全量**叶子规则，比 `finishCard` 的 `.conclusion-card` 前缀扫更宽） | finishCard 的限高/内滚扫描，只留 `.messages` 可滚前提 | 同一对禁止项、同一 `sel.includes('conclusion')` 判据 |

**反向对照（宪法 V，逐条实测）**：

| # | 改坏 | 期望 | 实测 |
|---|---|---|---|
| 1a | `settingsSplit` 新增的边界匹配断言：`<EffectivePanel` → `<EffectivePanelX` | 红 | ✅ **exit=1** |
| 1b | 把页底 `EffectivePanel` 挪到 `modes-prompt` **之前** | 红 | ✅ **exit=1**（首版改法无效——插的是第 3 个面板，`lastIndexOf` 仍取末尾那个；换精确改法后真的红） |
| 2 | 删 `settingsAgents.jsx` 的 `EffectivePanel` import | toolPreview 红 / settingsSplit 绿 | ✅ **toolPreview exit=1**、**settingsSplit exit=0**（证明该断言确已移出后者） |
| 3 | `.messages` 的 `overflow-y:auto` → `hidden` | finishCard 红 | ✅ **exit=1** |
| 4 | `.conclusion-body` 加回 `max-height:70vh` | narrowLayout 红 / finishCard 绿 | ✅ **narrowLayout exit=1**、**finishCard exit=0**（证明删掉的那条确被前者覆盖） |
| 5 | `toolsCatalog.js::splitTools` 的 `mcp:` 分支改空 | toolPolicy 红 | ✅ **exit=1** |

全部改动均已 `git checkout` 还原并刷新 mtime；还原后 5 个文件复跑**全部 exit=0**。

**顺带抓到一条本仓已知形态的假绿**：`settingsSplit` 原先那两行用的是裸子串 `/<EffectivePanel /`，
`<EffectivePanelX` 照样通过——与 `catalogTab.test.mjs` 注释里记的「`<ToolPickerBodyX` 必须算没渲染」
是同一形态。本轮补上边界匹配 `/<EffectivePanel(?![A-Za-z0-9_])/`，并实测它真的会红。

### T105 规则与记忆时效性复核 `[US4]` ✅

- **5 个规则文件逐条核对**（`.coder/rules/*.md`，32 KB）：全部是可执行祈使句，
  引用的符号名（`resident::drive` / `reclaim_free_pages_on` / `STALL_TICK_MULTIPLE` …）
  逐个实测存在；**无过期条款，不删**。
- **记忆库里两处失效条目修正**：
  ① 「无门禁覆盖的前后端契约」第 2 条（长期目标状态字段）**已有门禁**——
     `frontend/src/goalContract.test.mjs` 解析 `goal/mod.rs` 的 `pub const STATUS_*` 双向比对，已标注结案；
  ② 「已知但未处理的重复实现」表：第一行（`is_char_boundary` 回退循环）**仍未做**——
     实测 `skills.rs:245` / `agent/augment.rs:169` / `agent/tool_names.rs:37` /
     `rules/mod.rs:289` / `tools/exec/mod.rs:335` 五处各自留着；第二行本轮已做（T102）。
     —— 修正时**差点把第一行误标为已完成**（照抄了旧标记），靠探针复核纠正。
- **反向自检**：本轮改过的符号（`queued_run_row`）在规则/记忆/AGENTS.md 里检索旧值
  `row_to_queued_run`，确认记忆里的建议已更新为实际函数名。

### T106 全量门禁 `[US5]` ✅

`pwsh ./check.ps1` 退出码 0（6/6）。

### T107 UTF-8 字符边界回退循环五处收敛（无用代码，第二批）`[US2]` ✅

**这是记忆「待办池」里唯一还剩的代码项**（我在 T108 复核时差点照抄旧标记把它标成已完成，
靠探针实测纠正为「仍未做」，本轮做掉）。

- **判据**：五处各写一遍同样的 `while end > 0 && !s.is_char_boundary(end) { end -= 1 }`
  ——`skills.rs:245`、`agent/augment.rs:169`、`agent/tool_names.rs:37`、`rules/mod.rs:289`、
  `tools/exec/mod.rs:335`，语义与 `text::truncate_bytes`（`text.rs:88`）**逐字等价**。
- **处置**：五处改调 `text::truncate_bytes` / `truncate_bytes_with_note`；未超限路径保持**移动**原串
  （不白克隆一份）。
- **有意不动的两处**（判据写进 `text.rs` 的文档与下方）：
  - `tools/tasks/mod.rs:70` 那处**方向相反**（保留尾部、`drain(..cut)`），语义不同，不得合；
  - `tools/edit/mod.rs:578` 的 `is_char_boundary` 是**写入前的越界防线**（宁可拒绝写入也不 panic），
    不是截断逻辑，不得合。
- **验证**：`cargo test -p app --bins -- skills:: rules:: tools::exec:: tools::edit:: agent::tests::cap`
  **74 passed; 0 failed**；全量 `pwsh ./check.ps1` **6/6，退出码 0**。
- **反向对照**：把 `text::truncate_bytes` 的边界回退整个去掉（退化成裸 `&s[..limit]`）→
  `text::tests::字节截断_不切断多字节字符`、`text::tests::字节截断结果恒为合法_utf8`、
  `rules::tests::truncation_respects_utf8_boundary` 共 **3 例红、退出码 101**；
  还原后 `text:: skills:: rules::` **59 passed**。
- **残留读数**：全仓 `is_char_boundary` 只剩 `text.rs:93`（唯一实现）+ 上列两处有意保留。

---

### T108 记忆库符号时效性全量复核（无用记忆的第二批）`[US4]` ✅

**手段**：`.tmp/r7_memory_symcheck.py` —— 把 49 个顶层记忆文件里所有 `` `带::的符号` `` 与
`` `大写常量/下划线函数名` `` 提取出来，逐个在 `crates/app/src` + `crates/common/src` +
`frontend/src` 的源码全文里检索；**零命中**且所在行不含「已删/曾/历史/旧实现/作废」这类
历史标记的，才算候选（排除正当的历史叙述）。

**读数**：带 `::` 的 9 处（全部是「已删除」的正当历史叙述，如 `RunMode::Delegation`、
`guard::check_destructive_ops`）+ 常量/函数名 81 处。

**其中真正失效（已修）的 6 条** —— 每条都先在源码里找到实际符号名再改：

| 记忆文件 | 旧称（源码里不存在） | 实际符号 | 判据 |
|---|---|---|---|
| `代码搜索工具.md` | `is_mutating` | `run_mode::MUTATING_TOOLS` | 全仓零命中；常量清单实际叫这个名字 |
| `模式设置与工具白名单.md` | `SCOPE_GROUP_LABEL` | `scopeGroups.js::SECTION_LABEL` / `SECTION_KEYS` | `frontend/src/scopeGroups.js` 的导出清单里没有前者 |
| `agent-run-lifecycle.md` | `continued_once` | `continues_used`（+ `MAX_CONTINUES`=2 / `MAX_STREAM_CONTINUES`=3） | 全仓零命中；`agent/mod.rs:1206` 是 `let mut continues_used` |
| `agent-run-lifecycle.md` | `place_message_after` | `db/mod.rs::place_message_after_conn` | 只有 `_conn` 那版存在（非事务包装已删） |
| `agent-run-lifecycle.md` | `first_context_message_id` | `Db::has_context_message` | 全仓零命中；注入幂等的判据是后者 |
| `agent-iterations-and-终止取证.md` | `tool_rounds` / `tool_failures` / `iterations` | 全部计数器均为 `run_exec` 内局部量（`continues_used` / `recovery` / `empty_round_retried` / `finish_nudge_retried` / `carry`） | 旧名随「迭代上限」机制删除而消失 |
| `用户提问工具.md` | `ASK_TIMEOUT_SECS` | `ask::ANSWER_TIMEOUT_SECS` | 全仓零命中；`ask.rs:69` 是后者 |

**顺带修掉一处记忆文件自身的文本损坏**（不是符号问题）：`agent-iterations-and-终止取证.md`
的「排查手法」第 2 步末尾被拼接进了半句残文
（`…直接锁定形态）。 时结束 frontmatter（`find_frontmatter_end`），下标全部由 …`），
且它指向一个**不存在的函数**。已拆成两段：主段保持「排查手法」，另一段落回它本来的主题
（`agents.rs::parse_frontmatter` 的旧切片缺陷），并写明「**没有** `find_frontmatter_end` 这个函数」。

**剩余候选的定论（逐条给出「为什么不改」的判据，不留悬案）**：
- `browser_launch` / `browser_navigate` / `browser_evaluate` / `browser_route_intercept` /
  `browser_set_viewport` / `browser_list_pages` / `browser_clear_site_data`（约 20 处）：
  是 **browser MCP 的工具名**，本仓源码里当然没有——它们属外部工具接口，且这些条目正是
  「怎么用那个 MCP 做验收」的操作说明，**必须保留**。
- `sqlite3` / `findstr` / `esbuild` / `segno` / `lockfile` / `unhandledrejection`：
  外部命令与标准 API 名，同理。
- `Compression::Best` / `FilterType::Paeth`（`7x24-long-running.md`）：PNG 编码库的枚举，
  本仓用自己的实现，那两行是「为什么自己写」的背景对照。
- `KIND_ARCHIVED`（`代码质量基线.md`）：原文明确写着「**对照实验记录**：后端加 `KIND_ARCHIVED`
  并纳入 `is_recoverable` → 两条契约断言同时红……恢复后端源码后 17/17 绿」——
  那是**假设中的反向对照**，不是「源码里有这个常量」的断言。**不改**。
- `MISSING` / `UNUSED` / `UNDEFINED` / `ORPHAN` / `SHADOWED` / `UNREGISTERED` / `LEGACY-RUNNER`：
  逐个在 `frontend/scripts/check-*.mjs` 里核实**确实存在**（是脚本打印的标签名，不在 Rust 源码里）。

---

## 后续批次已完成（同一轮内继续推进）

### B2 `resolve_query_cwd` 两兄弟的解析主体收敛 ✅

- 新增私有 `resolve_query_source`：`cwd` → `session_id` 反查 → `Ok(None)`；
  「两源都空算不算错」仍由两个入口决定（那正是它们唯一的差别）。
- **反向对照实测**：把「会话不存在 → 404」改坏成 `Ok(None)` →
  `routes::tests::规则与子代理端点接受单源查询参数` **FAILED**（退出码 101）
  —— 证明既有端点测试真的覆盖该路径（不是靠「跑绿了」自证）。
- 重复块 72 → 70；`pwsh ./check.ps1` **6/6，退出码 0**；提交 `7ba7339`。

### B3 三份 `with_data_dir` 测试夹具收敛 ✅

- `test_support` 新增 `pin_data_dir_at` 与 `with_temp_data_dir`；`pin_data_dir` 改为复用前者；
  三处模块内夹具改为薄包装（调用点一字未动）。
- **收敛时差点丢掉一个真前提**：`with_temp_data_dir` 起初直接用 tag 建目录，而
  `fresh_temp_dir` 的目录名只保证进程内唯一——同一模块的多个用例（同一 tag）并行跑会
  互相 `remove_dir_all`，症状是「单跑绿、全量跑红」且失败在下游断言。
  原先 `spec_kit` 的手写版本正是靠自己的 thread id 避开这一点。
- **反向对照实测**：去掉 thread id → 全量 `984 passed; 3 failed`、过滤跑连续 3 次都红
  （2~3 failed）；加回后过滤跑连续 4 次 15/15 绿。
- 重复块 70 → 67；`pwsh ./check.ps1` **6/6，退出码 0**；提交 `0721aae`。

## 第二轮（2026-10-15 同日）

### B4 `goal/tests.rs` 的 18 处 `Goal` 字面量 ✅

- 每处铺开 21 个字段（21~31 行、合计约 430 行），而大多数字段在全部 18 处取同一个值
  （`usage_since` 恒 `None`、`consecutive_errors` 17/18 处为 0、两个时间戳 17/18 处为 `now_rfc3339()`）。
- 新增 `fn mk_goal(id, session_id, status)`：只有三项必填；18 处改为「夹具 + 结构体更新语法」，
  逐处保留了原有的差异化取值（含两处跨行 `if/else` 表达式）。
- **等价性**：`cargo test -p app --bins goal::` **46 passed**（与基线同数）；文件 2022 → 1770 行。
- 重复块 67 → 58；`pwsh ./check.ps1` 6/6；提交 `625a9d4`。

### B5 `.tmp/` 过程产物清理 ✅

- 61.3 MB / 401 文件 → **0.04 MB / 17 文件**（删除 6 个浏览器 profile/临时库目录、16 份构建与检查日志、
  两份 styles.css 副本、`mod_fixed_backup.rs`、截图等）。
- **保留名单**是跨轮要用的判据脚本（`dupfind*.ps1` / `probe_*.py|mjs`）；口径已写进
  `.coder/memory/代码质量基线.md`，脚本本身随时可重建。
- 安全自检：每个待删路径先断言落在 `.tmp/` 内（绝不触碰线上数据目录）；清完核对
  `git status` 为空、`%APPDATA%\coder` 未变、判据脚本仍可用。

### B1 前端 38 个测试文件的执行器收敛 ✅

- `frontend/src/testRunner.mjs::runCases(cases)` 为唯一实现；38 个文件改为 `await runCases(cases)`。
- **先做了前置条件**（上轮记的「守卫会静默失效」）：`check-imports.mjs` 的 ORPHAN 判据原按
  `for (const [name, fn] of cases)` 字面量定位，样板折成一行后它一个字都匹配不到；
  现两代判据并存 + 新增 `LEGACY-RUNNER`（防止两份执行器并存）。
- **反向对照三组全通过**：`runCases` 后追加 `t()` → `ORPHAN` 红；改回本地执行器 → `LEGACY-RUNNER` 红；还原 → 退出码 0。
- **等价性证据**：`npm test` 的 `ok` 行数 **930 与基线逐条一致**（含 `instructionDedup` 的 136 项）；
  而“全部 N 个用例通过”的**求和**从 529 变 665——那是那个文件纳入统计所致，**不是用例变多**。
- 顺手修掉一个真缺陷：`modeEditor.test.mjs` 的双反斜杠 `\n` 使失败信息里的换行变成字面量。
- 重复块 58 → 45；`pwsh ./check.ps1` 6/6；提交 `d36328a`。

### B8 `agent/tests.rs` 三簇装配重复（新识别） ✅

- `LlmConfig` ×3 → `mock_cfg(&sid, ctx)`；`mk` 闭包 ×3 → `mk_msg`；
  「提问 + 收尾」假上游脚本 ×2 → `ask_script(finish_text)`；顺带清掉 3 处多余的 `LlmConfig` 导入。
- 重复块 45 → 34；`pwsh ./check.ps1` 连跑两次均 6/6；提交 `5eca33b`。

### A9 顺手抓到一个既有的间歇性假红（非本轮引入） ✅

 `rules::tests::无宪法时零影响` 把两次 `collect` 的**条数**拿来比较，而 `collect` 还会读全局层
（`<数据目录>/rules/`，取决于进程级 `CODER_DATA_DIR`）。两次调用之间若有别的用例把它 Drop 回
真实数据目录，第二次就多出全局规则 → `只应多出宪法一条` 红（`left:6 right:4`）。

- **复现**：过滤跑（`cargo test -p app --bins rules::`）30 次红 2 次（约 7%）；
  首轮全量跑命中一次（当时还被误当成自己改动引入的）。
- **修复**：补 `pin_data_dir("rules-cst-absent")` → 40 次全绿。机制在 `rules/mod.rs:171-177`。
- **判据**：问「这个断言会因全局层条数变化而改判吗」——同文件另外 10 个用例也读全局层却不用 pin。

### B9 finish/goal 结果抽取的共享扫描骨架（本轮新识别并已处理） ✅

`agent/mod.rs` 的 `last_finish_summary` 与 `last_goal_report` 各带一份逐字相同的
「反向扫描 + 遇 assistant 停止 + 解析 JSON」循环（**生产代码**）。抽成
`last_tool_result(messages, accept)` 后两个调用点只留「什么算命中」。

**副产品：一个测试缺口**。抽之前先跑反向对照，发现把 `break` 改成 `continue`
（取消「本轮边界」）时**全部 103 条 `agent::` 用例照旧全绿**——这条核心语义没有断言守着。
补了 `抽出finish摘要_不得越过本轮边界认领上轮结果`（含反向对照防「靠全都返回 None 成立」），
三条对照现在都变红。

重复块 34 → **26**；`pwsh ./check.ps1` 6/6（Rust 测试 988 passed）；提交 `439065f`。

### B13–B16：第四轮完成的四组（dupfind 看不见的那批）

**为什么第三轮没收完**：dupfind 的窗口是 12 行，而这几组重复每份 10～32 行、
**恰在窗口边缘或之下**，滑动窗口扫不到（前端那两组靠 `ok` / `test` 同名才发现）。
第四轮换了一个不看长度的判据：**跨模块同名定义计数**（`.tmp/probe_name_collisions.mjs`）。

| # | 收敛到 | 反向对照 |
|---|---|---|
| B13 `split_full_name` | `tool_catalog::split_external_full_name(full, prefix, separator)` | 4 组：`find`→`rfind` / 去非空检查 / 前缀不匹配不回落 / 还原 |
| B14 admin 的 `Target` 系列 | `respond::{Target, resolve_write_target, require_cwd}` + `routes/respond/tests.rs`（3 条单测） | 6 组：缺省分支 / global 分支 / 未知值降级 / 去掉目录检查 / 两源都空改 Ok / 还原 |
| B15 扫描手段本身 | —— | 靠它**同时排除了** 5 组「同名不同义」（附每组的差异证据） |
| B16 两个前端执行器 | `testRunner.mjs::runCases` | 用例数 45 / 11 与迁移前同数 |

**B14 里有意保留的差异**：读侧 `scope=project` 只要求 cwd 非空、**不要求目录存在**
（读一个刚被删掉的工作区该 404 而非 400）——在 modes_admin 调用点就地判并写明理由，
没有硬合进写侧入口。这正是「判据唯一」与「不强行合并」的边界：**同义的合，异义的写清为何异**。

### B15 的排除清单（同名不同义，**不得合并**）

`ok`（三份语义不同：失败即刻崩 / 条件计数 / 跑完再报）、
`modePayload`（draft→payload vs 模式值归一）、
`stripComments`（一份只剥块注释 + 行首 `//`，另一份**对引号敏感**——后者存在的原因正是
`sound.test.mjs` 要保留字符串里的 `//`）、
`ToolRow`（工具选择器行 vs 工具卡行，两个组件）、
`check_name`（两侧调**不同的** `valid_name`：`agents::` vs `modes::`，属真判据差异）。

### 第五轮：扫完剩余维度，全仓已无「有判据支撑」的清理目标

### 第六轮（收尾）：`impl` 方法层归零 + 补上 FR-5 的跨模块防复发缺口

| 项 | 手段 | 读数 |
|---|---|---|
| `impl` 方法死代码（第五轮留下的缺口） | 数每个方法名在全仓的调用形态（`.name(` / `Type::name(` / `::name(`） | 375 个方法，**0 个**找不到调用 |
| FR-5 防复发门禁 | 逐组核对「副本不得长回来」的静态断言 | 补齐 4 组跨模块的（原本只有 3 处同文件自查），反向对照 5 组全通过 |
| 收敛核对 | `.tmp/r6_converge_check.py` 重跑 A1–A17 的判据 | **全部 PASS，无未达标项** |

本轮换了一条主线：不再数重复块，而是**逐维度扫「还有哪里可能有冗余」**，每个维度都给出定量读数：

| 维度 | 手段 | 读数 |
|---|---|---|
| Rust 死代码 | 扫「非测试文件里的顶格定义」，看名字是否全仓只出现一次 | 1218 个定义，**0 个**无人调用 |
| 文档孤立 | 17 篇逐篇核对索引表登记与时效定位 | **全部可达**，「搜到 0 次」的 4 篇均通过 `docs/README.md` |
| rustdoc 断链 | 扫 `[`name`]` 是否指向存在的符号 | 修 4 处（3 处第 4 轮遗留 + 1 处指向早已删除的 `load_body`），**已归零** |
| 规则/记忆时效 | 逐个旧符号名检索规则/记忆/AGENTS.md | 修 2 处旧函数名；其余为历史叙述或薄包装保留 |
| 重复块 | `dupfind -MinLines 12` | **12 块**，已逐块定论（B12） |

**新增门禁** `frontend/src/docLinks.test.mjs`：拦住「删了函数后注释里的 rustdoc 链接变成断链」
——这类断链**完全静默**（编译/测试/clippy 都过，只有 `cargo doc` 报，而本仓没那一步）。
反向对照：注入 `[`no_such_fn_xyz`]` → 红并打印精确位置；还原 → 绿。

### B12 剩余 6 块 JSX 结构碎片与 SQL params：定论为「不做」

重复块从 78 降到 13 后，剩下的 13 块全部归入两类，逐类定论如下：

**① JSX 结构碎片（6 块）**：`settingsAgents.jsx` 与 `settingsModes.jsx` 里同一段 JSX 的
两个调用点与闭合标签（`{confirmRow === rowKey && (` / `onCancel={() => setConfirmRow(null)}` /
`)}` / `</React.Fragment>` 等）。**实质内容已经收口**（`ConfirmDeleteRow` / `NoMatchHint` 共享件），
剩下的是「调用同一个共享件的两处代码长得像」——那是用途决定的，不是冗余。
按 `skills.md` 原则 4，为消除这几行去抽一个「列表渲染器」，会把两个可独立演进的分区绑在一起
（而这两个分区已经因共享骨架 `settingsSplit.jsx` 耦合过一次，不该再叠一层）。

**② `goal/mod.rs` 的 SQL params（4 块）**：`db_insert_goal` 与 `db_save_goal` 的
`rusqlite::params![...]` 列表（`g.status, g.turns as i64, ...`）。两处**列集合本就不同**
（INSERT 有 `created_at`、UPDATE 没有；UPDATE 多一个 `WHERE id=?1` 的编号偏移）。
抽共享列表会让「哪个 `?n` 对应哪一列」从「跟列名逐行对齐」变成「两处共用的下标偏移」，
**可核对性反而下降**；而这是持久层，改错的代价是数据写歪。

**③ `finishCard.test.mjs` / `markdownCache.test.mjs` 各 1 块**：两文件开头
`let passed = 0 / let failed = 0` 各两行——那是它们自带的 `ok()`/`test()` 助手（语义与本轮
统一掉的 `cases` 循环不同：这两个是「失败即刻崩」或「逐条自报」，合并会改行为）。

**④ `agent/tests.rs` 的 2 块**：`let db = state.db.clone(); let sid = db.create_session(...)`
两行样板（两个用例各自初始化）。两行、无隐含规则、两处的后续步骤不同——
抽它只是把两行换成一行调用，收益低于新增一层间接的阅读成本。

**结论**：13 块已逐块给出「为什么留」的判据；本轮不再有「有机器判据支撑且收益为正」的清理目标。

### 判据脚本的去留（第三轮）

保留：`dupfind.ps1` / `dupfind-all.ps1` / `probe_*.py|mjs` / `b4_goal_fixture.py` / `b1_*.mjs`。
一次性注入与改文件脚本全删（含上轮留下的 `*.bak`——它们已不再需要）。

---

## 本轮踩到的两个坑（留给后续批次）

1. **多处相邻编辑必坏文件**（`.coder/memory/代码质量基线.md` 铁律 11 的又一次应验）：
   用 `edit_file` 一次提交两个**相邻/重叠**区间改 `modes_admin.rs`，产物出现
   `let _ = std::fs::remo    /// 极简的 roster…` 这类粘连，编译器报的是
   `unclosed delimiter` 而不是真实语义错。改法：`git checkout` 回退后改用
   `.tmp/fix_modes_admin.py`（按精确文本切分 + `assert` 旧文本存在 + 括号配平自检）一次改完。
2. **新写的用例可能是「两种状态都失败」**：路由用例起初让 `instructions` 为空，
   于是**合法组与非法组都因同一个无关原因返回 400**——非法那组实际上没验到工具校验。
   用法已写进该用例的文档注释（`instructions` 必须非空）。
