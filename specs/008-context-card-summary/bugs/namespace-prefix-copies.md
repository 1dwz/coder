# Bug: 命名空间前缀的副本与「测试从未执行」

**发现轮次**：长期目标「持续打磨前端」第 3 轮（2026-10-15）
**影响面**：前端 3 处前缀副本（`toolsCatalog.js` / `modeEditor.js` / `toolPreview.js`）
+ `modeEditor.test.mjs` 的用例注册位置
**优先级**：P2（前者是缺护栏，后者让两条既有用例从未生效）

## 复现

### A. 前缀副本无跨语言护栏（假护栏）

把后端命名空间前缀改掉（模拟最普通的演进），再跑前端测试：

```powershell
# crates/app/src/mcp/mod.rs:      pub const TOOL_PREFIX: &str = "mcp__";
#                          改成 → "mcpns__"
# crates/app/src/plugins/mod.rs:  pub const TOOL_PREFIX: &str = "ex__";
#                          改成 → "ext__"
cd frontend; node src/toolPreview.test.mjs; node src/catalogTab.test.mjs
```

**实测结果：三处前端测试（toolPreview / catalogTab / modeEditor）全部退出码 0**。
后端源码随即还原（`git diff` 为空）。

原因：`toolPreview.test.mjs` 那条「外部来源前缀与后端 TOOL_PREFIX 同值」把自己抄的
`[['mcp__','mcp'],['ex__','plugin']]` 与 `toolPreview.js` 里的**同一份字面量**
做 `deepEqual`——断言的是「我认得我写的这串」，与后端无关。

### B. 两条既有用例从未执行（更隐蔽）

`modeEditor.test.mjs` 的执行器（`let failed = 0` … `process.exit(...)`）位于文件**中间**
（原 L464–475），而 `modesPayloadRows` 的两条用例写在它**之后**（L477 起）。
Node 顺序执行到 `process.exit` 就结束了——**那两条用例从来没跑过**，
而输出照旧打印「全部 42 个用例通过」。

本轮的验证：把执行器搬到末尾后，用例数从 **42 变成 45**（多出的 3 条 = 2 条既有 +
1 条本轮新增），且全部通过。

## 根因

### A
三处各写一份前缀字面量（副本），且测试用字面量自证：

| 文件 | 用途 | 原写法 |
|---|---|---|
| `toolsCatalog.js` | 分组时剥前缀取提供方 | `kind === 'mcp' ? 'mcp__' : 'ex__'` |
| `modeEditor.js` | 白名单项分类 / 通配判据 | `n.startsWith('mcp__') \|\| n.startsWith('ex__')` |
| `toolPreview.js` | 来源前缀表 | `[['mcp__','mcp'],['ex__','plugin']]` |

后端注释里的硬约束（两处 `TOOL_PREFIX` 互不重叠，否则工具名撞名、上游 400）没有任何
机械断言兜着。真漂移的症状：界面写进白名单的 `mcp__github__*` 被后端 400；
或工具全名解析不出提供方（分组全部落进「（未知来源）」）。

### B
`process.exit` 是**提前结束点**：任何写在它之后的 `t(...)` 只注册不执行。
`cases` 数组照旧被打印成总数，所以输出看起来完全正常——属于「测试文件自己骗自己」。

## 影响面

- 不污染数据：A 是判据副本，B 是测试自身。
- B 的具体影响：`modesPayloadRows` 的两条用例（「生效清单 + 被覆盖的那一层都要列出」
  与「缺 covered 字段不炸」）**长期为空**——该函数若回归，没有任何护栏。
  本轮已修复并确认它们在跑。
- 同根因的其它路径：全仓其它 `.test.mjs` 是否有同样的「用例写在执行器之后」？
  本轮用一个机械断言把守卫钉在 `modeEditor.test.mjs` 自己身上（见下），
  并对全部 58 个测试文件做了一次静态扫描（结论：只有这一个文件如此）。

## 修复

### A
1. 前缀的唯一实现收敛到 `toolsCatalog.js`（**零 import 的叶子模块**，是依赖链最底层）：
   `EXTERNAL_TOOL_PREFIXES` / `EXTERNAL_PREFIXES` / `EXTERNAL_TOOL_SEPARATOR` /
   `isExternalToolName(name)` / `prefixOfKind(kind)`；
2. `modeEditor.js` 与 `toolPreview.js` 改为**引用**（`toolPreview` 转出同一份表，
   不再自己写一份）；
3. 补跨语言断言（`toolPreview.test.mjs`）：解析 `mcp/mod.rs` / `plugins/mod.rs` 的
   `TOOL_PREFIX` 与 `TOOL_SEPARATOR`、`restriction.rs` 的 `WILDCARD_SUFFIX`，
   与前端逐字比对；并断言「两前缀不相同」（后端注释里的硬约束）；解析失败即 FAIL。
4. 补「副本不许长回来」断言（`modeEditor.test.mjs`）：剥注释后，
   `modeEditor.js` / `toolPreview.js` 里不得再出现 `'mcp__'` / `'ex__'` 字面量。

### B
把执行器块移到文件末尾，并复核「执行器之后不再有 `t(` 注册」（迁移脚本内断言）。

回滚：`git revert` 即可（源码与测试同一次提交）。

## 验证

**结论：verified**

| 检查 | 命令 / 方式 | 结果 |
|---|---|---|
| **B 的修复** | `node src/modeEditor.test.mjs` | 用例数 **42 → 45**（多出 2 条既有 + 1 条新增），全过、退出码 0 |
| 新断言（跨语言） | `node src/toolPreview.test.mjs` | 13 例全过（含前缀/分隔符/通配后缀三条跨语言） |
| 新断言（防副本） | `node src/modeEditor.test.mjs` | 45 例全过 |
| **反向对照 A（前缀）** | 后端 `mcp__`→`mcpns__` | `toolPreview` 跨语言断言红，退出码 1 |
| **反向对照 B（前缀）** | 后端 `ex__`→`ext__` | 同上红，退出码 1 |
| **反向对照 C（后缀）** | 后端 `WILDCARD_SUFFIX` `*`→`#` | 「通配后缀同字符」红，退出码 1 |
| **反向对照 D（副本复活）** | 把前缀字面量放回 `modeEditor.js` | 「只有一份字面量」红并点名文件，退出码 1 |
| 后端源码还原 | `git diff --quiet` 三文件 | 均「与 HEAD 一致」 |
| 全套前端 | `npm test` | 退出码 0 |
| 门禁 | `pwsh ./check.ps1` | 6 项全过、失败 0 项、退出码 0 |

未验证项：
- 未在浏览器里实测「白名单填 `mcp__github__*` 后保存」的端到端（后端未改，
  前端判据与后端 `wildcard_prefix` 的一致性由跨语言断言 + 既有 `modeEditor` 用例覆盖）；
- 未验证 `EXTERNAL_TOOL_SEPARATOR` 改动时除 `toolPreview` 外是否还有别的前端消费点
  （`grep` 结论：`'__'` 仅 `toolsCatalog.js` 一处使用）。
