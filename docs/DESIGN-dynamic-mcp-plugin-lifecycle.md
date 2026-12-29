# 动态 MCP 与 HTTP 插件生命周期及工具 Schema 缓存设计

> 时效说明：本文的**缓存与生命周期语义仍有效**，但「一个 run 内工具集合全冻结」那条已被推翻
> （见「并发边界」）。热重载与生效方式的权威口径在 `.coder/rules/mcp配置字段.md` 与
> `.coder/rules/系统指令构建.md`；配置字段闭集不在本文重复。

## 目标

Coder 支持在运行期间启用、停用、重连、添加、编辑和删除 HTTP 插件，并支持 MCP server 的运行时启停与重连。工具集合变化时允许一次缓存前缀损失；工具集合稳定时复用同一份最终 `tools` schema，避免每轮重复构造 schema。

本设计的核心原则是：

- **工具变化才换 schema**：MCP/plugin 的工具名称、描述或参数 schema 变化时生成新快照。
- **稳定期间复用**：工具集合没有变化时复用 `Arc<Vec<ToolSchema>>`（`ToolSchemaCache` 是单槽缓存，键含完整工具定义）。
- **能力边界按轮重定**：每个工具轮开头比对一次「外部可改的边界」，变了就就地重建下发集合、从本轮起生效；未变化时复用旧 `Arc`。旧版本承诺的「整轮冻结」已被推翻，理由见「并发边界」。
- **同一轮内下发侧与执行侧同源**：本轮解析出的 `(工具策略, 运行模式)` 同时用于下发集合与执行期拒绝，不得各自解析一次。
- **缓存不等于上游 KV 缓存**：本地缓存只减少 Rust 侧 schema 构造；上游 prompt/KV cache 是否命中仍由 LLM 网关决定。工具变化可能使上游前缀从变化点重新建立。

## 请求与缓存边界

LLM 请求由以下序列组成：

```text
system + tools + messages
```

`tools` 字段不进入 system 文本，而是作为请求字段发送。新增或删除 MCP/plugin 工具会改变 `tools` 的 token 序列，可能影响上游前缀缓存；但 system 和更早的公共前缀仍可能命中。工具集合稳定后，后续请求可以重新形成稳定前缀。

本地 `ToolSchemaCache` 不缓存完整 HTTP 请求，也不缓存 provider 返回结果。它只缓存最终的 function schema，并在每次 LLM 调用时继续按现有流程序列化请求。这保持了现有取消、重试、上下文压缩和会话粘性语义不变。

## 工具快照

最终 schema 由以下来源按固定顺序装配（`engine::agent::build_tool_defs` 是唯一装配点）：

1. 内置工具；
2. 已连接 MCP server 的工具；
3. 已连接 HTTP 插件的工具；
4. 条件性内置工具（`use_skill` / `use_command` / `mcp_reconnect` / `todo_write` / `finish_task`，由 `tools::assembly::append_conditional_defs` 并入）；`engine/agent/tool_assembly.rs` 在装配期另追加 goal 工具（`append_goal_defs`）、队友工具（`append_subagent_defs`）、定位工具（`append_locate_defs`）并给队友会话裁剪 `ask_user_question`（`drop_ask_def_for_subagent`）；
5. 进缓存前过两道门禁：`tools::assembly::apply_pipeline`（工作区只读回退：工作区目录不存在时剔除写类工具）与 `apply_role_policy`（角色 `groups` 能力组裁剪）；`build_tool_defs` 另做 locate 子会话的工具集裁剪。旧版曾另有 `apply_tool_policy` 按本工作区 `.coder/tools.json` 收窄，**该机制已于 2026-10-08 删除**。

**必须先排序再去重**（按 `name`，保留首次出现）：外部工具可能与内置或追加项同名，重复 name 会让上游以 400 `the tool name is invalid or duplicated` 拒收**整个请求**。排序同时使「保留哪一个」与调用方传入顺序无关（确定性输出），MCP server 连接完成顺序不同不会产生无意义的 schema 顺序变化。

