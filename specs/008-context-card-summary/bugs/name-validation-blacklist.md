# Bug: 定义名校验是黑名单，放行空格与中文——用户填完表单才被后端 400

**发现轮次**：长期目标「持续打磨前端」第 2 轮（2026-10-15）
**影响面**：`frontend/src/agentEditor.js::validateAgentName`、`modeEditor.js::validateModeName`
**优先级**：P1（**用户可见的功能缺陷**，不是缺护栏：前端说没问题、后端一律拒；
两个设置分区各有一条同类路径）

## 复现（真实服务，已实测）

在设置页「子代理」分区新建类型，名称填 `中文名`（或 `a b`、`a@b`）：
前端**放行**（不报错、保存按钮可点），点保存后后端返回 **400**。
模式分区同理（名称填 `中文模式`）。

命令行复现（真实服务 7610）：

```powershell
# 后端：一律 400
Invoke-WebRequest -Uri "http://127.0.0.1:7610/api/agents/中文名" -Method Put -SkipHttpErrorCheck `
  -ContentType 'application/json' -Body '{"cwd":"<工作区>","scope":"project","description":"x","instructions":"x"}'
# → HTTP 400
Invoke-WebRequest -Uri "http://127.0.0.1:7610/api/modes/中文模式" -Method Put -SkipHttpErrorCheck `
  -ContentType 'application/json' -Body '{"cwd":"<工作区>","scope":"project","description":"x"}'
# → HTTP 400
```

前端判定（修复前）：
```js
validateAgentName('中文名')   // → ''（放行！）
validateModeName('中文模式')  // → ''（放行！）
validateAgentName('a b')     // → ''（放行！）
```

## 根因

前端两处用**黑名单**（拒绝 `/ \ : * ? " < > |` 与换行），而后端两处用**白名单**：

```rust
// crates/app/src/agents.rs::valid_name 与 modes.rs::valid_name（字符集那一段逐字相同）
name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
```

黑名单只覆盖 ASCII 特殊字符，因此**空格、中文、`@#+()[]{}` 等一律漏过**。
而后端只收「字母数字与 `-` `_` `.`」——两者是集合的**补集关系**，不是边界差异。

更值得注意的是注释与实现**互相矛盾**：`agentEditor.js` 的注释写的是
「后端文件名约束（`agents::valid_name`：**字母数字与 - _ .**，≤64 字节，不得点开头）」——
那正是白名单语义，而下面的代码是黑名单。注释对、代码错，且没有任何测试发现。

**测试把错误行为固化了**（这才是它长期存在的原因）：
- `agentEditor.test.mjs:50` `for (const ok of ['db-migrator', 'my_agent.v2', '分析员'])` —— 把中文名列为**合法**；
- `modeEditor.test.mjs:61` `assert.equal(validateModeName('我的模式'), '')` —— 同上。

两条断言都只测「函数认得我写的这串」，与后端无关。

**排除过的方向**：
- 不是后端太严：白名单是有意的（名字会变成文件名 / 目录名 / URL 段，后端注释说明理由）；
- 不是前端文案问题：是**判定结果**不同，文案只是附带。

## 影响面

- 不污染数据：被拒的名字写不进磁盘。
- 同根因的其它路径：两处 validate 分别被两个设置分区的表单调用；
  `definitionNames.js::definitionNameConflict`（占用判定）不涉及字符集，不受影响。
- 用户可见后果：额外一次「填完表单 → 点保存 → 400」的往返；中文用户尤其容易撞上
  （想给类型起中文名是很自然的想法）。

## 修复

1. 把字符集与长度抽成**共用实现** `definitionNames.js::nameShapeError`
   （该模块已是「名字相关判据」的家，两分区共用）：
   - `NAME_CHARSET_RE = /^[A-Za-z0-9._-]*$/`（与后端白名单逐字对应）
   - `NAME_MAX_CHARS = 64`（后端 `name.len() <= 64`；白名单只允许 ASCII，故字符数 == 字节数）
   两个前端 validate 各自保留**有意差异**部分：子代理禁点开头、模式额外禁 `.` / `..`（目录名）。
