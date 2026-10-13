# Feature Specification: MCP server 的 `whenUse` 适用场景提示（lazy 按需加载的选型依据）

**Feature Branch**: `002-mcp-when-use`

**Created**: 2026-10-13

**Status**: Implemented（2026-10-13；逐条判定见文末「收敛记录」）

**Input**: 用户需求：「修改 mcp 功能 添加 mcp.json whenuse 或者类似介绍字段 当mcp处于lazy模式可以指导ai连接mcp」；
澄清答复：字段名用 **`whenUse`**；该提示**除进模型上下文段外，还要在 `GET /api/mcp/servers` 与设置页 MCP 卡片上显示**。

## 背景（已查证的事实，非推测）

| 事实 | 查证方式 |
|---|---|
| `lazy` = 不自动连接（启动不连、任务开始也不连），工具不预先下发；模型取出它的**唯一入口**是首轮上下文的「可按需加载的 MCP 服务器」段 | `mcp/mod.rs::ensure_eager_connected` / `loadable_servers`、`agent/mod.rs::build_initial_context`、`.coder/rules/mcp配置字段.md` |
| 该段目前每行只有 `- 名称（传输）`，段首只说「需要它们的工具时调 `mcp_reconnect`」——**没有任何「什么时候需要」的信息** | `system_prompt.rs` 的 `with_mcp_servers`（渲染行 `format!("- {name}（{transport}）")`） |
| 配置字段闭集已文档化：`command` / `args` / `env` / `url` / `headers` / `enabled` / `lifecycle` / `requestTimeoutMs`（+ 兼容用 `idleTimeout`） | `docs/CONFIGURATION.md` §7.1、`.coder/rules/mcp配置字段.md` |
| 多写的键被**静默忽略**（字段闭集口径）：用户把字段名写错时没有任何报错 | `McpServerConfig` 的 `#[serde(rename_all = "camelCase")]` + `docs/CONFIGURATION.md` §7.1「只认这些，多写的键被静默忽略」 |
| 上下文段按**会话一次性注入并落库**（`kind='context'`），既有会话不会重写 | `agent/mod.rs::rebuild_messages_from_history`（`already_injected` 判据） |
| 配置变更对账走 `hot_reload::config_eq`（序列化后比较）；**新增字段天然参与比较** | `mcp/mod.rs::reconcile`、`hot_reload.rs::config_eq` |
| 写回（启用/禁用开关 → `persist_config`）序列化**整份** `McpServerConfig`，新字段只要参与序列化就会保留 | `mcp/mod.rs::persist_config` |
| 设置页 MCP 卡片目前只展示 `传输 · 生命周期` / 连接状态 / 工具数，**没有任何用户手写文本** | `frontend/src/settingsCards.jsx::McpCard` |

**核心矛盾（动机）**：`名称 + 传输` 不构成选型依据。本机已装载 5 个 MCP server（`browser` / `rea` /
`ida-pro-mcp` / `github` / `web`），名字本身不说「何时该用」；模型拿到的是「有个 `rea`」与当前任务，
只能靠猜——猜错要么错过能力（不知道它能干这个），要么白连一次（顶爆后续每轮上下文）。
配置作者（用户）**知道**每个 server 的适用场景，只是目前**没有地方写下来**。

## User Scenarios & Testing

### User Story 1 - 配置里的「何时该用」随上下文段送达模型 (Priority: P1)

我在 `mcp.json` 给 lazy server 写一句 `"whenUse": "需要逆向已发布成品（反编译 / 交叉引用 / 固件）时"`。
新会话发起任务时，模型在首轮上下文里看到这句话，据此判断「这个任务该不该加载 `rea`」，
需要时调 `mcp_reconnect(server="rea")` 连上，不需要就跳过——不必再靠名字猜。

**Why this priority**：这是需求本体。做完它 lazy 才有可用的选型依据；其余故事只是这条信息的可见性。

**Independent Test**：写一份带 `whenUse` 的项目级 `.coder/mcp.json` → 组装该工作区的首轮上下文
（`build_system_prompt` / `ContextBuilder::with_mcp_servers`）→ 断言该行含提示文本；
把 `whenUse` 从配置里删掉再组装 → 断言该行回到 `- 名称（传输）`（反向对照，证明提示来自配置）。

**Acceptance Scenarios**：

1. **Given** `.coder/mcp.json` 里 `ida-pro-mcp` 为 `enabled`、未连接、写了 `whenUse`，
   **When** 组装某新会话的首轮上下文，
   **Then** 「可按需加载的 MCP 服务器」段里该条目形如 `- ida-pro-mcp（stdio）：<提示原文>`，
   且段首说明「条目末尾的提示是它的适用场景，据此判断当前任务该不该加载」。
