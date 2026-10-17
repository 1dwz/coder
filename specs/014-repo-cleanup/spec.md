# 特性规范：仓库级冗余清理（AI 编程残留）

**特性目录**：`specs/014-repo-cleanup/`
**版本**：1.0.0 | **创建**：2026-10-15
**类型**：重构（**行为不变**是硬约束）

## 需求（用户原话）

> `C:\Users\Administrator\.pi\agent\skills\code-simplification\skills.md` 进行全仓库的代码库清理
> 解决 ai 编程留下的无用冗余代码 只保留真正有用的代码与文档

## 判据来源（不是手感，是可复核的机器判据）

| # | 判据 | 工具 | 当前基线（2026-10-15 实测） |
|---|---|---|---|
| J1 | 跨位置重复块（归一化 ≥12 行） | `pwsh .tmp/dupfind.ps1 -MinLines 12` | **78 块**（2026-10-06 为 10 块，此后新增 68 块） |
| J2 | `#[allow(dead_code)]` 项的**全仓命中数** | `.tmp/probe_deadcode.py` | 15 项标注，其中「仅定义处」1 项（`run_mode::deny_reason`，实为测试在用，保留） |
| J3 | 生产代码零引用的前端导出 | `.tmp/probe_exports2.mjs` | 117 条（**绝大多数是测试专用导出，属正常**，非清理目标） |
| J4 | 模块导入图不可达（孤立文件） | `.tmp/probe_orphans.mjs` | 0 条（`.test.mjs` 本身的「无人 import」是设计如此） |
| J5 | CSS 未被引用的类名 | `.tmp/probe_unused_css.mjs` | 11 条，**全部误报**（`status-${}` / `tp-${}` 动态拼接、`.katex-*` 由库产出） |
| J6 | CSS 声明被后文同选择器同属性覆盖（真死重量） | `.tmp/probe_css_dead.py` | **1 条**（`.conclusion-head .meta` 的 `margin-left`） |
| J7 | `npm test` / `cargo test` 全绿 | `pwsh ./check.ps1` | **6/6 通过，退出码 0** |

**J3/J4/J5 的结论是「没有冗余」**：前端导出与 CSS 类名层经实测干净。**不得**为凑数而删这 117 个
测试专用导出——它们是单测的公开接口面，删了等于拆掉护栏（`skills.md` 原则 4「维护平衡」）。

## 验收场景

