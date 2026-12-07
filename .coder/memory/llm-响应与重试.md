---
description: LLM 响应兼容与重试：错误分类、溢出识别与限流排除、折叠网关状态、思考回传、指令优化
summary: 溢出识别必须排除限流（误判会永久改掉活动上下文）；「连接关闭 ≠ 上游说完了」
---

# LLM 响应兼容与重试

适用条件：改 `llm/` 的响应解析 / 流式读取 / 错误分类、`agent/` 的恢复预算、
`polish.rs`，或排查「任务莫名结束 / 正文只有一半 / 只有思考没有正文 / 上游 200 却报解析失败」时。

## 正确值（别凭记忆）

- **连接关闭 ≠ 上游说完了**。判据是协议层结束信号：`finish_reason` **或** `[DONE]`，**任一即可**
  （大量网关只发其一；只看 `[DONE]` 会把正常结束误判成断流、每次请求白重试一轮）。都没有 →
  `LlmError::Incomplete`（可重试），**不补 `Done`**。
- **带输出的断流不能重发本轮**：前半段已逐 token 转发并落 `block_delta`（追加语义），重发会出现第二遍。
  改为留半截 + 插续写提示，**交付物是拼接后的全文**（只交付续写那一段会让刷新后正文从中间开始）。
- **一次调用的重试是固定阶梯** `RETRY_DELAYS_SECS = [3,5,10,60,120,300]`（表长即次数）；
  单次等待 = `max(阶梯档位, 上游建议)` 并受封顶（否则「停止」要等上游给多久）。
- **上游建议来自四个头 + body**，按最早到期取一个：`Retry-After`（秒或 HTTP-date）、`x-ratelimit-reset-after`、
  `x-ratelimit-reset`（epoch）、**`retry-after-ms`**（OpenAI 官方 429 只发这个）；body 里 Gemini 的
  `retryDelay: "2s"`、OpenAI 的 `try again in 2 minutes` 也算（白名单单位 ms/s/m，认不出就交给阶梯）。
  **429 与 5xx 一视同仁**——旧实现把 5xx 的头丢了，`503 + Retry-After` 不被尊重。
- **重试等待不得改成 spawn 延时任务**：等待被 `stream_round` 的 `select!` 包着，后台任务会让「停止」最长等满封顶值。
- **200 + 非 JSON 的兼容阶梯**：SSE 正文 → 拆信封（`data`/`result`/`response`）→ 错误页归 `Server`（可重试）
  → 纯文本当正文 → 都不成立才 `Parse`。`parse_reply` 对信封的处理必须先看解出内容没，再拆信封
  （所有字段都是 `#[serde(default)]`，`{"data":{choices…}}` 会「成功」解成 `choices: []`）。
- **流式侧先确认是 SSE 再按空行切**：非 SSE 的正文自己也可能含空行，先切就再也拼不回可解析的整段。
- **错误页判定要两道闸**：短（≤400 字符）**且**含特征词（`<html` / `bad gateway` / `cloudflare` / …）。

## 溢出识别：词表要全，且必须排除限流

识别不出的代价不是「少认一个词」，而是 `Upstream → GiveUp`：既不压缩也不重试，任务当场判死。
词表取自 rig-core 的溢出判定表（`rig_core/error/retry.rs::OVERFLOW`），**那批措辞都是被真实上游撞出来的**。

**必须带反向排除**（`says_rate_limit`）：`too many tokens` 也出现在限流正文里，而限流被误判成溢出会触发
强制压缩 → 压缩失败降级成**落库的硬裁剪**——「等 60 秒就好」的一次抖动会因此**永久改掉该会话的活动上下文**。
排除词只有四条：`rate limit` / `too many requests` / `Throttling Error:` 前缀 / `Service Unavailable:` 前缀。
**只说 `too many tokens` 而无限流措辞的仍按溢出**（放宽会漏掉真溢出）。

三处次序缺陷（都已修）：**溢出判定优先于一切**（OpenAI 把溢出报成 `invalid_request_error` + 「maximum context
length」，旧次序落 GiveUp）；排除限流后必须有独立 `RateLimit` 档接住（否则内嵌限流掉进 `Upstream` GiveUp）；
`THINKING_REJECTED` 那个进程级静态量要配测试锁（并行跑会随机红，且与词表改动无关）。

## 折叠网关：418 是瞬时、403 是拒绝

本机网关不向客户端泄漏上游状态（一律回 `400 + invalid_request_error`），真实状态只在正文的
`upstream http error [NNN]` 里，分类入口收敛在 `llm::classify_folded`。

- **`[418]` = 模型服务侧的一次故障**，与 408/5xx 同档（`Server` → 重试）。判成 GiveUp 的代价是
  **所有已完成的工具轮作废**。取证：同一 `request_id` 连报两次，而同一秒别的会话在同一通道上成功。
- **`[403]` = 上游拒绝，重试不会恢复**（qoder 的 `code=112` 带 `pricingUrl`：额度/套餐）。
  判据仍 GiveUp，但**文案要可读**（改前 `runs.error` 是 359 字符的嵌套 JSON，真因埋在第 3 层）。
- **真实上限 ≈ 780,000 tokens**（实测，不是 512K 也不是 1M）：500k~780,000 全部通过，785,000 起回 403/112。
  **别用「历史最大成功值」推断上限**——那只是碰巧没跑更大。
- **上下文窗口该配多少**：`est_tokens = (字符数+4)/2` 与上游真实 `prompt_tokens` 的比值在 0.5×（纯中文）~
  2×（纯 ASCII）之间漂移，所以**没有任何一个 `context_window` 能保证不撞上限**，它只在「早压」与「撞墙」之间取平衡。
- `[406] Session blocked, Please clear context` 归 `Overflow`（压缩后重试）。

## 历史思考回传（真实事故，勿回退）

**判据是「键在不在」，不是「内容非空」**：带 `tool_calls` 的历史 assistant 缺 `reasoning_content` 键 → **400**；
空串与空格都返回 200；不带 `tool_calls` 的 assistant 不要求。

事故形态：`ChatMessage` 根本没这个字段，思考只落 `messages.reasoning` 供前端显示、**重建历史时被丢掉**，
于是下一轮带着「有 tool_calls、无思考」的 assistant → 400。
**连带误归因更致命**：这个 400 被当成「上游不支持思考参数」进了降级名单，之后该模型**每个请求都静默丢掉思考参数**。
现在 `is_reasoning_replay_rejection` 先把它摘出来，直接返回错误、不进降级记忆。