2. **Given** 某 server 没写 `whenUse`（或写成空串 / 纯空白），
   **When** 组装，**Then** 该条目仍是 `- 名称（传输）`：不得出现空的 `：` 尾巴、不得多出空行。
3. **Given** `whenUse` 里含换行或连续空白，
   **When** 组装，**Then** 折叠为单个空格——一条提示只占一行，不破坏列表结构。
4. **Given** `whenUse` 超过 200 字符，
   **When** 组装，**Then** 截断到 200 字符（含省略号）以内，且不得截出半个 UTF-8 字符。
5. **Given** 配置了 `whenUse` 但该 server **已连接**，
   **When** 组装，**Then** 它不出现在该段（沿用既有清单口径），提示随之不展示——不新增过滤规则。
6. **Given** 配置了 `whenUse` 但该 server `enabled: false`，
   **When** 组装，**Then** 它不出现在该段（既有口径），提示不展示。

---

### User Story 2 - 设置页能看到这条提示（写错字段名当场可发现） (Priority: P2)

我在「设置 → MCP 服务器」的卡片上看到自己写的 `whenUse`，因此能确认字段名拼对了、值被解析了。
字段写错时（`whenuse` / `when_to_use` / `whenUse` 写成对象）这段文本不会出现——这就是唯一的当场反馈。

**Why this priority**：字段闭集对多写的键**静默忽略**，没有可见反馈时用户只能靠翻文档猜；
但这条不改变模型侧行为，价值低于 P1。

**Independent Test**：造两个 server（一个带 `whenUse`、一个不带）→ `GET /api/mcp/servers` →
断言两者的 `whenUse` 分别是提示原文与空串；前端卡片组件对非空值渲染一行、空值不渲染该行。

**Acceptance Scenarios**：

1. **Given** 条目配了 `whenUse`，**When** `GET /api/mcp/servers`，
   **Then** 该项含 `whenUse` 字段，值为**空白归一后**的提示文本（与上下文段同一归一实现）；
   未配置 / 空串 / 纯空白 → 空串（**字段恒在场**，前端不必判 undefined）。
2. **Given** 打开设置页 MCP 分区且该 server 配了 `whenUse`，
   **When** 渲染卡片，**Then** 卡片上多出一行提示文本（单行、超出以省略号收尾、悬停可看全文）。
3. **Given** 未配置 `whenUse`，**When** 渲染卡片，
   **Then** 不出现该行（不留空行、不显示空标签）。
4. **Given** 该 server `enabled: false` 或未连接，**When** 渲染卡片，
   **Then** 提示照常显示——它是配置事实，与连接状态无关。

---

### User Story 3 - 改配置后无需重启即生效，且写回不丢字段 (Priority: P3)

我改掉 `whenUse` 保存文件，不重启进程：内存配置更新、API 立刻返回新值，**新会话**的上下文段用新提示。
设置页开关（启用 / 禁用）写回 `mcp.json` 时，我写的 `whenUse` 不能被抹掉。

**Why this priority**：完全复用既有热重载与写回路径，没有新机制；但它决定「改完要不要重启」的体验。

**Independent Test**：加载 `McpManager` → 只改文件里的 `whenUse` → `reload_if_changed()` 后断言内存值更新；
对带 `whenUse` 的条目调 `set_enabled` → 读回文件断言 `whenUse` 仍在、键名仍是 camelCase `whenUse`。

**Acceptance Scenarios**：

1. **Given** 进程在跑、某 server 已加载，**When** 只改它的 `whenUse` 并保存，
   **Then** ≤5 秒内（或 `POST /api/mcp/reload` 立即）内存配置更新，`GET /api/mcp/servers` 返回新值。
2. **Given** 通过设置页开关启用 / 禁用某个带 `whenUse` 的条目，
   **When** 读回它所在的 `mcp.json`，**Then** `whenUse` 原样保留（不被丢弃、不被改名为其它键）。
3. **Given** 某会话**已经注入过**上下文段（库里已有 `kind='context'` 的消息），
   **When** 改 `whenUse` 后继续该会话，**Then** 已注入的消息不被重写（与技能段同口径）；
   **新建会话**才显示新提示。
4. **Given** 交付完成，**When** 检查 `docs/CONFIGURATION.md` §7.1 与 `.coder/rules/mcp配置字段.md`，
   **Then** 两处都列出 `whenUse` 的语义与未配置时的行为（字段闭集与示例同步更新）。