| # | 场景 | 判据 | 现状 |
|---|---|---|---|
| A1 | 工具名白名单校验只有一处实现 | 全仓 `search_code "fn validate_tools"` → 0 命中；两处路由改调 `tool_catalog::validate_whitelist` | ✅ 已通过（T001） |
| A2 | 通配项形态判定只有一处实现 | `fn wildcard_prefix` 只在 `tool_catalog.rs`；`agents_admin.rs` 的 `is_external_wildcard` 已删 | ✅ 已通过（T001） |
| A3 | 副本不得长回来 | `tool_catalog::tests::白名单校验与通配判定不得再长出副本`；反向对照：塞回副本 → 该用例红（退出码 101） | ✅ 已通过（T001） |
| A4 | 行为不变（同一输入同一结果） | `cargo test -p app --bins routes::` = 100 passed；`tool_catalog::` = 18 passed；`pwsh ./check.ps1` 6/6 | ✅ 已通过 |
| A5 | 跨位置重复块相对基线不新增 | `dupfind -MinLines 12`：**78 → 67 → 58 → 45 → 34 → 26 → 21 → 14 → 13 → 12**；剩余 12 块逐块定论（B12） | ✅ 降至基线的 0.86 倍 |
| A13 | dupfind 盲区（<12 行的跨模块重复） | 新增「跨模块同名定义」扫描（`.tmp/probe_name_collisions.mjs`）；靠它找到并处理 B13/B14/B16，并排除 5 组同名不同义 | ✅ 第四轮新增手段 |
| A14 | **Rust 侧无死代码** | 扫「非测试文件里的顶格定义」：**1218 个定义，全仓仅出现 1 次的 0 个** | ✅ 第五轮实测归零 |
| A15 | **docs/ 无孤立文档** | 17 篇逐篇核对：全部在 `docs/README.md` 的定位表里、且各自写了时效定位；「被搜到次数为 0」的 4 篇均通过索引表可达 | ✅ 第五轮已核 |
| A16 | **无失效的 rustdoc 断链** | 修复 3 处（第 4 轮删函数遗留）+ 1 处指向早已删除的 `load_body`；新增门禁 `docLinks.test.mjs` | ✅ 第五轮已修并固化为门禁 |
| A17 | 规则/记忆不引用已删符号 | 逐符号检索：修正 2 处旧函数名（指向唯一实现），其余为正当的历史叙述或薄包装保留 | ✅ 第五轮已修 |
| A10 | 跨端事件契约有守卫 | `streamContract.test.mjs` 读 Rust 宏断言 payload 键名；反向对照 4 组全通过 | ✅ 已通过（本轮新增，原为**零守卫**） |
| A11 | 前端「请求 helper 已漂移」的重复 | `routes/tests.rs` 两处 `get` 闭包一处裸 `unwrap`、一处给响应体全文 → 收敛到 `get_json` | ✅ 已通过 |
| A12 | 注释悬空引用 | 全仓 `§N` 计数：5 个不同编号，逐个核实后 4 个有效；删掉唯一悬空的 `§94` 与 D6 考古引用 | ✅ 已通过 |
| A6 | 前端测试样板收敛 | 38 个文件改为 `await runCases(cases)`；`ok` 行数 930 与基线逐条一致；守卫两代判据并存 + `LEGACY-RUNNER`；反向对照三组全通过 | ✅ 已通过（B1） |
| A7 | 全量门禁绿 | 最后一轮 `pwsh ./check.ps1` 连跑两次均退出码 0（6/6），`987 passed; 0 failed; 5 ignored` | ✅ 已通过 |
| A8 | `.tmp/` 过程产物清理 | 61.3 MB / 401 文件 → 0.04 MB / 17 文件（保留判据脚本）；`git status` 干净、线上数据目录未触碰 | ✅ 已通过（B5） |
| A9 | 新发现：既有间歇性假红 | `rules::tests::无宪法时零影响` 未 pin `CODER_DATA_DIR`：过滤跑 30 次红 2 次；补 pin 后 40 次全绿 | ✅ 已修（非本次引入） |

### 反向对照实测记录（宪法 V）

t1. 把 `fn wildcard_prefix(...)` 塞回 `routes/modes_admin.rs` → `cargo test -p app --bins tool_catalog::tests::白名单校验与通配判定不得再长出副本` **FAILED**（退出码 101）；还原后与备份逐字相同、18 项复绿。
2. 摘掉 `put_agent` 里的 `crate::tool_catalog::validate_whitelist(&tools)` 调用 → `routes::agents_admin::tests::非法工具名在路由层被拒` **FAILED**
   （`非法工具名被放行: ["read_*"]`，实得 200、期望 400）；还原后 `routes::` 100 项全绿。
3. 把 `resolve_query_source` 的「会话不存在 → 404」改坏成 `Ok(None)` → `rules与子代理端点接受单源查询参数` **FAILED**（退出码 101）。
4. 去掉 `with_temp_data_dir` 里的 thread id → 全量 `984 passed; 3 failed`、过滤跑连红 3 次；加回后连绿 4 次。
5. B1 守卫反向对照三组：`runCases` 之后追加 `t()` → `ORPHAN theme.test.mjs` 红（退出码 1）；改回本地执行器 → `LEGACY-RUNNER` 红；还原 → 退出码 0。
6. A9 间歇性：过滤跑 30 次红 2 次（修复前）→ 40 次全绿（修复后）。
7. `last_tool_result` 共享骨架三组对照：`break`→`continue`（取消本轮边界）**修前不变红、修后由新用例抓住**；
   反向扫描改正向 → 3 条红；去掉 `finished` 判据 → 多条红。
   ——第 7 组是本轮最有价值的一条：它证明「抽公共实现前先跑反向对照」能直接暴露**测试缺口**。
