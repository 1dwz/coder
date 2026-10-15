# Bug: 结论卡的收尾判据也是假护栏——后端改字段名后结论卡会静默消失

**发现轮次**：长期目标「持续打磨前端」第 2 轮（2026-10-15）
**影响面**：`frontend/src/finishCard.js::isSuccessfulFinish` 与其测试
**优先级**：P2（与 `fake-guard-terminal-status.md` 同类；真漂移时用户可见症状更重——
**结论卡整张消失**，任务看起来像没交付）

## 复现（反向对照，已实测）

把后端成功结果的字段名改掉（模拟最普通的契约演进），再跑前端测试：

```powershell
# crates/app/src/finish.rs::execute 的成功分支
#   原：json!({ "ok": true, "finished": true, "summary": summary })
#   改：json!({ "ok": true, "completed": true, "summary": summary })
cd frontend; node src/finishCard.test.mjs
```

**实测结果：退出码 0，43 例全过**，其中「只有 ok 与 finished 双真才算成功结束」照旧 ok。
后端源码随即还原（`git diff` 为空）。

## 根因

`isSuccessfulFinish` 判的是**后端产出的两个字段名**：

```js
return v.ok === true && v.finished === true
```

函数注释里写着「判据必须与后端一致（`crates/app/src/agent/mod.rs::last_finish_summary`）：
那里同样要求两个字段同时为真」——**但这句话没有任何机械断言兜着**。
测试里那条用例只用手写的 JSON 字面量：

```js
assert.equal(isSuccessfulFinish('{"ok":true,"finished":true,"summary":"x"}'), true)
```

它断言的是「函数认得我自己写的那串 JSON」——**后端改名时它当然还是绿的**。
字段名出处的两处（`finish.rs::execute` 的 `json!({...})`、`agent/mod.rs::last_finish_summary`
的字段读取）都没被测试读过。

**为什么症状比上一处重**：`isSuccessfulFinish` 为假时，`ToolRow` 会把这次
`finish_task` 调用**回落成普通工具行**（`toolCards.jsx` 的分支），于是：
- 用户看不到结论卡，只看到一行「结束任务 ✓」+ 一大段原始 JSON（`summary` 里的 HTML 被当文本）；
- 而 `messageDecorate.js` 的「结论回声」折叠判据也引 `isSuccessfulFinish`，
  一并为假 → 同一段结论会在气泡里再渲染一遍（卡片没了、正文重复）。
即「一次真实收尾」在界面上表现为**既没卡、又重复**。

**排除过的方向**：
- 不是 JSON 解析问题——`parseJson` 与 `to_string_pretty`（带换行）都有用例覆盖且通过；
- 不是渲染分支写错——把判据喂成真值时卡片正常出现（既有用例覆盖）。

## 影响面

- 不污染数据：纯判据，DB 与后端行为不变。
- 同根因的其它路径：`messageDecorate.js::finishRounds` / `findConclusionEchoBlockIndexes`
  与 `finishCard.js::findCollapsibleLiveTextIndexes` **三处**都引 `isSuccessfulFinish`，
  因此这一处判据是「结论卡 + 结论回声折叠 + 过场正文折叠」三项功能的共同前置。
- 与 `fake-guard-terminal-status.md` 是**同一类**：前端副本 + 自称同口径的注释 + 手写字面量断言。

## 修复

在 `finishCard.test.mjs` 补两条**解析 Rust 源码**的断言：

1. **字段名真的由后端产出**：从 `finish.rs::execute` 的成功返回里取 `json!({...})` 形状，
   断言其中确有 `"ok": true` 与 `"finished": true`（解析不到即 FAIL）。
   再用该形状串回灌 `isSuccessfulFinish`，确保「字段名对了、判据也认」。
2. **后端侧判据同源**：从 `agent/mod.rs::last_finish_summary` 的函数体里断言它仍读
   `"finished"` / `"ok"` / `"summary"` 三个字段（前端与后端是同一判据的两份实现）。

另断言 `finish_goal` 的成功形状（带 `goal: true`）也判为成功——它是同一形状的第二个生产者。

回滚：单测试文件改动，`git revert` 即可。

## 验证

- 新断言：`cd frontend; node src/finishCard.test.mjs` → 45 例全过（新增 2 例）。
- **反向对照（两个方向，均实测变红）**：
  - A `finish.rs` 的 `"finished"` 改 `"completed"` → 「字段名必须真的由后端产出」红，退出码 1；
  - B `agent/mod.rs::last_finish_summary` 改读 `"completed"` → 「后端与前端判据一致」红，退出码 1。
  - 两次均确认后端源码与 HEAD 一致（`git diff --quiet`）。
- 原始复现步骤从「退出码 0」变成「退出码 1」。

### 验证结果（2026-10-15）

**结论：verified**

| 检查 | 命令 / 方式 | 结果 |
|---|---|---|
| 新断言 | `cd frontend; node src/finishCard.test.mjs` | 45 例全过（新增 2 例），退出码 0 |
| **反向对照 A** | `finish.rs` 的 `"finished"` 改 `"completed"` | 「字段名必须真的由后端产出」红，退出码 1 |
| **反向对照 B** | `agent/mod.rs::last_finish_summary` 改读 `"completed"` | 「后端与前端判据一致」红，退出码 1 |
| **原始复现步骤** | 改后端 + 跑前端测试（修复前退出码 0） | 现为**退出码 1** |
| 源码还原 | `git diff --quiet` 两次逐个复核 | 两文件均「与 HEAD 一致」 |
| 全套前端 | `cd frontend; npm test` | 退出码 0 |
| 门禁 | `pwsh ./check.ps1` | 6 项全过、失败 0 项、退出码 0 |

未验证项：无（纯测试改动，无运行期行为变化）。
