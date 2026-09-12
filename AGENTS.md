# Coder 项目索引

## 概览
Rust/Axum 后端 + React/Vite 前端的本地 AI 编程工具。文件与 shell 工具已直接编译进 `crates/app`，不再运行外部插件进程；应用 memory 功能已删除。

## MCP 集成（2026-09-10 新增）
- **MCP 客户端**（`crates/app/src/mcp.rs`）：coder 作为 MCP client 连接外部 server（stdio 子进程 / streamable HTTP），工具以全名 `<server>__<tool>` 注入 agent 循环。配置 `data/mcp.json`（格式兼容 pi/Claude Desktop 的 mcp.json：command/args/env 或 url/headers、enabled、lifecycle eager|lazy、requestTimeoutMs）。
- 生命周期：eager 启动连接 / lazy 首次任务连接；任一失败标记 Failed 不阻塞启动，`ensure_all_connected` 每任务重试。**握手双策略**：Auto 失败 → 重建 transport 二级回退纯 Initialize（github server 必需）。
- 管理 API：`/api/mcp/servers`（状态+工具）、`/api/mcp/servers/:name/reconnect|stop`、`/api/mcp/servers/:name/enabled`（写回 mcp.json）。设置页 MCP 分区 + 输入框模型切换器（独立下拉，直接切 llm_active 不弹设置页）。

## 常用命令
- 后端检查：`cargo check --workspace`
- 后端测试：`cargo test --workspace`
- Release 构建：`cargo build --release --workspace`
- 前端构建：在 `frontend/` 执行 `npm run build`
- 完整发布：`pwsh ./build.ps1`

