# Implementation Plan: MCP server 的 `whenUse` 适用场景提示

**Branch**: `002-mcp-when-use` | **Date**: 2026-10-13 | **Spec**: [`spec.md`](./spec.md)

**Input**: `specs/002-mcp-when-use/spec.md`

## Summary

在 `mcp.json` 的 server 条目上新增可选字段 `whenUse`（一句话「什么时候该连我」），把它渲染进首轮上下文的
「可按需加载的 MCP 服务器」段每一条目的末尾（`- 名称（传输）：提示`），使 `lazy` server 从「只有名字」
变成「有选型依据」；同一字段经 `GET /api/mcp/servers` 露出，并在设置页 MCP 卡片显示一行，让用户当场确认
字段拼写正确（字段闭集对未知键是静默忽略，没有可见反馈就只能猜）。

## Technical Context

**Language/Version**：Rust（edition 见 `Cargo.toml`；`crates/app` 单 crate 应用，axum 服务端）+ 前端
`frontend/`（Vite + React，JSX）。

**已确认的既有实现（本次要碰的点）**：

| 位置 | 现状 |
|---|---|
| `crates/app/src/mcp/mod.rs::McpServerConfig` | camelCase 反序列化；字段 `command/args/env/url/headers/enabled/lifecycle/request_timeout_ms/idle_timeout`；**无 `Default`**（测试从真实 JSON 构造） |
| `crates/app/src/mcp/mod.rs::loadable_servers()` | 返回 `Vec<(名称, 传输)>`，筛选 `enabled && !connected`，`sort()` 保证逐字节稳定 |
| `crates/app/src/mcp/mod.rs::status()` | 组装 `GET /api/mcp/servers` 的每项 JSON（`name/transport/lifecycle/enabled/source/status/error/tools`） |
| `crates/app/src/mcp/mod.rs::persist_config()` | 序列化**整份** `McpServerConfig` 写回来源文件（新字段只要参与序列化就保留） |
| `crates/app/src/system_prompt.rs::with_mcp_servers` | 渲染 `- {name}（{transport}）` + 段首三行指引；空清单提前返回 |
| `crates/app/src/agent/mod.rs::build_initial_context` | 两道门（`external_enabled` + `Pipeline::check("mcp_reconnect")`）后调 `with_mcp_servers` |
| `crates/app/src/text.rs::truncate_chars(s, max)` | 按**字符数**截断、`max-1` 字符 + `…`，UTF-8 安全（提示词预算类截断的唯一实现） |
| `crates/app/src/skills.rs::MAX_SKILL_DESC_CHARS = 200` | 同类上限的既有先例（域模块持常量、渲染层应用） |
| `frontend/src/settingsCards.jsx::McpCard` | 受控展示组件：`transport · lifecycle` / 状态 / 工具数 / 错误 / 动作按钮 |
| `frontend/src/styles.css` `.mcp-*` | 卡片样式区（`.mcp-error` / `.mcp-tools` 等，`font-size: 11px` 系） |

**构建与验证命令**：`cargo test -p app --bins`、`cargo clippy --workspace --all-targets`、
`pwsh ./check.ps1`（全门禁）、`cd frontend; npm test; npm run build`、`pwsh ./build.ps1`（构建部署）。

**真实数据与验收入口**：
- 配置：`<数据目录>/mcp.json`（`%APPDATA%\coder\mcp.json`）与 `<工作区>/.coder/mcp.json`。
- 预览：`GET /api/prompt/preview?kind=mode&cwd=<工作区>` 返回 `{system, context}`，与真实下发**同一条装配路径**。
- 前端：`http://127.0.0.1:7610` → 设置 → MCP 服务器。

**约束**：同一配置产出的上下文段必须**逐字节稳定**（上游 KV cache 前缀）；上下文段**按会话一次性注入并落库**
（`kind='context'`），改动只对新会话生效——这是既有设计，本次不挑战。

## 结构决策

