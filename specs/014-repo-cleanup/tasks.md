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
| B1 | 前端 41 个测试文件的执行器样板抽成共享模块 | 恒等部分 ~530 行 | `dupfind` x18 + x7 两组；J1 | **中**：`check-imports.mjs` 的 ORPHAN 守卫按 `for (const [name, fn] of cases)` 字面量定位，抽走后会**静默失效**，必须先同步改守卫并做反向对照 |
| B2 | `routes/respond.rs` 的 `resolve_query_cwd` ⇄ `resolve_query_cwd_opt` 前两段 | ~16 行 | ✅ **本轮已完成**（见下方「后续批次已完成」，反向对照实测过） | — |
| B3 | 3 份 `with_data_dir` 测试夹具（`commands.rs` / `spec_kit.rs` / `identity.rs` 变体） | ~40 行 | ✅ **本轮已完成**（见下方；收敛时差点丢 thread id，已对照复现并修回） | — |
| B4 | `goal/tests.rs` 的 7 处 goal 插入样板 | ~80 行 | `dupfind` x7 | 低 |
| B5 | `.tmp/` 376 个遗留文件（60.3 MB） | 376 文件 | 过程产物（构建日志 12 份 ×156 KB、`mod_fixed_backup.rs` 134 KB、2 份 styles.css 副本、Chrome 配置目录、截图） | 低，但**需先把被文档引用的判据脚本（`dupfind.ps1`）迁到稳定位置** |
| B6 | 1 条 CSS 死声明（`.conclusion-head .meta` 的 `margin-left`） | 1 行 | J6 实测 | 低（需真实浏览器复核排版） |
| B7 | `settingsAgents.jsx ⇄ settingsModes.jsx` 132 行相似 | 132 行 | **倾向不动**：两个分区的相似来自共用控件形态，抽取会把可独立演进的分区耦合起来 | 高（收益低） |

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

### 判据脚本的去留（本轮）

保留了跨轮要用的判据脚本（`dupfind.ps1` / `dupfind-all.ps1` / `probe_*.py|mjs`），
删掉了 16 个一次性产物（反向对照注入脚本、改文件脚本、中间输出）。
它们全在 `.tmp/`（gitignored）——**判据口径已写进 `.coder/memory/代码质量基线.md`**，
脚本本身随时可重建；因此 spec 里的脚本路径不是「不入库的硬依赖」。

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
