# Tasks: goal 轮的「提示音」与「提示词消息卡」

**Feature**: `018-goal-round-ux` | **Plan**: [`plan.md`](./plan.md) | **Spec**: [`spec.md`](./spec.md)

约定：`[P]` = 可并行（不同文件、无共享状态）；`[USx]` = 所属用户故事；
每条都写**验证判据**（跑哪条命令 / 看到什么算通过）。

## 共享前置

- [X] T001 [P] `crates/app/src/goal/mod.rs`：抽出提示词头部前缀常量
      （`【长期目标 · ` / `轮】（最多` 两段，三支提示词共用），并加
      `pub fn is_current_goal_round(db, session_id, run_id) -> bool`
      （判据：`goals.status='active' AND current_goal.current_run_id = run_id`）。
      验证：`cargo test -p app --bins goal::提示词头部前缀是回填判据的唯一来源` 与
      `goal::当前轮判据只认活跃目标的当前轮` 绿。
- [X] T002 [P] `crates/app/src/db/mod.rs`：加 `pub const GOAL_ROUND_MESSAGE_KIND: &str = "goal_round"`
      与文档注释；在 `migrate_legacy_schema` 加一条幂等回填 UPDATE
      （`role='user' AND kind IS NULL AND content LIKE '【长期目标 · %' AND content LIKE '%轮】（最多 %轮）%'`）。
      验证：`cargo test -p app --bins db::回填goal轮提示词的kind` 绿（三类行：真 goal 轮被补、
      用户仿写不动、已标记行不动；再跑一次 0 改动）。

## US1（P1）推进中的目标不响提示音

- [X] T003 [US1] `crates/app/src/agent/mod.rs::run_dispatch`：插入 user 消息时按
      `goal::is_current_goal_round` 决定 `NewMessage { kind: Some(GOAL_ROUND_MESSAGE_KIND), .. }`。
      验证：`cargo test -p app --bins goal::目标轮的user消息带kind标记且普通任务不带` 绿。
- [X] T004 [US1] `frontend/src/goalCard.js`：加 `goalRoundContinues(goal, runId)`（唯一判据；
      三条 fallback 全 false = 照常响）。
      验证：`node frontend/src/goalCard.test.mjs` → 新增用例绿（五条真值）。
- [X] T005 [US1] `frontend/src/useGoal.js::refresh` 返回 `Promise<Goal|null>`
      （既有调用点忽略返回值，零影响）；失败/代际过期返回 `null`。
      验证：`node frontend/src/goalContract.test.mjs` 绿；`npm test` 的静态三件套绿。
- [X] T006 [US1] `frontend/src/App.jsx::handleRunEnd`：把 `playCue(CUE.DONE …)` 挪进
      `goalCtl.refresh(sid)` 的 `.then((g) => …)`，用 `goalRoundContinues(g, endedRunId)` 门控；
      `refresh` 失败时**照常响**（不进 catch 静默）。
      验证：`node frontend/src/sound.test.mjs` → 新增「时序 + 门控」用例绿。
- [X] T007 [US1] 反向对照 A：把 `goalRoundContinues` 改成 `return false`（恒响）与 `return true`
      （恒静音）→ 各自的用例变红；还原复绿。记录进「验证记录」。

## US2（P2）goal 提示词渲染成默认折叠卡片

- [X] T008 [US2] `frontend/src/goalPrompt.js`（新）：`GOAL_ROUND_KIND` + `parseGoalPrompt(content)`
      → `{ phase, turns, maxTurns, objective, sections, digest } | null`；
      三种头部（首轮 / 续跑 / 恢复执行）+ 行首 `# ` 段切分；形状对不上返回 `null`。
      验证：`node frontend/src/goalPrompt.test.mjs` → 解析用例全绿。
- [X] T009 [US2] `frontend/src/messages.jsx`：加 `GoalPromptCard`（默认折叠，照 `.ctx-notice`
      范式：一行头 + 可折叠体 + 旋转箭头）；`MessageView` 加 `kind === GOAL_ROUND_KIND` 分支
      （解析失败退化通用卡片，不丢内容）；**放在** `parseContextNotice` 之后、`pending/inserted`
      判定之前（与既有分支顺序一致）。
      验证：`node frontend/src/goalPrompt.test.mjs` 的静态分派用例绿；
      `node frontend/src/contextCard.test.mjs` 仍绿（不误伤 ctx 卡）。
