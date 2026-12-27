# 任务持久化设计：彻底前后端分离（F5 刷新不再杀任务）

> **时效说明**：2026-11 已按新树回写前端落点；旧树（`frontend-legacy/`）已整份删除。
> 现行前端是 `frontend/src/**`（React 19 + TypeScript）；本节其余结论（后端行为、常量、判据）仍然有效。


> 状态：**已实现**（`runs` 表 + `run_events` 事件日志 + `RunManager`/`RunSink`；见
> `runs/mod.rs`、`db/`、`routes/runs.rs`）。
> 本文保留为设计记录，描述任务生命周期从「前端连接」迁移到「后端 Run 实体 + DB 事件日志」的方案。
> 前端只负责提交与订阅渲染；刷新 / 切换会话 / 断网均不影响后台任务。
>
> **时效定位**：§1–§3 的根因与架构不变式、§8 的边界与取舍**仍然有效**，是这套设计的依据存放处。
> §4–§7 与 §9 是**当时的改造草案**，落地后签名与命名已漂，别按字面去找符号：
>
> | 文中写法 | 现行实现 |
> |---|---|
> | `run_chat_inner(state, session_id, content, &sink, true)` | 入口统一为 `run_dispatch(state, run_id, model_override)`，内部调 `run_exec` |
> | `sink.is_cancelled()` | `sink.cancelled()`（同步判据）+ `sink.cancelled_changed()`（可打断的等待，用于与工具执行、摘要、LLM 建立竞速） |
> | `sink.emit(ev).await` **恒成功** | `sink.emit(&ev) -> bool`：返回 false 表示**落库失败（DB 故障）**，调用方以 error 收尾；与「客户端断开」无关，后者只断订阅 |
> | `backfill_tool_results`（断开补插） | 拆成写入侧 `platform::db::backfill_dangling_tool_results`（`run_exec` 入口先补历史缺口）与读取侧 `heal_orphan_tool_calls`（只修内存序列，不写库） |
> | `startChat(sid, content)` / `subscribeRun(runId, onEvent)` | 均已扩参（模式 `mode`、图片、`since` 等），`subscribeRun` 的 `since` **必须从 0 重放** |
>
> 现行表结构、事件回收与恢复链路的权威读数在 `.coder/memory/数据与回收.md` 与
> `.coder/memory/agent-任务生命周期.md`；`runs` 表另有后续新增列（`images` /
> `user_message_id`），本文 §3 的建表语句只到设计当时（`mode` 列已 DROP）。

---

## 1. 根因分析（现状为什么 F5 杀任务）

| # | 环节 | 现状 | 问题 |
|---|---|---|---|
| 1 | 提交 | `POST /api/chat` → `tokio::spawn(engine::agent::run_chat)`，事件经 mpsc → SSE 流 | 任务与 SSE 连接**同时诞生** |
| 2 | 事件 | `emit(tx, ev) = tx.send(ev).await.is_ok()` | **接收端断开 → 返回 false → agent 循环 `return None` 终止** |
| 3 | 断开 | F5 刷新 → 浏览器关闭 fetch → axum 销毁 SSE 流 → `ReceiverStream` drop → `rx` 关闭 | 下一次 `tx.send` 失败 → **任务被杀** |
| 4 | 状态 | busy / runPhase / runningToolsRef / 打字机队列 / 流式气泡全在 React 内存 | 刷新即丢，无法恢复 |
| 5 | 归档 | 消息/工具结果在事件发送后才入库；运行中状态（thinking/工具进行中/delta 文本）不入库 | 中途断开连"半成品"都没有 |

根因一句话：**任务执行被设计成"SSE 订阅的附属品"，而不是服务端一等公民**。
"多个任务切换同步问题"是同一根因的表象——切换会话只是前端换了视图，任务依然挂在旧连接上，fetch 一断就死。

## 2. 目标架构

```
浏览器(React)                    服务器(Rust/Axum, 持久)
┌─────────────────┐            ┌──────────────────────────────────────┐
│ 提交任务         │ POST /api/chat → 创建 Run(DB) → 立即返回 {run}   │
│ 订阅进度         │ GET /api/runs/:id/events?since=N (SSE, EventSource│
│   EventSource    │   自动重连+Last-Event-ID 断点续传)                  │
│ 取消             │ POST /api/runs/:id/cancel                          │
│ 恢复             │ GET /api/sessions/:id/active-run                   │
└─────────────────┘            └──────────────────────────────────────┘
                                   Run 实体（DB runs 表：状态快照）
                                   + 事件日志（DB run_events 表：单一事实源，可重放）
                                   + 内存广播（broadcast channel：实时增量，丢帧由 DB 兜底）
```