---

### Edge Cases

- `whenUse` 写成非字符串（数字 / 对象 / 数组）：按既有口径，**整份 `mcp.json` 解析失败并被丢弃**
  （`read_config_file` 对任何字段类型错误都是这个行为）——本次**不新增**逐条容错，但要在文档里写明。
- `whenUse` 只有空白 / 是空串：等价于未配置（不留空尾巴）。
- 提示里含 `-` / `##` 等 Markdown 记号：原样注入（照抄用户写的字面值），只做空白折叠与长度截断。
- 同一份配置两次组装：段文本必须**逐字节一致**（排序口径不变，上游前缀缓存）。
- 只有 `whenUse` 没写的存量配置：组装结果与本次改动前**逐条目行一致**（唯一变化是段首多一句说明）。

## Requirements

### Functional Requirements

- **FR-001**: `mcp.json` 的每个 server 条目支持可选字符串键 **`whenUse`**（camelCase，与 `requestTimeoutMs`
  同风格）。语义：一句话说明「什么时候该连接这个 server」，写给模型做选型。
- **FR-002**: `whenUse` 缺省 / 空串 / 纯空白 **等价于未配置**；未配置时所有展示面与改动前的行为一致。
- **FR-003**: 「可按需加载的 MCP 服务器」段对每个条目追加提示，格式 `- 名称（传输）：提示`；
  段首补一句说明「条目末尾的提示是它的适用场景，据此判断当前任务该不该加载」。
- **FR-004**: 提示进上下文前做两道归一：**折叠空白**（换行 / 连续空白 → 单个空格）、
  **按字符数截断 200 上限**（超出补 `…`，UTF-8 安全）。截断上限是一处常量，不得散落。
- **FR-005**: 清单范围与排序**不变**：只列 `enabled` 且当前未连接的 server，按名称排序（逐字节稳定）。
- **FR-006**: `GET /api/mcp/servers` 每项新增 `whenUse` 字段（字符串；值为空白归一后的提示文本，
  未配置 / 空串 / 纯空白 → 空串；**字段恒在场**）。
- **FR-007**: 设置页 MCP 卡片在 `whenUse` 非空时多显示一行（单行省略 + `title` 悬停全文）；为空则不渲染该行。
- **FR-008**: 改 `whenUse` 后**无需重启**：经既有热重载（≤5 秒）或 `POST /api/mcp/reload` 更新内存配置；
  新会话的上下文段用新值（既有会话不重写已注入的上下文消息）。
- **FR-009**: 写回路径（`set_enabled` → `persist_config`）不得丢失 `whenUse`：字段参与序列化，键名保持 `whenUse`。
- **FR-010**: 用户可见文档同步：`docs/CONFIGURATION.md` §7.1 的字段闭集与示例、`.coder/rules/mcp配置字段.md`
  的字段清单、`.coder/memory/mcp-config.md` 的机制记录都要写入该字段。

### Key Entities

- **MCP server 配置条目**（`McpServerConfig`）：新增可选字段 `whenUse`（字符串）——纯展示 / 选型信息，
  不参与连接、超时、生命周期决策。
- **上下文段条目**（「可按需加载的 MCP 服务器」的一行）：`名称` + `传输` + `适用场景提示`（可缺省）。
- **API 条目**（`GET /api/mcp/servers` 的一项）：新增 `whenUse` 字符串字段（可为空串）。

## Success Criteria

### Measurable Outcomes

- **SC-001**: 在一份真实 `mcp.json` 上配 `whenUse` 后，新会话的上下文段里该行同时含名称、传输与提示原文
  （单测 + 预览接口双证）。
- **SC-002**: 未配 `whenUse` 时，上下文段的**条目行**与改动前逐字节一致（无残留标点、无空提示）。
- **SC-003**: 设置页 MCP 卡片能看到提示（浏览器实机断言），未配置的条目不多出空行。
- **SC-004**: `cargo test -p app --bins` 全绿、`cargo clippy --workspace --all-targets` 零警告、
  `pwsh ./check.ps1` 退出码 0。
- **SC-005**: 新增 / 修改的断言都有**反向对照记录**（把被测行为改坏 → 检查真的变红 → 还原）。

## 非目标

