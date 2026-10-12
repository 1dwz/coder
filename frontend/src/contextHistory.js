// 「服务端在任务中途插进来的消息」如何并入运行中的视图（纯函数，可单测）。
//
// ## 为什么必须有这一步（真实缺陷）
//
// 后端在 `run_exec` 开头把上下文段落库成一条 `kind='context'` 的 user 消息，
// 并把它的 id 通过 `context_injected` 事件告知前端。前端要重拉消息列表才能显示它。
//
// 而重拉那一刻，界面上正在流式输出的那几条气泡（本轮提问、以及 agent 现在写的正文）
// **还没入库**，refetch 拿不到它们。既有 `compacted` 分支的做法是
// `[...refetch, ...inflight]`——把在飞气泡一律拼到末尾。对压缩是对的
// （压缩发生在 LLM 调用之前，末尾正是下一个气泡该在的位置），对本事件却是错的：
//
//   重拉回来的列表里**已经**含本轮那条 user 消息（它在 run 创建前就入库了），
//   而本地那份 user 气泡仍在 `inflight` 里 → 同一条用户输入显示两遍，
//   且正文气泡被挤到它下面。于是「修一个不显示」换来「多一条重复」。
//
// 所以这里显式去重：本地那条**已在服务端列表里出现**的（按 id，或按 user 的正文匹配）
// 就不再追加；只有真正未入库的（正在流式的 assistant）才留在末尾。
//
// ## 为什么还要「就地补标记」
//
// 重拉回来的行是 **DB 原文**，而 `mid_turn` / `insertAnchor` 只活在内存里：前者决定
// `ThreadPane` 是否把它当「本轮用户输入」（不跳过的后果是把本轮输出截断在它之前），
// 后者决定它钉在本轮第几个 block 之后。不补的话，一次重拉就会让插入消息
// 「换了身份」并从原位置漂走——用户看到的是「内容没变但位置/样式变了」。
//
// ## 为什么 user 用「正文相等」而不只比 id
//
// 乐观气泡的 id 是本地生成的（`turnId = Date.now()`），与服务端行 id 永不相等；
// 而它的正文与服务端那条 user 消息在「无 @文件引用」时逐字相同——这是唯一能把两者
// 认成同一条的判据。带 @引用时正文被改写（服务端存原文、发送时发增强版），
// 认不出来就会短暂重复一次；这与既有 `input_inserted` 的乐观对齐同属一类可接受降级，
// 且任务收尾的整体刷新会把它对齐掉。

/**
 * 把服务端重拉的历史与本地在飞气泡合并。
 *
 * @param {Array} server 重拉到的消息（已含本轮 user 与 `kind='context'` 那条）
 * @param {Array} local  当前界面上的消息列表
 * @returns {Array} 新列表：服务端顺序为准，只补上**尚未入库**的在飞气泡
 */
export function mergeServerHistoryWithInflight(server, local) {
  // 服务端行也过滤空洞：正常响应不会有 null，但 `historyWithPending` 的上游
  // （`backfillToolArgs` / `mergePendingInputs`）任一环返回稀疏数组时，
  // 这里不挡住就会把 null 传进 `.map(<MessageView key={m.id}>)` → 整块白屏。
  const body = (Array.isArray(server) ? server : []).filter((m) => m != null)
  const prev = (Array.isArray(local) ? local : []).filter((m) => m != null)
  // 就地补标记：重拉回来的行是 DB 原文，**不带**运行期才有的定位/状态标记
  // （`mid_turn` 与 `insertAnchor` 都只活在内存里）。丢了 `mid_turn`，这条插入消息会被
  // `ThreadPane` 当成「本轮用户输入」从而把本轮输出截断在它之后；丢了 `insertAnchor`，
  // 它会被扔进 `midsTail` 而漂到 blocks 末尾。两者都表现为「重拉一下位置就变了」。
  const marks = new Map()
  for (const m of prev) {
    if (m && m.id != null && (m.mid_turn || m.pending || m.inserted)) marks.set(m.id, m)
  }
  const withMarks = body.map((m) => {
    if (!m) return m
    // 负 id = `mergePendingInputs` 追加的**尚未落成消息**的补入输入（后端以
    // `-run_inputs.id` 下发）——它确实在 server 那份列表里，但「在列表里」对它
    // **不等于**「已落库」。判据只能看 id 符号，不能看「列表里有没有」。
    if (typeof m.id === 'number' && m.id < 0) {
      const k = marks.get(m.id)
      return { ...m, pending: true, inserted: undefined, mid_turn: k?.mid_turn ?? m.mid_turn ?? true }
    }
    const k = m.id != null ? marks.get(m.id) : null
    if (!k) return m
    return {
      ...m,
      // `kind='input'` 由 DB 给（权威）；下面三项只在内存副本里有
      mid_turn: k.mid_turn ?? m.mid_turn,
      insertAnchor: k.insertAnchor ?? m.insertAnchor,
      // 阶段判定以**服务端行为为准**：正 id 的历史行已经落库，
      // 因此至少是「已插入」（真正的待生效行走上面的负 id 分支）。
      pending: false,
      inserted: m.kind === 'input' || k.inserted || undefined,
    }
  })
  const ids = new Set(withMarks.map((m) => m && m.id).filter((x) => x != null))
  // 服务端 user 消息正文（用于认那条被乐观插入的提问；只认非空正文）
  const userTexts = new Set(
    withMarks
      .filter((m) => m && m.role === 'user' && typeof m.content === 'string' && m.content.trim())
      .map((m) => m.content),
  )
  const isPresent = (m) => {
    if (!m) return false
    if (m.id != null && ids.has(m.id)) return true
    // 只有 user 气泡按正文认：assistant 的正文是逐 token 累积的，与服务端终态不可能逐字相等，
    // 拿它比正文就会把正在写的气泡当成「已入库」而吃掉（表现为流式输出突然消失）。
    return m.role === 'user' && typeof m.content === 'string' && userTexts.has(m.content)
  }
  const inflight = prev.filter((m) => m && (m.streaming || m.running || m.inserted || m.pending) && !isPresent(m))
  return inflight.length ? [...withMarks, ...inflight] : withMarks
}