**两条轴必须分开**：思考参数（这一轮要不要想）与历史回传（过去想过什么）互不影响；降级重发时
`thinking` 换成 `Plan::follow()`，回传**不跟着关**。回传判据 `thinking::replays_reasoning`：
上游宿主或模型名含 `deepseek`，或用户显式设了 `thinking_format: deepseek`；其余上游不写这个键。
**token 估算也要算思考**（随历史进上下文，不计会系统性低估）。

## 恢复分档：不要为「大概也是瞬时」顺手重试

| 档 | 错误 | 动作 |
|---|---|---|
| `Compact` | `Overflow` | 强制压缩后重试（失败降级硬裁剪） |
| `RetryAsIs` | `Network` / `Timeout` / `RateLimit` / `Server` | **不压缩**，原样重试一次 |
| `GiveUp` | `Auth` / `Parse` / `Upstream` | 只发可读 error 事件，不重试 |

旧实现对着**任何**终态错误都执行「强制压缩 → 硬裁剪 → 重试」，而硬裁剪**会落库**（替换语义）：
API key 填错时上下文的代价付了，故障一模一样。`RetryAsIs` 的集合**复用 `is_retryable()`**，不抄第二份
（两处各写一份会漂移到「既不可自动重试、又要求原样重试一次」的矛盾态）。
**未知类型一律 GiveUp**：`invalid_request_error` 与未知 type 重试必然还是同一个错。

## 指令优化（polish）

- **产物走一个强制工具**，不是自由正文：请求只下发 `submit_optimized_instruction` 并 `tool_choice` **具名**指向它
  （不是 `"required"`）。实测同一句话：自由正文 40.6s 且带前言围栏；强制工具 **1.9s** 且 `content` 恒为空串。
- **降级必须存在**：某模型对带 `tool_choice` 的请求回 400（去掉该参数就 200）。llm 层在「400/422 且带 forced」
  时去掉 `tool_choice` 重发一次，且**不**把这次拒绝记进思考降级名单（混进去会让主对话也静默丢思考参数）。
  `extract_output` 工具参数优先、正文兜底，返回 `via_tool` 让降级可见。
- **两侧时限是契约**：服务端 90s（超了回 504 + 「服务本身正常」），客户端 120s。
  **客户端必须比服务端晚到期且至少留 10s**，倒过来就是「先超时的是浏览器 → 提示『连不上后端』→
  用户去重启一个完全正常的进程」。
- 重试预算独立（`POLISH_MAX_RETRIES = 2`，不是全局的 6）：全局阶梯是给「本来就要跑几分钟」的后台轮设计的。
- **弱模型的失败要补救**：产物提取现在宽容（截断但正文完整 / 键名写成 `text`、`content` /
  包在围栏里 / 把 JSON 写进正文 / 直接把纯正文当参数），仍取不到或产物里还留着提问时
  追问一次（`while issue.needs_repair()` + `POLISH_MAX_REPAIRS = 1`）。追问**不贴回**
  `tool_calls`（那要求配对的 tool 结果），而是把上一版当引文接一条 user 消息；
  追问也一样受同一条硬墙约束（`remaining()`），否则总量会翻倍。
- **产物必须已决策**：`RULES` 里写着「不得把选择丢回用户」，但旧版恰好把「写成『待确认：…』」
  当正确写法教给模型——那是「结果里全是反问句」的**根因**，改文案时不得再写回去。
  后两道是追问与 `decide()`（确定性删除：以问号结尾 / 「由你决定」类 / 「待确认」类），
  删了几处要经 `removed_pending` 报给前端。**不得按「含『是否』」判**：
  「验收是否通过以 cargo test 为准」是事实句，按词删就是改坏内容。
  **「以问号结尾」也必须先排除代码行**（`looks_like_code`：含 `;` `{}` `=>` `->` `::` `==`
  或 `let`/`fn` 开头）：Rust 的 `?` 运算符就在行尾，`decide` 正是在 `？?!` 处断句，
  实测一行 `let v = load()?;` 会被整句删掉、产物里只剩一颗 `;`。取舍同「是否」那条：
  宁可多留一句真问句（用户看得见、再点一次），也不能删掉草稿里的一行代码。
- **模型走自己的用途链**：`settings::Purpose::Polish`（`llm_polish_model` → 默认模型 → 首个可用模型），
  **不是** `active_model_for_session`（那是主对话的链）。改回主对话链 = 设置页的绑定静默失效。
- 三条静默缺陷（都修了，各有反向对照）：**回填覆盖用户新写的字**（判据取 store 里的**现值**仍等于发出去的那份，
  不是闭包里的 `draft`）；**没有取消路径**（切会话后请求仍在飞，结果回填进另一个会话）；**读整个会话历史拼上下文**
  （走 `Db::recent_text_messages` 的 SQL 侧 LIMIT + substr，`prepare` 整体进 `spawn_blocking`，`JoinError` 显式转失败）。

## `max_tokens: 0` 的含义（反复踩四次，最后一次推翻了前三次的结论）

`0` 表示「用户没设上限」，`build_request_with` 对它的处置是**不写这个字段**、走上游默认值。
所以 `cfg.max_tokens.min(LIMIT)` 是**恒等于 0** 的——那行本意是封顶的代码恰恰取消了上限。

前三次的修法是 `if cfg.max_tokens == 0 { LIMIT } else { cfg.max_tokens.min(LIMIT) }`（给辅助调用
自己定一个小上限）。**这个修法已作废**：实测后果是「重新生成标题直接失败」——基线就思考的模型
会先把那点预算（64 token）吃光，回来的 `content` 是空串，限预算的初衷（防跑偏）一点没兑现，
代价是用户一个字都拿不到。

**现行口径（2026-11-30 操作者明确要求）**：**三个辅助调用全部不自己设 token 上限**——
`title`、`polish`、上下文压缩摘要（`agent/compaction.rs`）都**透传 `cfg.max_tokens`**
（未设 = 不写字段）。长度封顶放在**结果侧**：标题 24 字符、改写 20 000 字符；摘要不封顶
（它永远比原文短，撑不破窗口）。新增辅助调用按这个形态写，用例断言请求体里的
`max_tokens` **不得出现**（模型未设时），不要手写数字当期望值（那是假绿源）。

- 摘要那条保留 `finish_reason == "length"` 的 fail-closed：本地不发上限了，但**上游自己**也有
  默认上限，被它截断的半截摘要不能当检查点用。
