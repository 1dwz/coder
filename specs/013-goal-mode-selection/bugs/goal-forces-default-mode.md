# 缺陷：用 /goal 开启目标会强制把会话切成默认 mode

**发现**：2026-10-15（**用户报的原话**：「使用goal会强制切换为 默认 mode 我想用的是自定义mode！！」）
**严重度**：P1（用户选的能力边界被静默丢弃，且会话被**锁死**在错误模式上）
**状态**：已修复并验证

## 复现

1. 在输入区把模式选择器切到一个自定义模式（如 `minimal`，或自建的受限模式）；
2. 用 `/goal <任务>` 开启长期目标；
3. **缺陷现场**：目标首轮跑在**默认全能力**模式上（不是用户选的那个）；
   并且此后该会话的所有任务都被锁在默认模式——用户改选择器也无效（会话已锁定）。

## 定因（读源码）

| 入口 | 传给 `resolve_with_lock` 的 requested | 结果 |
|---|---|---|
| `POST /api/chat`（`routes/mod.rs`） | `requested.as_db()` ← 请求体 `mode` | ✅ 尊重用户选择 |
| `POST /api/runs`（`routes/runs.rs`） | 同上 | ✅ |
| `POST /api/sessions/:id/goal`（`goal/mod.rs`） | **硬编码 `None`** | ❌ |

`resolve_with_lock(requested, locked)` 的语义是：**未锁定**的会话 → 用 `requested` 并把它作为
锁定值写回；**已锁定** → 一律用锁定值。而 `None` 的含义是「默认全能力」。

所以 `goal::start_with_budget` 里那句 `resolve_with_lock(None, locked)`：
- 首轮 run 的 `mode` 成了 `None`（默认全能力）→ 用户选的自定义模式被丢弃；
- 更糟的是**锁定动作照做**：`lock_session_mode(session_id, None)` 把会话永久锁成默认模式。

前端那一侧同样没传：`api.js::startGoal(sessionId, objective, doneWhen, tokenBudget)` 没有
mode 形参，`useGoal.start` 也只传三个参数。

## 修复（三环全通）

1. **前端 API**：`startGoal(sessionId, objective, doneWhen, tokenBudget, mode)`，
   请求体写 `...(mode ? { mode } : {})`（与 `startChat` 同一写法，空值不发）。
2. **状态机**：`useGoal({ …, currentMode })` 接收**取当下模式的函数**（不是值——
   模式选择器是受控的，传值会被 hook 首渲染的快照钉住，与 `currentCwdRef` 同一类陷阱）；
   `App.jsx` 接线 `currentMode: () => modePayloadValue`。
3. **后端**：`StartGoalReq` 加 `mode: Option<String>`；
   `start_with_budget(…, requested_mode: Option<&str>)` 把它交给
   `resolve_with_lock(requested, locked)`；`start_handler` 对「已锁定 + 传不同模式」
   返回 **409**（与 `/api/chat` 同口径，不静默忽略）。

## 判据

- **后端**（`goal/tests.rs`）：`开启目标带上用户选的模式_并锁为该模式`——三层断言：
  ① 未锁定 + 显式模式 → 首轮 `run.mode` 与**会话锁定值**都是它；
  ② 不传模式 → 保持旧行为（`run.mode = None`）；
  ③ 已锁定 + 传不同模式 → 报错；传相同值 → 不报错。
- **前端契约**（`goalContract.test.mjs`）：`开启目标必须带上用户选的模式（三个环节都要真透传…）`
  ——逐环节断言，且**从 `startGoal` 那一段取值**再判（见下）。
- **反查**：`goal::` 46 项全过。

## 反向对照 5 方向（全部实测变红后还原）

① `api.js` 的 `startGoal` 段不发 mode；② `useGoal` 传快照而非调用取值；
③ `App` 不接 `currentMode`；④ 后端退回硬编码 `None`；⑤ `StartGoalReq` 去掉 `mode` 字段。

## 验证过程中抓到的两个假绿（记下来）

1. **断言写得太松**：先写成 `/\bmode\s*\?\s*\{ mode \}/`——把 `mode ?` 破坏成 `false ?` 时，
   后半截 `{ mode }` 仍在，断言照旧绿。改成完整形态 `...\(mode ? { mode } : {}\)` 才拦得住。
2. **破坏注入改错了地方**：`...(mode ? { mode } : {})` 在 `api.js` 里出现**两次**
   （`startChat` 与 `startGoal`）。用全局 `String.replace` 只替换第一处（`startChat`），
   于是「测试仍全绿」看起来像断言失效，实际是**根本没改到被测代码**。
   修法：先切出 `startGoal` 那一段再替换，并加副作用自检（`startChat` 段必须原样）。

## 同时发现的第二个缺口（同一轮）

真端点验证时发现：goal 侧**只做了 `resolve_with_lock`，漏了 `RunMode::parse_requested`**。

- `resolve_with_lock` **只比字符串**、不做名字校验：它放行 `plan`（宿主内部回退模式，
  文档明写「不由人选」）以及**根本不存在的模式名**。
- `routes::chat` / `routes::runs` 都先用 `parse_requested` 拦一道（非法/被禁用 → **400**）。
- 后果与主缺陷同类：用户以为选了个受限模式，实际拿到的是另一个（或全能力）。

已补：`start_with_budget` 里先 `parse_requested` 再 `resolve_with_lock`（顺序与 chat 一致，
不可颠倒——先看锁定会让「被禁用」的会话被锁定值静默接管）。
错误分流：**锁定冲突 → 409**（文案含「已在前一个任务时锁定为」）、**非法模式名 → 400**。

真端点实测：`mode: 'plan'` → **400**「模式 "plan" 是宿主内部使用的只读回退（…不对客户端提供）」
——修复前是 201（直接放行）。

## 判据（后端单测里也补了非法模式名那一档）

`goal/tests.rs::开启目标带上用户选的模式_并锁为该模式` 第四层：
`for bad in ["这个模式不存在", "plan"]` 逐个断言必须被拒。

## 验证过程中的一个反直觉点（记下来）

真端点 ④ 最初用 `mode: 'default'` 当「不同模式」，结果**不报 409**——因为
`RunMode::as_db()` 对 `Default` 返回 **None**（不存名），而 `None` 的语义是「未指定模式」，
`resolve_with_lock(None, Some(locked))` 沿用锁定值**是设计如此**。
要真测锁定冲突必须用两个**真实模式名**（内置只有 default / minimal，所以脚本先写一个
自定义模式文件再测）。这不是缺陷，但很容易被误写成一条恒真的断言。

## 未覆盖

- 前端 UI 层（点选择器 → 输入 `/goal` → 发送）没有走真实浏览器点击；
  本轮验到「契约层」（三环节透传都有断言）与「后端行为层」（真端点 + 单测）。
- 已锁定的会话在界面上本来就不允许改模式（选择器禁用），因此「用户改选择器无效」
  那条路径是后端 409 拦住的，UI 未单独验证提示文案。
