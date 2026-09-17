# MCP 配置字段

配置文件位置与生效方式见 system 段的「工程事实」章节（源：`crates/app/src/hard_facts.rs`）；此处只记**字段级契约**（易记错、需要精确值得写下来）。

## 字段闭集（只认这些，多写的被静默忽略）

每个 server 条目只允许：

- `command`（stdio 子进程可执行文件）与 `url`（streamable HTTP 端点）**二选一**。见 `mcp/mod.rs::McpServerConfig`。
- `args`：字符串数组，仅 stdio 用。
- `env`：对象，仅 stdio 用，**追加**到子进程环境。
- `headers`：对象，仅 HTTP 用，随每个请求发送（放 `Authorization`）。
- `enabled`：布尔，缺省 `true`；`false` 的 server 既不连接也不暴露工具。
- `lifecycle`：只取 `eager`（缺省，启动时连接）或 `lazy`（首次任务前连接）。判据是 `!= Some("lazy")` 即为 eager。
- `requestTimeoutMs`：毫秒，**同时**作用于连接与工具调用，缺省回落 30s 连接 / 60s 调用。
- `idleTimeout`：兼容性容忍字段，当前实现**不生效**（`#[allow(dead_code)]`），不要依赖它。

顶层键固定为 `mcpServers`，与 pi / Claude Desktop 兼容。

## 硬性约束

- 文件必须是 UTF-8 且**不得带 BOM**：带 BOM 或 UTF-16 会让解析失败并使**整份 MCP 配置被静默丢弃**。加载走 `tools::encoding::decode_file_bytes`（支持 BOM/UTF-16/GBK）。
- 工具命名空间不得冲突：MCP 工具全名为 `mcp__<server>__<tool>`（`TOOL_SEPARATOR = "__"`，`TOOL_PREFIX = "mcp__"`），插件是 `ex__<plugin>__<tool>`。两者若同名会产出相同工具名，上游以 400 `the tool name is invalid or duplicated` 拒收（实测 deepseek 渠道）。
- 单个 server 连接失败只标记 `failed` 并记原因，不阻塞进程；每轮任务开始（`ensure_all_connected`）会对未连接者重试。
- 写回接口只把条目写回**其来源文件**（项目条目写项目、全局条目写全局），且仅在该来源有条目或该文件原本存在时才写回，避免凭空创建空 `mcp.json`。

## 相关端点

- `GET /api/mcp/servers`：查真实连接状态与工具清单。**勿凭猜测判断连接状态**。
- `POST /api/mcp/reload`：强制立即重载（无条件）。
- `POST /api/mcp/servers/:name/reconnect`、`.../stop`、`.../enabled`。

## 排查顺序

1. `GET /api/mcp/servers` 看 `status` 与 `error`。
2. 改了没生效 → 确认活服务的**实际端口**（见 `.coder/memory/工作区卫生.md`），再确认指纹周期任务在跑或直接 `POST /api/mcp/reload`。
3. 项目级条目没生效 → 确认文件在 `.coder/mcp.json`，且进程工作目录或 `CODER_PROJECT_DIR` 指向工作区根。
4. **全部 server 消失** → 优先怀疑编码（BOM/UTF-16）导致整份配置被丢弃。