缓存 key 包含完整工具定义（名称、描述、参数 schema）以及技能名称与命令名称。

实现文件：

- `crates/app/src/tools/catalog.rs`：跨 run 的最终 schema 缓存（`ToolSchemaCache`、`group_of`）；两道进缓存前的闸门在 `tools/assembly.rs`（`apply_pipeline` / `apply_role_policy`），由 `engine/agent/tool_assembly.rs` 调用；
- `crates/app/src/platform/state.rs`：共享 `ToolSchemaCache`；
- `crates/app/src/engine/agent/tool_assembly.rs`：`build_round_tools` 每轮装配并取缓存；`CapabilitySnapshot`（`workspace_exists` + `mcp_revision` + `plugins_revision`；`of()` 只调 `dir_exists` 与两个代次，不读盘不解析）判定边界是否变化；
- `crates/app/src/boot/mod.rs`：`mcp.json` / `plugins.json` 的指纹周期热重载任务在此拉起（`watch.rs` 里每约 5 秒一轮，改配置无需重启）；要立即生效用 `POST /api/mcp/reload` / `POST /api/plugins/reload`；
- `crates/app/src/integrations/mcp/mod.rs`、`crates/app/src/integrations/plugins/mod.rs`：提供当前已连接工具定义，连接/断开后的下一次快照自动变化。

## 生命周期语义

### HTTP 插件

已有 API：

```text
POST   /api/plugins/servers                 新增或编辑
DELETE /api/plugins/servers/:name           删除
POST   /api/plugins/servers/:name/reconnect 重连并重新获取 manifest
POST   /api/plugins/servers/:name/stop      断开
POST   /api/plugins/servers/:name/enabled   启用或禁用
```

规则：

- 只有 `connected` 插件的 manifest 工具进入 tools schema；
- 新增、编辑、改名、删除、stop、enabled=false 和 manifest 变化都会影响下一次快照；
- 删除或 stop 后，正在跑的 run 如果调用旧工具，会得到「未连接或已断开」的结构化结果（而不是崩溃或静默挂起）；
- 配置文件采用原子写入，避免半截 JSON 破坏下次启动。

### MCP

当前 API：

```text
GET  /api/mcp/servers
POST /api/mcp/reload
POST /api/mcp/servers/:name/reconnect
POST /api/mcp/servers/:name/stop
POST /api/mcp/servers/:name/enabled
```

MCP 当前支持运行时启停和重连；MCP server 的新增、编辑、删除仍以 `mcp.json` 配置为准（改文件由指纹热重载任务发现，无需重启），当前版本没有对应 CRUD API。以后增加 CRUD 时，应沿用插件语义：配置变更先使旧工具失效，迟到的连接结果不得重新发布旧工具。

#### 按需加载（`lifecycle: "lazy"`，2026-10-11 改语义）

工具 schema 只有在 server **连接之后**才存在（要先握手 + `tools/list`），因此「没连上就不下发」
是机械事实；本条要落实的是**什么时候才连**：

- `eager`（缺省）：启动连接，工具恒在下发集合里；任务开始时对**失败的 eager** 重试一次
  （`ensure_eager_connected`）。
- `lazy`（按需）：**不自动连接**——启动不连、任务开始也不连，工具不预先下发。只由显式请求触发：
  模型调 `mcp_reconnect(server=名)`，或设置页「重连」/「启用」。
- 入口：系统提示 `<capabilities>` 段的「可按需加载的 MCP 服务器」列出「已启用且当前未连接」的 server
  （`McpManager::loadable_servers`），每条带配置里的 `whenUse` 提示（`- 名称（传输）：适合什么场景`）
  ——工具 schema 不在场时，这句话是模型判断「要不要加载它」的**唯一依据**。两道门都过才注入——
  `mcp_reconnect` 经 `Pipeline` 判定可用，且角色 `ToolPolicy` 允许它（旧说法「`external` 为真」已随
  单系统改造删除）。
