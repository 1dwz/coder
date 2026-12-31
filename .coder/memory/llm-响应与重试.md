---
description: LLM 响应兼容与重试：错误分类、溢出识别与限流排除、折叠网关状态、思考回传、指令优化
summary: 溢出识别必须排除限流（误判会永久改掉活动上下文）；「连接关闭 ≠ 上游说完了」
---

# LLM 响应兼容与重试

适用条件：改 `llm/` 的响应解析 / 流式读取 / 错误分类、`engine/agent/` 的恢复预算、`polish.rs`，
或排查「任务莫名结束 / 正文只有一半 / 只有思考没有正文 / 上游 200 却报解析失败」时。

## 正确值（别凭记忆）

- **连接关闭 ≠ 上游说完了**。判据是协议层结束信号：`finish_reason` **或** `[DONE]`，**任一即可**
  （大量网关只发其一；只看 `[DONE]` 会把正常结束误判成断流、每次请求白重试一轮）。都没有 →
  `LlmError::Incomplete`（可重试），**不补 `Done`**。
- **带输出的断流不能重发本轮**：前半段已逐 token 转发并落 `block_delta`（追加语义），重发会出现第二遍。
  改为留半截 + 插续写提示，**交付物是拼接后的全文**。
- **一次调用的重试是固定阶梯** `RETRY_DELAYS_SECS`（表长即次数）；单次等待 =
  `max(阶梯档位, 上游建议)` 并受封顶（否则「停止」要等上游给多久）。
- **上游建议来自四个头 + body**，按最早到期取一个：`Retry-After`（秒或 HTTP-date）、
  `x-ratelimit-reset-after`、`x-ratelimit-reset`（epoch）、`retry-after-ms`；body 里 Gemini 的
  `retryDelay: "2s"`、OpenAI 的 `try again in 2 minutes` 也算。**429 与 5xx 一视同仁**。
- **重试等待不得改成 spawn 延时任务**：等待被 `stream_round` 的 `select!` 包着，后台任务会让
  「停止」最长等满封顶值。
- **200 + 非 JSON 的兼容阶梯**：SSE 正文 → 拆信封（`data`/`result`/`response`）→ 错误页归 `Server`
  （可重试）→ 纯文本当正文 → 都不成立才 `Parse`。`parse_reply` 必须先看解出内容没，再拆信封
  （所有字段 `#[serde(default)]`，`{"data":{choices…}}` 会「成功」解成 `choices: []`）。
- **流式侧先确认是 SSE 再按空行切**：非 SSE 正文自己也可能含空行，先切就拼不回可解析的整段。
- **错误页判定要两道闸**：短（≤400 字符）**且**含特征词（`<html` / `bad gateway` / `cloudflare` / …）。

## 溢出识别：词表要全，且必须排除限流

识别不出的代价不是「少认一个词」，而是 `Upstream → GiveUp`：既不压缩也不重试，任务当场判死。
词表取自 rig-core 的溢出判定表（`rig_core/error/retry.rs::OVERFLOW`）。

**必须带反向排除**（`says_rate_limit`）：`too many tokens` 也出现在限流正文里，而限流被误判成
溢出会触发强制压缩 → 压缩失败降级成**落库的硬裁剪**——「等 60 秒就好」的一次抖动会因此
**永久改掉该会话的活动上下文**。排除词只有四条：`rate limit` / `too many requests` /
`Throttling Error:` 前缀 / `Service Unavailable:` 前缀。**只说 `too many tokens` 而无限流措辞的
仍按溢出**（放宽会漏掉真溢出）。

次序：**溢出判定优先于一切**；排除限流后必须有独立 `RateLimit` 档接住（否则内嵌限流掉进
`Upstream` GiveUp）；`THINKING_REJECTED` 进程级静态量要配测试锁（并行跑会随机红）。
**400 分类的判据必须用未加 `"{status}: "` 前缀的脱敏正文**：`says_rate_limit` 的
`starts_with("throttling error:")` / `"service unavailable:"` 在带前缀时失配，会让
`Throttling Error: too many tokens` 被先判成溢出（触发压缩甚至落库硬裁剪）。
**流式响应不是 SSE 时的兼容阶梯**（`fallback_events_from_non_sse`）：内嵌错误必须返回原 `LlmError`
分类（Overflow/Auth/RateLimit/Server）、网关错误页按 `Server` 报；不得吞成 `None` 让外层降级成
`Incomplete` 断流。流空闲超时按**最后一条 data 事件**计时（`sleep_until` 截止时刻仅在有 data 事件时
刷新）：上游每 <180s 发一条 `: keep-alive` 注释帧不得无限重置计时。