**核心不变式：任务是「写库 + 广播」的独立实体；SSE 连接只是它众多消费者之一，断开只影响订阅者，不影响任务。**

## 3. 数据层设计（`db/`）

```sql
-- 任务快照（状态机：pending → running → done | error | cancelled | interrupted）
CREATE TABLE runs(
    id           TEXT PRIMARY KEY,          -- run_<毫秒时间戳>-<seq>
    session_id   TEXT NOT NULL,
    user_content TEXT NOT NULL,             -- 本轮用户输入
    status       TEXT NOT NULL,             -- pending|running|done|error|cancelled|interrupted
    phase        TEXT,                      -- thinking|tool|null（侧栏/恢复用）
    error        TEXT,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL,
    finished_at  TEXT
);
CREATE INDEX idx_runs_session ON runs(session_id, created_at);

-- 事件日志（单一事实源：完整重放即可重建 UI；seq = AUTOINCREMENT id，单调）
CREATE TABLE run_events(
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id     TEXT NOT NULL,
    payload    TEXT NOT NULL,               -- ChatEvent 序列化 JSON（serde tag=type 原样）
    created_at TEXT NOT NULL
);
CREATE INDEX idx_run_events_run ON run_events(run_id, id);
```

- **事件即真相**：每条事件先写库拿 seq，再广播 (seq, payload)。事件集合是「一个事实一条事件」：
  正文/思考逐段是 `block_delta`；块的建立与收尾是 `block_start` / `block_done`；
  「这个块的内容已成历史行」是 `block_persisted`（带 `message_id` 与 `block_ids`，
  前端只凭它把 live 块换成消息列表里的那一行；成因与判据见
  `.coder/memory/前端实现要点.md` 的「live 归约：只信事件，不比对正文」）；另有 `usage` / `error` / `done`。
  `since=0` 重放前另有**一帧没有 seq 的 `blocks_persisted` 快照**（`block_id → messages.id`）：
  重放按日志顺序先发块开启、后发落库声明，逐帧渲染会把早已落库的历史工具块先画成
  「运行中」再撤掉（切回运行中会话 / F5 时整屏闪一下）；快照让前端从第一帧起就把这些块
  判为历史。它只是对「订阅那一刻库里已有什么」的聚合陈述，不推进客户端游标。
  早期曾为每一种事实同时发一条 legacy 事件（`delta` / `tool_start` / `tool_result`）与一条 typed 事件，
  造成「正文翻倍」这类线上缺陷；双发已归一，旧类型在启动迁移时清除。
  `block_persisted` 与 `block_done` **不可合并**：前者比后者晚一次 DB 写，提前摘掉 live 块会让内容闪一下。
- **不预先合并 block_delta**：重放更精确、实现更简单（SQLite 本地写入毫秒级）。但活跃 run 的
  逐 token 帧必须有上界（否则单次长输出实测可积累两万余行 / 2.5MB，违反 7x24 的「磁盘有界」），
  现行回收见 §8「事件量」行与 `.coder/memory/数据与回收.md`。
- 旧库自动迁移：`CREATE TABLE IF NOT EXISTS` 幂等。进程重启遗留的 `pending/running` 默认**不置
  `interrupted`**，而是由 `runner.rs::recover_runs` 重新 `spawn_run` 继续执行（设计时拟置
  `interrupted`，实施后改为自动续跑）。
  **2026-11-27 补一条例外**：连续**无进展**的重启（`MAX_RECOVERIES=3`，两次重启之间没有新的
  `messages` 行）超过上限时，`recover_one` 写 `interrupted` 终态并说明原因；两次重启之间
  只要有新消息，计数就清零（正常构建重启不会误杀长任务）。恢复计数与停止标记
  （`recover_attempt:*` / `cancel_requested:*`）在 `finish_run` 的终态事务里删除，
  周期维护另有 `prune_run_control_keys` 兜底清扫。

## 4. 任务管理器（`engine/runs/` + `platform/state.rs`）

```rust
pub struct RunManager {
    active: Arc<Mutex<HashMap<String, RunEntry>>>,   // 活跃 run（进程内）
}
struct RunEntry {
    bcast: broadcast::Sender<(u64, String)>,   // (seq, payload_json)
    cancel: watch::Sender<bool>,               // 协作式取消信号
}
pub struct RunSink { run_id, mgr: Arc<RunManager> }   // agent 持有的事件出口
```

