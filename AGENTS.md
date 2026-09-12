# Coder 项目索引

## 概览
Rust/Axum 后端 + React/Vite 前端的本地 AI 编程工具。文件与 shell 工具已直接编译进 `crates/app`，不再运行外部插件进程；应用 memory 功能已删除。

## 工具插件系统（2026-09-15 新增，纯 HTTP）
- **插件客户端**（`crates/app/src/plugins.rs`）：coder 作为 HTTP client 连接外部**插件服务器**（任意语言，只要符合三端点 REST 契约），工具以全名 `<plugin>__<tool>` 注入 agent 循环，与内置工具、MCP 工具**并列消费**同一套工具调用流程。配置 `data/plugins.json`：`{ "plugins": [ { "name", "url", "vars?", "enabled?" } ] }`（`vars` 通用键值，如认证 token，**不进日志**）。
- **协议（插件必须实现）**：`GET <url>/manifest`（返回身份 + `instructions` + `tools`）/ `POST <url>/tools/<tool>/invoke`（body 即参数）。`200` + 文本（或 `{"content":"..."}`）为结果；非 2xx 文本作错误消息。
- **coder 主动发送的上下文（Header，每次请求都带，模型不构造）**：`X-Coder-Session-Id`、`X-Coder-Cwd`、`X-Coder-Var-<key>`（配置 vars）。`plugins.rs::apply_context_headers` 统一装配连接（manifest）与调用两条路径。
- **指令分层**：`manifest.instructions`（插件级一份，描述「怎么做」）→ 注入 system prompt 的**「工具插件」上下文段**（`Priority::Low`，超预算整段丢弃，单插件限 2000 字符）；每个工具的 `description`（描述「做什么」）→ 随 `tools` 字段的 function schema 下发。两者分离。
- **容错**：任一插件连接失败只标 `Failed`（记录原因），不阻塞启动、不影响其它插件；`ensure_all_connected` 每任务重试；连接任务 panic/取消由 `fail_stuck_connecting` 兜底收敛（不残留 `connecting`）。
- **管理 API**：`/api/plugins/servers`（状态+工具，**只回 vars 键名不回值**）、`/api/plugins/servers/:name/reconnect|stop|enabled`；`/api/tools` 的 `plugin_tools` 字段。设置页「插件」分区（`PluginCard`，与 MCP 分区同构）；「🧰 工具」弹窗按来源分为内置 / MCP / 插件三组（`CollapsibleSection`，默认折叠可展开）。契约文档见 `docs/PLUGIN-API.md`。
- **E2E 实测**：mock Python 插件 + mock LLM 网关，真实 HTTP 跑通 `manifest → 注入 → 模型调用 mock__whoami → 结果回填 → 最终答复`；mock 插件侧日志确认收到 session_id/cwd/token 三个 Header，模型 args 为空（未构造这两个参数）。单测 `plugins::tests::端到端_连接manifest与调用并主动发送上下文头` 覆盖同一路径。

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
- `crates/app/resources/system-instruction.xml`：**内置系统指令唯一来源**（编译期 `include_str!` 进 exe）。结构：`<role>`（身份，必需非空）+ 若干 `<section id title>`（行为规范分段：discipline/progress/safety/output）。**文案在 XML，渲染顺序在 Rust（`SECTION_ORDER`）**。改文案只改此文件，无需动 Rust 代码。
- `crates/app/src/system_instruction.rs`：**system-instruction.xml 手写解析器**（不引第三方 XML 框架）。`builtin()`（解析失败 panic + 启动自检各登记分段有非空条款）/ `parse(xml)->Result`；契约：根 `<system-instruction version="2">`，`role` 必需非空，`section` 的 id（闭集）/title（非空）必填且同 id 至多一次；属性严格 `name="value"`；未知元素/属性/版本、重复、DOCTYPE/CDATA/处理指令→Err；条款有数量与长度上限。`role` 保留原始换行，`section` 逐行解析。
- `crates/app/src/agents.rs`：**子代理类型注册表**（内置 `general` 通用 / `research` 研究分析 + `.coder/agents/<类型名>.md` 与全局 `<数据目录>/agents/`；frontmatter 元数据 `name`/`description`/`when_to_use`/`tools`，正文即类型系统指令；`render_catalog` 注入主 agent）
- `crates/app/src/tools/`：内置文件与 shell 工具；`edit.rs` 提供增强编辑能力（批量/多文件/模糊匹配/occurrence/原子预览/编码与行尾保留）；`mod.rs` 的 **`ToolContext { cwd, vision }`** 是内置工具的**带外执行上下文**——`BuiltinTools::execute(tool, args, &ctx)` 收 ctx，`cwd`/`vision` 永不进 args（外部 MCP 工具因此天然不收私有键，见下「MCP 工具参数」节）
- `crates/app/src/agent.rs`：Agent 循环与工具分发（run_chat/run_subagent + resume；ChatEvent 含 Cancelled/SubagentStart|Done）
- `crates/app/src/llm.rs`：**自研 OpenAI chat/completions 客户端**（reqwest + 手写 SSE，无第三方 SDK）。`StreamEvent` 含 `Delta`（正文）/`Reasoning`（思考，`delta.reasoning_content`）/`ToolCallDelta`/`FinishReason`/`Usage`/`Done`；`chat_with_retry`/`chat_stream_with_retry`/`fold_stream_into` 为对外契约。思考块经 agent 发 `block_type:"reasoning"`（懒创建，正文首字/流结束收尾），前端 `ReasoningBlock` 渲染为「思考中 Ns」（流式中只计时不逐字）→「已思考 Ns」（可展开）。
- `crates/app/src/mcp.rs`：MCP 客户端管理器（连接/工具拉取/调用转发/状态/启停，工具全名 `<server>__<tool>`）
- `crates/app/src/plugins.rs`：**HTTP 工具插件管理器**（三端点 REST 契约；`<plugin>__<tool>`；Header 主动发 session/cwd/vars；`manifest.instructions` → system prompt「工具插件」段）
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
- `/api/tools` 返回内置工具 + MCP 外部工具清单（mcp_tools 字段）+ 插件工具清单（plugin_tools 字段）。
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