- 别把封顶加回去的理由写得像真的：封顶的代价是「摘要被截 → 整次压缩作废 → 降级硬裁剪」与
  「标题直接失败」，而它能防的事（摘要撑破窗口）本来就由折叠后长度受原对话预算约束着。

## 异常慢先看网关争用

「polish 很慢」先看 `/api/health` 的 `runs.active_entries` 与日志里的 `est_tokens`，再怀疑本模块：
实测两个活跃 run 各推约 350k est_tokens 到同一个网关时，直连只要 3–5s 的请求会变成 41s。

## 护栏

`llm::tests::流式无结束信号时上报不完整`、`非JSON纯文本当作正文`、`内嵌api_error在真实重试循环里被救回`
（真 axum mock + 真 `chat_with_retry`，断言**请求次数**）、`折叠的上游418在真实重试循环里被救回`、
`折叠的上游403报出可读的额度原因`、`恢复分档与可重试集合不冲突`、`历史缺思考的400不进思考降级记忆`；
`agent::tests::非溢出错误只报错不动上下文`。每条都有实测过的反向对照（见各用例注释）。
`polishContract.test.mjs`（13 例）守两侧上限同值、超时口径的大小关系、`describeError` 三档，
以及「优化模型绑定真的被端点用上」与「产物必须已决策（三道闶门：提示词 / 追问 / 删除）」。
`compactContract.test.mjs`（7 例）守压缩端点同一条超时口径（`COMPACT_DEADLINE_SECS=120` vs
`COMPACT_TIMEOUT_MS=150s`）、执行端点真的引用该常量、超时映射成 504；两侧「客户端必须更晚到期」
的判据实现共享在 `timeoutContract.mjs`，不各抄一份。

## 一次点击必须有硬墙（2026-11-22 实测缺陷）

手动压缩曾经两层都没上限：前端 `api.compactNow` 不传 `timeoutMs`（落回 20s 默认值），后端只靠下层
「单请求 300s × 重试阶梯」。而 485k token 的摘要本身就 `elapsed_ms=19108`，于是**先到期的永远是浏览器**：
`fetch` 被 abort → `kind='transport'` → 用户看到「请求超时：服务在期限内没有响应（它可能正忙，或上游模型太慢）」，
被送去重启一个正常的服务；那次压缩整份作废（hyper 在客户端断开时丢弃 handler future，库里没留痕），
5 分钟后由自动压缩做了同一件事（485266 → 40637）。

结论：**凡「用户在界面上等着的一次点击」都要有两层硬墙**——服务端有总时限（包住整笔含重试）、
客户端比它更晚到期（留 30s 回程余量），超时映射成 504 而不是 400。参数化版
`compact_session_within(…, deadline)` 让用例用 300ms 就能验完，不必等 120s。

## 与外部 agent 实现的对账（2026-11-24 调研 codex / pi 社区）

调研了 OpenAI Codex CLI（`codex-rs`，Rust）与 pi / OpenHands 的公开资料，对照本仓三条：

| 社区报告的缺陷 | 本仓现状 | 判据位置 |
| --- | --- | --- |
| **自动压缩只在轮次边界检查**，同一轮内的长工具循环能撑爆 contextWindow（pi issue #5512） | **已防住**：`needs_compaction` 在 `run_loop` 的 `loop {` 顶部、**每次 LLM 调用前**都跑，含工具结果回填后的下一次 | `run_loop.rs` 的 `loop {` → 第一段 |
| 压缩后模型忘掉读过哪些文件 → **重复读同一批文件 → 再次压缩**的循环 | **已防住（靠提示词）**：`SUMMARY_PROMPT` 要求 `## Files and Code` 段「preserve exact file paths … verbatim」，且明确「不复制旧摘要、保留仍成立的事实」 | `context/mod.rs::SUMMARY_PROMPT` |
| 压缩把 `assistant(tool_calls)` 与 `tool` 结果**拆开** → 上游 400 | **已防住**：`split_groups` 把 tool 消息并入其前最近组，`keep_recent_groups` 按**整组**裁剪 | `context/mod.rs::split_groups` / `keep_recent_groups` |

Codex 的 `/responses/compact` 走服务端加密摘要（`encrypted_content`），本仓是**本地 LLM 摘要 + 落库检查点**——
与 codex 的 local path 同构，且多了「替换语义 + `superseded_by` + `surface_seq` 定位」这一层，历史原文永不删。

**未对账、也不打算照搬的**：Codex 为 subagent 引入 parent-history 引用与 zstd 压缩会话日志；
本仓的子代理只是「独立会话里的一个普通 run」（`dispatch_subagent`），日志与主会话同形
——都是 SQLite 行（`run_events` 三层回收，见 `数据与回收.md`），不存在需要压缩的第二套日志格式。

## 与 Aider repo-map 的架构对账（2026-11-24）

Aider 的 `repomap`（`aider/repomap.py`）是**推送式**：tree-sitter 抽 def/ref → 建文件依赖图 →
PageRank 排序 → 二分搜索塞进 token 预算 → 每轮自动注入。本仓是**拉取式**：模型主动调
`search_code` / `read_file` / `list_dir`，选什么由模型决定。

两者不是同一类东西，**不要照搬**：

- repomap 的收益来自「模型不知道该读什么」，本仓的 agent 提示词要求先 `search_code` 定位再读；
  引入 PageRank 预选会与模型的主动检索**重复并且互相干扰**（同一批文件出现两次：一次在
  repo-map 里、一次在工具结果里）。
- repomap 的复杂度不在算法本身，而在**多语言 tree-sitter 语法包维护**（Aider 为此维护
  `.scm` 查询文件、`diskcache` 版本迁移、C++ 无 ref 时的 lexer 回退）。本仓零依赖实现
  `search_code`，引入等于永久背上几十个语法的升级负担。

**但 Aider 的两条机制值得对照检查，本仓已有等价物**：

| Aider 的做法 | 本仓等价物 | 判据位置 |
| --- | --- | --- |
| token 预算内二分搜索截断 | `MAX_ROOT_ITEMS=200` + `MAX_INDEX_NAME_CHARS=80` + 排序后截断 | `rules/mod.rs::collect_root_files` |
| 已在上下文里的文件不再重复列出 | `search_code` 的 `MAX_RESULTS` / `MAX_FILES_SCANNED=4000` / `MAX_LINE_CHARS=300` / `MAX_OUTPUT_BYTES=48KB` 四道上界 | `tools/search.rs` |
| 缓存按 mtime 失效 | `hot_reload::FileFingerprint`（存在性 + mtime + 大小，定长） | `hot_reload.rs` |

