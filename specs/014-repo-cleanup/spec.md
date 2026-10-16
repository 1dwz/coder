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
| A1 | 工具名白名单校验只有一处实现 | 全仓 `grep "fn validate_tools"` 命中 **0** 次（改为共享函数调用），且两处路由的拒绝**文案逐字相同** | ⏳ |
| A2 | 通配项形态判定只有一处实现 | 全仓 `grep "fn wildcard_prefix\|fn is_external_wildcard"` 只在 `tool_catalog.rs` 命中 | ⏳ |
| A3 | 副本不得长回来 | 新增静态断言：两个 `routes/*_admin.rs` 源码里不得出现 `fn validate_tools` / `fn wildcard_prefix` / `fn is_external_wildcard`；反向对照实测变红 | ⏳ |
| A4 | 行为不变（同一输入同一结果） | 既有 6 个用例（`协议工具与脚本白名单都能通过校验`、`通配项只认外部来源前缀`、`工具建议的通配项与模式同口径` 等）**不改断言语义**地全过 | ⏳ |
| A5 | 跨位置重复块相对基线不新增 | `dupfind.ps1 -MinLines 12` 块数 ≤ 78，且生产代码（非测试文件）块数**下降** | ⏳ |
| A6 | 前端测试样板收敛（T004） | 41 个测试文件的执行器样板只剩一处实现；`check-imports.mjs` 的 ORPHAN 守卫**仍真的会红**（反向对照） | ⏳ |
| A7 | 全量门禁绿 | `pwsh ./check.ps1` 退出码 0（6/6） | ⏳ |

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

- `.tmp/` 下的探针脚本被本特性引用为判据工具；它们本身是 gitignored 的临时产物，
  清理它们属于后续批次，且需先把判据工具迁到稳定位置。
- 前端 UI 渲染未走真实浏览器点击（本轮改动集中在后端路由层与测试层，无 UI 变化）。

## 假设

- 本仓已有「`normalizeNames` 只有一份实现」这类前端防复发门禁（`catalogTab.test.mjs`），
  本轮为后端补同形态的门禁；判据与写法沿用该先例（读源码 + 断言定义不存在）。
- 合并后的拒绝文案取 `modes_admin` 那份（它列出了 `spawn_subagent` / `use_skill` /
  `update_plan` / `finish_task` 等条件性内置工具与 `mcp__*` 通配示例，信息更全），
  并且在文案里**不再区分「模式侧」与「子代理侧」**——两处现在是同一条判据。