## 折叠网关：418 是瞬时、403 是拒绝

本机网关不向客户端泄漏上游状态（一律回 `400 + invalid_request_error`），真实状态只在正文的
`upstream http error [NNN]` 里，分类入口收敛在 `llm::classify_folded`。

- **`[418]` = 模型服务侧的一次故障**，与 408/5xx 同档（`Server` → 重试）。判成 GiveUp 的代价是
  **所有已完成的工具轮作废**。取证：同一 `request_id` 连报两次，而同一秒别的会话成功。
- **`[403]` = 上游拒绝，重试不会恢复**（qoder 的 `code=112` 带 `pricingUrl`）。判据仍 GiveUp，
  但**文案要可读**（真因不能埋在第 3 层嵌套 JSON 里）。
- **真实上限 ≈ 780,000 tokens**（实测）：500k~780,000 全部通过，785,000 起回 403/112。
  **别用「历史最大成功值」推断上限**。
- `est_tokens = (字符数+4)/2` 与真实 `prompt_tokens` 的比值在 0.5×~2× 之间漂移，所以**没有任何
  一个 `context_window` 能保证不撞上限**，它只在「早压」与「撞墙」之间取平衡。
- `[406] Session blocked, Please clear context` 归 `Overflow`（压缩后重试）。

## 历史思考回传（真实事故，勿回退）

**判据是「键在不在」，不是「内容非空」**：带 `tool_calls` 的历史 assistant 缺 `reasoning_content`
键 → **400**；空串与空格都返回 200；不带 `tool_calls` 的 assistant 不要求。

事故形态：`ChatMessage` 没这个字段，思考只落 `messages.reasoning` 供前端显示、**重建历史时被丢掉**，
于是下一轮带着「有 tool_calls、无思考」的 assistant → 400。**连带误归因更致命**：这个 400 被当成
「上游不支持思考参数」进了降级名单，之后该模型**每个请求都静默丢掉思考参数**。
`is_reasoning_replay_rejection` 先把它摘出来，直接返回错误、不进降级记忆。

**两条轴必须分开**：思考参数（这一轮要不要想）与历史回传（过去想过什么）互不影响；降级重发时
`thinking` 换成 `Plan::follow()`，回传**不跟着关**。回传判据 `thinking::replays_reasoning`：
上游宿主或模型名含 `deepseek`，或用户显式设了 `thinking_format: deepseek`。
**token 估算也要算思考**。

## 恢复分档：不要为「大概也是瞬时」顺手重试

| 档 | 错误 | 动作 |
|---|---|---|
| `Compact` | `Overflow` | 强制压缩后重试（失败降级硬裁剪，**会落库**） |
| `RetryAsIs` | `Network` / `Timeout` / `RateLimit` / `Server` | **不压缩**，原样重试一次 |
| `GiveUp` | `Auth` / `Parse` / `Upstream` | 只发可读 error 事件，不重试 |

`RetryAsIs` 的集合**复用 `is_retryable()`**，不抄第二份。**未知类型一律 GiveUp**。

## 指令优化（polish）

- **产物走一个强制工具**，不是自由正文：只下发 `submit_optimized_instruction` 并 `tool_choice`
  **具名**指向它（不是 `"required"`）。实测自由正文 40.6s 且带前言围栏；强制工具 **1.9s**。
- **降级必须存在**：某模型对带 `tool_choice` 的请求回 400。llm 层在「400/422 且带 forced」时去掉
  `tool_choice` 重发一次，且**不**把这次拒绝记进思考降级名单。
  `extract_output` 工具参数优先、正文兜底，返回 `via_tool` 让降级可见。
- **两侧时限是契约**：服务端 `POLISH_DEADLINE_SECS` < 下层 `REQUEST_TIMEOUT_SECS`；客户端必须
  比服务端晚到期且至少留 10s，倒过来就是「浏览器先超时 → 提示连不上后端 → 用户去重启正常进程」。