结论：**检索/上下文选择这条线不改**。`search_code` 已带 `include` 通配（`*.rs`，同时比
文件名与相对路径，见 `tools/search.rs::include_matches`），「按文件类型收窄」这个最常见的
需求已经有了；引入 Aider 式索引的收益抵不上多语言语法包的维护成本。

### 附：不做 LSP（2026-11-24 明确记下，此前只隐含在「不做索引」里）

LSP 与 tree-sitter **是两种不同的代码智能**，别混为一谈：
tree-sitter 是「语法解析」（要维护多语言语法包），LSP 是「语言服务器协议」（要维护
**进程生命周期** + 每个语言的 server 安装 + 索引内存）。

本仓**两者都不做**，理由不同：

- **tree-sitter/索引**：见上面 Aider 那节。
- **LSP**：它要求宿主为每种语言拉起并托管一个长期进程。本仓是**单二进制、无外部运行时**
  的自托管形态——把一个 LSP server 打进二进制不可行（体积、每个语言一个），让用户自己装
  则等于把「能不能读懂代码」变成环境依赖，而本仓的核心承诺是「装一个 exe 就能用」。
  另外 LSP 的收益（跳转定义、诊断）在**长会话多轮工程**里的边际价值低于「读 + 搜」，
  因为模型本来就要读全文才能改对。

**2026-11-24 读 `charmbracelet/crush` 的实践，验证了「用户自己装」这个判断**：
crush 内置 LSP（内部用 Charm 自己的 `powernap` 库托管客户端），但它的接入方式是
**用户在配置里逐语言声明** `lsp add go --command "gopls"` / `lsp add typescript
--command "typescript-language-server"`——server 完全由用户提供，crush 只负责拉起与
会话隔离。也就是说「不做 LSP」的替代品不是「白得一套代码智能」，而是「让用户先装
一套语言服务器」。

顺带修正一处我写窄了的地方：crush 暴露给模型的能力不止「诊断 + 跳转定义」，还有
`DocumentSymbols` / `FindReferences` / `Rename` / `PrepareCallHierarchy` /
`IncomingCalls` / `OutgoingCalls`（`internal/lsp/client.go`）。若将来真要补 LSP，
能力的预算要按这个全集估，不是按两项。

**已知代价**（写清而不是假装没有）：模型看不到编译器的诊断，只能靠 `run_command` 跑
`cargo check` 这类命令自查。本仓的 `finish_task` 有 `checks` 块（`{label, value?, ok?}`）
让模型**自报**检查结果——这是替代方案，不是等价物。

## 与 SWE-agent ACI 五条原则的对账（2026-11-24）

SWE-agent 的 Agent-Computer Interface（`docs/background/aci.md`）主张工具面要像提示词一样
被**调优**，不是裸 shell。五条逐条对到本仓：

| ACI 原则 | 本仓 | 判据 |
| --- | --- | --- |
| ① 编辑后立刻 lint，失败即拒 | **软约束**：`finish_task` 的 `report.blocks` 有 `checks` 块（`{label, value?, ok?}`），`ok:false` 前端渲染成 `✗` + `f-finish__bad`。不做硬拦截——本仓是通用 agent，不知道项目用什么 linter | `finish.rs::report_contract` / `FinishCard.tsx` |
| ② 用专用 viewer 替代 `cat`，每轮只给 ~100 行 | 已有：`read_file` 的 `start_line`/`end_line` + 256KB 上限 + 「已读到第几行」续读提示 | `tools/fs/mod.rs` |
| ③ 编辑器带滚动与文内搜索 | 等价：`read_file` 区间读 + `search_code` 返回 `文件:行号`，模型按行号回来读那一段 | 同上 + `tools/search.rs` |
| ④ 搜索结果只列命中的文件，不给每处上下文 | 本仓**反其道**：给命中行 + 可选 context 行，但**四道上界**（`MAX_RESULTS` / `MAX_FILES_SCANNED=4000` / `MAX_LINE_CHARS=300` / `MAX_OUTPUT_BYTES=48KB`）保证不淹上下文 | `tools/search.rs` |
| ⑤ 空输出必须显式说明成功 | **此前缺，已修**（`487d764`）：`run_command` 的 `(无输出)` → `(命令已执行成功，没有产生任何输出)`，并有反向对照用例 | `tools/exec/mod.rs::compose` |

④ 的差异是**有意的**：SWE-agent 面向「一次定位一个 bug 的短会话」，本仓是长会话多轮工程，
带上下文的命中更有用；淹上下文的真实风险靠字节上限兜住，而不是靠砍信息。

## 与 Block Goose（Rust）的架构对账（2026-11-24）

Goose 与 Cursor/Copilot 同赛道，但语言相同（Rust），参考价值最直接。它的设计三句话：
**状态机组合而非固定 loop**、**operation 级可插拔**（工具执行 / 审批 / 压缩都是"operation"）、
**状态驱动恢复**（从持久化对话让状态机决定下一步，不靠内存）。

| Goose 的做法 | 本仓 | 评价 |
| --- | --- | --- |
| 状态机 + operation 可插拔（审批/压缩是插槽） | `run_loop` 是显式 `loop { }`；压缩/重试/收尾是**命名函数**（`compact_with_llm` / `force_compact` / `finalize_run`），不是可替换的 operation | **架构不同但等价**：Goose 的插槽服务"用户可编排 agent"，本仓是单用户自托管、行为固定，显式 loop 更易读也更好测（每条分支都有反向对应用例） |
| 状态驱动恢复：从持久化对话重建，状态机推下一步 | `recover_runs` → `spawn_run` → `rebuild_messages_from_history` + `heal_orphan_tool_calls`；**只修内存不写回 DB**，每次重建重新自愈一次、幂等 | **本仓更简**：Goose 要序列化整个状态机，本仓只要"消息行 + 自愈规则"，且原始历史永不改（审计可查） |
| 审批闸（approval）作为 loop 阶段 | 没有。全仓唯一阻塞交互是 `ask_user_question`；能力闸只有 `MUTATING_TOOLS` 名单 | **有意不做**，见 `docs/DESIGN-codex-parity.md` ①/B1（附理由）；不是遗漏 |
| MCP 做工具连接 + ACP 做 agent 嵌入 | MCP 客户端已实现；无 ACP | ACP 是"把 agent 嵌进别的宿主"，本仓是单进程 HTTP 服务，形态不同 |
| Python/Kotlin 绑定只覆盖 provider/streaming/compaction | 无绑定 | 不需要 |

