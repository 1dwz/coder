# 特性规范：指令预览不得留下陈旧读数

**特性目录**：`specs/011-stale-prompt-preview/`
**版本**：1.0.0 | **创建**：2026-10-15
**类型**：缺陷修复（短版 spec；详细记录见 `bugs/stale-preview-after-save.md`）

## 需求（一句话）

「设置 → 模式 / 子代理」底部的**指令预览**显示的是「该定义实际会下发的 system 全文」；
当定义被保存或删除后，面板必须作废旧读数，否则用户在「保存成功」旁边看到的是**改前那份**
system，会以为自己写的东西没生效。

## 验收场景

| # | 场景 | 判据 | 现状 |
|---|---|---|---|
| A1 | 子代理：改指令 → 保存 → 预览作废 | `node frontend/scripts/dom-check.mjs`（真界面交互）退出码 0；实测 `before=31519 → after=0` | ✅ 已通过 |
| A2 | 该断言真的会红 | 删掉 `saveAgentDef` 的作废句 → `after=31519` → 断言红；还原回 0 | ✅ 已通过 |
| A3 | 两侧口径一致（代码层） | `node src/toolPreview.test.mjs` 退出码 0（新增用例覆盖选中/保存/删除三入口） | ✅ 已通过 |
| A4 | 反查 5 方向 | 删任一入口的作废句 → 红并点名；还原后绿 | ✅ 已通过 |
| A5 | 全量门禁 | `pwsh ./check.ps1` 6 项全过、退出码 0 | ✅ 已通过 |

## 范围

- **改**：`frontend/src/App.jsx` 三处作废点（`saveAgentDef` / `removeMode` / `removeAgentDef`）；
  `frontend/src/toolPreview.test.mjs` 新增一致性用例；`frontend/scripts/dom-check.mjs` 新增
  真实交互验收（32 → 37 项）。
- **不改**：面板组件本身（它只渲染拿到的 data，不判新鲜度——那是 App 的职责）；
  不改后端的 `/api/prompt/preview`（它按已保存定义即时重算，行为正确）。

## 已知边界

- 「删除后作废」目前只有**静态断言**（`toolPreview.test.mjs`），没有 DOM 侧真实验收。
- DOM 侧验证必须在**有打开会话**的前提下做（预览端点需要 `cwd`）——
  `dom-check.mjs` 里已把这一点写成**显式前提断言**（读不到 system 就报红），
  而不是让它退化成恒真。这是本轮修断言时踩过的坑：第一版没有这个前提，
  在没有会话的环境里「保存后已作废」会恒真。

## 假设

- 无人在场，未就「先搬迁 agents 分区还是先修这个缺陷」征询；按「用户能直接看到错的先修」
  判断——陈旧 system 会让用户重复劳动，故本轮先修它，`agents` 分区搬迁（T004）顺延，
  理由已写进 `specs/009-settings-shell-split/tasks.md`。
