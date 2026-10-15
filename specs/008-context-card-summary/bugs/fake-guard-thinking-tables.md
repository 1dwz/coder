# Bug: 思考等级表与发送格式表也是假护栏——后端改档位/格式时静默漂移

**发现轮次**：长期目标「持续打磨前端」第 2 轮（2026-10-15）
**影响面**：`frontend/src/settingsModel.js`（`THINKING_LEVELS` / `FORMAT_LABEL`）与其测试
**优先级**：P2（与 `fake-guard-terminal-status.md` / `fake-guard-finish-fields.md` 同类；
真漂移时用户可以**选到一个后端不认的档位 / 选不到后端支持的格式**）

## 复现（反向对照，已实测）

把后端权威顺序改掉（模拟档位调整），再跑前端测试：

```powershell
# crates/app/src/thinking/mod.rs 的 `pub const ALL: [Level; 7]` 加一个档位
cd frontend; node src/settingsModel.test.mjs
```

**实测结果：退出码 0，全部用例照旧通过**。后端源码随即还原（`git diff` 为空）。

## 根因

两处都是**手工副本 + 手写断言**：

| 前端副本 | 后端权威 | 声称 |
|---|---|---|
| `THINKING_LEVELS`（7 个字面量） | `thinking/mod.rs::Level::ALL`（注释写明「唯一权威顺序……界面下拉、收敛时的上下查找都由它派生」） | 注释写「与后端逐字一致」 |
| `FORMAT_LABEL` 的键（9 个） | `thinking::Format` 枚举（`#[serde(rename_all = "kebab-case")]`） | 注释写「键必须与后端 `thinking::Format` 的取值逐字一致」 |

而测试把 `THINKING_LEVELS` 直接当**输入**喂给被测函数（`levels: THINKING_LEVELS`），
`formats` 则是另写的一份 `['auto', 'openai', 'deepseek', 'zai']` 子集——
**没有任何一处读过后端源码**。后端改档位/格式时前端只会在运行期静默表现成
「下拉里少一项」或「选项被后端归一掉」，测试全绿。

**为什么值得修**：这两个表的顺序与取值都是**功能正确性**的一部分——
`clampLevel` 的「先向上找、再向下找」依赖 `Level::ALL` 的顺序；
`Format` 的字段名发错后端会「静默忽略」（枚举注释原话：用户以为设了，其实上游根本没看见）。

**排除过的方向**：不是渲染层问题（选项表由纯函数产出，全在 `settingsModel.js` 单点）；
不是后端未下发（后端 `GET /api/settings` 的 `thinking.levels` / `formats` 由本枚举派生）。

## 影响面

- 不污染数据：纯展示与提交载荷构造。
- 同根因的其它路径：`settingsModel.js` 的 `thinkingCapability` / `clampLevel` /
  `levelsToSpec` 三处逻辑都依赖 `THINKING_LEVELS` 的顺序与成员（本次一并被新断言覆盖）。
- 与另两处假护栏是**同一类**：前端副本 + 自称同口径的注释 + 手写字面量断言。
  本轮已修的同类共三处（终态集合、finish 字段名、思考表）。

## 修复

在 `settingsModel.test.mjs` 补两条**解析 Rust 源码**的断言：

1. **等级表逐字同序**：从 `Level::ALL` 取变体顺序（先读声明长度并断言数量相符），
   再从 `as_str` 取「变体 → 字符串」映射，拼出后端真实顺序与 `THINKING_LEVELS` 比对。
2. **格式键完全覆盖**：从 `enum Format` 取变体（**先剥掉注释行**——变体的 doc 里
   有 `thinking:` 这类词，不剥会误命中），按 `rename_all = "kebab-case"` 转成取值，
   断言前端**不多不少**：少一个选不到、多一个选了会被归一掉，两个方向都断言。

两条硬要求（缺一条就是新的假护栏，见 `.coder/memory/代码质量基线.md` 铁律 6）：
① 解析失败必须 FAIL（断言数量下限）；② 兜底值当成失败（这里体现为「多写也算错」）。
为此把 `FORMAT_LABEL` 从 `const` 改为 `export`（测试要读它，不另抄一份）。

回滚：两文件改动（`settingsModel.js` 只把一处 `const` 改 `export`），`git revert` 即可。

## 验证

- 新断言：`cd frontend; node src/settingsModel.test.mjs` → 全过。
- **反向对照（两个方向，均实测变红）**：
  - A 后端 `Level::ALL` 多一项 → 「等级表逐字同序」红，退出码 1；
  - B 后端 `Format` 删掉 `Qwen` 变体 → 「格式键完全覆盖」红，退出码 1。
  - 两次均确认后端源码与 HEAD 一致。
- 原始复现步骤从「退出码 0」变成「退出码 1」。

### 验证结果（2026-10-15）

**结论：verified**

| 检查 | 命令 / 方式 | 结果 |
|---|---|---|
| 新断言 | `cd frontend; node src/settingsModel.test.mjs` | 全过，退出码 0 |
| **反向对照 A** | 后端 `Level::ALL` 加一档 | 「等级表逐字同序」红，退出码 1 |
| **反向对照 B** | 后端 `Format` 删掉 `Qwen` 变体 | 「格式键完全覆盖」红，退出码 1 |
| **原始复现步骤** | 改后端 + 跑前端测试（修复前退出码 0） | 现为**退出码 1** |
| 源码还原 | `git diff --quiet crates/app/src/thinking/mod.rs` | 「与 HEAD 一致」 |
| 全套前端 | `cd frontend; npm test` | 退出码 0 |
| 门禁 | `pwsh ./check.ps1` | 6 项全过、失败 0 项、退出码 0 |

未验证项：无（纯测试改动 + 一处 `const`→`export`，无运行期行为变化）。