- **不接入** MCP 协议 `initialize` 返回的 server 自述 `instructions`（连接后才拿得到，与「未连接时怎么选」无关）。
- **不自动生成 / 翻译** `whenUse`；不提供界面上的字段编辑器（用户手写 `mcp.json`；设置页只**展示**）。
- **不改** `lazy` / `eager` 语义、不引入自动连接、不改 `mcp_reconnect` 的行为与 `server="*"` 语义。
- **不为 `whenUse` 开「变更不重连」快路径**：它参与既有 `config_eq` 序列化比较，改它 = 该条目判为 changed
  （`eager` 条目会重连一次，与改任何字段同一口径）。
- **不新增逐条容错**：`whenUse` 类型写错仍按既有口径让整份 `mcp.json` 解析失败并被丢弃。
- **不改** HTTP 插件（`plugins.json`）侧字段与卡片。
- **不把提示做成每轮重发的段**：仍随上下文段按会话一次性注入（既有口径）。

## Assumptions

- 「同一配置产出逐字节稳定」是硬约束（上游 KV cache 前缀）：排序与渲染都必须是确定性的。
- 200 字符上限够用（与技能描述上限 `MAX_SKILL_DESC_CHARS` 同值；一条提示本应是一句话）。
- 用户验证新字段走**新会话**（既有会话的上下文段已落库，不重写——这是既有设计的既定行为）。
- 提示文本会原样进入模型的上下文（用户自己的配置文件，与技能描述同一信任级别）。

## 收敛记录（2026-10-13）

**构建与部署**：`pwsh ./check.ps1` 退出码 0（6 项全过）；`pwsh ./build.ps1 -SkipFrontend` 产出
`dist\coder\coder.exe.new`（22,918,144 字节，20:47:25），看门狗替换并重启（进程 16440，ParentProcessId=11092，启动 20:47:27），
`.new` 已消费。**线上二进制含本轮源码**的判据不是哈希而是接口行为：`GET /api/mcp/servers` 返回 `whenUse` 字段。

### US1 验收场景 → 判定

| 场景 | 判定 | 证据 |
|---|---|---|
| 1. 条目形如 `- 名称（传输）：提示` + 段首说明用途 | 已达标 | `GET /api/prompt/preview?kind=mode&cwd=D:/MyFiles/workspace/rust/coder` 的 context 段实测含 `- github（http）：需要读写 GitHub 仓库（PR / issue / 代码与文件内容）时` 与段首「条目末尾的提示是它的**适用场景**」 |
| 2. 未配置 / 空串 / 纯空白 → `- 名称（传输）`，不留空尾巴 | 已达标 | `system_prompt.rs::mcp清单进上下文段且空清单不产生分段`（断言 `!ctx.contains("（http）：")`）；回滚实测中删键后该行为 `- github（http）` |
| 3. 换行 / 连续空白折叠为单空格 | 已达标 | `mcp/tests.rs::whenUse_归一与缺省`（`"  需要\n\n逆向\t时  "` → `"需要 逆向 时"`） |
| 4. 超 200 字符截断、UTF-8 安全 | 已达标 | `system_prompt.rs::mcp提示超长按上限截断`（251 字 → 截断后以 `…` 结尾且 ≤200） |
| 5. 已连接的 server 不出现（提示随之不展示） | 已达标 | `loadable_servers` 筛选口径未改；实机 `web`（eager/connected）在 API 里 `whenUse` 为空、不进段 |
| 6. `enabled: false` 不出现 | 已达标 | `按需清单只列未连接的已启用server` 用例保留 `off` 条目（带 whenUse）断言其不入选 |

### US2 验收场景 → 判定

| 场景 | 判定 | 证据 |
|---|---|---|
| 1. API 每项带 `whenUse`；未配置为**空串**（字段恒在场） | 已达标 | `GET /api/mcp/servers` 原始响应：`ahk`/`web` 为 `"whenUse":""`，其余为提示原文；`status每项带whenUse且未配置为空串` |
| 2. 设置页卡片显示提示行 | 已达标 | 浏览器实测（900/781px）：6 张卡片中 4 张有 `.mcp-when`，文本与配置一致，`title` 同文本 |
| 3. 未配置则不出该行 | 已达标 | 同一次实测：`ahk` / `web` 的 `.mcp-when` 为 `null`（DOM 不存在，非空行） |
| 4. 禁用 / 未连接时提示照常显示 | 已达标 | 实测 `github` / `ida-pro-mcp` / `rea` 均 `未连接，无工具` 且有提示；`ahk` 已禁用但**未配** whenUse 故无提示 |

### US3 验收场景 → 判定