| # | 决策 | 备选与否掉的理由 |
|---|---|---|
| D1 | 字段名 **`whenUse`**，`Option<String>` + `skip_serializing_if = "Option::is_none"`，**不设 serde alias** | 备选 `description` / `whenToUse` / 多别名兼容。用户已拍板 `whenUse`；别名会让「同时写两个以谁为准」变成又一条要文档化、要测的规则，收益接近零 |
| D2 | 空白归一是 `McpServerConfig::when_use_text()`（**唯一实现**，返回折叠空白后的字符串，无配置 = 空串）；长度截断在渲染层 `with_mcp_servers` 用 `text::truncate_chars`，上限常量 `mcp::MAX_WHEN_USE_CHARS = 200` | 备选：全在 `loadable_servers` 里截断 → API/UI 也拿到被截断的文本（悬停看不到全文）、且数据访问器背上了提示词预算口径；备选：归一在渲染层 → 与 API 侧两处各写一次空白处理 |
| D3 | `loadable_servers()` 改返回**三元组** `(名称, 传输, 提示)`；`with_mcp_servers` 收三元组（提示为空串时渲染成两元组形态） | 备选：新建结构体（多一个跨模块类型，为一个 200 字符的展示字段不划算）；备选：`with_mcp_servers` 加第二个入参（名称→提示的配对靠调用方维持，错位了不报错） |
| D4 | 清单**范围与排序不动**：仍 `enabled && !connected`、仍按名称排序 | 备选：只为 lazy 列提示。无收益：「未连接」的 eager（失败 / 手动断开）同样需要「该不该现在连它」的判断 |
| D5 | `status()` 新增 `whenUse`，**未配置返回空串**（字段恒在场） | 备选：`Option`（前端要判 `undefined`）或 `skip_serializing_if`（字段时隐时现，前端与脚本都要写两套判断） |
| D6 | 写回与对账**不改**：`persist_config` 自动保留新字段；`config_eq` 序列化比较自然把 `whenUse` 算进「变更」 | 备选：把 `whenUse` 排除在 `config_eq` 之外（改提示不重连）。那会开第二套「什么算配置变化」的判定，且以后再加展示字段必然漏一份——重连一次的代价远小于判据漂移 |
| D7 | 前端只在卡片加**一行展示**（`.mcp-when`：单行省略 + `title` 悬停全文），**不做编辑器** | 备选：加编辑框 → 需要 PUT 端点、写回、校验、脏值处理，远超本次需求（用户手写 `mcp.json`） |
| D8 | `mcp_reconnect` 的工具描述**不改** | 工具 schema 每请求固定注入，多一句就是每轮固定开销；指引已由上下文段自带（段首说明提示的用途） |

## 数据与契约

### 数据

- `McpServerConfig` 新增 `pub when_use: Option<String>`（JSON 键 `whenUse`）。**语义**：给模型看的选型提示；
  **不参与**连接、超时、生命周期决策。原始值经 `when_use_text()` 归一（空白折叠，空 = 空串）后供**两个**展示面
  （上下文段 / API）使用——同一实现，避免两处各写一份空白处理。
- 无数据库改动、无迁移、无新文件格式、无新环境变量。

### 契约

| 契约 | 变化 |
|---|---|
| `mcp.json` 字段闭集 | 新增可选字符串 `whenUse`（未写 / 空串 / 纯空白 = 未配置） |
| `GET /api/mcp/servers` | 每项新增 `whenUse: string`（`when_use_text()` 的结果；未配置 / 纯空白 = 空串）。**纯新增字段**，既有前端与脚本不受影响 |
| 首轮上下文段「可按需加载的 MCP 服务器」 | 条目行 `- {name}（{transport}）：{hint}`（hint 为空时退回 `- {name}（{transport}）`）；段首补一句「条目末尾的提示是它的适用场景」 |
| 提示进上下文的归一 | 空白折叠（换行 / 连续空白 → 单空格）→ 按字符数截断 200（补 `…`） |
| 写回 `mcp.json` | 键名保持 `whenUse`（camelCase），值原样 |

## 测试策略

**反向对照（每个新增/修改的断言都要做一次）**：改坏被测行为 → 确认断言真的变红 → 还原。
本项目出过多次假绿（断言在两种状态下都失败、断言的其实是别的东西），「写完就绿」不算验证。

| 层级 | 用例 | 覆盖的需求 | 反向对照做法 |
|---|---|---|---|
| Rust 单测 `mcp/tests.rs` | 现有 `按需清单只列未连接的已启用server` 更新为三元组 + 断言提示值 | FR-002/005 | 把 `when_use_text()` 换成恒空串 → 提示断言变红 |
| Rust 单测 `mcp/tests.rs` | 新增：空白 / 换行 / 缺省 → 空串；多行文本 → 折叠为单空格 | FR-002/004 | 去掉折叠逻辑 → 折叠断言变红 |
| Rust 单测 `mcp/tests.rs` | 现有 `set_enabled_按来源写回` 增补：写回文件里 `whenUse` 仍在 | FR-009 | 给字段加 `#[serde(skip)]` → 断言变红 |
| Rust 单测 `system_prompt.rs` | 现有 `mcp清单进上下文段且空清单不产生分段` 更新为三元组，断言 `- rea（stdio）：提示`、段首说明在场 | FR-003 | 渲染里去掉提示拼接 → 断言变红 |
| Rust 单测 `system_prompt.rs` | 新增：hint 为空不产生 `：` 尾巴；超长提示截断到 ≤200 字符且以 `…` 结尾 | FR-002/004 | 去掉 `truncate_chars` → 长度断言变红 |
| 前端静态断言 `catalogTab.test.mjs` | McpCard 里有 `whenUse` 的条件渲染（非空才渲染该行）与类名 | FR-007 | 把条件改成恒渲染 → 断言变红 |
| 浏览器实机 | 设置 → MCP 卡片显示提示行；未配置的条目没有该行 | SC-003 | —（人工断言，记录截图/文本） |
| 接口实机 | `GET /api/mcp/servers` 的 `whenUse`；`GET /api/prompt/preview` 的 context 段 | SC-001/002 | —（记录原始响应片段） |

