# 特性规范：界面文案不得把 markdown 记号当正文

**特性目录**：`specs/010-ui-copy-markdown/`
**版本**：1.0.0 | **创建**：2026-10-15
**类型**：缺陷修复（短版 spec；详细记录见 `bugs/markdown-in-jsx-text.md`）

## 需求（一句话）

设置页里三处提示把 `**加粗**` 按 markdown 习惯写进了 JSX 文本，而 JSX 文本节点不解析 markdown，
用户看到的是**字面星号**；把记号改成本仓既有的 `<strong>` 写法，并把判据上收到界面文案守卫的唯一实现处。

## 验收场景

| # | 场景 | 判据 | 现状 |
|---|---|---|---|
| A1 | 设置页三处提示渲染后无字面 `**` | `cd frontend && node src/uiCopy.test.mjs` 退出码 0 | ✅ 已通过 |
| A2 | 判据真的会红 | 反向对照 4 方向（三处各自写回记号 + AST 失效）全部变红后还原 | ✅ 已通过 |
| A3 | 判据不漏（覆盖率） | 实测 33445 字符 JSXText，下限 30000，低于即红 | ✅ 已通过 |
| A4 | 全量门禁 | `pwsh ./check.ps1` 6 项全过、退出码 0 | ✅ 已通过 |
| A5 | 线上渲染侧证据 | `node frontend/scripts/dom-check.mjs http://127.0.0.1:7610/` 退出码 0 | ✅ 已通过 |

## 范围

- **改**：`frontend/src/{App.jsx,settingsPromptPreview.jsx,settingsToolPicker.jsx}` 三处文案；
  `frontend/src/uiCopy.test.mjs` 新增一条守卫用例（判据唯一实现处）。
- **不改**：`goalCard.test.mjs` 里那条单分区守卫——它覆盖的是文案**措辞**（分区级），
  与本次的**记号形态**（全仓级）是两回事，两者并存不重复（各扫各的判据）。
- **不动后端**。

## 已知边界

- 判据只扫 `.jsx`（JSXText 节点）；`.js` 里的模板串不是直接渲染的界面文本，不在范围内。
- `dom-check.mjs` 的渲染侧断言只覆盖「提问与目标」分区，另两处由源码侧用例把守。
