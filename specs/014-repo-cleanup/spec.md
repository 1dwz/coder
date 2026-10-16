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
| A1 | 工具名白名单校验只有一处实现 | 全仓 `search_code "fn validate_tools"` → 0 命中；两处路由改调 `tool_catalog::validate_whitelist` | ✅ 已通过 |
| A2 | 通配项形态判定只有一处实现 | `fn wildcard_prefix` 只在 `tool_catalog.rs`；`agents_admin.rs` 的 `is_external_wildcard` 已删 | ✅ 已通过 |
| A3 | 副本不得长回来 | `tool_catalog::tests::白名单校验与通配判定不得再长出副本`；反向对照：塞回副本 → 该用例红（退出码 101，报错信息 `routes/modes_admin.rs 里又出现了本地方案 fn wildcard_prefix(`） | ✅ 已通过 |
| A4 | 行为不变（同一输入同一结果） | `cargo test -p app --bins routes::` = 100 passed / 0 failed；`tool_catalog::` = 18 passed；`pwsh ./check.ps1` 6/6 | ✅ 已通过 |
| A5 | 跨位置重复块相对基线不新增 | `pwsh .tmp/dupfind.ps1 -MinLines 12`：**78 → 72 块**；`agents_admin ⇄ modes_admin` 那组重复块归零（`Select-String agents_admin` 无命中） | ✅ 已通过（后续批次 B2/B3 又降至 **67 块**） |
| A6 | 前端测试样板收敛（T004） | — | ⏭ 推至后续批次（B1） |
| A7 | 全量门禁绿 | `pwsh ./check.ps1` 退出码 0（6/6，首次跑红在 rustfmt，已 `cargo fmt --all` 修正后复跑绿） | ✅ 已通过 |

### 反向对照实测记录（宪法 V）

t1. 把 `fn wildcard_prefix(...)` 塞回 `routes/modes_admin.rs` → `cargo test -p app --bins tool_catalog::tests::白名单校验与通配判定不得再长出副本` **FAILED**（退出码 101）；
   还原后与备份逐字相同、18 项复绿。
2. 摘掉 `put_agent` 里的 `crate::tool_catalog::validate_whitelist(&tools)` 调用 → `routes::agents_admin::tests::非法工具名在路由层被拒` **FAILED**
   （`非法工具名被放行: ["read_*"]`，实得 200、期望 400）；还原后 `routes::` 100 项全绿。
3. 写路由用例时踩过一个「两种状态都失败」的坑：`instructions` 为空会在工具校验**之前**返回 400，
   于是合法组与非法组都红。用法已写进该用例的文档注释。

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

- 判据脚本（`dupfind*.ps1` / `probe_*.py|mjs`）住在 `.tmp/`（gitignored，不入库）——
  那是临时产物目录的既定归属。**判据口径**写在 `.coder/memory/代码质量基线.md`，
  脚本随时可重建；因此本 spec 里的脚本路径不是「不入库的硬依赖」。
- 前端 UI 渲染未走真实浏览器点击（本轮改动集中在后端路由层与测试层，无 UI 变化）。
- 未做的一批已逐条列在 `tasks.md` 的「后续批次待办」（B1/B4/B5/B6/B7），
  其中 B1 与 B5 各自带着**前置条件**（B1 需先同步 `check-imports.mjs` 的 ORPHAN 守卫；
  B5 需先确认无引用），不得直接开干。

## 假设

- 本仓已有「`normalizeNames` 只有一份实现」这类前端防复发门禁（`catalogTab.test.mjs`），
  本轮为后端补同形态的门禁；判据与写法沿用该先例（读源码 + 断言定义不存在）。
- 合并后的拒绝文案取 `modes_admin` 那份（它列出了 `spawn_subagent` / `use_skill` /
  `update_plan` / `finish_task` 等条件性内置工具与 `mcp__*` 通配示例，信息更全），
  并且在文案里**不再区分「模式侧」与「子代理侧」**——两处现在是同一条判据。
