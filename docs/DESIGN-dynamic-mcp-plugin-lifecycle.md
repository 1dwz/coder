# 动态 MCP 与 HTTP 插件生命周期及工具 Schema 缓存设计

## 目标

Coder 支持在运行期间启用、停用、重连、添加、编辑和删除 HTTP 插件，并支持 MCP server 的运行时启停与重连。工具集合变化时允许一次缓存前缀损失；工具集合稳定时复用同一份最终 `tools` schema，避免每个 run 重复构造 schema。

本设计的核心原则是：

- **工具变化才换 schema**：MCP/plugin 的工具名称、描述或参数 schema 变化时生成新快照。
- **稳定期间复用**：工具集合没有变化时跨 run 复用 `Arc<Vec<ToolSchema>>`。
- **run 级一致性**：一个 run 开始时取得一份快照，运行期间不因管理 API 操作而改变。
- **缓存不等于上游 KV 缓存**：本地缓存只减少 Rust 侧 schema 构造；上游 prompt/KV cache 是否命中仍由 LLM 网关决定。工具变化可能使上游前缀从变化点重新建立。

## 请求与缓存边界

LLM 请求由以下序列组成：

```text
system + tools + messages
```

`tools` 字段不进入 system 文本，而是作为请求字段发送。新增或删除 MCP/plugin 工具会改变 `tools` 的 token 序列，可能影响上游前缀缓存；但 system 和更早的公共前缀仍可能命中。工具集合稳定后，后续请求可以重新形成稳定前缀。

本地 `ToolSchemaCache` 不缓存完整 HTTP 请求，也不缓存 provider 返回结果。它只缓存最终的 function schema，并在每次 LLM 调用时继续按现有流程序列化请求。这保持了现有取消、重试、上下文压缩和会话粘性语义不变。

## 工具快照

最终 schema 由以下来源组成：

1. 内置工具；
2. 已连接 MCP server 的工具；
3. 已连接 HTTP 插件的工具；
4. 当前技能集合对应的 `use_skill`；
5. 主 agent 可用时的 `spawn_subagent`；
6. 固定的 `mcp_reconnect`。

缓存 key 包含完整工具定义（名称、描述、参数 schema）以及技能名称、`allow_subagents` 和 runner 可用状态。工具定义按名称稳定排序，因此 MCP server 连接完成顺序不同不会产生无意义的 schema 顺序变化。

实现文件：

- `crates/app/src/tool_catalog.rs`：跨 run 的最终 schema 缓存；
- `crates/app/src/state.rs`：共享 `ToolSchemaCache`；
- `crates/app/src/agent.rs`：run 开始时获取快照，并把同一快照用于普通请求和上下文压缩；
- `crates/app/src/mcp.rs`、`crates/app/src/plugins.rs`：提供当前已连接工具定义，连接/断开后的下一次快照自动变化。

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
- 已经运行的 run 继续使用开始时的旧快照；
- 删除或 stop 后，旧 run 如果调用旧工具，会得到“未连接或已断开”的结构化结果；
- 新 run 使用最新工具快照；
- 配置文件采用原子写入，避免半截 JSON 破坏下次启动。

### MCP

当前 API：

```text
GET  /api/mcp/servers
POST /api/mcp/servers/:name/reconnect
POST /api/mcp/servers/:name/stop
POST /api/mcp/servers/:name/enabled
```

MCP 当前支持运行时启停和重连；MCP server 的新增、编辑、删除仍以 `mcp.json` 配置为准，当前版本没有对应 CRUD API。以后增加 CRUD 时，应沿用插件语义：配置变更先使旧工具失效，迟到的连接结果不得重新发布旧工具。

## 并发边界

工具 schema 不在 LLM 迭代中动态刷新。这样可以避免同一 run 的前后请求看到不同工具集合，也避免上下文压缩请求和普通请求的 tools 不一致。

管理操作的生效边界是：

```text
管理 API 修改 → manager 状态变化 → 下一次 run 获取新快照
```

正在执行的连接任务与删除/编辑同时发生时，管理器应进一步使用 generation 检查迟到结果；在当前实现中，新增缓存不会改变既有连接状态机，因此该改进应作为后续并发加固项单独验证。

## 测试验收标准

最低验收标准：

1. 相同工具定义只返回同一个 `Arc` 快照；
2. 新增或删除一个工具返回新快照；
3. 描述或参数 schema 改变也返回新快照；
4. 工具排序不同但集合定义相同时仍复用快照；
5. run 开始后管理 API 改变工具，不改变该 run 已持有的快照；
6. 新 run 能看到最新 MCP/plugin 工具；
7. MCP/plugin 的普通调用、重试、压缩和取消行为不变。

已有 `tool_catalog.rs` 单元测试覆盖前四项。交付前还应执行：

```powershell
cargo test -p app --bins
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
