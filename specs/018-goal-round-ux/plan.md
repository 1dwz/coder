# Implementation Plan: goal 轮的「提示音」与「提示词消息卡」

**Branch**: `018-goal-round-ux` | **Date**: 2026-10-17 | **Spec**: [`spec.md`](./spec.md)

**Input**: Feature specification from `/specs/018-goal-round-ux/spec.md`

## Summary

两件事，都落在「goal 轮的可见/可听面」，**不动提示词正文、不动 runs 表、不动模型侧行为**：

```
① 提示音只在目标有结局时响
   现在：handleRunEnd 无条件 playCue(CUE.DONE)  → 50 轮目标响 50 次
   改成：等 goalCtl.refresh(sid) 回来，再问 goalRoundContinues(goal, endedRunId)
         true（目标还 active 且这轮是它的当前轮）→ 不响
         false（终态 / 无目标 / 拿不到）        → 响

② goal 轮提示词从「右侧大气泡」变成「默认折叠卡片」
   后端：插入 user 消息时打 kind='goal_round'（判据 goal.current_run_id == run.id）
   回填：老库 kind IS NULL 且正文是「【长期目标 · …轮】（最多 …轮）」→ 补 kind（幂等、可回滚）
   前端：messages.jsx::MessageView 见 kind==='goal_round' → GoalPromptCard（默认折叠）
         解析在纯函数模块 goalPrompt.js（可 node 单测）
```

## Technical Context

**Language/Version**: Rust（workspace）+ 前端（React，vite）

**Primary Dependencies**: 无新增（后端只用既有 `rusqlite` / `serde`；前端只用既有 React + `Markdown`）

**Storage**: 复用 `messages.kind` 列（既有 TEXT 列，已迁移）；**无 schema 变更**，
只有一次幂等 UPDATE 回填（与既有 `kind='tool_image'` 归位同一手法，同一个
`db::migrate_legacy_schema`）

**Testing**:
- `cargo test -p app --bins goal::`（goal 提示词来源、kind 判据）
- `cargo test -p app --bins db::`（回填幂等 / 不误伤 / 含被取代行）
- `cargo test -p app --bins`（全长）
- `cd frontend && node src/goalPrompt.test.mjs`（解析契约）
- `cd frontend && npm test`（含 `sound.test.mjs` / `goalCard.test.mjs` / 静态三件套）
- `pwsh ./check.ps1`（fmt + clippy `-D warnings` + Rust 三项 + 前端门禁）

**Target Platform**: 本机 Windows x86_64；逻辑与平台无关

**Project Type**: 单仓库（Rust workspace + `frontend/`）

**Performance Goals**: 回填是一条 `UPDATE ... WHERE kind IS NULL AND content LIKE …`，本机
`messages` 表 20 万行内为毫秒级；启动期一次性（幂等，第二次起命中 0 行）。渲染侧卡片只在
`kind` 命中时走，普通消息零额外开销。

**Constraints**:
- 提示词正文**零改动**（三支提示词的内容与格式契约不动）
- `kind='goal_round'` **不得**影响 `turnCut.js::historyEndIndex`（它仍是本轮用户输入）
- `kind='goal_round'` **不得**与 `input` / `context` / `background_task` 混淆（语义互斥）
- 前端 `sound.js` 的既有不变量（默认开 / 250ms 节流 / 失败静默 / 按元素解锁）全部保留
- 卡片必须走既有折叠范式（`.ctx-notice` / `.bg-task-card` 同一套头/体结构），不新造交互

**Scale/Scope**: 后端 2 个文件（`db/mod.rs` 常量+回填、`agent/mod.rs` 插入处、`goal/mod.rs` 判据）
+ 前端 4 个文件（新 `goalPrompt.js` + 其测试、`messages.jsx`、`goalCard.js`、`App.jsx`、`styles.css`）
+ docs 2 处

## 结构决策

### D1 `goal_round` 用**既有** `messages.kind` 机制，不新增列（选）

- **选它**：`kind` 已经是「这条消息为什么存在」的结构化判据（`context` / `input` /
  `tool_image` / `background_task` 四家在用），前端 `MessageView` 就是按它分流的。
  goal 提示词正是第五种来源，加一家是顺着现有设计走。