结论：**不改架构**。Goose 的可插拔 operation 是为"第三方在它上面搭产品"服务的；
本仓的显式 loop + 命名函数是为"无人值守自迭代、每条判据都要能被反向对照证明"服务的。
两者优化目标不同，照搬会丢掉本仓最有价值的东西——可读性。

## 与 OpenHands（已拆为多仓库）的对账（2026-11-24）

OpenHands 现在拆成 `OpenHands`（Canvas 前端）/ `software-agent-sdk`（Python SDK + Agent
Server）/ `typescript-client` / `automation` 四个仓库。**只拿到 README 层**（其上游仓库内的架构文档与 OpenAPI 契约抓不到，网络受限），但有一处足够清楚：

| OpenHands | 本仓 | 结论 |
| --- | --- | --- |
| 服务端 OpenAPI 契约 → **生成** TypeScript 客户端 | **手写**类型（ADR-17 明确不加 schema 导出端点），靠 `apiContract` 门禁 + 注释指回代码 | 架构不同，各自有成体系的门禁；**不照搬**（生成链路会引入 Rust→TS 的构建期依赖，与「单二进制、`cargo build` 即交付」冲突） |
| REST + **WebSocket** 做流式 | **SSE**（`text/event-stream`） | SSE 单向、自动重连、可穿透中间设备；本仓场景不需要客户端→服务端的高频推送通道，选型正确 |
| 事件与对话是**服务端一等对象**，客户端订阅 | `run_events` 表 + SSE + `since=seq` 续传 | 同构；本仓多了三层回收（终态清重型事件，只留 `outcome` 摘要） |

**新增的可执行判据**（这条对账唯一的直接产出）：手写响应类型与后端 `json!` 键做
**双向**差集。它守的正是 OpenHands 靠代码生成免费获得的那层保证——本仓没有生成，
就得有一条判据补上。边界如实写明：只覆盖 `json!` 手写键的响应，`#[derive(Serialize)]`
的仍靠注释。

## 与 Gemini CLI 的对账（2026-11-24，README 层）

只拿到项目结构层（深层架构在 `packages/` 内，网络受限抓不到）。两处可对：

| Gemini CLI | 本仓 | 结论 |
| --- | --- | --- |
| `GEMINI.md` **逐级向上收集**（monorepo 每层一份都生效） | `AGENTS.md` **只读工作区根一份**，不向上找项目根、不向下递归子目录 | 差异已记在 `docs/DESIGN-codex-parity.md` ⑤；本仓单工作区模型下够用，monorepo 场景要换工作目录——已知取舍 |
| `--output-format stream-json`：TUI 消费的事件流**原样外露**给脚本 | 无 CLI headless 模式；但 `GET /api/runs/:id/events` 的 SSE 就是同样的 typed 事件流（`block_start` / `block_delta` / `block_done` / `block_persisted` …），脚本用 `curl` 即可消费 | **同构**。本仓把「事件流」做成了 HTTP 契约而不是 CLI 开关——一处实现，网页与脚本共用 |
| 内置工具两档（文件/Shell/Web + MCP） | 内置工具（文件 / Shell / 检索 / 交互 / 协议 / 子代理）+ MCP 客户端 + 插件；**数量以 `tools/mod.rs` 与 `tool_assembly.rs` 为准** | 本仓多一层插件；Web 能力靠 MCP（`docs/DESIGN-codex-parity.md` ⑨ 已记） |
| checkpointing / token caching | `run_events` 三层回收 + `messages` 表；无独立 token 缓存层 | 本仓的「缓存」由上游前缀缓存承担（system 逐字节稳定），不在进程内另做 |

结论：**不改**。这是第六条排除性结论。

## 与 sst/opencode 的对账（2026-11-24，读 `dev` 分支源码 + docs mdx 原文）

opencode 是 TypeScript（Bun + Effect + Drizzle + SQLite），服务端常驻 + SSE + React 前端，
**形态与本仓最接近**，所以对得最细。取数：`raw.githubusercontent.com/sst/opencode/dev/<path>`，
tree sha `331010a1`；文档正文在 `services/site/src/docs/content/*.mdx`（不在 `packages/`）。

六项逐条核对，**本仓全部已有对应物**，其中两处本仓更强：

| opencode | 本仓 | 结论 |
| --- | --- | --- |
| 压缩 = 新增一条 `type:"compaction"` 消息，读边界取「最后一条 completed compaction 的 seq」；`metadata.keepID` 指向保留下来的原文；原文不删只不可见 | 压缩 = 新增检查点行，被摘要过的行标 `superseded_by` 指向它；`load_history` 只取 `superseded_by IS NULL` | **同构，本仓更简**：不需要 `keepID`，因为被取代的行本来就在库里、有 `surface_seq` 可寻址。三条边界（`latest`/`local`/`Model.Ref`）是 provider 原生压缩带出来的复杂度，本仓不做原生压缩就没有这三条 |
| `/message`（全量）与 `/context`（模型实际看到）两个端点 | 同一端点 `include_superseded` 两种可见集 | **同构**。参数写法比两个端点省一次路由，前端 `api.messages` 两端都显式写出（`api.test.ts` 有回归用例） |
| SSE 直播流**明确易失**（`SubscriberCapacity=4096` + `Queue.dropping`，溢出即踢掉该订阅者）+ 另一条 `?after=<seq>&follow=true` 的持久日志流带 `log.synced` 水位 | `broadcast::channel(512)` + **`Lagged` 时回 DB 补齐**；`/api/runs/:id/events?since=<seq>` 重放再切实时 | **本仓更强**：事件在库里，丢帧能补；opencode 踢掉订阅者后要靠 `server.connected` 整体重新水化。代价是本仓要多一次 DB 读 |
| 工具 `description` 写成**实际配置的函数**（shell 名 / Code Mode 变了就重建），有快照测试断言 | 工具描述是 `&'static str` 字面量，**无配置依赖**，因此不需要重建 | **不适用**：本仓没有「同一个工具按模型/模式换描述」这回事。若将来加（例如按模型切 `edit`/`patch`），opencode 的写法可以直接照搬 |
| 权限是独立一层 `Permission.Service`（`assert`/`ask`/`allows`），规则 `allow\|deny\|ask` + 通配符 + **最后命中者胜**，`always` 落成项目级 durable 规则；**明文写「列表可见性 ≠ 执行授权」** | 唯一阻塞交互是 `ask_user_question`，能力闸只有 `MUTATING_TOOLS` 名单 | **有意不做**（`docs/DESIGN-codex-parity.md` ①/B1 已记理由）。但「列表可见性 ≠ 执行授权」这句话值得记住——将来若加「按 agent 过滤工具」，别把授权顺手塞进去 |
| 能力/限额是数据（`capabilities{tools,input,output}` + `limit{context,output}`），**每 step 重读**，兜底值在文档里明说「是假设不是探测」 | `CapabilitySnapshot` 每工具轮比较 `workspace_exists` + `mcp_revision` + `plugins_revision`，不一致即重建 | **同构**。本仓按「能力签名变了才重建」，opencode 按步重算——本仓更省，因为本仓的模型能力不随 step 变 |

