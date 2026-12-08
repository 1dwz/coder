import type { Row } from '@/features/thread/cut'
import type { Block } from '@/live/reduce'

/**
 * live 块里**还没被历史承载**的那部分——判据完全来自后端的 `block_persisted` 声明。
 *
 * # 它要解决的问题（操作者两次实测报，不是推测）
 *
 * 原话之一：「预期应该在这个后面插入 当前显示实际插入到前面了 但是我停止会话后显示正常了」。
 * 另一次：「当前会话中插入消息后前端有 bug 位置不对」。
 *
 * `Thread` 的渲染结构是 `rows.map(...)` 之后接 `<LiveView blocks>`——也就是
 * 「全量历史 + 全部 live 块」。而这两批内容**在时间线上是交错的**：一次任务跑到中途时，
 * 此前每一轮的 assistant 正文与 tool 结果都**已经落库**（`run_loop.rs` 收到 tool_calls 时
 * 插入带正文的 assistant 行、`tool_results.rs` 落 tool 行），同时它们**仍然留在 `live.blocks`
 * 里**（事件流 `since=0` 全量重放 + 增量累积，块只增不删）。
 *
 * 于是同一条正文与同一张工具卡在界面上出现**两遍**，而中途插入的消息（已落库、在 `rows`
 * 末尾）被夹在第一遍与第二遍之间——用户看到的就是「插入消息跑到前面去了」。停止会话后
 * `live` 被 `end()` 清空，只剩权威历史，显示立刻恢复正常：这正是「停止会话后正常了」。
 *
 * # 判据（2026-11 改为服务端权威）
 *
 * 1. **哪个块对应哪一行，只由后端说**：`block_persisted` 事件给出 `block_ids → message_id`，
 *    落库点与块 id 同源（`stream_round::round_block_ids` / `agent::tool_block_id`）。
 * 2. **摘掉的时机由历史快照决定**：只有当那一行**真的进入当前渲染的 `rows`**（或已经越过去，
 *    即被上下文压缩取代）时才摘。落库事件一到就摘会让内容闪一下——行还没进快照，块已消失。
 *
 * 两步合起来：`persisted[blockId] === messageId` 且 `messageId ∈ 快照`。
 *
 * **例外：订阅起点快照里的块无条件摘**（2026-12-08）。`since=0` 重放按日志顺序
 * 先发 `block_start`、后发 `block_persisted`，逐帧渲染会让**订阅前就已落库**的历史
 * 工具块先以「运行中」出现、声明到达后再消失——切回运行中会话 / F5 时整屏闪一下。
 * 这些块在本端从未作为「正在流的内容」出现过，第 2 步的防闪保护对它们不适用：
 * 它们的内容在任何时刻都由历史行（或被取代后的检查点）承载。后端在重放前用
 * `blocks_persisted` 首帧把这份集合交过来（`LiveState.persistedAtSubscribe`）。
 *
 * # 为什么不能再用「正文全等 / call_id」去猜（旧实现的失败面，已删除）
 *
 * 旧判据是「历史里存在一条内容完全相同的 assistant 行 / 一个有结果的 tool 行」。它建立在
 * 「DB 内容 == live 内容」这个**不成立的**前提上：
 *
 * - 截断续写：`carry` 把上一段半截正文拼进新行，DB 文本 ≠ 任何单个 live 块；
 * - `finish_task` 轮：DB 存 headline（`summary`），live 是正文；
 * - 上下文压缩：被取代的行从 `rows` 里消失，于是它的 live 副本永远抵消不掉；
 * - 模型在同一任务里重复同一句话（「我这就去改」）时，多重集 + 顺序消费也会认错块。
 *
 * 任一命中，某个块就永远留在了 `rows` **之后**。这类错位是间歇性的（取决于那一轮的
 * 内容与压缩时机），操作者第二次复现时「插入正确显示了」正是间歇性的证据。
 *
 * @param rows      当前渲染行（权威历史，来自 DB）
 * @param blocks    live 块（事件流累积，只增不删）
 * @param persisted 后端声明的「块 → 消息行 id」
 * @returns 只保留**尚未被历史承载**的块；顺序与入参一致
 */
export function pendingBlocks(
  rows: readonly Row[],
  blocks: readonly Block[],
  persisted: PersistedBlocks,
  persistedAtSubscribe: ReadonlySet<string> = new Set(),
): Block[] {
  return pendingBlocksWith(indexHistory(rows), blocks, persisted, persistedAtSubscribe)
}

/** 后端声明的对应关系：`block_id` → `messages.id`。 */
export type PersistedBlocks = Readonly<Record<string, number>>