- **否掉：前端按正文前缀现判**（`content.startsWith('【长期目标 · ')`）。那会把判据放在渲染层，
  且「用户自己打了一模一样的开头」就无法区分；更重要的是它会让后端与前端各持一份判断，
  而本仓的教训是「两处各判一次必然漂移，且漂移不报错」。
- **否掉：新增 `messages.source` 列**。为一个来源加一列，下一次再有新来源就再加一列；
  而 `kind` 本身就是为此存在的（其文档注释：「消息种类标记」）。

### D2 「本 run 是某活跃目标的当前轮」由 `goals.current_run_id` 回答（判据唯一）

```rust
/// 本 run 是不是某个**活跃目标**的**当前轮**——决定 user 消息要不要打 `goal_round` 标记。
/// 唯一判据：`goals.status='active' AND goals.current_run_id = run_id`。
pub fn is_current_goal_round(db: &Db, session_id: &str, run_id: &str) -> bool
```

- **选它**：`current_run_id` 是 goal 模块已有的权威字段（`supervise` 靠它认领「刚结束的那一轮」）。
  用它意味着「只有真正由 goal 建出来的那一轮」才带标记，用户手动插入的纠偏（`input`）、
  队列任务（goal 期间队列顺延）、子代理子会话都不会被误标。
- **否掉：`active_for_session(db, sid).is_some()`**（只看「该会话有活跃目标」）。
  它在 goal 活跃期间恒真，会把**同会话的其它消息**（如后台任务回注、插入纠偏）一起标成 goal 轮。
  而 `background_inject` 的 kind 是后写入的（`request_input` 路径），当前路径虽不冲突，
  但判据放宽就是给未来留坑。
- **否掉：在 `runs` 表加 `goal_id` 列**。这需要迁移、且与 `goals.current_run_id` 是**同一事实的
  两个副本**——两份必然漂移（宪法 II）。

### D3 回填放在 `db::migrate_legacy_schema`，与 `kind='tool_image'` 归位并列

- **选它**：那里已经有一次「按正文固定形状给老行补 kind」的先例（工具图片），
  同一手法、同一位置、同一幂等性质（`WHERE kind IS NULL`）。而且它每次启动都跑 ⇒ 不需要单独的
  迁移版本号。
- 判据写成：`role='user' AND kind IS NULL AND content LIKE '【长期目标 · %' AND content LIKE '%轮】（最多 %轮）%'`。
  两个 LIKE 都要——只用一个会让「【长期目标 · 随便写」这类用户文本被误标。
- **回滚路径**：把这些行的 `kind` 置回 NULL（一条 UPDATE，spec 里写明）。
  **不**改成「新增列」意义上的破坏性迁移，因此不需要副本验证。

### D4 提示音判据必须在 `refresh` **之后**求值（时序不变量）

后端顺序是 `emit(Done)` → `runs.finish` → `goal::supervise` → `promote_queued_run`。
也就是说前端收到 `done` 的那一刻，`goals` 行还是**本轮开始前**的样子（`active`、`current_run_id`
指向刚结束的这一轮）——若此时求值，**目标达成的最后一轮也会被判成「还会继续」而静音**。

所以判据必须挂在 `goalCtl.refresh(sid)` 的 `.then` 里。`refresh` 现在返回 `Promise<Goal|null>`
（既有调用点忽略返回值，零影响）。

- **否掉：在 `handleRunEvent` 的 `done` 分支里响**。那里更早，且 `cancelled` / `error` / 心跳重同步
  三条终态路径都走不到（`sound.test.mjs` 已有断言守着「必须落在 handleRunEnd 内」）。
- **否掉：前端自己按 `turns < max_turns` 猜「会不会继续」**。轮数上限只是众多终止条件之一
  （还有 token 预算、连续失败、连续阻塞、用户停止），猜错就把「目标因预算耗尽而失败」静音了。

### D5 「目标会继续」的判据写成纯函数，唯一实现放 `goalCard.js`

```js
/// 刚结束的这一轮是否只是「目标还会继续」的中间轮（是 → 不播完成提示音）。
export function goalRoundContinues(goal, runId) {
  if (!goal || !runId) return false
  if (goal.status !== GOAL_STATUS.active) return false
  return goal.current_run_id === runId
}
```

