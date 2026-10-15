# Bug: 「终态判定与后端口径一致」是假护栏——后端改名/新增终态时它照旧全绿

**发现轮次**：长期目标「持续打磨前端」第 2 轮（2026-10-15）
**影响面**：`frontend/src/taskStatus.js`（`RUN_STATUS` / `TERMINAL`）与其测试
**优先级**：P2（不直接坏功能，但它把「跨语言副本漂移」这道防线变成了摆设；
真正漂移时症状是「任务不能重试 / 重试按钮出现在运行中的任务上」）

## 复现（反向对照，已实测）

把后端唯一判据（`crates/app/src/routes/runs.rs::is_terminal_status`）改成**多一个终态名**
（模拟「后端新增终态」这一最普通的演进），然后跑前端测试：

```powershell
# 把 matches!(status, "done" | "error" | "cancelled" | "interrupted")
# 改成 … | "interrupted" | "archived"
cd frontend; node src/taskStatus.test.mjs
```

**实测结果：退出码 0，15 例全过**，其中「终态判定与后端口径一致」那一例**照旧 ok**。
后端源码随即还原（`git diff` 为空，见「验证」段）。

预期：后端终态集合变了，前端这条断言应当变红——它的名字就是这么承诺的。
实际：它是绿的。**这是比没有测试更糟的假绿灯**：它让读者以为「有跨语言守卫」。

## 根因

`frontend/src/taskStatus.js` 是后端判据的**手工副本**：

```js
// 后端唯一判据：routes/runs.rs::is_terminal_status
//   matches!(status, "done" | "error" | "cancelled" | "interrupted")
const TERMINAL = new Set(['done', 'error', 'cancelled', 'interrupted'])
```

而 `taskStatus.test.mjs` 的对应用例**把同一份字面量又抄了第三遍**：

```js
t('终态判定与后端口径一致', () => {
  for (const s of ['done', 'error', 'cancelled', 'interrupted']) {  // ← 三份副本
    assert.equal(isTerminalRun(s), true, ...)
  }
```

三处（后端 `matches!`、前端 `Set`、测试的数组）各自独立维护，测试断言的是
「前端 Set 与测试数组一致」——**后端改名时它当然还是绿的**。

后端源码里其实写着这道防线的**正确做法**（`runs.rs:25-27`）：
「终态 run 的**唯一判据**：`retry_run` / `run_status` / SSE 侧 `is_terminal` / `undo_run`
四处共用……漏一处即静默分叉」——后端自己收敛到了单点，
但**这条单点没有被前端测试解析**，于是前端那份副本仍是无护栏的。

同仓已有三个**正确样板**（照它们做即可，见 `.coder/memory/代码质量基线.md` 铁律 6）：
`runChanges.test.mjs`（解析 `snapshots.rs` 的 `KIND_*` 与 `matches!`）、
`storageStats.test.mjs`（解析 `llm/mod.rs` 的 `CallMode` 字面量）、
`goalContract.test.mjs`（解析 `goal/mod.rs` 的 `STATUS_*`）。

## 影响面

- **不污染数据**：纯展示层判据，DB 与后端行为不变。
- 同根因的其它副本（本次一并核查，结论如下）：
  - `TASK_STATUS`（后台任务状态）——后端是散落的 `&'static str` 实参
    （`finish(&task, "completed", …)` / `"timed_out"` / `"killed"` / `"failed"`），
    `TaskInner.status` 的字段注释列了全集（`tools/tasks/mod.rs:102`）。
    当前值域一致；补断言时以该注释行 + 实际写入点为据。
  - `runChanges.js::RECOVERABLE` —— **已有**跨语言守卫，不动。
  - `toolsCatalog.js::GROUP_ORDER` —— 后端 `group_of` 是 `match` 返回字面量，
    无常量可解析；用「分组覆盖全部工具名」的后端用例 + 前端兜底分组已足够，本次不动。
- 真正漂移时的用户可见症状（这才是它值得修的原因）：
  - 后端新增终态 `X` → 前端 `isTerminalRun('X')` 为 false → 任务管理面板对**已结束**的
    任务不显示「重试」，只显示「取消」；点取消没有意义。
  - 后端把某个终态改名 → 面板把终态任务显示成**运行中**（`RUN_STATUS` 落到兜底：
    原样显示英文名 + 中性色），并按「非终态」对待。

## 修复

把 `taskStatus.test.mjs` 的「终态判定与后端口径一致」改成**解析后端源码**：
从 `runs.rs` 取 `is_terminal_status` 的 `matches!` 集合，断言前端 `TERMINAL` 与之逐字相等；
并从 `db/mod.rs` 的 `Run` 生命周期注释取状态全集，断言 `RUN_STATUS` 每一项都有真实中文标签。

两条硬要求（缺一条就是新的假护栏，见 `.coder/memory/代码质量基线.md`）：
1. **解析失败必须 FAIL**（断言解析到的数量下限）——否则写法一变正则失配，
   集合为空、循环零次迭代，测试永远绿；
2. **兜底值当成失败**——`statusMeta` 对未知状态回落「原样显示 + 中性色」，
   所以「有标签」这条必须排除「标签等于状态本身」，否则新增状态照样过。

回滚：单测试文件改动，`git revert` 即可。

## 验证

- 新断言：`cd frontend; node src/taskStatus.test.mjs` → 全过。
- **反向对照（本轮的关键）**：把后端 `is_terminal_status` 加 `"archived"` →
  新断言**必须变红**；把后端某个终态改名 → `RUN_STATUS` 那条也必须红。还原后复绿。
- 原始复现步骤（后端加状态名 + 跑前端测试）从「退出码 0」变成「退出码 1」。

### 验证结果（2026-10-15）

**结论：verified**

| 检查 | 命令 / 方式 | 结果 |
|---|---|---|
| 新断言 | `cd frontend; node src/taskStatus.test.mjs` | 19 例全过，退出码 0 |
| **反向对照 A** | 后端 `is_terminal_status` 加 `"archived"` | 「逐字相同」红，退出码 1 |
| **反向对照 B** | 后端 `Run` 生命周期注释加状态名 | 「覆盖全部 run 状态」红，退出码 1 |
| **反向对照 C** | 前端 `RUN_STATUS` 删 `interrupted` | 「覆盖」+ 既有标签用例红，退出码 1 |
| **原始复现步骤** | 改后端 + 跑前端测试（修复前退出码 0） | 现为**退出码 1** |
| 源码还原 | `git diff --quiet crates/…` 三个方向逐次复核 | 均「与 HEAD 一致」 |
| 全套前端 | `cd frontend; npm test` | 退出码 0 |
| 门禁 | `pwsh ./check.ps1` | 6 项全过、失败 0 项、退出码 0 |

未验证项：无（本处是纯测试改动，无运行期行为变化，故不需要浏览器实测）。