| 方法 | 行为 |
|---|---|
| `create_with_images(session_id, content, images) -> Run` | 同 session 有活跃 run → 409；插入 DB pending；返回 run（内存 RunEntry 由执行入口 `ensure_active` 注册） |
| `sink(run_id) -> RunSink` | agent 拿事件出口（Sender Clone） |
| `sink.emit(ev)` | append_run_event(DB)→seq → 更新 runs.phase → 广播 `(seq, json)`。**不再有"客户端断开"语义**，但**不是恒成功**：返回 `false` 代表落库失败（DB 故障），调用方以 error 收尾（现行签名 `emit(&self, ev: &ChatEvent) -> bool`，非 async） |
| `subscribe(run_id) -> Option<Receiver>` | SSE 实时订阅；无活跃 run 返回 None |
| `cancel(run_id)` | `cancel.send(true)`；pending 态直接置 cancelled |
| `finish(run_id, status, error?)` | 更新终态 + finished_at；**发出 Done/Error 事件**；drop RunEntry（订阅端 recv 得 Closed，SSE 收尾） |

取消语义：**协作式，且能打断正在执行的工具**。agent 每轮 LLM 调用前 / 每个工具执行前检查
`sink.cancelled()`；工具执行本身与取消信号**竞速**（`tokio::select!` 对
`sink.cancelled_changed()`），取消即 drop 工具 future——`run_command` 设了
`kill_on_drop(true)`，子进程随之被杀，无泄漏。上下文压缩摘要与 LLM 建立阶段同样可被打断。

> 设计时写的是「正在执行的工具让它跑完，下一轮边界停止」。**实施后推翻**：那会让
> `background_wait`（上限 24h）/ `run_command`（上限 5min）把停止按钮顶到几分钟以后，即用户报的
> 「点了停止没反应」。现行行为以本节为准；杀整个进程树的强取消仍不做。

## 5. `engine/agent/` 改造（事件通道解耦）

- `run_chat(state, session_id, user_content) -> Option<String>` **签名去掉 tx**：
  ```rust
  let run = state.runs.create_with_images(&session_id, &user_content, None)?;   // 409/错误已处理
  let sink = state.runs.sink(&run.id);
  let text = run_chat_inner(state, session_id, user_content, &sink, true).await;
  // 收尾统一由 run_chat 完成：
  //   Some(t) → sink.emit(Done{t}) + finish(done)
  //   None    → sink.emit(Error{msg}) + finish(error)   （cancel 场景 finish(cancelled)）
  ```
- 所有 `emit(&tx, ...)` / `tx.send(...)` → `sink.emit(ev).await`；**删除全部"客户端断开 → return None / backfill 补插"分支**（事件已入日志，任务不再因连接消失而中断）。
- `stream_round` / `try_recover` 与压缩降级路径的参数均改为 `&RunSink`（实际拆到
  `engine/agent/compaction.rs`：`compact_with_llm` / `apply_compaction` / `degrade_trim` /
  `apply_hard_trim` / `try_recover`）。
- **messages 表仍作最终归档**：工具结果 / 最终回答照常 insert_message（刷新历史会话用）；`heal_orphan_tool_calls` 只读自愈保留（兼容旧脏数据）。
- “断开补插”分支删除（事件日志已覆盖），但**进程被杀留下的缺口仍要补**：现行实现是写入侧
  `platform::db::backfill_dangling_tool_results`（`run_exec` 入口先扫历史）+ 读取侧
  `heal_orphan_tool_calls`（只修内存序列、不写库，幂等）。
- **例外：缺口是「正在等用户作答」时不能补占位**（2026-11-27 实测事故）。提问
  （`ask_user_question`）挂起在进程内注册表上，进程重启后那次调用没有结果，但它缺失的
  语义是「用户在作答」而不是「中断」——补占位等于宣告提问结束，模型随即按自己的假设
  继续执行（用户看到的是「问题卡片还在屏幕上，后台已经在跑下一条命令」）。
  因此 `run_exec` 入口在统一补写**之前**先调 `engine::agent::ask_resume::resume_pending_ask`：
  判据是历史（最后一条悬空调用是提问 = 没结论），重启后**接着等**，拿到回答 / 超时后经
  `Db::settle_dangling_round` 落成真实工具结果行（同轮其它调用按声明顺序补占位）。
  「这次等多久」查不出来，落在一枚只记截止时刻的标记上（`Db::set_blocked_ask`，
  `settings` 键 `blocked_ask:<run>`，终态与周期维护都清理）；标记丢了按完整时限重新计时。