- 重试预算独立（`POLISH_MAX_RETRIES`）：全局阶梯是给跑几分钟的后台轮设计的。
- **弱模型的失败要补救**：产物提取宽容（截断但正文完整 / 键名写成 `text` / 包在围栏里 / 把 JSON
  写进正文），仍取不到或产物里还留着提问时追问一次（`while issue.needs_repair()` +
  `POLISH_MAX_REPAIRS`）。追问**不贴回** `tool_calls`，而是把上一版当引文接一条 user 消息；
  追问也受同一条 `remaining()` 硬墙约束。
- **产物必须已决策**：`RULES` 不得把选择丢回用户。后两道是追问与 `decide()`（确定性删除：
  以问号结尾 / 「由你决定」类 / 「待确认」类），删了几处经 `removed_pending` 报给前端。
  **不得按「含『是否』」判**（「验收是否通过以 cargo test 为准」是事实句）。
  **「以问号结尾」必须先排除代码行**（`looks_like_code`：含 `;` `{}` `=>` `->` `::` `==` 或
  `let`/`fn` 开头）——Rust 的 `?` 运算符就在行尾，实测 `let v = load()?;` 会被整句删掉。
- **模型走自己的用途链**：`settings::Purpose::Polish`，**不是** `active_model_for_session`。
- 三条静默缺陷（都修了）：**回填覆盖用户新写的字**（判据取 store 现值仍等于发出去的那份）；
  **没有取消路径**；**读整个会话历史拼上下文**（走 `Db::recent_text_messages` 的 SQL 侧 LIMIT +
  substr，`prepare` 进 `spawn_blocking`，`JoinError` 显式转失败）。
- **改写口径（2026-12-28 提升）**：提示词住两个常量 `RULES`（同时嵌进 `tool_def()` 描述）与
  `POLISH_SYSTEM`；system 拼装唯一入口是 `system_prompt`——**任何分支都带 `RULES`**。
  旧 `context.text.is_empty()` 分支只有 `POLISH_SYSTEM` 一句、约束只在 `tool_def()` 描述里——
  该分支生产中实际到不了（cwd 恒非空 ⇒ `context.text` 必含「## 工作区」段），属防御性统一。
  `RULES` 除底线（忠实原意 / 已决策 / 标识符 / 语言）外加四条高水位要求：把标准写高
  （取其上者得乎中）、必要时给执行者身份与情境、点名禁止项（防敷衍）、做完自查并迭代。
  **「把做到什么程度写高不算新增需求」这句不能删**：删了模型会拿「不新增需求」当借口把标准写回最低版。
  护栏 `改写约束要求把标准写高并点名禁止项与自查迭代` / `上下文为空时system也带改写约束`。
  改前 / 改后实测（同一批草稿、空临时 cwd、运行中服务，日志 `指令优化完成` 读数）：
  「给设置页加个深色模式」out_chars 242→1200、elapsed 1.9s→6.6s；
  「写一个贪吃蛇游戏」out_chars 345→1688、elapsed 2.1s→18.0s（改后多了标准水位、禁止项、
  验收判据、自查迭代；两次都 `via_tool=true repaired=false requests=1 removed_pending=0`）。

## `max_tokens: 0` 的含义

`0` 表示「用户没设上限」，`build_request_with` 对它的处置是**不写这个字段**、走上游默认值。
所以 `cfg.max_tokens.min(LIMIT)` 恒等于 0——本意是封顶的代码恰恰取消了上限。

**现行口径**：**三个辅助调用全部不自己设 token 上限**——`title`、`polish`、上下文压缩摘要都
**透传 `cfg.max_tokens`**。长度封顶放在**结果侧**：标题 24 字符、改写 20 000 字符；摘要不封顶。
新增辅助调用按这个形态写，用例断言请求体里的 `max_tokens` **不得出现**（模型未设时），
不要手写数字当期望值。摘要那条保留 `finish_reason == "length"` 的 fail-closed：被上游截断的
半截摘要不能当检查点用。

## 异常慢先看网关争用

「polish 很慢」先看 `/api/health` 的 `runs.active_entries` 与日志里的 `est_tokens`：实测两个活跃 run
各推约 350k est_tokens 到同一网关时，直连只要 3–5s 的请求会变成 41s。

## 一次点击必须有硬墙

