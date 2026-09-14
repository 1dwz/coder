# 运行中输入插入 与 任务队列（实现事实）

适用条件：改动 agent 循环边界、`run_inputs` / `run_queue` 表、`/api/runs/:id/input`、
`/api/sessions/:id/queue`，或前端输入区（作曲区）时先读本文。

## 两个能力与各自语义

1. **立即插入**（任务纠偏/信息补充）——`POST /api/runs/:id/input`
   - 不打断正在流式生成的一轮 LLM 请求，而是在**当前一轮 assistant 请求完成后的边界**注入。
   - 与既有协作式取消同一节奏：代价是延迟一个 LLM 轮次，收益是注入点永远安全。
   - 任务已终态（无活跃 entry）→ 409，且**不入库**（避免留下永远无人消费的孤儿输入）。

2. **任务完成后插入（排队）**——`POST /api/sessions/:id/queue`
   - 会话忙时不再 409，而是 FIFO 入队；当前任务终态后自动提交下一个。
   - 会话空闲时入队即出队执行（`agent::promote_queued_now`）。
   - 撤销：`DELETE /api/sessions/:id/queue/:qid`。

## 注入点（关键不变量）

注入只发生在 `agent.rs::run_exec` 主循环顶，紧随 `sink.cancelled()` 检查、`stream_round` 之前
（调用 `inject_pending_inputs`）。**绝不可插在工具轮中间**——那会插进 assistant(tool_calls) 与
tool 结果之间，破坏配对，上游以 400「tool calls and tool results do not match」拒收。

注入行为与首轮 user 消息完全同构：`insert_message` 落库（`kind='input'`）+ `messages` 与
`msg_ids` **同步 push**（二者严格等长是项目核心不变量，只改一侧会导致压缩时静默错位）。
内容过 `augment_user_content`（@文件 / /技能），DB 存原文。

## 持久化（重启不丢）

- `run_inputs(run_id, content, images, consumed, message_id, created_at)`：内存队列的权威副本。
  `RunManager`/`RunEntry` 的 `inbox`（`Arc<Mutex<Vec<PendingInput>>>`）只是**副本**——
  `sink_for_session` 派生的旁路 sink 必须共享同一 `Arc`，否则旁路收到的输入进不了主循环。
- 消费是「取 + 标记」两步：`take_pending_run_inputs` 原子标记 `consumed=1`，插消息后回填
  `message_id`。崩溃窗口（已标记未回填，`message_id IS NULL`）在下次启动由
  `take_pending_run_inputs` 的条件 `(consumed=0 OR message_id IS NULL)` 重新取出，不丢输入。
- `run_queue(session_id, content, images, created_at)`：`dequeue_run` 单事务「取出即删除」，
  保证并发/重启下同一条不会被提交两次。

## 事件与前端

- 新增事件 `input_inserted { message_id, input_id, content, images }`：前端把乐观插入的气泡
  对齐到真实 message id，避免重放时重复渲染。SSE 上可见其位置确实落在工具边界之后。
- 前端 `messages` 上另有本地标记：`inserted`（乐观，虚线边框 + 「任务执行中插入」角标）、
  `mid_turn`（本轮中途插入：不被当作 `lastUser`——否则插入气泡会出现在本轮输出之前，
  看起来像是它的结果）。回合结束（`handleRunEnd`）清 `mid_turn`。
- `mid_turn` 消息的**实时渲染定位**：`handleInsert` 记录 `insertAnchor = blocks.length`
  （插入那一刻已产生的 block 数），渲染时钉在第 anchor 个 block 之后（`midsAfter(n)`），
  于是它像普通历史消息一样落位在对话流中，本轮其后新产生的 block 接在它下面——
  而不是统一排到 blocks 末尾（那会让它随 blocks 增长一直漂在底部）。
  锚点为空或超界（恢复重放后 block 变少）的消息归入 `midsTail` 兜底排在 blocks 之后。
- `handleSend` 收到 409「已有任务在运行」时**自动降级为排队**，这是「依次提交多个任务」的主路径。
- 输入区按钮：busy 时并列「插入(↩)」+「排队(≡)」+「停止」；空闲时「排队(≡)」+「发送」。
- Enter 绑定：busy 时 **Enter = 排队**（`handleQueue`）、**Ctrl+Enter = 插入**（`handleInsert`）；
  空闲时 Enter = 发送。排队队列显示在输入区上方的 `queue-bar` 面板，可逐条撤销。

## 易踩的坑

- `promote_queued_run` 必须是**同步**函数：它与 `run_dispatch` 互相调用，任何一方是 async 都会让
  编译器在 auto trait 边界处陷入类型循环（E0391）或推断不出 Send（tokio::spawn 要 Send）。
- `validate_input` 是 `/api/chat`、`/runs/:id/input`、`/sessions/:id/queue` 三入口共用的上限校验，
  新增输入入口必须走它，否则会绕过 1 MiB 正文 / 8 MiB 图片上限。
- 改动 `.coder/rules/` 或 doc 注释时勿把空格清理与注释行合并——曾因此把 `#[tokio::test]` 挤进
  文档注释行尾，导致测试静默不再运行（clippy 报 "function is never used" 是唯一线索）。