8. `streamContract.test.mjs` 四组对照：text 块 `content`→`text` / reasoning 块 `content`→`text` /
   `elapsed_ms`→`ms` → 各自变红（退出码 1）；还原后退出码 0。
9. 设置页共享件五组对照：去掉 `disabled={deleting}` / 「取消」不接回调 / 「清除筛选」不接回调 /
   分区不自拼确认块 → 各自变红；还原后退出码 0。
10. 第四轮 `split_external_full_name` 四组：`find`→`rfind` / 去非空检查 / 前缀不匹配时回落 / 还原。
    **第 ① 组起初假绿**（样例选错，两种实现同果）——换样例后才真的变红；教训已写进用例注释与记忆。
11. 第四轮 `respond::{resolve_write_target, require_cwd}` 六组：缺省分支返回 Global /
    global 分支改 Err / 未知值静默降级 / 去掉目录存在检查 / 两源都空改 Ok / 还原后退出码 0。
12. 第五轮新增门禁 `docLinks.test.mjs`：注入 `[`no_such_fn_xyz`]` → 红并打印精确位置；
    还原 → 退出码 0。（该判据在写成门禁前先用一次性探针在真仓跑过，并用同法做了反向对照。）

## 需求条目

- **FR-1（判据唯一）**：同一判定只许一处实现。本轮目标是
  `工具名白名单校验`（现分居 `routes/agents_admin.rs` 与 `routes/modes_admin.rs`）与
  `通配项形态判定`（同上，且**已经漂移**：两处拒绝文案不同）。
- **FR-2（行为不变）**：清理不得改变任何可观察行为。合法/非法输入的判定结果、错误文案、
  落盘格式、渲染结果全部保持不变。唯一允许的变化是**两处不一致的文案合并为一处**——
  因为「同一个字符串在两处给出不同解释」本身就是缺陷，合并方向取**信息更全**的那份。
- **FR-3（删要有据）**：每一处删除都必须给出「它真的是死重量」的证据（机器判据或反向对照）。
  判据不足时**保留**，不许凭手感删。
- **FR-4（不许拆护栏）**：不删测试专用导出、不弱化既有断言、不为「更整齐」改测试的断言对象。
- **FR-5（防复发）**：每消除一处重复，同时补一条**静态断言**钉住「副本不得长回来」，
  并做反向对照证明它真的会红。

## 范围

- **本特性内**：`crates/app/src/tool_catalog.rs`（新增唯一实现）、
  `crates/app/src/routes/{agents_admin.rs, modes_admin.rs, agents_admin/tests.rs}`（改为调用方）。
- **后续批次（本轮不做，记入 `tasks.md` 的待办段）**：
  `routes/respond.rs` 的 `resolve_query_cwd` 两兄弟、`goal/tests.rs` 的 7 处插入样板、
  3 份 `with_data_dir` 测试夹具、`.tmp/` 376 个遗留文件（60.3 MB）。
- **不做**：`.trae/documents/system-instruction-md-refactor.md`（已被 `245fbf6` 有意纳入并有
  时效定位）、117 个测试专用导出、`settingsAgents.jsx ⇄ settingsModes.jsx` 的 132 行相似
  （两者是**两个不同设置分区**，相似来自共用控件形态，抽象收益低于耦合成本——见 plan 的取舍记录）。

## 已知边界

- **`impl` 方法层已实测归零**（第六轮补测）：375 个方法中「找不到任何调用形态」的 **0 个**。
  探针已排除标准 trait 方法（`fmt`/`drop`/`clone` 等由框架调用）、宏生成的名字、
  以及 `#[cfg(test)] impl` 块内的方法。**未覆盖**：经由函数指针 / 动态分发调用的方法
  （本仓 `dyn` 用法极少，未逐个核）。
- 判据脚本（`dupfind*.ps1` / `probe_*.py|mjs`）住在 `.tmp/`（gitignored，不入库）——
  那是临时产物目录的既定归属。**判据口径**写在 `.coder/memory/代码质量基线.md`，
  脚本随时可重建；因此本 spec 里的脚本路径不是「不入库的硬依赖」。
