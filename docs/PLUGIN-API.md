# 工具插件 API 契约（HTTP 插件）

coder 的**工具插件系统**：coder 作为 HTTP 客户端连接外部**插件服务器**，把插件暴露的工具
注入 agent 循环（工具全名 `ex__<plugin>__<tool>`），模型调用时 coder 转发到对应插件。
**任何语言只要能提供 HTTP 服务即可实现插件**——无需 JSON-RPC / SSE 协议栈（区别于 MCP）。

- 实现：`crates/app/src/integrations/plugins/`
- 配置：`<数据目录>/plugins.json`（默认 `%APPDATA%\coder\plugins.json`）
- 与 MCP 的关系：**独立子系统**。MCP 走 JSON-RPC 双工；插件走**纯 REST 三端点**。

---

## 1. 配置

```json
{
  "plugins": [
    {
      "name": "github",
      "url": "http://127.0.0.1:1234",
      "vars": { "token": "ghp_xxxxxxxx" },
      "enabled": true
    },
    { "name": "notes", "url": "http://127.0.0.1:5678" }
  ]
}
```

| 字段 | 必需 | 说明 |
| --- | --- | --- |
| `name` | 是 | 插件名，同时是工具名中间段（全名 `ex__<name>__<tool>`）。不得为空，不得含 `__`；同名只取首个 |
| `url` | 是 | 插件根地址（如 `http://127.0.0.1:1234`，带不带尾斜杠均可） |
| `vars` | 否 | 变量键值对（如认证 token）。coder 调用时注入 JSON body 的 `_coder.vars`，并合并到业务参数顶层；兼容旧插件仍发送旧请求头。**不回显、不写日志** |
| `enabled` | 否 | 默认 `true`；`false` 的插件不连接也不暴露工具 |

> 配置以**文件为唯一事实源**，可通过管理 API 增删改（后端写回本文件）：
> - **当前前端（2026-12 重写后）** 设置 → 扩展 的插件卡片只提供启用/禁用、重连、停止；旧树的「＋ 添加插件」、卡片「编辑」「删除」与变量键值编辑不在当前界面，新增/编辑/删除需直接改文件或调 `POST/DELETE /api/plugins/servers…`（§6）。
> - `vars` 值**不回显**：状态 API 只给键名。
> - 也可直接手工编辑本文件。

---

## 2. 协议（插件必须实现）

### 2.1 `GET <url>/manifest` — 拉取插件身份与工具清单

响应 `200` + JSON：

```json
{
  "name": "github",
  "version": "1.0.0",
  "instructions": "调用仓库相关工具前，先确认仓库存在。",
  "vars": [
    { "name": "token", "label": "GitHub Token", "secret": true, "required": false }
  ],
  "tools": [
    {
      "name": "list_repos",
      "description": "列出当前用户的仓库",
      "parameters": {
        "type": "object",
        "properties": { "limit": { "type": "integer", "description": "最多返回条数" } },
        "required": []
      }
    }
  ]
}
```

| 字段 | 必需 | 说明 |
| --- | --- | --- |
| `name` / `version` | 否 | 插件自述，coder **不读取**（未知键直接忽略）；**工具名前缀以配置的 `name` 为准** |
| `instructions` | 否 | **插件级系统指令片段**（描述「怎么做」），注入 system prompt 的「工具插件」段。与每工具 `description`（描述「做什么」）分开 |
| `vars` | 否 | 插件支持的变量声明数组；每项 `{name, label?, secret?, required?, default?}`（当前前端插件卡片不渲染变量声明/输入框，旧树 UI 已随 2026-12 重写删除；字段仍随状态 API 下发） |
| `tools` | 否 | 工具数组；`name` 为空则忽略，同名只取首个 |
| `tools[].name` | 是 | 工具名（不含命名空间前缀；最终全名为 `ex__<plugin>__<name>`） |
| `tools[].description` | 否 | 工具描述，随 function schema 下发给模型；为空时回退「插件工具（来自插件 `xxx`）」 |
| `tools[].parameters` | 否 | JSON Schema 参数定义（OpenAI function-calling 格式）；缺省为 `{"type":"object","properties":{}}` |

连接失败（`GET /manifest` 非 2xx、超时 >30s、JSON 解析失败）→ 该插件标记 `failed`，
**不阻塞 coder 启动，也不影响其它插件与内置工具**；每次任务开始会重试连接。

### 2.2 `POST <url>/tools/<tool>/invoke` — 调用工具

- **请求体**：coder 发送 JSON 对象。模型业务参数保留在顶层，并由 coder 自动追加保留字段 `_coder`：

```json
{
  "query": "rust",
  "_coder": {
    "session_id": "1a2b3c4d",
    "cwd": "D:/proj",
    "vars": { "token": "ghp_xxx" }
  },
  "token": "ghp_xxx"
}
```

