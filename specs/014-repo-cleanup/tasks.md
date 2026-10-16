# 任务清单：仓库级冗余清理

**特性目录**：`specs/014-repo-cleanup/` ｜ **基线**：`pwsh ./check.ps1` 6/6，退出码 0（2026-10-15）
**重复块基线**：`pwsh .tmp/dupfind.ps1 -MinLines 12` = **78 块**

约定：`[ ]` 未做 ｜ `[~]` 进行中 ｜ `[X]` 已完成（附验证记录）｜ `[!]` 阻塞（附原因）

---

## T001 白名单校验与通配判定收敛为单一实现 `[US1]`

**目标**：`tool_catalog.rs` 成为「工具名白名单校验」的唯一出处。

- [ ] T001.1 在 `tool_catalog.rs` 新增 `pub fn wildcard_prefix(name: &str) -> Option<&str>`
      —— 从 `modes_admin.rs` 迁入，文档注释一并迁（含三条「为什么收紧」的理由与反向对照说明）
- [ ] T001.2 在 `tool_catalog.rs` 新增 `pub fn validate_whitelist(tools: &[String]) -> Result<(), String>`
      —— 合并两份实现，取**信息更全**的那份拒绝文案（`modes_admin` 版）
- [ ] T001.3 `routes/modes_admin.rs`：删除本地 `fn validate_tools` 与 `fn wildcard_prefix`，
      调用点（`put_mode` / `render_mode_file` 链）改调共享实现
- [ ] T001.4 `routes/agents_admin.rs`：删除本地 `fn validate_tools` 与 `fn is_external_wildcard`，
      调用点改调共享实现
- [ ] T001.5 更新受影响测试：语法组迁到 `tool_catalog.rs`；两处路由只留各自层级的断言
- [ ] T001.6 新增防复发断言（A3）：两个路由源码里不得再出现本地定义

**验证判据**

| 判据 | 命令 | 期望 |
|---|---|---|
| 全仓无本地副本 | `search_code "fn validate_tools"` | 0 命中（仅共享实现的新名字） |
| 共享实现单测 | `cargo test -p app --bins tool_catalog::` | 全过，含通配语法组 |
| 两个既有测试语义不变 | `cargo test -p app --bins modes_admin::` / `agents_admin::` | 全过 |
| 反向对照 | 把副本塞回任一路由 → `cargo test -p app --bins tool_catalog::` | **必须红**（记录实测输出） |

- [ ] T001.7 全量门禁 `pwsh ./check.ps1` 退出码 0

---

## T002 重复块计数下降并复测 `[US2]`

- [ ] T002.1 重跑 `pwsh .tmp/dupfind.ps1 -MinLines 12`，与基线 78 对比
- [ ] T002.2 确认**生产代码**（非测试文件）的重复块数下降（T001 消掉 `validate_tools`/
      `wildcard_prefix` 两组共 8 个小块）

**验证判据**：块数 ≤ 78，且 `agents_admin.rs ⇄ modes_admin.rs` 那组重复块**归零**。

---

## T003 交付留痕 `[US3]`

- [ ] T003.1 更新 `.coder/memory/代码质量基线.md`：新增本轮的判据工具与读数
      （J1 78 块、J2/J3/J4/J5/J6 的实测结论、「117 个测试专用导出不是冗余」这条反直觉事实）
- [ ] T003.2 `spec.md` 的验收表逐条回填现状
- [ ] T003.3 `git commit`（一个自洽改动一次提交）

---

## 后续批次待办（本轮不做，逐条附判据与理由）

| # | 项 | 规模 | 判据/理由 | 风险 |
|---|---|---|---|---|
| B1 | 前端 41 个测试文件的执行器样板抽成共享模块 | 恒等部分 ~530 行 | `dupfind` x18 + x7 两组；J1 | **中**：`check-imports.mjs` 的 ORPHAN 守卫按 `for (const [name, fn] of cases)` 字面量定位，抽走后会**静默失效**，必须先同步改守卫并做反向对照 |
| B2 | `routes/respond.rs` 的 `resolve_query_cwd` ⇄ `resolve_query_cwd_opt` 前两段 | ~16 行 | 同形重复，可抽 `resolve_from_sources(allow_empty)` | 低 |
| B3 | 3 份 `with_data_dir` 测试夹具（`commands.rs` / `spec_kit.rs` / `identity.rs` 变体） | ~40 行 | 同形重复；`paths.rs` 已有 `EnvGuard` 可承载 | 低 |
| B4 | `goal/tests.rs` 的 7 处 goal 插入样板 | ~80 行 | `dupfind` x7 | 低 |
| B5 | `.tmp/` 376 个遗留文件（60.3 MB） | 376 文件 | 过程产物（构建日志 12 份 ×156 KB、`mod_fixed_backup.rs` 134 KB、2 份 styles.css 副本、Chrome 配置目录、截图） | 低，但**需先把被文档引用的判据脚本（`dupfind.ps1`）迁到稳定位置** |
| B6 | 1 条 CSS 死声明（`.conclusion-head .meta` 的 `margin-left`） | 1 行 | J6 实测 | 低（需真实浏览器复核排版） |
| B7 | `settingsAgents.jsx ⇄ settingsModes.jsx` 132 行相似 | 132 行 | **倾向不动**：两个分区的相似来自共用控件形态，抽取会把可独立演进的分区耦合起来 | 高（收益低） |