- 前端 UI 渲染未走真实浏览器点击（本轮改动集中在后端路由层与测试层，无 UI 变化）。
- 未做的一批已逐条列在 `tasks.md` 的「后续批次待办」，**截至第六轮全部收敛完毕**
  （B1/B4/B5/B8/B9/B13/B14/B16 已做，B6 已做，B7/B12 已逐块定论为不做）。
  第六轮补上了其中最后两项：`impl` 方法调用率实测归零、`sharedImpl.test.mjs` 防复发门禁。

## 收敛核对（2026-10-17 第八轮：模块化）

用 `.tmp/r8_converge.py` 把本轮每一条判据**重跑一遍**（不看文档标记），实测读数：

| 判据 | 重跑手段 | 实测 | 判定 |
|---|---|---|---|
| token 结构在 App.jsx 归零 | 数三份副本的字面量 | `prompt_tokens_billed: 0` / `cache_read_tokens: 0` 各 **0** 处 | ✅ |
| 提交拼装在 App.jsx 归零 | 数 `'请阅读以下附件'` / `pasteRefs` | 各 **0** 处 | ✅ |
| `tokenUsage` 导出全在用 | App.jsx 里逐个找 | **5/5** | ✅ |
| `composerInput` 导出全在用 | 同上 | **2/2** | ✅ |
| `settingsModel` 新导出在用 | `effectiveModel` / `navBadgeCount` | **2/2** | ✅ |
| 新模块无死导出 | 每个 export 在全 `src/` 里找外部引用 | `tokenUsage` 5 个 / `composerInput` 2 个，**死导出 0** | ✅ |
| 新测试已登记 | `package.json` 的 test 链 | **2/2** 已登记 | ✅ |
| App.jsx 行数 | 基线 3687 | **3644 行**（减 43） | ✅ |

**FAIL 计数：0**。

### 本轮的三条自查（都是「自己骗自己」的形态）

1. **反向对照的还原手段本身失效**：`tokenUsage.js` 是未跟踪的新文件，`git checkout` 对它
   **完全无效**——第一版脚本 7 组改坏里 **4 组残留**，于是「还原后复跑」仍 6 例红，
   看起来像「我的断言恒红」。改用备份副本 + **逐组断言还原 hash 与前一致**后才干净。
   *推论：反向对照的还原必须**自证成功**，`git checkout` 退出码 0 不等于文件回去了。*
2. **第 ⑦ 组曾假绿**：改坏 `label` 的 `model.model` 回落分支时测试**照绿**，
   因为样例里每个模型都有 `name`。补一条「只填 Model ID、没起 name」的用例后才真的变红。
3. **门禁抓到我自己的真错**：测试里用 `warnCount` 当对象键名，被 `check-imports.mjs` 的
   「测试里出现了某导出的同名标识符」判据判成 **MISSING（应该 import）**——
   而那里只是键名。入参键改名为 `storageWarns`（判据不变，只是不撞名）。
   *这是门禁第一次抓到本轮引入的问题，说明它有效。*

## 收敛核对（2026-10-17 第七轮，逐条自证而非照抄标记）

用 `.tmp/r7_converge.py` 把每条判据**重跑一遍**（不看文档里的旧标记），实测读数：

| 判据 | 重跑手段 | 实测 | 判定 |
|---|---|---|---|
| A1/A2 | 全仓数 `fn validate_tools` / `fn wildcard_prefix` / `fn is_external_wildcard` 的本地定义 | 副本 **0** 个 | ✅ |
| 本轮 字符边界回退 | 扫 `while N > 0 && !S.is_char_boundary(N)` | **1 处**（`text.rs:93`，唯一实现） | ✅ |
| 本轮 反向保留 | 扫 `while N < … is_char_boundary` | **1 处**（`tools/tasks/mod.rs:70`，方向相反，有意保留） | ✅ |
| 本轮 `QueuedRun` 行映射 | 数 `fn queued_run_row` 与本地闭包 | 定义 **1** 处、本地闭包 **0** 个 | ✅ |
| 无用记忆 | `self-iteration-log.md` 行数 + 轮次叙述数 | **125 行**（基线 291）、轮次叙述 **0** 处（基线 14 段） | ✅ |
| 归档 | `archive/self-iteration-log-history-3.md` | 16348 字节，已落盘 | ✅ |
| 失效符号 | 7 个旧名在记忆里检索（排除「已不存在/没有 X」这类历史声明） | **0** 处残留 | ✅ |
| 新符号已落地 | 6 个实际符号名在记忆里检索 | **6/6 在场** | ✅ |
| A5 重复块 | `dupfind -MinLines 12` | **12 块**（基线 78，已逐块定论） | ✅ |