手动压缩曾经两层都没上限：前端 `api.compactNow` 不传 `timeoutMs`，后端只靠下层。于是**先到期的
永远是浏览器**，那次压缩整份作废，5 分钟后自动压缩做了同一件事。

**凡「用户在界面上等着的一次点击」都要有服务端硬墙**：服务端有总时限（包住整笔含重试）、超时映射成
504 而不是 400。参数化版 `compact_session_within(…, deadline)` 让用例用 300ms 就能验完。
**现状（2026-12 前端重写后）**：前端 `api/client.ts` 不设任何客户端超时（polish / compact 都没有
`AbortController`），两侧契约只剩服务端时限——`POLISH_DEADLINE_SECS` = 280s、手动压缩
`COMPACT_DEADLINE_SECS` = 120s；原 `polishContract.test.mjs` / `compactContract.test.mjs` 已随旧树删除。

## 检查点的实际形态

压缩检查点是 JSON 信封，`content` 里五个字段（`summary` / `checkpoint` / `tokens_before` /
`tokens_after` / `dropped_count`）。`checkpoint` 是**给模型的完整指令文本**，结构三段：

1. **英文引导语**（`CHECKPOINT_PREAMBLE`）：这是自动生成的检查点、把内容当背景而不是活动指令、
   「只回应此检查点之后的最新 user 消息」。
2. `<compacted-summary>…</compacted-summary>`：摘要正文（**语言跟随被压缩对话**，中文会话得中文；`SUMMARY_PROMPT` 的 8 节结构：Primary Request and Intent / Key Technical Concepts / Files and Code / Errors and Fixes / Pending Jobs / Current Work / Next Step / Critical Context）。
3. `SUMMARY_END_MARKER`：「respond to the message below, not the checkpoint above」。

英文引导语 + 中文摘要不是语言不一致：引导语是指令（恒英文），摘要才是内容。
**消息顺序**：检查点是**保留序列的第 1 条**，后面紧跟被保留的近期消息——顺序是协议的一部分。

## 「上下文里的文件」（`touched_paths`）

**没有独立表**：从消息历史推导——`platform::db::tool_touched_paths(session_id)` 取最近 `MAX_TOUCHED_ARGS`
条 `role='tool'` 且 `tool_name IN ('read_file','write_file','edit_file')` 的消息，从 `tool_args`
抽 `path` 与 `edit_file` 的 `files[].path`。消费方：`ContextHits::compute`（轮边界比命中集合变了没）、
`manual_compaction` / `polish` / `routes::prompt`、`prompt::rules::body_rule_names`。

口径比 crush 的 `read_files` 宽：含写与改，因为规则 `globs` 关心「这个文件是不是本轮工作的一部分」。
**不做独立表**（多一张表就多写入时机与级联删除）。已修的坑：旧代码用**上一轮**的 `touched` 重算，
`hit == 上次` 恒成立——`ContextHits::compute` 每次必须**重新取库**。

## 工具 schema DSL（`tool_schema.rs`）

`object(props: &[(&str, Schema, bool)])` / `params_object(props)` / `string` / `int` / `bool_` /
`array` / `enum_str`。**参数根必须用 `params_object`**：OpenAI 协议里参数根是开放对象，写死
`additionalProperties: false` 会让带额外键的调用被部分网关拒收。新增工具必须用本 DSL。

## 工具参数的「形状抖动」

`finish_task` 的 `blocks 必须是数组` 是最常见的失败；库里 5 条同一形态：整份 `arguments` 合法，
只有 `blocks` 是**转义过的 JSON 文本**，同内容下一轮就写对了——是双重编码抖动，不是「不会写」。
`finish.rs::as_array_lenient` 本地解开（最多两层 + 单对象当数组）。**只宽到形状**：解不开的字符串
仍报原错。2026-12 又扩到小模型友好：`status` 可省/同义词归一、`result` 自然语言回退、
块别名/近义字段/字符串块、`SIMPLE_HINT` 错误提示；同样不允许把解析失败当成功。

## 优化指令的全量上下文

- **两档渲染不是一份**：主对话用 `prompt::rules::render_for_prompt` + `memory::render_for_prompt`（索引行）；
  polish 用 `prompt::rules::render_full_for_prompt` + `memory::render_full_for_prompt`（正文）。
  两条链共用 `collect`；重构后无独立单测，改 polish 时人工确认它读的是**全量那两个函数名**。