**两处 opencode 的教训（反面）**：

- `location-services.ts` 给每个访问过的目录建一张服务图，`idleTimeToLive: Duration.infinity`——
  **永不淘汰**。这是「长期跑必然涨内存」的根源。本仓 `McpManager.roots` 有
  `PROJECT_ROOT_IDLE_KEEP` + LRU + `MAX_PROJECT_ROOTS=8`，正好补上这一层。**不要学它**。
- durable `event` 表只按 aggregate 删，**没有时间维度保留策略**。本仓 `run_events` 有三层回收
  （`prune_stale_run_events` + 终态同事务删 + 按会话删），没有这个问题。

**结论：不改。这是第七条排除性结论。** 后续若有人想「引入审批闸」或「加 provider 原生压缩」，
先读这一节：前者已在 `docs/DESIGN-codex-parity.md` 判过，后者会连带引入三条 `Boundary` 分支。

## 与 cline / Roo Code 的工具说明契约对账（2026-11-24）

读的是 `main` 分支源码（`raw.githubusercontent.com` 直读）。**注意 cline 已重组为 monorepo**：
网上博客引用的 `src/core/prompts/system-prompt/tools/*.ts` 现在全部 404，实际在
`sdk/packages/core/src/extensions/tools/`。

两条最有价值的结论：

**① 描述里的数字必须与执行常量同源（本仓已补判据）**

cline 把上限抽成共享常量再在描述里插值：描述模板里的 `${MAX_READ_LINES}` 来自
`cline/executors/output-limits.ts`，而执行器 `cline/executors/file-read.ts` 用的是**同一个对象**——
「描述承诺的上限」与「实现执行的上限」物理上不可能漂移。Roo Code 的做法同理：
它的行数常量在 `roo/native-tools/read_file.ts` 定义、由 `roo/tools/ReadFileTool.ts` 导入。

本仓 `run_command` 的描述手写着「默认 60s，最大 300s」「超过 2000 行或 50KB」，而常量在
`tools/exec/mod.rs`——两组数字之间没有任何联系。本仓 `description` 是 `&'static str`，
插值要改成 `String`，为纯展示字段引入运行期拼接不划算；**改用判据**
`run_command描述里的数字与常量一致`（把常量拼成期望串再去描述里找）。已双向反向对照。

**② 「拒绝」不能当成「工具坏了」**

cline 的用户拒绝回的是 `{ error: "<reason> — NOT a tool or system failure. Clarify with
user before proceeding." }`，`isError: true`。那句后缀解决的是真实退化：模型把「用户拒绝」
误判成「工具故障」然后反复重试，把审批闸变成摆设。

本仓 `ask_user_question` 的拒绝路径（`ask::render_answer` 对 `cancelled` 返回
`Err(decline_message(..))`）**已有等价且更强的措辞**（2026-11-24 读实现核实，此前这里
写成「文案缺这句」是没读代码就下的结论，已纠正）：
「用户拒绝回答本次提问。**不要重复提问同一问题**：请按你自己的判断继续，并在交付说明里
写明你采用的假设与理由……例外：若本问是为了授权一个不可逆动作，默认值是不做。」

它比 cline 那句「NOT a tool or system failure」更进一步：不只说明「不是故障」，还给出了
拒绝后的**具体下一步**（按假设继续 + 写明假设）与**唯一例外**（不可逆动作默认不做）。
将来加审批闸时照抄这一段，而不是照抄 cline。

**反面教材（不要学 Roo）**：它的描述/实现已经漂了三处且无人发现——`apply_diff` 描述写
`start_line` "required" 而 schema 的 `required` 不含它、`execute_command` 把 `cwd`/`timeout`
标 optional 却写进 `required`、`read_file` 的 `mode` 枚举不校验非法值。**说明这类项目
也不存在值得羡慕的机制**；本仓那条「描述不得声称已删除能力」的方向是对的。

**结论：不改架构。这是第八条排除性结论。** 新增的判据只有 `run_command` 一条；
其余 18 个工具的描述里若出现数字，将来同法补。

## 检查点的实际形态（2026-11-24 从生产库核实，别重查）

压缩检查点是一个 **JSON 信封**，`content` 里五个字段（`summary` / `checkpoint` /
`tokens_before` / `tokens_after` / `dropped_count`）。其中 `checkpoint` 是**给模型的
完整指令文本**，结构是三段：

1. **英文引导语**（`CHECKPOINT_PREAMBLE`）：说明这是自动生成的检查点、把内容当背景而
   不是活动指令、「只回应此检查点之后的最新 user 消息」。
2. `<compacted-summary>…</compacted-summary>`：中文摘要正文，六节结构
   （Primary Request and Intent / Key Technical Concepts / …）。
3. `SUMMARY_END_MARKER`：「respond to the message below, not the checkpoint above」。

英文引导语 + 中文摘要**不是语言不一致**：引导语是指令，摘要才是内容。

**消息顺序**（生产库实测）：检查点是**保留序列的第 1 条**，后面紧跟被保留的近期消息。
所以「respond to the message below」指向的是那些保留消息，不是它自己——若哪天有人
把检查点挪到最后，模型就会收到「回应下面那条」而下面什么都没有。顺序是这个协议的一部分。

实测压缩效果：`483,952 → 26,552 token`（折叠 93 条）、`602,972 → 548,919`（折叠 16 条）。

## 与 goose / OpenHands 的故障处理对账（2026-11-24）

读的是 `block/goose` 的 `crates/oi-kit-*` 与 `OpenHands/software-agent-sdk`
（OpenHands 主仓已拆，agent 与 runtime 的故障逻辑都在 SDK 仓里）。

**四条的结论，三条「不适用」、一条挖出了真实缺陷**：

