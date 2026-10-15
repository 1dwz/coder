# 特性规范：开启长期目标必须沿用用户选的模式

**特性目录**：`specs/013-goal-mode-selection/`
**版本**：1.0.0 | **创建**：2026-10-15
**类型**：缺陷修复（详细记录见 `bugs/goal-forces-default-mode.md`）

## 需求（用户原话）

> 使用goal会强制切换为 默认 mode 我想用的是自定义mode！！

## 验收场景

| # | 场景 | 判据 | 现状 |
|---|---|---|---|
| A1 | 带 mode 开启目标 → 首轮跑在该模式 | 真端点：`POST /api/sessions/:id/goal {mode:'minimal'}` → `GET /api/runs/:id` 的 `mode === 'minimal'` | ✅ 已通过 |
| A2 | 会话锁定值也是它 | `GET /api/sessions` 该会话 `mode === 'minimal'`（此后普通任务也跟着对） | ✅ 已通过 |
| A3 | 不传 mode 时旧行为不变 | 同端点不带 mode → `run.mode` 为 null（默认全能力） | ✅ 已通过 |
| A4 | 已锁定会话传不同模式 → 409 | 与 `/api/chat` 同口径，不静默忽略 | ✅ 已通过 |
| A5 | 三环节都要真透传 | `goalContract.test.mjs` 新增用例；5 方向反向对照全部变红 | ✅ 已通过 |
| A6 | 后端行为单测 | `cargo test -p app --bins goal::` 46 项全过 | ✅ 已通过 |

## 需求条目

- **FR-1**：开启目标是一次**任务提交**，模式口径必须与 `POST /api/chat` 完全一致：
  未锁定 → 用请求里的模式并锁回；已锁定 → 用锁定值，传不同值报 409。
- **FR-2**：前端必须把用户**当下**选的模式传下去；取模式要用「函数取值」而不是传快照
  （模式选择器是受控的，传值会被 hook 首渲染的快照钉住）。
- **FR-3**：不传模式的调用点（既有测试与第三方）语义保持不变（默认全能力）。

## 范围

- **改**：`frontend/src/{api.js, useGoal.js, App.jsx}`；`crates/app/src/goal/{mod.rs, tests.rs}`；
  `frontend/src/goalContract.test.mjs`（新增跨语言契约用例）。
- **不改**：`resolve_with_lock` 本身（它的语义是对的，错在调用点传了 `None`）；
  `POST /api/chat` / `/api/runs` 两条既有路径。

## 已知边界

- 前端 UI 层（点选择器 → `/goal` → 发送）未走真实浏览器点击；
  本轮验到契约层（三环节透传）与后端行为层（真端点 + 单测）。
- 触屏/移动端未验。

## 假设

- 无人在场（用户报完 bug 后要求收尾）；按「与 `/api/chat` 完全同口径」实现，
  因为这正是用户在别处已经习惯的行为。已锁定会话传不同模式选 **409 而非静默忽略**——
  静默忽略会让用户以为切换生效了，而整轮都跑在旧模式上（本仓既有取向）。