- 全量档约 28.4 万字符；同前缀第二次 `cache_read_token` 命中 99.93%，端到端只从 40.3s 降到 37.0s
  ——**瓶颈是输出生成，不是 prefill**。查网关 `request_logs.cache_read_token`，别用耗时判断缓存。
- **`in_chars` 不是上下文大小**（是用户草稿的字符数）；注入量看 `ctx_chars`。
- **顺序稳定是缓存的前提**：`memory::render_full_for_prompt` 按 `path` 字典序排，不用 `score`。
- **超时两级必须成对改**；标题用独立常量 `TITLE_TIMEOUT_MS`，不共用 polish。
- **上游泄漏身份模板不是本仓缺陷**：处置在 `decide::strip_identity_leak`（按句删，只认特征串，
  删完不得为空，条数经 `removed_identity` 回前端）。
- **稳定 `X-Session-Id`（2026-12）**：polish 不再留空会话头——`polish::cache_session_id(cwd)` 给
  `polish-<sha256(规范化 cwd) 前 32 hex>`（trim / `\`→`/` / 去尾斜杠（根保留）/ Windows 小写），
  `prepare` 里赋给 `llm_cfg.session_id`；不复用 DB 会话 id。同工作区的 polish 因此固定到同一渠道
  （中转按头做会话粘性），`系统指令+规则+记忆+会话上下文` 是稳定前缀。**命中看日志**：
  `LLM 调用完成` / `指令优化完成` 已带 `cache_read_tokens` / `cache_write_tokens`；
  实测验收仍以网关 `request_logs.cache_read_token` 为准。

## 与外部实现的对账结论（全部「不改架构」）

- **Aider repo-map**：推送式索引与模型主动 `search_code` 重复且互相干扰；多语言 tree-sitter 包是
  永久维护负担。**不做索引**。
- **LSP**：要托管每种语言一个长期进程，与「单 exe、无外部运行时」冲突。**不做 LSP**；模型靠
  `run_command` 跑编译/检查，`finish_task` 的 `checks` 块是自报替代，不是等价物。
- **SWE-agent ACI**：专用 `read_file` 区间读 + `search_code` 四道上界（含 `MAX_FILES_SCANNED`（4000））
  + 空输出显式说明，均已具备；「编辑后立刻 lint」是软约束（`checks` 块）。
- **Goose / OpenHands / opencode / cline / crush / Gemini CLI**：状态机 vs 显式 loop、审批闸、
  原生压缩、sqlc、WebSocket 等差异均为**有意取舍**，不照搬。对账中已落实的判据只有
  「`run_command` 描述里的数字与执行常量一致」。
- **已知缺口**：额度耗尽落在 `LlmError::upstream`，watchdog 分不清「该重启」与「该充值」；
  要加得先确认前端是否需要分流。

## 提示词缓存（prompt cache）观测（2026-12-28，活服务）

- **现象**：同一次 run 的**第 2 次** LLM 请求几乎总是不命中（网关日志 `—` / 库里 `cache_read_tokens=0`），
  第 3 次起才开始命中。
- **实测两组（每轮 prompt / cache_read）**：
  - 定位子会话（最小 system，SenseNova 6.8 Flash Lite）：3506 → 0；4024 → 0；4837 → **2048**。
  - 主会话（deepseek-flash，~70 K system）：37612 → **22528**（部分）；38147 → **37632**（≈上一轮全量）。
- **主会话第 2 次只命中一部分是设计**：轮边界 `hits.refresh` 见 touched 命中规则 `globs` 变多 →
  `build_system_text` 重渲染 system（把新命中的规则正文注进去）→ 前缀从变化点断开，只缓存到断点前。
- **定位子会话的第 2 次 0 命中不是我们的前缀变了**：最小 system 731 字符不变、工具 4 件不变，
  prompt 增长恰好等于 assistant tool_call + 工具结果（+518）。是网关的缓存策略 / 块粒度（第 3 次才给 2048）。
- 注意：`build_system_text`（轮边界重渲染 / 模型热切换的整份重渲染兑底）必须与 `build_system_prompt`
  同判据，否则一次 `rules_changed` 会把「定位子会话的最小 system」换回 70 K 六段模板（已修，85a083f6）。