- 生效时机：连接成功 → `McpManager::revision` +1 → `CapabilitySnapshot` 在**下一个工具轮**
  比较出差异 → 重建下发集合 → 新工具从该轮起可用。断开/禁用同理（工具消失）。
- `mcp_reconnect(server="*")` 只重连**已连接**的（刷新工具），不加载未连接的：一次调用把
  全部 server 拉起来会瞬间把上下文顶爆，正是本设计要避免的事。

动因（实测）：本机 5 个 server、394 个工具、约 63 万字节 schema ≈ **21 万 token/请求**固定开销，
其中多数与当前任务无关。宿主判不了「这个任务要不要 IDA」——工具 schema 是模型据以决策的输入，
判断权只能交给看到任务的模型，连接权交给一次可验证的显式工具调用。

## 并发边界

工具 schema 在**一次 LLM 请求**内不刷新：同一次请求下发的 `tools` 与执行期的拒绝判据必须来自同一份解析结果，否则会出现「工具在下发里、却被执行侧拒」的自相矛盾。

但能力边界**在工具轮边界上会变**——旧版写的「整轮冻结」已被推翻。旧理由（「避免同一 run 的前后请求看到不同工具集合」）站不住：工具限制（无论旧的项目级开关还是今天的模式定义）是**行为护栏**，用户看到 AI 正在跑命令时去关掉它，期望的是立刻止血；整轮冻结会让关闭动作在本任务内完全无效，那是护栏最糟的失效方式——「用户以为已经关掉了」。而所谓「分裂」的代价极小：执行侧会给出拒绝理由与当前可用清单，模型据此换方案即可。

生效边界因此是：

```text
管理 API / 配置文件修改 → 下一次工具轮重建下发集合（边界未变时复用旧 Arc）
```

正在执行的连接任务与删除/编辑同时发生时，管理器应进一步使用 generation 检查迟到结果；在当前实现中，新增缓存不会改变既有连接状态机，因此该改进应作为后续并发加固项单独验证。

## 测试验收标准

最低验收标准：

1. 相同工具定义只返回同一个 `Arc` 快照；
2. 新增或删除一个工具返回新快照；
3. 描述或参数 schema 改变也返回新快照；
4. 工具排序不同但集合定义相同时仍复用快照；
5. 能力边界未变时同一 run 内复用快照，边界变了则本轮重建；
6. 新 run 能看到最新 MCP/plugin 工具；
7. MCP/plugin 的普通调用、重试、压缩和取消行为不变；
8. 外部工具与追加项撞名时全名不重复（否则整个请求被上游 400 拒收）。

`tools::catalog::tests`（10 条）覆盖快照复用 / 刷新 / 去重 / 全名解析 / `get_or_build` 不自行追加条件工具；`tools::pipeline::tests`（7 条）覆盖只读过滤与内置工具分类。**3 与 4 没有独立用例**，只被「完整定义参与缓存键」这一实现细节间接保证——别把它当已验证性质；要改缓存键时先补这两条。（旧说法「两道闸门各自的行为：白名单收窄…」指的是已删除的 `apply_tool_policy`，现无此机制。）

交付前执行：

```powershell
cargo test -p app --lib
cargo clippy --workspace --all-targets
pwsh ./build.ps1 -SkipFrontend
```

真实验收建议使用本地 HTTP mock plugin：连续执行多轮对话，记录上游返回的 `cache_read_tokens`；然后新增/删除 MCP 或插件工具，确认变化主要发生在变更轮，后续稳定工具集合能够重新出现缓存读取。测试结束后删除临时插件并确认 `GET /api/tools` 不残留旧工具。

## 运维建议

- 偶尔新增或删除 MCP/plugin 工具：命中损失通常只集中在变更后的请求，设计可接受；
- 不要每轮重建或随机排序工具列表；
- manifest 中的描述和参数 schema 应保持稳定，非必要不要生成时间戳或随机文本；
- 工具较多时优先批量修改，减少缓存前缀切换次数；
- 观察前端 Usage 事件中的 `cache_read_tokens`，不要只用单个请求判断缓存是否失效。