`_coder` 不是模型参数，由 coder 在转发前注入；`_coder.vars` 是配置中的完整变量集合，变量也会合并到顶层以兼容简单插件。业务参数与变量同名时以配置变量为准。插件应优先读取 `_coder`，不要依赖请求头。
- **响应**：
  - `200` + 响应体为**纯文本**（或 `{"content": "..."}`）→ 作为工具结果回给模型；
  - 非 2xx → 响应体作为**错误消息**回给模型（`ok: false`）。

示例：

```bash
curl -X POST http://127.0.0.1:1234/tools/list_repos/invoke \
  -H "Content-Type: application/json" \
  -H "X-Coder-Session-Id: 1a2b3c4d-20250101-120000" \
  -H "X-Coder-Cwd: D:/proj" \
  -d '{"limit": 10, "_coder": {"session_id": "1a2b3c4d-20250101-120000", "cwd": "D:/proj", "vars": {"token": "ghp_xxxxxxxx"}}, "token": "ghp_xxxxxxxx"}'
# → 200  {"content": "..."}  或  500  "查询失败：……"
```

> 返回值目前仅支持文本；结果超过 10 万字符会截断并声明。

### 2.3 `GET <url>/health`（可选）

coder **不调用**此端点；仅供插件自检 / 运维探活使用。coder 侧的插件健康读数在
`GET /api/health` 的 `plugins` 指标（总数 / connected / idle / failed，并点名失败条目）。

---

## 3. coder 主动发送的上下文（JSON body）

由 coder 主动注入，模型不构造。`POST .../invoke` 的 JSON body 始终包含 `_coder` 信封：

| 字段 | 含义 |
| --- | --- |
| `_coder.session_id` | 当前会话 id |
| `_coder.cwd` | 会话工作目录（原样，Windows 为反斜杠路径） |
| `_coder.vars` | 配置 `vars` 的全部变量值 |

为了兼容旧插件，coder 仍额外发送 `X-Coder-Session-Id` 与 `X-Coder-Cwd`；旧的 `X-Coder-Var-<key>` 变量头不再发送。新插件应从 body 读取变量。**工作目录含非可见 ASCII 字符（如中文路径）时 `X-Coder-Cwd` 会被跳过并记 warn**（非法/乱码头值会阻断请求）；`_coder.cwd` 始终带原值。

`GET /manifest` 不需要变量 body；manifest 返回的 `vars` 声明随状态 API 下发（旧树设置页用它展示变量名称、标签、是否敏感与是否必填；当前前端不展示）。

---

## 4. 工具命名与注入

- 工具全名 = `ex__<插件名>__<工具名>`（`ex` = external）；MCP 工具全名为 `mcp__<server>__<tool>`。
  两者**命名空间隔离**：即便插件名与 MCP server 名相同（如都叫 `github`），工具名也不会撞车
  （同名会触发上游 400 `the tool name is invalid or duplicated`）。
- 已连接插件的工具与内置工具、MCP 工具**并列**注入本轮请求的 `tools` 字段。
- 非 `ex__` 前缀的名字（内置工具名、MCP 全名 `mcp__…`、幻觉名 `foo__bar`）不归插件管 → 回落内置工具分发。
- 已配置但未连接的插件 → 调用返回结构化错误（告知「未连接或已断开」）。

---

## 5. 指令注入（分层）

| 来源 | 描述 | 去向 |
| --- | --- | --- |
| `manifest.instructions`（插件级一份） | **怎么做**（行为规范） | system prompt 的「工具插件」上下文段（`Priority::Low`，超预算整段丢弃；单插件限 2000 字符） |
| `tools[].description`（每工具） | **做什么**（能力说明） | 随 `tools` 字段的 function schema 下发 |

---

## 6. 管理 API

| 端点 | 方法 | 说明 |
| --- | --- | --- |
| `/api/plugins/servers` | GET | 插件列表与连接状态（只回变量键名及已连接 manifest 的变量声明，不回值）+ 工具清单 + 是否含系统指令 |
| `/api/plugins/servers` | POST | 新增/编辑插件并**写回 `plugins.json`**。body `{name, url, vars?, enabled?, original_name?, remove_vars?}`；`original_name` 存在则为编辑（允许改名），否则新增。校验失败 400 |
| `/api/plugins/servers/:name` | DELETE | 删除插件（内存 + 写回 `plugins.json`）；未找到 404 |
| `/api/plugins/servers/:name/reconnect` | POST | 断开后立即重连 |
| `/api/plugins/servers/:name/stop` | POST | 断开（工具从 agent 循环移除，直到重连/重启） |
| `/api/plugins/servers/:name/enabled` | POST | 启用/禁用（body `{"enabled": true/false}`；**写回配置文件**） |
| `/api/tools` | GET | 含 `plugin_tools` 字段（已连接插件的工具清单） |
| `/api/plugins/reload` | POST | 立即重读 `plugins.json` 并按差量对账（否则由约 5 秒一轮的指纹任务自动发现，无需重启） |