**既有用例回归**：`agent/tests.rs` 里依赖 MCP 段的用例（`lazy-s` 对照 / 极简模式不得有段 / 只读模式不得有段）
必须仍全绿——它们证明「段的存在与否」没被这次改动破坏。

**全门禁**：`pwsh ./check.ps1` 退出码 0（含 clippy `-D warnings`）。

## 变更面清点（七类）

| 类别 | 要不要动 | 动哪里 |
|---|---|---|
| 后端 | 要 | `mcp/mod.rs`（字段 + 常量 + `when_use_text()` + `loadable_servers` + `status`）、`system_prompt.rs`（渲染 + 段首说明）、`agent/mod.rs`（调用点改三元组） |
| 前端 | 要 | `settingsCards.jsx::McpCard`（一行展示）、`styles.css`（`.mcp-when`） |
| 接口契约 | 要 | `GET /api/mcp/servers` 新增字段（向后兼容）；上下文段文本格式（模型侧） |
| 数据读写点 | 要（读） | `mcp.json` 解析新增键；写回（`persist_config`）自动携带——**不加代码**，但要有用例证明不丢 |
| 配置 | 要 | 本地真实 `mcp.json` 加 `whenUse` 示例（验收用；删键即回退）；文档里的字段闭集与示例 |
| 测试 | 要 | `mcp/tests.rs`、`system_prompt.rs`、`catalogTab.test.mjs` |
| 文档 | 要 | `docs/CONFIGURATION.md` §7.1（字段闭集 + 示例 + 语义）+ §7.3 行内提及、`.coder/rules/mcp配置字段.md`（字段清单）、`.coder/memory/mcp-config.md`（机制记录）、`docs/DESIGN-dynamic-mcp-plugin-lifecycle.md`（「按需加载」入口条目补一句） |

**回滚**：无迁移、无破坏性操作。回滚 = 回退提交；只回滚配置侧 = 删掉 `mcp.json` 里的 `whenUse` 键
（未配置即改动前行为）。

## Constitution Check

*设计后复查（对照 `.specify/memory/constitution.md`）*

| 条款 | 判定 | 依据 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | 字段语义、渲染格式、截断上限、清单口径都由代码与用例钉住；文档按实测更新 |
| II. 判据唯一 | 符合 | 空白归一只有 `when_use_text()`；截断只有 `text::truncate_chars`；上限只有 `mcp::MAX_WHEN_USE_CHARS`；清单筛选/排序不新增第二处判定 |
| III. 长期存活的资源必须有界 | 符合 | 不新增长期集合 / 后台循环 / 句柄；提示文本每次渲染有 200 字符上限（有界） |
| IV. 破坏性改动先确认回滚 | 符合 | 无迁移与删除；唯一触到用户数据的是给本地 `mcp.json` 加一个可选键，删键即回退 |
| V. 门禁改动必做反向对照 | 符合 | 上表每条断言都排了反向对照步骤，在 tasks 里逐条落成验证判据 |
| VI. 改动完整性 | 符合 | 变更面清单覆盖七类，含测试与文档 |
| VII. 验证分级如实标注 | 符合 | 交付说明分「已通过验证（附命令）」与「未验证（附原因）」两段 |

**Complexity Tracking**：无违背条款，不填。

## 端到端验证剧本（quickstart）

```powershell
# ① 后端单测（先跑受影响的，再跑全量）
cargo test -p app --bins mcp::        # MCP 相关
cargo test -p app --bins system_prompt::

# ② 前置：给真实配置加一条提示（项目级 or 全局，二选一）
#    在 %APPDATA%\coder\mcp.json 的某个 server 条目里加： "whenUse": "需要逆向已发布成品时"

# ③ 部署（前端改了必须先 npm run build，dist 是编译期内嵌的）
cd frontend; npm test; npm run build; cd ..
pwsh ./check.ps1 ; pwsh ./build.ps1

# ④ 等看门狗替换重启后，验接口（不依赖浏览器）
Invoke-RestMethod 'http://127.0.0.1:7610/api/mcp/servers' | ConvertTo-Json -Depth 6
#    → 该项出现 "whenUse": "需要逆向已发布成品时"；未配置的项是 ""

Invoke-RestMethod 'http://127.0.0.1:7610/api/prompt/preview?kind=mode&cwd=D:/MyFiles/workspace/rust/coder' |
  Select-Object -ExpandProperty context
#    → 「## 可按需加载的 MCP 服务器」段里出现 `- <名>（<传输>）：需要逆向已发布成品时`

# ⑤ 浏览器验收（前端为真实验收）
#    http://127.0.0.1:7610 → 设置 → MCP 服务器
#    → 该卡片多一行提示（单行省略、悬停看全文）；未配置的条目没有这一行
```

**通过判据**：④ 两处响应里都能看到提示原文；⑤ 卡片上能看到该行且未配置条目不出现空行；
`check.ps1` 退出码 0；新增/修改断言的反向对照记录齐全。