- **选它**：`goalCard.js` 已经是 goal 的「纯函数 + 契约常量」层（有单测、被
  `goalContract.test.mjs` 跨语言对齐），状态字面量只在那里出现。
- 三条 fallback 都要**返回 false**（→ 响）：`goal` 为 null、`runId` 为 null、状态非 active。
  方向是刻意的：静音是「已经知道目标还会跑」才做的事，不知道就照常响。

### D6 卡片解析收在纯函数模块 `goalPrompt.js`（可被 node 单测导入）

`messages.jsx` 是 `.jsx`，`.mjs` 单测**导不进来**——本仓已经因为这件事吃过一次亏
（`classifyLiveTextBlock` 内联在组件里时「实时路径一行测试都没有」）。
所以解析必须先抽成纯模块：

```js
export const GOAL_ROUND_KIND = 'goal_round'
export function parseGoalPrompt(content) // → { phase, turns, maxTurns, objective, sections, digest } | null
```

- `phase` ∈ `'first'` / `'continue'` / `'resume'`（由头部「恢复执行」子串区分）；
- `sections` 按行首 `# ` 切分（与 `contextNotice.js::contextSectionTitles` 同一约定，
  但这里要**带上正文**，因为卡片展开要按段渲染）；
- 头部对不上（旧格式 / 手改行）→ 返回 `null`，渲染层退化为「标题固定为『长期目标』的通用卡片」，
  **不丢内容、不渲染坏卡片**。
- **否掉：在 `messages.jsx` 里内联正则**。那正是上面说的那个盲区。

### D7 卡片沿用既有折叠范式，不引入新交互

`.ctx-notice`（工作区上下文卡）与 `.bg-task-card`（后台任务卡）已经是「一行头 + 可折叠体」
的既有形态：`<div className="X"><div className="X-head" onClick={toggle}>…<IcoChevron/></div>
{open && <div className="X-body">…</div>}</div>`，配 `.X.open .X-head .chev { rotate(180deg) }`。

新卡 `.goal-round-card` 逐条照抄这套结构（默认 `open=false`），只在配色上区分
（goal 域用 `--accent-2`，与 `.ctx-notice` 一致）。

## 数据与契约

### `messages.kind` 取值表（本特性后）

| kind | 来源 | 前端渲染 |
|---|---|---|
| `NULL` | 普通用户提问 / assistant / tool | 既有 |
| `context` | 首轮注入的工作区上下文（`⟦ctx⟧`） | 折叠卡 `ContextCard` |
| `input` | 用户运行中插入的纠偏 | 虚线气泡 + 角标 |
| `tool_image` | 工具返回图片补写的 user 行 | 既有（正文是图片说明） |
| `background_task` | 后台任务终态回注 | 折叠卡 `BackgroundTaskCard` |
| **`goal_round`** | **goal 每轮注入的提示词（本特性）** | **折叠卡 `GoalPromptCard`** |

### 内部接口（本次改动的契约面）

| 位置 | 变更 |
|---|---|
| `db::GOAL_ROUND_MESSAGE_KIND` | 新增常量 `"goal_round"` |
| `db::migrate_legacy_schema` | 新增一条幂等 UPDATE（回填历史行） |
| `goal::is_current_goal_round(db, session_id, run_id) -> bool` | 新增（唯一判据） |
| `agent::run_dispatch` 的 user 消息插入 | `NewMessage { kind, ..user(..) }` |
| `frontend/src/goalPrompt.js` | 新增（`GOAL_ROUND_KIND` + `parseGoalPrompt`） |
| `frontend/src/goalCard.js::goalRoundContinues` | 新增（提示音判据唯一实现） |
| `frontend/src/useGoal.js::refresh` | 返回值改为 `Promise<Goal\|null>`（既有调用点零影响） |
| `frontend/src/messages.jsx::MessageView` | 新增 `kind==='goal_round'` 分支 → `GoalPromptCard` |
| `frontend/src/App.jsx::handleRunEnd` | 提示音挪进 `goalCtl.refresh(sid).then(...)`，并被 `goalRoundContinues` 门控 |
| `frontend/src/styles.css` | 新增 `.goal-round-card` 一族（照 `.ctx-notice` 范式） |