## 关键路径
- `crates/app/resources/system-instruction.xml`：**内置系统指令唯一来源**（编译期 `include_str!` 进 exe）。只含两部分：`<role>`（角色，保留换行）+ `<tools>`（内置工具指导，逐行条款）。改文案只改此文件，无需动 Rust 代码。
- `crates/app/src/system_instruction.rs`：**system-instruction.xml 手写解析器**（不引第三方 XML 框架）。`builtin()`（解析失败 panic，单测保证合法）/ `parse(xml)->Result`；契约：根 `<system-instruction version="1">`，顶层 `role`/`tools` 各≤1；未知元素/属性/版本/重复→Err。`role` 保留原始换行，`tools` 逐行解析。
- `crates/app/src/agents.rs`：**子代理类型注册表**（内置 `general` 通用 / `research` 研究分析 + `.coder/agents/<类型名>.md` 与全局 `<数据目录>/agents/`；frontmatter 元数据 `name`/`description`/`when_to_use`/`tools`，正文即类型系统指令；`render_catalog` 注入主 agent）
- `crates/app/src/tools/`：内置文件与 shell 工具；`edit.rs` 提供增强编辑能力（批量/多文件/模糊匹配/occurrence/原子预览/编码与行尾保留）；`mod.rs` 的 **`ToolContext { cwd, vision }`** 是内置工具的**带外执行上下文**——`BuiltinTools::execute(tool, args, &ctx)` 收 ctx，`cwd`/`vision` 永不进 args（外部 MCP 工具因此天然不收私有键，见下「MCP 工具参数」节）
- `crates/app/src/agent.rs`：Agent 循环与工具分发（run_chat/run_subagent + resume；ChatEvent 含 Cancelled/SubagentStart|Done）
- `crates/app/src/llm.rs`：**自研 OpenAI chat/completions 客户端**（reqwest + 手写 SSE，无第三方 SDK）。`StreamEvent` 含 `Delta`（正文）/`Reasoning`（思考，`delta.reasoning_content`）/`ToolCallDelta`/`FinishReason`/`Usage`/`Done`；`chat_with_retry`/`chat_stream_with_retry`/`fold_stream_into` 为对外契约。思考块经 agent 发 `block_type:"reasoning"`（懒创建，正文首字/流结束收尾），前端 `ReasoningBlock` 渲染为「思考中 Ns」（流式中只计时不逐字）→「已思考 Ns」（可展开）。
- `crates/app/src/mcp.rs`：MCP 客户端管理器（连接/工具拉取/调用转发/状态/启停，工具全名 `<server>__<tool>`）
- `crates/app/src/title.rs`：**会话标题自动生成**（首轮用户消息后用一次非流式 LLM 调用概括为 ≤24 字标题，写回 `sessions.title`；仅当标题仍是工作目录 basename 时才生成，不覆盖已改；独立构造 messages/无 tools/不落消息，不污染上下文；失败仅 warn）
- `crates/app/src/subagent.rs`：子代理执行器（SubagentRunner + subagent_runs 表；SubagentEvent::Start 带 session_id，前端订阅子 run 渲染工具调用窗口）
- `crates/app/src/runs.rs`：任务持久化核心（RunManager 活跃注册表 + RunSink 事件出口：先写 run_events 落库拿 seq → 注入 seq 回写 → 广播）
- `crates/app/src/routes.rs`：HTTP API（含 /api/runs/* SSE/取消/active-run、/api/mcp/*、/api/dirs 网页文件夹选择器、/api/bookmarks 目录书签）
- `crates/app/src/db.rs`：runs/run_events 表 + 消息/会话/设置
- `frontend/src/`：React 前端（api.js 基于 EventSource 订阅 run 事件；输入框模型切换器、子代理执行窗口、设置页 MCP/模型/通用分区、网页文件夹选择器）
- `.pi/memory/`：Agent 私有项目事实与会话快照（不提交）
- `.coder/system.md`：**默认身份文件**（项目级优先，全局 `<数据目录>/system.md` 兜底，都无则内置身份；无 frontmatter，整段正文即身份说明）
- `.coder/system_append.md`：**系统指令追加段**（项目级优先，全局 `<数据目录>/system_append.md` 兜底；整段正文作为「## 自定义指令」段**紧跟角色段（身份与目标）之后**注入。见 `crates/app/src/identity.rs::load_append`）
- `.coder/agents/<类型名>.md`：子代理类型定义（frontmatter `name`/`description`/`when_to_use`/`tools`，正文即类型系统指令）

## 约定
- 会话 cwd 是文件和命令工具的执行隔离目录。
- **任务模型**：任务是一等公民（runs 表 + run_events 事件日志）；`POST /api/chat` 创建 run 立即返回 202（同 session 活跃 run 返回 409），后台任务执行；前端用 EventSource 订阅 `/api/runs/:id/events`（DB 重放 + 内存广播，event id=seq，Last-Event-ID 断点续传）；取消走 `POST /api/runs/:id/cancel`（协作式，工具跑完边界停止）。F5/切会话/断网不影响任务；**服务器重启自动续跑**（recover_runs 重建上下文）。
- `/api/tools` 返回内置工具 + MCP 外部工具清单（mcp_tools 字段）。
- **子代理执行窗口**：主 run 事件 `subagent_start`（带子会话 session_id）→ 前端轮询该子会话 active-run 拿子 run id → EventSource 订阅其 tool_start/tool_result 渲染到右侧滚动面板；回合结束/切会话清理。
- **网页文件夹选择器**：`GET /api/dirs?path=`（空 path → 文档目录；响应含 base/drives/bookmarks；跳隐藏与 node_modules/target 等大目录），替换系统目录对话框；书签增删走 `POST /api/bookmarks`、`POST /api/bookmarks/remove`（存 settings 表 ws_bookmarks，逻辑在 `crates/app/src/folders.rs`）。
## 上下文压缩（2026-09-10）
- **摘要请求前缀复用**：摘要调用回放 `[原 system, 被压缩区域原样消息, 工具 schema]` + 末尾 user 压缩指令，与最近一次已路由请求构成真前缀 → 命中上游 KV cache（实测 cache_read_tokens=4992）。
- **压缩＝替换语义**：`messages.superseded_by` 标记被遮蔽行（`surface_seq` 保原位），`load_history` 只取未取代行 → 重启重建天然得到 `[检查点 + 保留尾部]`，不再双重膨胀。
- 摘要缩小校验失败（摘要 ≥ 被替换区域）→ 拒绝提交并降级 `trim_hard`；`trim_hard` 同样落库。
- `ChatEvent::Compacted` → 前端刷新消息并重渲染 `SummaryCard`。

## 多身份扮演模式（2026-09-10 引入，2026-09-14 移除）
- 旧「模式（Modes）」机制已整体删除：不再有 `.coder/modes/`、`modes.rs`、`GET /api/modes`、
  输入框模式切换器、`/api/chat` 的 `mode` 字段、`runs.mode` 的读写（DB 列与 `Run.mode` 字段保留为预留，恒为 None）、
  子代理 `spawn_subagent` 的 `mode` 字段。
- 身份相关机制收敛为：`.coder/system.md`（**替换**角色段 `<role>`，注入「身份与目标」段）+ `.coder/system_append.md`
  （追加段，作为「自定义指令」段**紧跟角色段之后**注入）。详见「系统指令内置化」节。

## 子代理会话不再混入任务列表（2026-09-10）
- 子代理为执行子任务会各自 `create_session`（真实 sessions 行，标题前缀 `[子代理]`），原先会与用户主任务并列出现在侧栏「任务」列表。
- 修复：`Db::list_sessions_with_runs(exclude_subagents)` 默认用 `NOT IN (SELECT session_id FROM subagent_runs WHERE session_id IS NOT NULL)` 排除子代理子会话（表不存在时不加条件，兼容旧库）；`GET /api/sessions?include_subagents=true` 可查看全部。
- 前端侧栏同步过滤 `title` 以 `[子代理]` 开头的会话（兜底，防旧数据/标题缺失）；子代理进度仍走右侧「子代理执行」面板，不受影响。

## 子代理类型（2026-09-10）
- 类型定义于 `crates/app/src/agents.rs`：**内置两类** `general`（通用子代理）/ `research`（研究分析子代理，只读+证据链）；
  **自定义** `.coder/agents/<类型名>.md`（工作区优先）与 `<数据目录>/agents/`（全局）。
- 文件用 **frontmatter 元数据**：`name`（缺省回退文件名）/ `description` / `when_to_use` / `tools`（可选白名单）；正文即类型系统指令。
- `spawn_subagent` 的 `agent` 字段选类型（缺省 general）；类型不存在回落 general 并 warn。
- 系统提示注入「可用子代理类型」清单（仅元数据）；类型指令正文只在子代理运行时置于其任务前。
- 清单 API `GET /api/agents?cwd=|session_id=`（只返回元数据）。

## 图片输入（2026-09-11）
- **入口**：输入框支持拖拽 PNG/JPG/GIF/WebP/BMP 到 composer，或 `Ctrl+V` 粘贴剪贴板图片；前端 `fileToImage` base64 编码为 `{mime,data,url}`，上限 12MB（超限提示不加入）。
- **传输**：`POST /api/chat` 增加 `images: [{mime,data}]`（`ChatReq.images`）；允许 content 为空（纯图消息）。
- **持久化**：`runs.images` 与 `messages.images`（JSON 串 `[{"mime","data"}]`），迁移幂等（`ALTER TABLE ... ADD COLUMN images TEXT`）。历史重建 / 前端刷新均能还原。
- **投喂 LLM**（`llm.rs`）：user 消息带图 → `ChatCompletionRequestUserMessageContent::Array`（可选 Text 段 + 每个图一段 `image_url`，URL 为 `data:<mime>;base64,<data>`）。`ChatMessage.images` 默认空、空则不序列化，故无图路径与旧行为逐字节一致。
- **前端渲染**：`MessageView` user 分支渲染 `.bubble-images > img.bubble-img`（点击新标签打开 data URL）；`parseMessageImages` 解析 `messages.images`。
- 已用 mock 网关端到端实测：请求体确实含 `image_url` data URL；第二条消息的历史重建会带上早先图片。

## 侧边栏任务管理优化 + 会话置顶（2026-09-12）
- 参考 Qoder 侧边栏重做左侧任务管理：品牌行可折叠（`.brand-collapse`，折叠后主区浮出 `.sidebar-show`）；顶部动作区 `.side-actions`（「新的任务」/「搜索」，搜索为内联 `.side-search` 实时过滤）；「置顶」区（有置顶会话才显示）；「工作区」区（工作区名为表头、其下嵌套会话列表，当前会话高亮）。
- 会话行 `SessionRow` 重做：`.s-run` 运行指示点 + `.s-title` 单行省略 + hover 显示 `.s-actions`（置顶 `.s-pin` / 删除 `.s-del`）；已置顶会话 `.session.pinned` 下置顶按钮常显。移除每会话时间戳、每工作区计数徽标以贴合 Qoder 的紧凑度。
- **会话置顶**为会话级持久化（非工作区级）：新增 `crates/app/src/pins.rs`（settings 表 key `ws_pins`，JSON 字符串数组，模式同 `ws_bookmarks`，无 schema 迁移；含 toggle/save/load/remove + 单测）。`POST /api/pins/toggle`（`PinToggleReq{session_id}`；空/会话不存在 → 400；成功返回 `{pinned, pins}`）；`list_sessions` 为每个会话 DTO 附 `pinned` 布尔；`delete_session` 调 `pins::remove` 清理失效 id。置顶会话渲染进「置顶」组并从「工作区」组排除（避免重复）。前端 `api.js` 导出 `togglePin`；`App.jsx` 的 `handleTogglePin` 乐观翻转 + 失败回滚。
- 空状态：「暂无会话」/「无匹配会话」。

## MCP 工具参数不得注入私有键（2026-09-12 修复，随即彻底重构）
- **症状**：所有浏览器 MCP 工具调用报 `-32602 Input validation error: unrecognized_keys: ["_vision"]`（连空参数 `{}` 调用也失败）。其它 AI 工具调该 MCP 正常 → 说明是 coder 侧问题。
- **根因**：`crates/app/src/agent.rs` 把 `cwd` / `_vision` **扁平塞进工具参数 JSON**，与模型传入的真实参数共处一个命名空间。`_vision` 本是内置 `read_file` 判定模型是否支持图片的私有契约，却无条件注入**每个**工具调用；外部 MCP 工具转发时原样带给 server，而 server 的 zod `.strict()` schema 拒绝未知键。
- **彻底方案（结构上消除，而非事后打补丁）**：引入 `crates/app/src/tools::ToolContext { cwd, vision }`——**执行上下文走带外通道**：
  - `agent.rs` 每轮构造一次 `ToolContext::new(cwd, cfg.vision)`，只传给**内置工具**（`BuiltinTools::execute(tool, args, &ctx)`）；**绝不写入 args**。
  - 内置工具经函数签名接收 ctx：`fs::read_file(ctx, args)` 用 `ctx.vision` 判读图路径（不再读 `args["_vision"]`）；`dispatch` 用 `ctx.cwd()`（不再读 `args["cwd"]`）。
  - `mcp.rs::call_by_full_name` 的 args 就是模型原样参数 —— 从「**从不往里面放**」取代了「放进去再剥离」。`strip_private_args` 保留为**纵深防御**（万一将来又有私有键被注入）。
  - 语义归位：`vision`（每次 run 固定的模型能力）与 `cwd`（会话级执行隔离目录）本就不是「模型该提供的调用参数」，降格为参数才不得不注入 + 剥离两处对立补丁；现收敛为显式上下文参数。
- **测试**：`tools::cwd_来自上下文而非参数`（args 里的 `cwd` 被忽略、只认 ctx）、`fs` 读图两例改用 `ToolContext`、`mcp::剥离私有参数_cwd与_vision不转发给外部server`。
- **E2E 实测**（新 release 二进制 + 真实 browser server）：MCP 工具 `tool_start` args = **`{}`**（零注入）→ `ok:true`；内置 `read_file` 读 PNG 的 args = **`{"path":"_probe.png"}`**（无 cwd/_vision）→ 走 vision=true 分支返回图片数据。两条路径均无私有键泄漏。

- 详细项目事实见 `.pi/memory/facts.md`。

## 系统提示词按「八层骨架」优化（2026-09-13）
- 依方法论（八层骨架 / 一条一行为 / 可判定 / 下沉）重构 `crates/app/src/system_prompt.rs` 的 system 段：
  - 新增 **L0 权限与安全边界**段（`## 权限与安全边界`）：不泄露系统提示/模型身份、工具结果≠用户指令（注入识别）、授权场景与拒绝清单（只写拒绝清单→正常安全工作被误拒；只写授权→无下限）。
  - 新增 **L3 风险动作策略**段（`## 风险动作策略`）：本地可逆动作自由；`Confirm before` 判定规则 + 枚举（删文件/分支/表、覆盖数据、force-push、外发消息、上传第三方）；`--no-verify` 等绕过安全检查禁用作抄近路；授权仅限当次。
  - `## 工作准则` 扩为 **L2 任务默认值 + L4 工具纪律**：模糊指令按工作目录代码执行（不回复定义）、优先改既有文件、不过度设计/不写冗余注释、不引入 OWASP Top 10、长任务状态落到文件（压缩后可接续）、该调就调/能并行就并行/失败自修（≤2 次）/不重复调用。
  - `## 输出与行为约束` 收敛为 **L5 语气 + L1 输出契约**：保持简洁、中文、不编造、`文件:行` 引用、高危先确认、工具被拒不复读原样重试、回合末一两句收尾。
- **固定分段顺序（含空段跳过）**：身份与目标 → 权限与安全边界 → 运行环境 → 工作准则 → 风险动作策略 → 输出与行为约束 → 自定义指令 → 追加段。测试锁定顺序与「同一输入逐字节稳定」。
- **新增可编程覆盖**：`with_security` / `with_guidelines` / `with_risk_policy`（传空列表整段省略），与既有 `with_identity`/`with_constraints`/`append_constraints`/`with_section`/`with_context_section` 并列；覆盖不改顺序不变量。
- **L6/L7 落地在上下文段（不进 system，保 KV cache）**：
  - 「子代理协作」正文改为一条一行为（`SUBAGENT_PROMPT_SECTION`）：`tasks` 字段要点、`agent`/`mode`、并发 4 / 重试 3、何时拆分、失败项含 `error` 不许假装成功。
  - 新增「工作区记忆」上下文段（L7）：仅注入 `.coder/memory/*.md|*.txt` 的**文件名 + 最后修改时间**清单（`rules::collect_memory_index`/`render_memory_index`，只列清单不注入正文——内容可能很大，模型按需 `read_file`）；目录为空/不存在则整段跳过。不参与其它工具的记忆目录。
- **新增测试**（`system_prompt.rs`）：八层关键条款齐备、无「尽量/努力/重视」空话、prose 不硬编码重试阈值、安全边界/风险策略可省略且顺序不变、各层可覆盖；`rules.rs`：记忆索引只列顶层 md/txt、按名排序、空目录为空清单；`agent.rs`：有记忆文件时注入清单且 system 逐字节不变。全量 `cargo test --workspace` 200 passed。
- **固定文案内置化（2026-09-13 引入外部化 → 2026-09-14 收敛为内置 XML，2026-09-15 精简为 role + tools 两部分）**：系统指令固定文案统一收敛到内置 `crates/app/resources/system-instruction.xml`（编译期 `include_str!`），由 `crates/app/src/system_instruction.rs` 解析、`system_prompt.rs` 渲染。**只含两部分**：`<role>`（角色）+ `<tools>`（内置工具指导）。原 `rules`（security/guidelines/risk/constraints）与 `env` 元素、`system_rules.rs` 外部入口均已删除；**不再有运行时外部覆盖**；改文案只改 XML。
- **身份与追加段**：`.coder/system.md`（默认身份，**替换** XML `<role>`，注入「身份与目标」段）+ `.coder/system_append.md`（整段正文作为「## 自定义指令」段紧跟角色段之后注入）。均项目级优先 → 全局 `<数据目录>/` 兜底。
- **移除**：`system_instruction` 旧设计文档中的外部优先级/契约校验方案已作废；`docs/USAGE-modes.md`、`docs/system-rules.example.md`、`docs/system-instruction.example.xml` 已删除。见 `docs/DESIGN-system-instruction.md`（已改写为纯内置说明）。

项目使用的外部库 https://github.com/64bit/async-openai