- [X] T010 [US2] `frontend/src/styles.css`：新增 `.goal-round-card` 一族（头/体/折叠态/展开箭头），
      配色沿用主题变量；折叠体限高 + 内部滚动（与 `.ctx-notice-body` 同口径）。
      验证：`node frontend/src/narrowLayout.test.mjs` 仍绿；浏览器实测展开后内容可完整滚动。
- [X] T011 [US2] `frontend/package.json` 的 `test` 链登记 `node src/goalPrompt.test.mjs`。
      验证：`node frontend/scripts/check-imports.mjs src` 无 `UNREGISTERED`。
- [X] T012 [US2] 反向对照 B：删掉 `run_dispatch` 的 kind 打标 → T003 红；
      删掉回填 UPDATE → T002 红；把 `GoalPromptCard` 初值改 `useState(true)` → T009 的折叠断言红。
      记录进「验证记录」。

## 收尾

- [X] T013 [P] `docs/CONFIGURATION.md` §2.12：补「goal 轮推进中不响，目标进入终态才响」一行判据说明；
      §2.9 末节的 goal 段补「提示词消息以折叠卡片呈现」。
      验证：`cd frontend && npm test` → `uiCopy.test.mjs` / `docLinks.test.mjs` 绿。
- [X] T014 [P] `docs/DESIGN-goal.md` §6：前端层加 `goalPrompt.js` / `GoalPromptCard` 与
      「提示音只在终态响」的时序不变量（D4）。
      验证：`npm test` → `architectureDoc.test.mjs` 绿（引用的符号存在 + 索引已登记）。
- [X] T015 [P] 同步记忆库：`.coder/memory/提示音系统.md`（新增 goal 判据与时序）、
      `.coder/memory/长期目标功能.md`（kind + 卡片 + 回填）、
      `.coder/memory/回合内消息渲染.md`（kind 表加一行）。
      验证：人工复核三处描述与代码一致（判据名字与文件路径逐字可查）。
- [X] T016 全量门禁：`pwsh ./check.ps1`。验证：退出码 0。
- [X] T017 浏览器验收：打开目标会话，确认提示词消息是折叠卡片、点开完整、普通提问仍是气泡；
      确认 `window.onerror` / `console.error` 无新增错误。
- [X] T018 `pwsh ./build.ps1` 部署（+ `npm run build`），重启后复核线上行为。

## 追溯（任务 → 需求）

| 任务 | 对应 |
|---|---|
| T001 | FR-001（判据来源）、FR-002（前缀唯一来源） |
| T002 | FR-001、FR-002 |
| T003 | FR-001 |
| T004 | FR-006（判据唯一实现） |
| T005 / T006 | FR-007（时序）、FR-008（fallback 照常响） |
| T007 | SC-001 / SC-002（宪法 V） |
| T008 | FR-004 |
| T009 | FR-003、FR-005 |
| T010 | FR-003（折叠体有界） |
| T011 | SC-005（门禁登记） |
| T012 | 宪法 V（三条反向对照） |
| T013 / T014 / T015 | FR-003 的文档与记忆同步 |
| T016 | SC-005 |
| T017 / T018 | SC-003 的线上复核（浏览器实测） |

## 验证记录

### A. 反向对照（前端 6 条 + 后端 3 条，**全部实测变红后还原**）

前端脚本 `.tmp/reverse-check.ps1`（字面替换 → 跑用例 → 还原）：

| # | 改坏方式 | 期望红的断言 | 实测 |
|---|---|---|---|
| A1 | `goalRoundContinues` 的 `if (goal.status !== ACTIVE) return false` 换成 `return true`（恒静音） | 「{st} 是目标终态，必须响一次」/「没有目标 → 普通对话，照常响」 | ✓ exit=1 |
| A2 | 同上换成 `return false`（每轮都响） | 「目标还在推进：不得响」 | ✓ exit=1 |
| B | `playCue(CUE.DONE…)` 挪到 `goalCtl.refresh(sid)` **之前** | 「提示音必须**晚于** goalCtl.refresh」 | ✓ exit=1 |
| C | 门控行 `if (goalRoundContinues(g, endedRunId)) return` → `if (false) return` | 「必须被 goalRoundContinues 门控」 | ✓ exit=1 |
| D | `GoalPromptCard` 的 `useState(false)` → `useState(true)` | 「GoalPromptCard 必须默认折叠」 | ✓ exit=1 |
| E | 删掉 `MessageView` 的 `kind === GOAL_ROUND_KIND` 分支 | 「必须按 kind 分流」/「必须渲染 GoalPromptCard」 | ✓ exit=1 |