/**
 * 历史快照的读数（一次遍历，供每个块查表）。
 *
 * 单独导出的理由与旧实现相同：`rows` 在流式期是**稳定**的（只在落库类事件后重拉才变），
 * 而 `blocks` 每收到一条 SSE 都在增长。拆开后调用方可以对索引做 `useMemo(…, [rows])`，
 * 每帧只跑一遍线性的 `pendingBlocksWith`，而不是「每个增量都重扫 1400 行历史」。
 */
export type HistoryIndex = {
  /** 当前渲染的历史里真实存在的消息 id */
  visible: ReadonlySet<number>
  /** 这些 id 的最大值（`rows` 为空时是 `-Infinity`） */
  max: number
}

/**
 * 建历史索引。
 *
 * 工具行要取**结果行**的 id（`resultMsg.id`）：`block_persisted` 里 tool 块映射的是
 * `tool_results.rs` 落的那一行，而 `cut()` 产出的工具行是「assistant 的调用声明 +
 * 结果行」拼出来的，没有自己的消息 id。进行中的调用没有结果 → 没有 id → 不入索引
 * （它本来也还没落库）。
 *
 * `max` 的用途见 [`pendingBlocksWith`]：`rows` 是**同一时刻的一致快照**，因此
 * 「快照里已有更晚的行，却没有这一行」只能意味着那一行被取代/删除了（压缩），
 * 不可能是「这一行还在路上」——一个查询不会只返回后插入的行。
 */
export function indexHistory(rows: readonly Row[]): HistoryIndex {
  const visible = new Set<number>()
  let max = -Infinity
  for (const r of rows) {
    const id = r.kind === 'tool' ? r.resultMsg?.id : r.msg.id
    if (id === undefined) continue
    visible.add(id)
    if (id > max) max = id
  }
  return { visible, max }
}

/**
 * 用已建好的索引判定（只读 `index` 与 `persisted`，不修改任何入参）。
 *
 * 三档判定，缺一不可：
 * - 后端没声明这个块 → **保留**（它还没落库，或后端写库失败）；
 * - 声明了且那一行在快照里 → **摘掉**（由历史行渲染，位置天然正确）；
 * - 声明了但快照里没有、而快照里有更晚的行 → **摘掉**（那一行已被压缩取代，
 *   内容由检查点卡代表；留着 live 副本才是重复）。
 *
 * 其余（声明了、快照里也没有更晚的行）→ **保留**：行还没进快照，此刻摘掉会让内容闪烁。
 */
export function pendingBlocksWith(
  index: HistoryIndex,
  blocks: readonly Block[],
  persisted: PersistedBlocks,
  /**
   * 订阅起点快照里已落库的块（`blocks_persisted` 首帧）。传空集 = 旧行为。
   *
   * 对这些块**不再看历史快照**：它们在订阅之前就是历史了，本端从未把它们的 live
   * 副本当成「正在流的内容」渲染过；若等快照确认再摘，重放期间会先把整段历史画成
   * 「运行中」再撤销——那正是用户看到的闪烁。
   */
  persistedAtSubscribe: ReadonlySet<string> = new Set(),
): Block[] {
  if (blocks.length === 0) return []
  return blocks.filter((b) => {
    if (persistedAtSubscribe.has(b.id)) return false
    const messageId = persisted[b.id]
    if (messageId === undefined) return true
    if (index.visible.has(messageId)) return false
    return !(index.max > messageId)
  })
}

/**
 * live 里出现过的工具调用 id（供 `Thread` 抑制历史里的占位工具行）。
 *
 * 为什么要抑制：`cut()` 对「assistant 声明了 tool_calls、**当前快照里**还没有结果行」
 * 会产出一行 `tool`（`result === undefined`）。那一行是**进行中**的占位，而 live 里同一
 * 调用有完整状态。两者同时渲染 = 同一次调用两张卡。
 *
 * 入参是**全部 live 块**（`Thread` 的 `mine.blocks`），不是过滤后的渲染集合：
 * 订阅起点快照里已落库的调用虽不再渲染 live 副本，但它的结果行可能还没进当前历史
 * 快照（切会话读到旧缓存），`cut()` 仍会产出那张「等待」占位——它同样是假事实
 * （服务端已声明结果行存在），必须一起藏掉（2026-12-08）。等重拉带回结果行，
 * 历史行照常渲染。
 */
export function pendingCallIds(blocks: readonly Block[]): ReadonlySet<string> {
  const ids = new Set<string>()
  for (const b of blocks) {
    if (b.kind === 'tool') ids.add(b.callId)
  }
  return ids
}