**FAIL 计数：0**。

### 本轮自查抓到的两个「探针自己错」

1. **正则写错导致假 FAIL**：查「方向相反的回退循环保留」时先用
   `while\s+\w+\s*<[^&]*is_char_boundary`，而实际代码是 `while cut < self.text.len() && !…`
   —— `self.text.len()` 里没有 `&`，但有 `.`，我的字符类挡住了匹配，于是报「0 处（期望 1）」。
   改成逐行判定 `while\s+\w+\s*<` + `is_char_boundary` 后为 **1 处**。
   —— 教训：**探针报 FAIL 时先怀疑探针**（尤其「期望 N 实得 0」这种形态）。
2. **「历史声明」被误判成失效引用**：记忆里「旧称 `tool_rounds` 已不存在」「**没有**
   `find_frontmatter_end` 这个函数」这类句子**故意**保留旧名——它们的功能正是告诉读者别去找。
   首版判据把它们算成「残留 3 处」，加上 `已不存在/没有/旧称/已删` 的历史标记排除后归零。

## 收敛核对（2026-10-15 第六轮，逐条自证而非照抄标记）

用 `.tmp/r6_converge_check.py` 把每条验收场景的**判据重跑一遍**（不看文档里的旧标记），实测读数：

| 验收 | 重跑手段 | 实测 | 判定 |
|---|---|---|---|
| A1/A2 | 全仓数 `fn validate_tools` / `fn wildcard_prefix` / `fn is_external_wildcard` 的**本地定义** | 副本 0 个（命中均在 `tool_catalog.rs` 的共享实现或守卫字符串里） | ✅ |
| A5 | `dupfind -MinLines 12` | 12 块（基线 78，逐块定论） | ✅ |
| A7 | `check.ps1` | 6/6，退出码 0 | ✅ |
| A13 | 跨模块同名定义扫描 | 前端 4 组（已逐组定论为同名不同义） | ✅ |
| A14 | 非测试文件的顶格定义调用率 | 1218 个定义，**0 个**无人调用 | ✅ |
| A14b | `impl` 方法的调用率（第五轮留下的缺口） | 375 个方法，**0 个**找不到调用 | ✅ |
| A16 | rustdoc 断链扫描 | **0 处** | ✅ |

**本轮补上的缺口**（FR-5）：spec 要求「每消除一处重复就补一条防复发断言」，
但实际只有 3 处有，且都在被收敛模块自己的测试里；**跨模块的 4 组谁都没守**。
已补 `frontend/src/sharedImpl.test.mjs`（4 条 + 正面对照 + 共享实现仍在的断言），
反向对照 5 组全通过（含还原核对）。

**边界与错误路径**：`respond/tests.rs` 覆盖越界与非法输入——未知 scope、缺 cwd、
纯空白 cwd、目录不存在（且断言「拒绝时不得凭空创建目录」）、会话不存在 404、
两源都空 400/空串。回滚路径：全部改动已提交，`git revert` 或 `git checkout` 一条命令可还原；
本次无数据/落盘改动，不涉及迁移。

**判定：无未达标项**。未验证项见「已知边界」段。

## 假设
- 本仓已有「`normalizeNames` 只有一份实现」这类前端防复发门禁（`catalogTab.test.mjs`），
  本轮为后端补同形态的门禁；判据与写法沿用该先例（读源码 + 断言定义不存在）。
- 合并后的拒绝文案取 `modes_admin` 那份（它列出了 `spawn_subagent` / `use_skill` /
  `update_plan` / `finish_task` 等条件性内置工具与 `mcp__*` 通配示例，信息更全），
  并且在文案里**不再区分「模式侧」与「子代理侧」**——两处现在是同一条判据。