2. 两处 validate 改为调用它，删掉黑名单。
3. 修正被错误固化的两条断言（中文名从「合法」移到「必须报错」）。
4. 补跨语言断言（解析 `agents.rs` / `modes.rs` 的 `valid_name`）：
   - 字符集表达式与长度上限与前端一致（解析不到即 FAIL）；
   - **双向**断言：白名单内通过、非白名单拒绝（含空格 / 中文 / `@`）；
   - 「有意差异」也钉住：模式侧后端**不**禁点开头，前端**不得**拦
     （防「顺手统一」把后端支持的名字挡在界面之外）。

回滚：三处源码 + 两处测试，`git revert` 即可。

## 验证

- 新断言：`node src/agentEditor.test.mjs` 15 例全过；`node src/modeEditor.test.mjs` 42 例全过。
- **前后端逐名对照**（真实服务，36 个名字，一次性探针，已删）：
  白名单内 4 个名字两侧都 200；中文 / 空格 / 各种符号 / `é` / emoji 等 32 个两侧都拒绝——
  **前端判定与后端响应全部一致**；两处有意差异（`.foo` / `.a.b`：子代理拒绝、模式放行）也一致。
- **反向对照（四方向，均实测变红、后端源码已还原）**：
  - A 后端 agents 字符集加 `@` → 跨语言断言红，退出码 1；
  - B 后端 modes 收紧禁点开头 → 「有意差异」断言红，退出码 1；
  - C 后端长度上限 64→32 → 「长度一致」断言红，退出码 1；
  - D 前端退回黑名单实现 → 白名单用例 + 跨语言断言同时红，退出码 1。
- 全套前端 `npm test` 退出码 0；`pwsh ./check.ps1` 6 项全过、退出码 0。
- 探针清理：`git status` 仅剩本轮正式改动；`.coder/{modes,agents}` 探针目录已删。

### 验证结果（2026-10-15）

**结论：verified**（含线上界面实测）

| 检查 | 命令 / 方式 | 结果 |
|---|---|---|
| 新断言 | `node src/agentEditor.test.mjs` / `node src/modeEditor.test.mjs` | 15 例 / 42 例全过，退出码 0 |
| **前后端逐名对照** | 真实服务 7610，36 个名字 + 2 个差异名（一次性探针，已删） | 前端判定与后端响应**全部一致**；白名单内 4 个两侧都 200，中文/空格/符号/`é`/emoji 两侧都拒；`.foo` 两侧一致（子代理拒、模式放行） |
| **反向对照 A** | 后端 agents 字符集加 `@` | 跨语言断言红，退出码 1 |
| **反向对照 B** | 后端 modes 收紧禁点开头 | 「有意差异」断言红，退出码 1 |
| **反向对照 C** | 后端长度上限 64→32 | 「长度一致」断言红，退出码 1 |
| **反向对照 D** | 前端退回黑名单实现 | 白名单用例 + 跨语言断言同时红，退出码 1 |
| **反向对照 E** | placeholder 退回建议「分析员」 | `uiCopy.test.mjs` 新用例红，退出码 1 |
| 后端源码还原 | `git diff --quiet crates/…` | 每次对照后均「与 HEAD 一致」 |
| **原始复现步骤（线上）** | Chromium → 设置 → 子代理 → 新建类型，输入 `中文名` / `a b` / `a@b` / `rust-helper` | 前三个**当场**提示「类型名只能包含字母、数字与 - _ .（后端会拒绝空格、中文等其它字符）」；`rust-helper` 无提示；零控制台错误 |
| 文案上线核对 | 同一浏览器读 DOM | placeholder = `db-migrator / sql-reviewer / rust-helper`；说明 = `只能用字母、数字与 - _ .（不支持中文与空格），不得以 . 开头` |
| 部署 | `build.ps1 -SkipFrontend` ×2 → 看门狗替换重启 | dist/target 均 22999040 B（19:42:56）；进程 19:42:58 起；`/api/health` = `ok`、`degraded_because=[]` |
| 全套前端 | `npm test` | 退出码 0 |
| 门禁 | `pwsh ./check.ps1` | 6 项全过、失败 0 项、退出码 0 |

未验证项：
- 模式分区的输入框提示**未逐一在浏览器里输入验证**（只验证了子代理分区；两处共用同一
  `nameShapeError` 与同一套断言，且模式侧跨语言断言已覆盖字符集）；
- 未在真实界面点「新建」提交一次合法名字（避免在本仓工作区留下探针定义文件）；
  提交路径的端到端由后端 400/200 断言与探针逐名对照覆盖。