**HTTP 契约零变化**：`messages.kind` 本来就在返回体里（`#[serde(skip_serializing_if)]` 只跳过 NULL），
新取值对前端透明。

## 测试策略

| 层 | 测什么 | 怎么测 | 失败时怎么定位 |
|---|---|---|---|
| 后端单测 | `is_current_goal_round`：活跃目标当前轮 → true；历史轮 / 无目标 / 已终态目标 → false | `cargo test -p app --bins goal::` | 断言直接点名 |
| 后端单测 | 回填：老库造三类行（真 goal 轮 / 用户仿写 / 已标记行）→ 只有第一类被补；再跑一次零改动 | `cargo test -p app --bins db::` | 同上 |
| 后端单测 | goal 轮 run 插入的 user 消息 `kind == Some("goal_round")`；普通 run 仍是 None | `cargo test -p app --bins goal::` | 同上 |
| 前端纯函数 | `parseGoalPrompt` 三种头部 + 段切分 + 两条退化输入 | `node src/goalPrompt.test.mjs` | 断言消息带实际值 |
| 前端纯函数 | `goalRoundContinues` 五条真值（含三条 fallback） | `goalCard.test.mjs` | 同上 |
| 前端静态 | `handleRunEnd` 的 `playCue(CUE.DONE` 在 `refresh(...).then` 内且被 `goalRoundContinues` 包裹 | `sound.test.mjs` | 同上 |
| 前端静态 | `MessageView` 有 `kind === GOAL_ROUND_KIND` 分支、组件默认折叠 | `goalPrompt.test.mjs` | 同上 |
| 反向对照 | ① 把 `goalRoundContinues` 改成恒 `false` → 提示音门禁红；② 把 playCue 挪回 `refresh` 之前 → 门禁红；③ 删掉 kind 打标 → 后端 kind 用例红；④ 删掉回填 → 回填用例红 | 手工改坏 → 跑 → 记录 → 还原 | — |
| 全量 | `pwsh ./check.ps1` 退出码 0 | — | — |

## Constitution Check

*GATE: 必须先通过，设计后复查一次。*

| 条款 | 判定 | 依据 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | 「现在每轮都响」由 `App.jsx:2177` + 实测消息列表证明；「终态事件早于 supervise」由 `finalize_run` 的调用顺序证明（不是推测） |
| II. 判据唯一 | 符合 | 「本 run 是 goal 轮」只由 `goal::is_current_goal_round` 回答；「目标会继续」只由 `goalCard.js::goalRoundContinues` 回答；「这条消息是 goal 轮提示词」只由 `kind='goal_round'` 回答（回填与实时写入共用一个常量） |
| III. 长期存活的资源必须有界 | 符合 | 无新增长期集合、无新增循环、无新增句柄；回填是一条幂等 UPDATE（第二次起命中 0 行） |
| IV. 破坏性改动先确认回滚 | 符合 | 唯一的「改写既有数据」是回填 `kind`（只写 NULL 行），回滚 = 把这些行置回 NULL；不改列、不删行、不动提示词正文 |
| V. 门禁改动必做反向对照 | 符合（任务里落实） | 四条反向对照见测试策略，命令与输出记进 `tasks.md` |
| VI. 改动完整性 | 符合 | 变更面七类见下；反向自检见下 |
| VII. 验证分级如实标注 | 符合 | 「卡片观感」必须有浏览器实测；未部署的线上读数列为未验证 |

无违背项，Complexity Tracking 不适用。

**设计后复查（本特性特有的一处取舍）**：提示音现在**晚于**终态若干毫秒（等一次 HTTP 往返）。
取舍是刻意的——早响就无法区分「目标继续」与「目标结束」，而晚几十毫秒对听觉无感。
若 `refresh` 失败则立刻响（不进 `catch` 静默），不会出现「目标结束了却没声音」。

## Project Structure

```text
specs/018-goal-round-ux/
├── spec.md      # 本特性规范（已定稿）
├── plan.md      # 本文件
└── tasks.md     # 任务清单
```

### Source Code（改动面）

