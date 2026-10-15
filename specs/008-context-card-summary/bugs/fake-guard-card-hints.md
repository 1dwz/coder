# Bug: 工具卡片形态也是假护栏——后端改 card 字面值/加新形态时前端测试不报错

**发现轮次**：长期目标「持续打磨前端」第 2 轮（2026-10-15）
**影响面**：`frontend/src/toolPresentation.test.mjs`（守护 `toolCards.jsx::CARD_HINTS`）
**优先级**：P2（与另外三处同类；真漂移时症状是「卡片形态不准」，不报错、不白屏）

## 复现（反向对照，已实测）

把后端卡片形态的字面值改掉（或新增一种），再跑前端测试：

```powershell
# crates/app/src/tools/presentation.rs 的 Card::label
#   A: Card::Read => "read"  改成  Card::Read => "reading"
#   B: 新增一种形态 Card::Chart => "chart"
cd frontend; node src/toolPresentation.test.mjs
```

**实测结果：两次都是退出码 0、4 例全过**。后端源码随即还原（`git diff` 为空）。

## 根因

测试声称守护「键名与后端字面值一致」，实现却是**把字面值清单抄在测试里**：

```js
t('CARD_HINTS 的键与后端 card_of 的字面值一致', () => {
  // 后端 card_of 产出的字面值集合（见 crates/app/src/tools/presentation.rs）
  for (const card of ['terminal', 'diff', 'search', 'read', 'generic']) {
    assert.match(src, new RegExp(`\\b${card}:`), `CARD_HINTS 缺少 ${card}`)
  }
})
```

它断言的是「`CARD_HINTS` 里有这五个键」——与后端源码无关。
而 `toolCards.jsx` 的注释明写「键是**后端** `presentation.rs::card_of` 发出的字面值（唯一来源）」，
即契约本应是跨语言的，测试却退化成同一份字面量的自我核对。

**为什么症状轻但仍要修**：`mergePresentation` 对未知 card 有兜底
（`if (!hint) return meta`，注释写明「绝不渲染坏卡片」），所以漂移不崩、不白屏——
只是**卡片形态不准**（该显示 diff 的显示成通用行），属于「慢慢变得不可信」那类。

## 影响面

- 不污染数据：纯展示形态选择。
- 同根因的其它路径：`CARD_HINTS` 是 `mergePresentation` 的唯一输入，
  `mergePresentation` 又是 `ToolRow` 形态判定的唯一入口，故仅此一处。
- 与另外三处假护栏（`fake-guard-terminal-status` / `finish-fields` / `thinking-tables`）
  同一形态：前端副本 + 自称「唯一来源在后端」的注释 + 手抄字面量断言。

## 修复

改为解析 `presentation.rs` 的 `Card::label` 函数体，取真实字面值集合，
与 `CARD_HINTS` 的键**双向**比对：

- **少一个**（后端有、前端没有）→ 会静默回落，必须红；
- **多一个**（前端有、后端不产出）→ 永不命中，也必须红；
- 解析失败即 FAIL（断言字面值数量下限），避免正则失配 → 空集合 → 循环零次 → 永远绿。

回滚：单测试文件改动，`git revert` 即可。

## 验证

**结论：verified**

| 检查 | 命令 / 方式 | 结果 |
|---|---|---|
| 新断言 | `cd frontend; node src/toolPresentation.test.mjs` | 4 例全过，退出码 0 |
| **反向对照 A** | 后端 `Card::Read` 字面值 `read`→`reading` | 红，退出码 1 |
| **反向对照 B** | 后端新增形态 `Card::Chart` | 红，退出码 1 |
| 源码还原 | `git diff --quiet crates/app/src/tools/presentation.rs` | 「与 HEAD 一致」 |
| 全套前端 | `npm test` | 退出码 0 |

未验证项：无（纯测试改动，无运行期行为变化）。
