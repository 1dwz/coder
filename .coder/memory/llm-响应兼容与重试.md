---
description: LLM 响应兼容与自动重试
---
# LLM 响应兼容与自动重试

适用条件：改 `crates/app/src/llm/mod.rs` 的响应解析/流式读取、`llm::LlmError` 分类、
`agent/mod.rs::stream_round` 与 `agent/compaction.rs::RecoveryBudget`、
或排查「任务莫名结束/正文只有一半/只有思考没有正文/上游 200 却报解析失败」时，以本文件为准。

## 两类真实故障的根因（2026-10-07 用户报，已修）

1. **200 + 纯文本（非 JSON）**：旧实现 `parse_reply` 直接 `serde_json::from_str` 失败 →
   `LlmError::Parse` → `recovery() = GiveUp` → 任务立刻失败。而那段文本**就是**回答。
2. **流式半截断 / 只有思考**：旧 `spawn_stream_reader` 在连接关闭时**无条件补一个 `Done`**，
   于是「上游没说完」被当成「模型说完了」；只有思考时正文为空，又落进「空轮」分支，
   追问文案是「你没有输出任何内容」（与模型看到的事实不符）。

## 正确值 / 反直觉点（别凭记忆）

- **连接关闭 ≠ 上游说完了**。判据是协议层结束信号：`finish_reason` **或** `[DONE]`，**两者任一即可**
  （大量网关只发其一，只看 `[DONE]` 会把正常结束误判成断流，每次请求白重试一轮）。
- 都没有 → 投递 `LlmError::Incomplete`（**可重试**），不补 `Done`。
- `Incomplete` 走 `Recovery::RetryAsIs`；它**不压缩上下文**（旧文档写「流式中断同样走溢出自恢复」是错的）。
- **带输出的断流不能重发本轮**：前半段已逐 token 转发前端并落 `delta`/`block_delta` 事件，
  重发会让同一段文字在界面上出现第二遍（`block_delta` 是**追加**语义）。改为留半截 + 插续写提示。
- 交付物是「半截 + 续写」**拼接后的全文**（`agent::run_exec` 的 `carry`）；只交付续写那一段 →
  刷新后正文从中间开始。
- **`Incomplete` 的配额与抖动重试分开**（`RecoveryBudget::stream_continues` / `MAX_STREAM_CONTINUES = 3`
  与 `retry_used`），互不占用；追问续写另有一份 `continues_used` / `MAX_CONTINUES = 2`。
- **一次调用的重试 = 固定阶梯**（2026-10-19 改，旧实现是 2s/4s/8s + ±20% 抖动、最多 3 次）：
  `RETRY_DELAYS_SECS = [3,5,10,60,120,300]`，**表长即次数**（`MAX_RETRIES` = 6，最多 7 次请求）；
  单次等待 = `max(阶梯档位, 上游建议)` 并受 `MAX_RETRY_WAIT_SECS = 300` 封顶（否则「停止」要等上游给多久）。
- **上游建议来自三个头，按最早到期取一个**（`retry_after_from_headers_at`）：`Retry-After`（秒或
  HTTP-date）、`x-ratelimit-reset-after`（相对秒，向上取整）、`x-ratelimit-reset`（epoch 秒）。
  **429 与 5xx 一视同仁**——旧实现 `500..=599 => Server(detail)` 把该头丢了，`503 + Retry-After` 不被尊重。
- 重试等待实现**可替换**（`RetryWaitFn` + `OnceLock`，测试用 `noop_retry_wait`）：
  但**不得改成 spawn 延时任务**——等待被 `stream_round` 的 `select!` 包着，
  换成后台任务会让「停止」最长等满 300s。
- 重试过程上报：`ChatEvent::Retry{scope,attempt,max_attempts,delay_ms,kind,message}`，
  由 llm 层经回调抛出、agent 转 `sink.emit`；`runs.phase` 同期为 `retrying`。
  前端只保留**最后一条**（重试是状态不是历史），阶段条文案在 `retryStatus.js::retryChipText`。
- 追问次数用尽的三种情形（截断 / 只思考 / 未 finish）**必须以 error 收尾**，
  不得落到「按完成结束」那一支（那会把半截或空内容当交付物，status=done 却什么都看不到）。
- **200 + 非 JSON 的兼容阶梯顺序**（`compat_reply_from_non_json`）：
  ① SSE 正文 → ② 拆信封（`data`/`result`/`response`）→ ③ 错误页归 `Server`（可重试）
  → ④ 纯文本当正文 → ⑤ 都不成立才 `Parse`。
- **错误页判定的两道闸**：短（≤ `INTERSTITIAL_MAX_CHARS` = 400 字符）**且**含特征词
  （`<html`/`bad gateway`/`cloudflare`/`no healthy upstream`/…）。只看词会把正常正文误判成错误页。
- `parse_reply` 对**信封形状**的处理不能只靠 `serde_json::from_str`：所有字段都是 `#[serde(default)]`，
  `{"data":{choices…}}` 会「成功」解成 `choices: []`。因此**先看解出内容没**，没内容再拆信封
  （顺序颠倒会把真回复也走一遍拆信封）。
- 流式侧**先确认是 SSE 再按空行切**（`llm::spawn_stream_reader` 的 `sse_confirmed` / `data_line_at`）：
  非 SSE 的正文（完整 JSON、纯文本）自己也可能含空行，先切就再也拼不回可解析的整段。
- `data_line_at` 的 `from` 参数是「上次扫描结束时的 `buf.len()`」，函数内部回退 `NEEDLE.len()-1` 字节；
  行首判据直接看 `buf[i-1]`（不回退到切片外）。
- 网关无视 `stream:true` 直接回完整 JSON/纯文本时：拆成等价事件序列下发
  （`fallback_events_from_non_sse` + `reply_to_events`），**请求侧仍照常发 `stream:true`**。

## 护栏测试（反向对照都已实测）

| 用例 | 反向对照 |
| --- | --- |
| `llm::tests::流式无结束信号时上报不完整` | 改回「无条件补 Done」→ 红 |
| `llm::tests::非JSON纯文本当作正文` | 去掉兼容阶梯 → 红（报 `Parse`） |
| `agent::tests::流式断流后自动续写且交付拼接全文` | 关掉 `is_midstream_break() && saw_output` 分支 → 红 |
| `agent::tests::只输出思考时追问正文并交付`、`持续只有思考时有界收尾` | 让 `reasoning_only_finish` 恒 false → 两条都红 |

## 活体验收（2026-10-07，对已部署的 coder.exe + 假上游真打）

三个场景各自建会话、`PUT /api/settings` 指向本地假上游（`127.0.0.1:1309x`），再 `POST /api/chat`：

| 假上游行为 | 结果 |
| --- | --- |
| 200 + `text/plain` 纯文本（非流式） | `status=done`，正文即那段文本（旧行为：`Parse` → 任务判死） |
| 流式半句后立刻断（**每次都断**） | `status=error` + 明确原因（「上游连续在未给出结束信号…前断开」），且已收到的半截内容仍落库——有界收尾，不静默；请求数受 `MAX_STREAM_CONTINUES=3` 约束 |
| 流式半句后断、**第二次正常收尾** | `status=done`，交付物 = `【前半段】【后半段】`（**拼接全文**，不重复、不丢前半） |
| 流式只给 `reasoning_content` + `finish_reason=stop` | `status=done`，追问后交付正文（追问文案含「没有任何正文」） |

> 已确认的**交付顺序**：`status=done` 时 `messages` 表里 assistant 行就是拼接后的全文，
> 故前端刷新（从 DB 重建）看到的与流式期一致。