## 6. API 契约（`routes/runs.rs`）

| 端点 | 方法与行为 |
|---|---|
| `POST /api/chat` | 语义改为**提交任务**：创建 run 入库 → 立即 `202 { run: {...} }`。不再阻塞、不再自带 SSE |
| `GET /api/runs/:id/events?since=N` | **SSE 事件流（唯一订阅口）**：① 重放 DB `id > since`（含 `Last-Event-ID` 头支持）；② 之后走 broadcast 实时；`seq <= replay_max` 跳过；**迟到订阅（首次重放时 run 尚未在 manager 里）拿到订阅后立刻从 DB 补齐 `last` 之后事件**；Lagged → 回 DB 补齐；**客户端断开（`tx.closed()`）后台任务立即退出**；终态若本轮已重放 outcome 摘要则不再合成第二条终态帧。客户端断开 → 只断订阅，任务不受影响。每条 `event: id=<seq>`、`data: {seq, ...ChatEvent}` |
| `POST /api/runs/:id/cancel` | 取消 → 204 |
| `GET /api/sessions/:id/active-run` | `{ run: {...} \| null, max_seq }`：前端挂载/切会话恢复入口 |
| `GET /api/sessions` | 每条 Session 附 `active_run: {id,status,phase} \| null`（联查最新 run），侧栏渲染运行标记。`?limit=` 可要多条（缺省 500、硬上限 5000；侧栏底部的「显示更早的会话」用它撑大窗口——写死的上限会让第 N 条以后的会话在界面上永久不可达） |
| 已删除 | 单会话 GET 端点（2026-12）：它曾是「当前会话还在不在列表里」的探针，而列表 DTO 与它同形、前端零调用点。存在性由 `GET /api/sessions` 回答 |
| `DELETE /api/sessions/:id` | 先 cancel 该会话活跃 run + 删 runs/run_events，再删原表 |

SSE handler 伪码：
```rust
async fn run_events(State(st), Path(run_id), headers, Query(q)) -> Response {
    let since = q.since.or(Last-Event-ID 头) unwrap_or(0);
    let (tx, rx) = mpsc(128);
    spawn(async move {
        let mut last = since;
        for ev in db.list_run_events(&run_id, since) {          // ① DB 重放（无容量问题）
            tx.send(ok(ev)).await?; last = ev.id;
        }
        if run 非终态 {
            let mut br = st.runs.subscribe(&run_id)?;
            loop { match br.recv().await {
                Ok((seq, payload)) if seq > last => { tx.send(ok(payload)); last = seq; }
                Ok(_) => {}                       // 竞态窗口内已重放过的，跳过
                Err(Lagged(n)) => { 回 DB 重放 last 之后; }
                Err(Closed) => break,             // run 已 finish，正常收尾
            }}
        }
    });
    Sse::new(ReceiverStream::new(rx)).keep_alive(...)
}
```

## 7. 前端改造（React）

**api.js**：
```js
export const startChat    = (sid, content) => api('/api/chat', { method:'POST', body: JSON.stringify({session_id: sid, content}) })   // → {run}
export const getActiveRun = (sid)          => api(`/api/sessions/${sid}/active-run`)
export const cancelRun    = (runId)        => api(`/api/runs/${runId}/cancel`, { method:'POST', body:'{}' })

export function subscribeRun(runId, onEvent) {
  // EventSource 原生自动重连（网络抖动/睡眠恢复免费解决），自动带 Last-Event-ID 断点续传
  const es = new EventSource(`/api/runs/${runId}/events?since=0`)
  es.onmessage = (ev) => { try { onEvent(JSON.parse(ev.data)) } catch {} }
  return es    // 调用方负责 es.close()
}
```
删除 `streamChat`（fetch-POST-SSE 时代结束）。