## 系统指令与上下文工程（2026-09-15 严谨化：version 2）

> 本节记录当前实现。早期「八层骨架」方案（L0 权限/ L3 风险策略 / `with_security` / `with_risk_policy` 等）
> 已整体作废并被内置 XML 取代，相关描述不再有效。

- **唯一来源与结构**：`crates/app/resources/system-instruction.xml`（编译期 `include_str!`）为 system
  段固定文案唯一来源。结构为 `<role>`（身份，**必需非空**）+ 多个 `<section id title>`（行为规范分段）：
  `discipline`（执行纪律）/ `progress`（状态与进度）/ `safety`（安全边界）/ `output`（输出规范）。
- **文案与顺序分离**：分段顺序由 `system_instruction::SECTION_ORDER`（Rust 常量）唯一决定；XML 里
  section 的书写顺序不影响输出（`parse` 结果按该顺序归一化排序）。`id` 是闭集，新增分段需同时登记两处。
- **契约（`system_instruction.rs`，version 2）**：`role` 必需非空；`section` 的 `id`（闭集）/`title`
  （非空）必填、同 id 至多一次；属性严格 `name="value"` 形态（引号配对、值可含空格）；未知元素/属性/版本、
  重复元素、DOCTYPE/CDATA/处理指令 → `Err`；条款有数量与长度上限。`builtin()` 解析失败 panic，并做
  启动自检（每个登记分段必须有非空条款）。
- **渲染与身份语义**（`system_prompt.rs`）：system 段顺序 = 身份与目标 → 自定义指令（`.coder/system_append.md`）
  → 运行环境 → 行为规范分段（SECTION_ORDER）→ 追加系统段。身份**分两个字段**：`default_role`（XML `<role>`）
  与 `external_identity`（`.coder/system.md`）；`with_identity` 与 `with_instruction` **调用顺序无关**
  （回归护栏单测）。已删除硬编码兜底身份串。
- **条款编写纪律由单测机械校验**（不抽样）：一条一要点（禁分号）、每条命中强制标记
  （必须/一律/仅限/只/先/直接/优先/最多/不）、无不可判定措辞（`CLAUSE_WORD_BLACKLIST`）、
  无反斜杠无日期、条款去重、数量与长度上限、登记分段必须有正文。
- **上下文段预算**（`system_prompt.rs::build_context`）：每段带 `Priority`（High/Normal/Low），
  总字符超 `CONTEXT_BUDGET_CHARS` 时按 Low → Normal **整段丢弃**并在末尾显式声明被省略段名（High 不丢）。
  生产优先级：项目规则/子代理协作 = High；工作区记忆/可用技能 = Normal；MCP 连接状态 = Low。
  段级上限：技能（`MAX_SKILLS_IN_PROMPT`/`MAX_SKILL_DESC_CHARS`）、MCP 状态（`MAX_MCP_STATUS_ROWS` +
  error 去换行截断 `MAX_MCP_ERROR_CHARS`）、`@文件` 总量（`MAX_FILE_REF_TOTAL_BYTES`）。
- **注入判据结构化**：首轮上下文段落库标记 `messages.kind='context'`（`db.rs::insert_context_message` /
  `has_context_message`）；「是否已注入」按该标记判断，**不再用正文前缀 `⟦ctx⟧` 嗅探**（用户粘贴同前缀
  文本不会误判）。`⟦ctx⟧` 仅作展示标记。
- **身份与追加段**：`.coder/system.md`（默认身份，**替换** XML `<role>`）+ `.coder/system_append.md`
  （「## 自定义指令」段紧跟角色段之后注入）。均项目级优先 → 全局 `<数据目录>/` 兜底。
- **移除**：`system_instruction` 旧设计文档中的外部优先级方案已作废；`docs/USAGE-modes.md`、
  `docs/system-rules.example.md`、`docs/system-instruction.example.xml` 已删除。
  见 `docs/DESIGN-system-instruction.md`（已改写为 version 2 契约说明）。

项目使用的外部库 https://github.com/64bit/async-openai