| 场景 | 判定 | 证据 |
|---|---|---|
| 1. 只改 whenUse 经热重载生效（≤5 秒） | 已达标 | `.tmp/verify-hotreload.ps1`：改文件后**未调 reload 端点**，3.1 秒后 API 返回新值；还原亦自动生效 |
| 2. 写回不丢字段、键名仍 camelCase | 已达标 | `set_enabled_按来源写回` 断言写回文件含 `"whenUse": "需要逆向时"` |
| 3. 既有会话不重写已注入段；新会话才见新值 | 已达标（机制未改） | 上下文段按会话一次性注入（`rebuild_messages_from_history` 的 `already_injected`）；本次未触碰该路径，无回归 |
| 4. 文档同步 | 已达标 | `docs/CONFIGURATION.md` §7.1（字段闭集 + 示例 + 语义段）、§7.3 表格；`.coder/rules/mcp配置字段.md`（字段清单 + 排查第 6 条）；`.coder/memory/mcp-config.md`（新增「whenUse」节）；`docs/DESIGN-dynamic-mcp-plugin-lifecycle.md`；`.coder/rules/系统指令构建.md`；`docs/DESIGN-system-instruction.md` |

### 反向对照记录（宪法 V）

| # | 改坏什么 | 期望变红的断言 | 实际 |
|---|---|---|---|
| A | `when_use_text` 去掉空白折叠（改恒等返回） | `whenUse_归一与缺省`、`status每项带whenUse且未配置为空串` | **变红**（`left: "  需要\n\n逆向\t时  "`）→ 已还原并复绿 |
| B1 | 渲染层去掉 200 字符截断 | `mcp提示超长按上限截断` | **变红**（`截断必须带省略号`） |
| B2 | 渲染层完全不拼接提示 | 同上 + `mcp清单进上下文段…` | **变红**（条目行无 `：提示`）→ 已还原并复绿 |
| C | `status()` 去掉 `whenUse` 键 | `status每项带whenUse且未配置为空串` | **变红**（`API 与上下文段共用同一归一实现`）→ 已还原并复绿 |
| D | `reconcile` 恒判「未变」 | `只改whenUse经热重载即生效` | **变红**（内存未更新）+ 既有 `对账期间的配置变更不被指纹丢掉` 一并红 → 已还原并复绿 |
| E | 前端去掉 `s.whenUse &&` 条件渲染 | `catalogTab.test.mjs` 的「whenUse 必须条件渲染」 | **变红**（1 个用例失败）→ 已还原（19/19 通过） |
| F | 给字段加 `#[serde(skip)]` | `set_enabled_按来源写回` 的 whenUse 断言 | **变红**（写回 JSON 无该字段）→ 已还原并复绿 |

### 边界与错误路径

- **越界输入**：超长提示（251 字）→ 截断；含 `\n` / `\t` 的提示 → 折叠单空格（均有用例）。
- **缺依赖**：`whenUse` 未配置 / 空串 / 纯空白三种形态都有断言。
- **并发 / 重复调用**：本行为是纯读（渲染与序列化），无并发路径；同名条目去重沿用 `dedup_by_first`（技能清单与 MCP 清单共用一份实现）。
- **回滚**：`.tmp/verify-rollback.ps1` 实测「删键 → API 空串 + 条目无 `：` 尾巴 + 其它条目不受影响 → 还原」，
  且「去掉 `whenUse` 行后与插入前备份**逐字节一致**」。
- **前端窄屏**：900px 与 781px 两档实测文档无横向溢出（`docOverflow = 0`），长文本经 `nowrap + ellipsis` 单行（临时加长 60 组「——」后 `scrollWidth 1661 > clientWidth 425` 仍单行 18px 高，证明省略号生效；只改 DOM、随后还原）。

### 本次交付中的两处自我纠正（留痕）

1. **编辑工具在多字节边界错位写入**：一次 `edit_file` 把 `status()` 区域搅坏（`unwrap_or("eager")` 被截成 `"ea`，
   `"enabled"` 行混入新文本）。改用 `.tmp/fix-mcp-status.ps1` 按唯一锚点整段重写修复，
   并以「编译通过 + 六项门禁全绿」确认无损。
2. **插入脚本破坏排版**：首版把 `whenUse` 插在缩进之后，导致相邻 `idleTimeout` 行丢前导空格（JSON 仍合法）。
   已从备份还原，改为**整行插入**，并新增判据「去掉插入行后与备份逐字节一致」。

### 结论

spec 的 14 条验收场景全部达标（US1 六条、US2 四条、US3 四条），SC-001 ~ SC-005 全部满足；
无未达标项，无「未验证」项需要折叠。唯一附带说明：`.tmp/` 下的探针脚本与本轮截图属临时产物，提交前清理。