**App.jsx**：
- `handleSend`：乐观渲染 user 行 + thinking 气泡 → `const {run} = await startChat(...)` → `subscribeRun(run.id, onEvent)`（把现有 onEvent 回调体提取为函数，含代际守卫、打字机队列、usage 累加，逻辑基本不动）。
- `handleStop`：`cancelRun(runId)`（不再本地 abort fetch）；乐观置 busy=false。
- `openSession` / 页面恢复：`getMessages` 与 `getActiveRun` 二选一：
  - 有活跃 run → `busy=true`，`subscribeRun(run.id)` **从 seq 0 重放**完整重建视图（DB 事件日志是唯一事实源，多条消息/工具卡/usage 全部还原）；结束后 finally 用 `getSessionTokens` 刷新面板（避免 usage 重放与历史汇总重复累加）。
  - 无活跃 run → 现有 `getMessages` 渲染历史。
- 侧栏 `SessionRow` 运行标记改用 `s.active_run`（list_sessions 携带）。
- 多会话切换：切换即 `es.close()` 旧订阅 + 打开新会话的订阅（若其有活跃 run）；**后台任务毫不知情、继续跑**。

## 8. 边界与取舍（明确声明）

| 场景 | 行为 | 说明 |
|---|---|---|
| F5 / 切会话 / 关标签页 | 任务继续，事件持续写库；回来即可恢复 | 本次核心目标 |
| 网络抖动 / 电脑睡眠 | EventSource 自动重连 + Last-Event-ID 续传 | 免费获得 |
| 切换期间任务已完成 | 重放 or messages API 都能看到完整归档 | DB 双来源一致 |
| **后端进程重启** | **自动恢复**：启动时把 pending/running 任务重新调度执行；上下文由 DB 消息重建（user 消息幂等插入、工具缺口由 heal_orphan_tool_calls 自愈），从最后一个完整边界继续；**唯一例外是那次调用正在等用户作答**——重启后接着等（`engine::agent::ask_resume`），不落「结果缺失」占位；其余执行中的工具结果丢失时 LLM 收到占位说明自行决策 | 已实现（recover_runs + ask_resume） |
| 同会话并发 | 同 session 同时只允许一个活跃 run（create 409/409 Conflict），多会话天然并行 | 与现有前端 busy 语义对齐 |
| 取消 | 协作式：正在执行的工具与取消信号竞速（取消即 drop future，子进程随之被杀）；终态发 cancelled 事件 | 不做杀进程树级强取消 |
| 事件量 | **已有三层回收**（旧写法「不清理，可后续加保留策略」已作废，别据此重复造轮子）：① 活跃 run 每次追加后裁到窗口（`ACTIVE_RUN_STREAM_CAP` = 2000 帧，每 64 条裁一次）；② `finish_run` 终态只留一条 `outcome` 摘要（与写终态同事务）；③ 周期维护按窗口清旧终态 run 的事件 + `VACUUM`/WAL 截断。数值与理由见 `.coder/memory/数据与回收.md` | — |

## 9.5 实施后更新（2026-09-10 验证结论）

- e2e 实测：提交→202 run→SSE 全类型事件（usage/tool_start/tool_result/delta/done/cancelled）带 seq+id；
  〔2026-10-28 补注：其中的 `tool_start` / `tool_result` / `delta` 已删除，现为
  `block_start` / `block_done` / `block_delta`；本条保留为当时的读数〕
  工具执行中杀进程→重启→自动恢复→完成（run 终态 done）；cancel→工具跑完→cancelled 终态。
- 修复一：RunSink.emit 除广播外**回写 DB payload（注入 seq）**，保证重放段也有 event id，Last-Event-ID 断点续传可用。
- 协同取舍：工具执行中杀进程，该工具结果丢失（进程内状态无法跨进程恢复）→ LLM 收到占位说明后自行决定重试/继续，属预期行为。
- 备注（已过时）：当时用过 async-openai 的 byot 流解析，它不识别 SSE `[DONE]` 行。
  本仓现为**自写 SSE 解析**（`llm/mod.rs`），不再依赖该 crate；mock 与网关均以关闭连接结束流。

## 9. 实施顺序（已完成，记录顺序判断依据）

改造按「先建数据面、再接执行面、最后接前端」推进：`db` 的 runs/run_events schema 与方法
→ `runs` 的 `RunManager`/`RunSink` → `AppState` 注入与启动置 interrupted → `agent` 的 sink 化
与收尾 → 路由 → 前端接线 → 端到端验证。

两条顺序不能颠倒，其余可以并行：

1. **schema 先于 sink**：`RunSink` 的每条写入都要求 `run_events.seq` 已就位。
2. **sink 先于 agent 改造**：先有广播与取消通道，agent 侧才可能删掉「断开即中止」的分支。

估时与逐文件清单已删——它们只对当时的排期有意义，留着会让后来者误以为是待办。