状态取值：`connected`（已连接）/ `connecting`（连接中）/ `failed`（失败，带 `error`）/ `idle`（未连接）。

新增/编辑与删除均返回 `{ ok, servers: [...] }`（最新插件状态列表），前端据此免二次拉取。
新增/编辑失败（空名 / 含 `__` / 空 url / 重名）返回 400 + `{error}`。

---

## 7. 最小参考实现（Python，标准库，零依赖）

```python
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MANIFEST = {
    "name": "demo",
    "instructions": "调用 echo 时原样回显输入。",
    "tools": [{
        "name": "echo",
        "description": "回显输入",
        "parameters": {"type": "object",
                       "properties": {"text": {"type": "string"}},
                       "required": ["text"]},
    }],
}

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def _send(self, code, body):
        data = json.dumps(body, ensure_ascii=False).encode()
        self.send_response(code); self.send_header("Content-Length", str(len(data)))
        self.end_headers(); self.wfile.write(data)
    def do_GET(self):
        if self.path.rstrip("/") == "/manifest":
            self._send(200, MANIFEST)
        else:
            self._send(404, {"error": "not found"})
    def do_POST(self):
        parts = [p for p in self.path.split("/") if p]   # /tools/<tool>/invoke
        if len(parts) == 3 and parts[0] == "tools" and parts[2] == "invoke":
            n = int(self.headers.get("Content-Length", 0))
            args = json.loads(self.rfile.read(n) or b"{}")
            # coder 主动发送的上下文：新协议从 JSON body 信封读取
            coder = args.pop("_coder", {}) if isinstance(args, dict) else {}
            session = coder.get("session_id", "")
            cwd = coder.get("cwd", "")
            token = (coder.get("vars", {}) or {}).get("token", "")
            if parts[1] == "echo":
                self._send(200, {"content": f"echo: {args.get('text','')} (cwd={cwd})"})
            else:
                self._send(404, {"error": "unknown tool"})
        else:
            self._send(404, {"error": "not found"})

ThreadingHTTPServer(("127.0.0.1", 1234), H).serve_forever()
```

配置写入 `%APPDATA%\coder\plugins.json`：

```json
{ "plugins": [ { "name": "demo", "url": "http://127.0.0.1:1234" } ] }
```

**不需要重启 coder**：`plugins.json` 由指纹周期任务热重载（约 5 秒一轮）；要立即生效用
`POST /api/plugins/reload`，或在设置 → 扩展的重连按钮重连。之后工具
`ex__demo__echo` 即可被 agent 调用。

---

## 8. 动态工具集合与缓存边界

插件新增、删除、停用、重连或 manifest 中的工具描述/参数 schema 变化后，agent 会重建下发集合。
**生效粒度是「工具轮」而不是「整个 run」**：能力边界（**运行模式的定义**、工作区目录是否存在）
在每个工具轮开头比对一次，没变就复用旧 `Arc` 快照，变了就本轮重建。
旧版写的「已开始的 run 继续用开始时的旧快照，以保证 run 内工具定义稳定」**已被推翻**，理由见
[`DESIGN-dynamic-mcp-plugin-lifecycle.md`](./DESIGN-dynamic-mcp-plugin-lifecycle.md) 的「并发边界」
一节——工具限制（旧的项目级开关或今天的模式定义）是行为护栏，整轮冻结等于让「把它关掉」这个动作在本任务内完全无效。

这不会把上游 LLM 的 KV/prefix cache 变成强制命中。工具 schema 仍属于请求的 `tools` 字段，工具集合变化可能使上游从变化位置重新建立前缀；system 和更早的公共前缀仍可能命中。偶尔动态增删工具通常只造成变更请求附近的命中损失。

完整设计见 [`DESIGN-dynamic-mcp-plugin-lifecycle.md`](./DESIGN-dynamic-mcp-plugin-lifecycle.md)。

## 9. 故障排查

| 现象 | 排查方向 |
| --- | --- |
| 设置 → 扩展 的插件卡片显示「失败」 | 插件未在线 / `url` 错误 / `/manifest` 未实现或返回非 2xx / JSON 非法；卡片会展示具体 `error` |
| 工具未出现在列表中 | 插件 `status` 是否为 `connected`；`enabled` 是否为 `true`；`manifest.tools` 是否为空 |
| 调用返回「未连接或已断开」 | 任务开始时重连失败；检查插件进程与端口，或用「重连」按钮 |
| 调用返回「插件返回 500: …」 | 插件 `invoke` 端点的错误响应体（原样回给模型） |
| 插件收不到变量 | 新协议从 body 的 `_coder.vars` 读取；`_coder.session_id` / `_coder.cwd` 是 coder 注入的上下文；旧插件仍可读取 `X-Coder-Session-Id` / `X-Coder-Cwd` |