后端脚本 `.tmp/reverse-backend.ps1`：

| # | 改坏方式 | 期望红的断言 | 实测 |
|---|---|---|---|
| F | `run_dispatch` 的 kind 打标换成 `let kind: Option<&str> = None;` | 「目标轮注入的提示词必须带 goal_round 标记」 | ✓ 红 |
| G | 删掉 `ensure_schema` 里的 `backfill_goal_round_kind(db)?` | 「首轮提示词必须被补上标记」 | ✓ 红 |
| H | `is_current_goal_round` 的 SQL 放宽成只看 `status='active'` | 「历史轮不是当前轮」/「放宽成『会话有活跃目标』」 | ✓ 红 |

还原后复跑：`goal::` 51 passed、`agent::tests::目标轮` 1 passed、三个前端测试 28/15/12 passed。

> **踩到的坑（脚本自身的假绿）**：第一版脚本用**单引号**写多行 needle + `` `n ``，
> PowerShell 单引号里反引号不转义 → 变异没生效，脚本打印「找不到片段」才发现
> （比「静默打印对照成功」幸运）。多行一律双引号。

### B. 全量门禁

第一轮 `pwsh ./check.ps1` → 退出码 **1**：`rustfmt` ✗（新代码未格式化），其余五项 ✓。
`cargo fmt --all` 后复跑 → 退出码 **0**，6 项全 ✓（rustfmt / clippy / Rust 测试 /
前端契约+静态检查 / 前端端到端 / 前端构建）。

### C. 浏览器验收（部署后，2026-10-17）

`npm run build`（随 `check.ps1` 的前端构建）+ `build.ps1` 部署；进程在 23:14:17 重启
（`Get-Process coder` 的 StartTime ≈ `dist\coder\coder.exe` 的 LastWriteTime 23:14:13），
`dist\coder\coder.exe.new` 已被消费（不再存在）。

| 验收项 | 结果 |
|---|---|
| 回填生效（老库历史行） | 会话 `8d6aec4f…` 里 5 条目标轮提示词全部 `kind='goal_round'`（第 1~4 轮 + 恢复执行轮）；同会话的 `context` / `background_task` / `input` 一条未被误标 |
| 折叠卡片（首轮） | 会话「端到端探针纯文字目标」：`.goal-round-card` 1 张、`openCards=0`、标题「长期目标 · 第 1/50 轮」、摘要「端到端探针：纯文字目标」；`.msg-user .bubble` 里**没有**原始正文（`rawGoalTextInBubble=false`） |
| 折叠卡片（续跑） | 会话「｜｜DSML｜｜ calls」：2 张卡（第 1/50 与第 2/50 轮），都默认折叠；第 2 轮摘要取「上一轮结果」首行「上一轮的收尾总结（截断）：」 |
| 展开 | 点头部后 `open=true`、`display:block`、分段渲染 `目标 / 完成标准 / 运行方式`（该会话是旧格式，含历史遗留的完成标准段——正确，因为解析是通用的）、`max-height:568px` + `overflow:auto`、箭头 `matrix(-1,0,0,-1,0,0)`（旋转 180°） |
| 普通消息不受影响 | 会话「goal模式提示音与气泡」：23 条 `.msg-user .bubble`（普通提问与工具图片说明仍是气泡），`goal-round-card` 0 张 |
| 无新增前端错误 | `window.__errs = []`；`browser_list_console_messages(type=error)` 返回「没有控制台消息」 |

**提示音判据的线上数据核对**（`goalRoundContinues(goal, goal.current_run_id)` 的真值）：

```
sid=…DSML…      status=cancelled  turns=2/50 → False（响；目标已被停止）
sid=…端到端探针… status=cancelled  turns=1/50 → False（响）
sid=…goal.md…   status=active     turns=1/50 → True （不响；目标还在推进）
```

> **未验证**：提示音的实际听感（headless 浏览器没有音频设备，且 `playCue` 在自动播放策略下
> 会静默失败——这是既有设计）。判据的**逻辑**由单测 + 反向对照 + 上面的线上真值覆盖；
> 「真的响/不响」需要人在有音频设备的浏览器里听一次。
