# Bug: 三个内置工具卡显示裸英文名，两个连「调了什么」都看不到

**发现轮次**：长期目标「持续打磨前端」第 1 轮（2026-10-15）
**影响面**：前端工具卡（`frontend/src/toolCards.jsx::TOOL_META`）
**优先级**：P2（不丢数据；但用户看不懂这一行是什么，且 `use_command` / `mcp_reconnect` 连参数都不可见）

## 复现

1. 让一个任务调用 `search_code` / `use_command` / `mcp_reconnect`（本会话里三者都有真实调用）。
2. 看工具行：
   - 实测（浏览器，真实服务 7610，会话 `e6559724-20261015-183458248-0002`，134 个工具行）：
     标签为英文的恰有三个：`search_code`、`use_command`、`mcp_reconnect`；
     其余全部是中文（`读取文件` / `运行命令` / `编辑文件` / `派发子代理` …）。
   - `search_code` 行：`search_code  setInterval  ✓ 运行成功 · 2s`（标签英文，摘要正确）
   - `use_command` 行：`use_command  ✓ 运行成功 · 1s`（**标签与摘要都是空的**）
   - `mcp_reconnect` 行：`mcp_reconnect  ✓ 运行成功 · 1s`（同上）

预期：与其余内置工具一致，给出中文标签与单行摘要（即「这个工具做了什么」）。
实际：显示后端工具名原文；`use_command` / `mcp_reconnect` 连参数摘要都没有——
用户看不到「加载了哪条命令」「连了哪个 server」。

## 根因

`frontend/src/toolCards.jsx::TOOL_META` 缺三个内置工具的条目：

| 工具 | 后端 `card_of` 的形态 | `TOOL_META` | 结果 |
|---|---|---|---|
| `search_code` | `Card::Search` | **缺** | 标签回落后端名；`key` 缺失 → 摘要取 `args[undefined]` → 空 |
| `use_command` | `Card::Generic` | **缺** | 标签回落后端名；`key` 缺失 → 摘要空 |
| `mcp_reconnect` | `Card::Generic` | **缺** | 标签回落后端名；`key` 缺失 → 摘要空 |
| `get_goal_status` | `Card::Generic` | **键名写错**（写成 `goal_status`） | 实际同上前三项 |

证据：
- 后端 `card_of`（`crates/app/src/tools/presentation.rs:45`）明确列了 `"search_code" => Card::Search`；
- `GET /api/tools` 的 19 个内置工具名里，`search_code` / `use_command` / `mcp_reconnect` /
  `get_goal_status` 四个在 `TOOL_META` 里都找不到（或键名不同）；
- `TOOL_META` 的注释本身写的是「**新增内置工具时只需在此处加一行元数据**」——
  即这里就是那处「加一行」的登记点，只是漏登了。

**为什么会静默漂移**：`ToolRow` 对 `TOOL_META` 缺项有**兜底**（回落后端名原文），
所以漏登不会报错、不会崩，只是显示成英文。而 `mergePresentation` 只在
`CARD_HINTS[card]` 命中时才覆盖形态：三者的 `card` 是 `search` / `generic`，
`search` 的 hint 有 icon/kind/key（`key: 'pattern'`），但**中文标签**在任何路径下都不会被补上
（`CARD_HINTS` 的注释写明「`card` 描述的是形态，不是名字」）。

**排除过的方向**：
- 不是 `presentation` 没下发——`search_code` 的形态（放大镜图标、`pattern` 摘要）已生效，
  只有标签缺；
- 不是后端没登记工具——`GET /api/tools` 19 项里三者都在；
- 不是渲染层坏了——同一批 134 行里其余 131 行标签正常。

## 影响面

- 同根因的其它路径：`TOOL_META` 是工具行**中文标签**的唯一来源，
  `TaskPanel`（任务监控）另有一套 `TASK_STATUS`，不受影响。
- 数据未污染：纯展示，DB 与后端行为都不变。
- 四个缺项里 `get_goal_status` 只在 goal 轮出现，本轮会话未触发，因此线上未观测到；
  但它与前三者是同一处漏登，一并补。

## 修复

在 `TOOL_META` 补四行（`search_code` 用 `Card::Search` 同一形态：`key: 'pattern'`；
另三个按各自参数键取摘要），并把 `goal_status` 的错键改为 `get_goal_status`：

- `search_code`：`key: 'pattern'`（与 `CARD_HINTS.search` 同源）——摘要显示搜了什么；
- `use_command`：`key: 'name'`，`prefix: '命令'` ——摘要显示加载了哪条命令；
- `mcp_reconnect`：`key: 'server'`，`prefix: 'server'` ——摘要显示连了哪个 server；
- `get_goal_status`：无参数，`kind: undefined`（不显示摘要）。

为什么用 `prefix` 而不是改 `kind`：`kind: 'name'` 的渲染是「前缀：值」（见
`toolCards.jsx` 的 `meta.kind === 'name'` 分支），与 `use_skill` 的「技能：xxx」一致。

回滚：单文件改动，`git revert` 即可。

## 验证

- 新增 `crates/app/src/tools/tests.rs` 的守卫（后端侧列出全部内置工具名，
  前端侧断言每个名字在 `TOOL_META` 里有条目或显式声明「不需要」）——**跨语言契约**，
  与 `goalContract.test.mjs` 同一手法。为此把内置工具名清单暴露成一个可读的来源。
- 线上实测（浏览器，真实服务 7610）：三个工具行的标签应为中文、摘要非空。
- 反向对照：把补上的 `search_code` 一行删掉 → 新用例变红。