| 面 | 两家怎么做 | 本仓 | 判断 |
| --- | --- | --- | --- |
| 崩溃恢复 | 都不做状态机重放。OpenHands 扫未闭合 action 补 `AgentErrorEvent`（`recovery_reason="server_restart"` + `ErrorClassification(kind,retryable)`）；goose 更狠，把「有请求无响应」的 assistant 请求**整条删掉** | `backfill_dangling_tool_results` 补占位行 + `heal_orphan_tool_calls` 读时自愈，**不重跑工具** | **同构**。「工具已执行但结果没落库」这个窗口两家都没解决（goose 丢弃、OpenHands 合成 error），本仓也不必自创重放 |
| 恢复次数上界 | goose 把 attempts 写在 kickoff 消息的 `metadata` 里（落库，重启不归零）；OpenHands 有 conversation lease 防多实例 | **原先没有** | **已修**（`d4c2080`）：`recover_attempt:<run_id>` 存 settings，超 3 次转 error |
| 重试上界 | OpenHands 三层：次数(5) + 单次等待超 Retry-After 就停 + **累计耗时 > 2× 单次超时**；goose `MAX_RETRIES=3` + 永久 400 标记 | `RETRY_DELAYS_SECS` 表长即次数(6)，唯一一处定义 | 次数上界本仓更清楚。**「累计耗时预算」值得抄但未做**：本仓最坏 6×300s + 500s 等待 ≈ 2300s 才判死 |
| 部分成功 | 两家都没有 run 级「部分成功」，靠逐步落库 + 末尾 error 事件 | `finish.rs` 的 `done/partial/blocked` 是**模型自报**，比两家强；但 `runs.status` 无 `interrupted` | 中断的 run 被静默重排队，用户看到「又跑了一遍」而不是「上次断在第 3 步」 |
| 可观测性 | OpenHands 有 `/alive` `/ready` + `ServerInfo`；goose 是 LLM 驱动的 `/doctor`（会**自动换 provider**） | `health/mod.rs` 的 `degraded_because` 判据码远厚于两家 | **不适用**。goose 那种「探测后自动改写配置」正是本仓「探测会给出假绿」那条注释否决过的 |

**一个值得单列的观察**：OpenHands 的 `error_classification.py` 把 `quota` 与 `auth`
分开，并要求 `user_action: "none"|"retry"|"settings"`。本仓 `LlmError::kind()` 里额度
耗尽落到 `upstream`，watchdog 看到 degraded 分不清「该重启」和「该充值」。这是**已知
的小缺口**，未修——要加得先确认前端是否需要这个分流。

**未做且不打算做的**（写清楚免得下次重议）：
- OpenHands 的 `StuckDetector`（action/observation 重复模式检测）：本仓 `RecoveryBudget`
  （压缩 1 次 / 重试 6 次 / 续写 3 次，各自独立）+ `LlmError::recovery()` 三档已在更小
  的面上解决了「别在同一个错误上转圈」，再引一套模式检测是重复建设。
- 事件溯源 / conversation lease / 多实例语义：单进程单用户不需要。

## 与 charmbracelet/crush 的数据模型对账（2026-11-24，自读 main 分支源码）

crush 是 Go 写的终端 agent。**只看数据模型**（LSP 那部分见上面「不做 LSP」那节）。

**它只有 8 张表**（`internal/db/models.go`）：`sessions` / `messages` / `files` /
`read_files` / `enabled_skills` / `disabled_skills` / `mcp_enabled_servers` /
`mcp_disabled_servers`——后四张是「禁用列表」。

三个与本仓的结构性差别：

| 面 | crush | 本仓 | 判断 |
| --- | --- | --- | --- |
| 消息内容 | `Message.Parts` **单个 string**（`internal/db/models.go`），所有内容塞在这一列 | `messages` 分列：`content` / `tool_calls` / `tool_result` / `images` / `kind` / `surface_seq` | **本仓更适合长会话**：分列让「按角色/类型查」「只取某几列」都是 SQL 层的事（`recent_text_messages` 只读 8 行而不是全列，注释里记了实测代价）。crush 的 `Parts` 每次都要整段反序列化 |
| 任务状态 | **没有 `runs` 表**——一轮的进行/结束全在 `Message` 的 `finished_at` 与 `parts` 里 | 独立 `runs` 表（`status` / `phase` / `error` / `finished_at`）+ `run_events`（SSE 重放） | **本仓需要它**：服务端权威状态 + 断线续传 + 「同一会话至多一个活跃 run」的部分唯一索引，都建立在 `runs` 上。crush 是终端 TUI、无断线重连语义 |
| 压缩产物 | `Message.IsSummaryMessage int64` 布尔位（消息表里标记哪条是摘要） | `role='summary'` + `superseded_by` 替换语义 | **本仓更完整**：crush 的布尔位只说明「这条是摘要」，被摘要的原文怎么隐藏要另想办法；本仓的 `superseded_by` 指向摘要行，读时一句 `IS NULL` 就得到正确的可见集 |

**一个值得注意的选择**：crush 用 **sqlc 代码生成**（`// Code generated by sqlc. DO NOT EDIT`），
SQL 与 Go 类型从一份 schema 生成；本仓是**手写 SQL + 手工 `row_to_*`**。
两种取向各有权衡：sqlc 消除「SQL 与结构体漂移」，但引入 schema 文件 + 生成步骤 + 版本锁定
（crush 锁 `sqlc v1.30.0`）；本仓手写则靠 `RUN_COLUMNS` / `MESSAGE_COLUMNS` 这类**单点列清单**
加 `row_to_*` 同文件，漂移风险由「列清单只有一个定义」兜住。
**判断：不引入 sqlc**——Rust 侧对应的生成器（如 `sqlx` 的离线模式）会把构建变成两段式，
本仓曾用「权威 DDL 内存建库再比对」（`align_columns`）处理同一问题，2026-11-25 随迁移层一起删除——现在版本不符直接归档重建，不再需要列级对齐。

**结论：数据模型不改。** crush 的单列 `Parts` 更适合「读一条消息的全部内容」这一种访问模式，
本仓的访问模式明显更多（按会话取可见集、取最近 N 条、按 kind 过滤、按工具调用查路径），
分列是对的。

## 「上下文里的文件」（`touched_paths`）——规则 `globs` 档的唯一输入

**没有独立表**：本会话「碰过哪些文件」是从**消息历史推导**的——
`db::tool_touched_paths(session_id)` 取最近 `MAX_TOUCHED_ARGS`(50) 条
`role='tool'` 且 `tool_name IN ('read_file','write_file','edit_file')` 的消息，
从 `tool_args` JSON 里抽 `path` 与 `edit_file` 的 `files[].path`。

