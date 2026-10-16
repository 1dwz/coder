# 任务清单：仓库级冗余清理

**特性目录**：`specs/014-repo-cleanup/` ｜ **基线**：`pwsh ./check.ps1` 6/6，退出码 0（2026-10-15）
**重复块基线**：`pwsh .tmp/dupfind.ps1 -MinLines 12` = **78 块**

约定：`[ ]` 未做 ｜ `[~]` 进行中 ｜ `[X]` 已完成（附验证记录）｜ `[!]` 阻塞（附原因）

---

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