```text
crates/app/src/
├── db/mod.rs         # + GOAL_ROUND_MESSAGE_KIND；migrate_legacy_schema 加一条幂等回填
├── goal/mod.rs       # + is_current_goal_round（唯一判据）+ 提示词头部前缀常量 + 测试
└── agent/mod.rs      # user 消息插入处按判据打 kind

frontend/src/
├── goalPrompt.js         # 新增：GOAL_ROUND_KIND + parseGoalPrompt（纯函数）
├── goalPrompt.test.mjs   # 新增：解析契约 + 渲染分派静态断言
├── goalCard.js           # + goalRoundContinues（提示音判据唯一实现）
├── goalCard.test.mjs     # + 判据五条真值
├── sound.test.mjs        # + 时序与门控断言
├── useGoal.js            # refresh 返回值 Promise<Goal|null>
├── messages.jsx          # + GoalPromptCard + MessageView 分支
├── App.jsx               # 提示音挪进 refresh().then + 门控
├── styles.css            # + .goal-round-card 一族
└── package.json          # test 链登记 goalPrompt.test.mjs

docs/
├── CONFIGURATION.md      # §2.12 提示音补「goal 轮只在终态响」；§2.9 末节补提示词卡片
└── DESIGN-goal.md        # §6 前端层与「模型侧零变化」的边界
```

## 变更面清点（七类）

| 类别 | 要不要动 | 动哪里 |
|---|---|---|
| 前端（渲染） | 动 | `messages.jsx::GoalPromptCard` + `MessageView` 分支 + `styles.css` |
| 前端（逻辑） | 动 | `goalCard.js::goalRoundContinues`；`App.jsx::handleRunEnd`；`useGoal.js::refresh` 返回值 |
| 后端（写入侧） | 动 | `agent::run_dispatch` 的 user 消息插入（带 kind）；`goal::is_current_goal_round` |
| 后端（数据） | 动 | `db::migrate_legacy_schema` 的幂等回填；`db::GOAL_ROUND_MESSAGE_KIND` |
| 接口契约 | **不动** | `messages.kind` 字段本就在响应里；取值多一个 `goal_round`，前端按它分流 |
| 配置项 | 不动 | 不新增开关 |
| 测试 | 动 | 上面 5 个前端测试文件 + 2 个后端模块的用例 |
| 文档/记忆 | 动 | `docs/CONFIGURATION.md` §2.12 / §2.9 末节；`docs/DESIGN-goal.md` §6；`.coder/memory/提示音系统.md`、`.coder/memory/长期目标功能.md`、`.coder/memory/回合内消息渲染.md`（若涉 kind 表） |

**反向自检（从需求倒推）**：

1. 「推进中的轮不响」→ D4 时序 + D5 判据 ✓
2. 「终态（达成/失败/受阻/停止）要响」→ `goalRoundContinues` 对非 active 返回 false ✓
3. 「普通对话不受影响」→ 无 goal 时 `goalRoundContinues(null, id) === false` ✓
4. 「拿不到状态不许静音」→ 三条 fallback 全 false ✓
5. 「提示词消息变折叠卡片」→ `kind='goal_round'` + `GoalPromptCard`（默认 `open=false`）✓
6. 「历史消息也要变」→ D3 回填 ✓
7. 「普通提问仍是气泡」→ `MessageView` 只在 kind 命中时分流 ✓
8. 「模型侧零变化」→ 只加 `kind`，正文与角色不变 ✓
9. 「提问提示音不受影响」→ 判据只改 DONE 那一处 ✓
10. 「回滚可行」→ spec FR-002 写明把 kind 置回 NULL ✓

## 回滚路径

- **代码**：`git revert <本次提交>`。
- **数据**：`UPDATE messages SET kind = NULL WHERE kind = 'goal_round'`（可选；不执行也能工作——
  前端不认识的值会落到通用渲染，**但**会退化成「右侧大气泡 + 响」的旧观感，与改动前一致）。
- **前端构建**：`npm run build` 后 `build.ps1` 换二进制（服务端 `rust-embed` 内嵌 `frontend/dist`）。

## 部署

`pwsh ./build.ps1` 会替换 `dist\coder\coder.exe.new` 并由看门狗重启进程——**会中断本会话**。
本次按「先 `check.ps1` 全绿 → 再 `build.ps1` → 重启后按记忆库续跑须知恢复」的顺序执行，
交付说明里如实标注重启前后各自验证了什么。