消费方三处：
- `ContextHits::compute` —— 轮边界比「命中集合变了没」，变了才重渲染 system。
- `manual_compaction` / `polish` / `routes::prompt` —— 各自取一次。
- `rules::body_rule_names(cwd, touched)` —— 判哪些规则带 `globs` 且命中，
  命中的才把**正文**注入 system（未命中的只留索引行）。

**与本仓对账过的 crush 有个语义差别，别照搬它的表**：crush 的 `read_files` 表记的是
「**读过**」（`session_id + path + read_at`），本仓记的是「工具**参数里出现过**」——
含 `write_file` / `edit_file`，不只是读。本仓的口径更宽，因为规则 `globs` 关心的是
「这个文件是不是本轮工作的一部分」，写和改同样算。

**为什么不做独立表**：多一张表就多一处「写入时机」和「会话删除时的级联」要维护
（见 `数据与回收.md` 的级联清单），而推导版的代价只是每次扫 50 行 + 解析 JSON，
在轮边界这个频率上不成问题。

**一个已修的坑值得记**：2026-11 旧代码用**上一轮的** `touched` 重算命中集合，
于是 `hit == 上次的 hit` 恒成立（输入没变，输出当然不变）——「模型打开文件后规则才生效」
这条语义在轮内**从未生效过**。修法就是 `ContextHits::compute` 每次**重新取库**。

## 工具 schema 的 DSL（`tool_schema.rs`）：新工具必须用它

**现状**：4 个模块已迁移（`finish.rs` / `polish.rs` / `todo.rs` /
`routes::tool_registry.rs`），其余内置工具仍是各自手写的 `serde_json::json!`。

**为什么要有它**：手写时「对象 + 显式 `additionalProperties`」这个形状抄了十几遍，
字段名/必填/开放性的口径各写各的，改一处就要全文检索。

**三个 API**（`crates/app/src/tool_schema.rs`）：

| 函数 | 用途 |
| --- | --- |
| `object(props: &[(&str, Schema, bool)])` | 对象节点，第三元是「是否必填」；**始终**显式写 `additionalProperties` |
| `params_object(props)` | **参数根**专用：与 `object` 只差一处——根节点**不写** `additionalProperties` |
| `string` / `int` / `bool_` / `array` / `enum_str` | 叶子类型 |

**`params_object` 为什么不能直接用 `object`**：OpenAI 协议里参数根是**开放对象**，
写死 `additionalProperties: false` 会让带额外键的调用在部分网关上被直接拒收。

**新增工具必须用本 DSL 声明参数**；既有手写 schema 逐批迁移，迁移时保持 `Value` 语义等价
（`additionalProperties` 当前一律 `true`，因此迁移不改线上行为）。

## 工具参数的「形状抖动」：把 JSON 数组写成转义字符串（2026-12-04 实测）

**现象**：`finish_task` 里 `blocks 必须是数组（每个块是 {t, …}）` 是最常见的一条失败。

**根因（抽查库里 5 条全部同一形态）**：整份 `arguments` 是合法 JSON，只有 `blocks` 那一格是
**转义过的 JSON 文本**：`{"status":"done","blocks":"[{\"t\":\"text\",…}]"}`。
同一段内容模型**下一轮就写成正常数组**（库里能一一对上）——所以这不是「模型不会写」，
而是一次双重编码的抖动。另有偶发的「只写一个块对象、忘了包数组」。

**取向**：为一次形状抖动拒掉一轮（真实上游请求 + 用户多等一轮）不划算，所以在本地解开：
`finish.rs::as_array_lenient` = 解一层字符串化 JSON（最多两层）+ 把单个对象当成一个元素。

**容忍的边界（很重要）**：只宽到「形状」为止。解不开的字符串（`x` / `123` / 半截 JSON）
**仍报原错**——把乱码当内容比让模型重写一次坏得多。`items` / `head` / `rows` 同一抖动同理，
然而实测库里这三条错误**零次**，属于预防性加固。

**同类问题的判据**：任何「像 JSON 但其实是字符串」的字段报错，先去看库里那次
`tool_calls` 的原文，判断是「模型不会写」还是「双重编码抖动」——两者的处置相反。

## 优化指令（polish）的全量上下文（原 `指令优化全量上下文.md`，2026-12-05 合并）

适用条件：改 `crates/app/src/polish*`、`rules::render_full_for_prompt`、
`memory::render_full_for_prompt`，或排查「点优化很慢 / 注入到底多大 / 缓存有没有命中」。
设计取舍见 `docs/DESIGN-system-instruction.md` §6.2 与 `docs/CONFIGURATION.md`。

- **两档渲染不是一份**：主对话每 run 用 `rules::render_for_prompt(touched)` + `memory::render_for_prompt`
  （索引行）；polish 用 `rules::render_full_for_prompt` + `memory::render_full_for_prompt`（正文）。
  两条链共用 `collect`，只有渲染函数不同；`frontend/gates/polishContract.test.mjs` 的「上下文来源」
  读的是**全量那两个函数名**，改回索引档立刻红。
- **全量档 28.4 万字符 / `input_token` 13.9 万**；同前缀第二次 `cache_read_token` 13.888 万
  （**99.93% 命中**），而端到端只从 40.3s 降到 37.0s——**瓶颈是输出生成，不是 prefill**。
  别用耗时判断缓存，查网关 `request_logs.cache_read_token`。
- **`in_chars` 不是上下文大小**：它是用户那条草稿的字符数（实测 52）；注入量看 `ctx_chars`。
- **顺序稳定是缓存的前提**：`memory::render_full_for_prompt` 按 `path` 字典序排，不用
  `MemoryItem::score`（层 + mtime）——顺序抖一次整份 prefill 就得重算。
  护栏 `memory::tests::全量渲染逐字稳定且与mtime无关`。
- **超时两级必须成对改**：服务端 `POLISH_DEADLINE_SECS = 280` < 下层 `REQUEST_TIMEOUT_SECS` 300；
  客户端 `POLISH_TIMEOUT_MS = 320_000`（晚于服务端到期，回程余量 ≥ 10s）。标题用独立常量
  `TITLE_TIMEOUT_MS = 120_000`（与 `TITLE_DEADLINE_SECS` 对齐），不共用 polish 那个。
- **上游泄漏身份模板不是本仓缺陷**：flash-lite 会把 `<model_identity>` 段粘在产物末尾；
  处置在成品侧 `decide::strip_identity_leak`（按**句**删，只认五个特征串，不收「你是」/「you are」），
  删完不得为空，条数经 `removed_identity` 回前端。
