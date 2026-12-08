import type { ChatMessage } from '@/api/types'

/**
 * 「更早的消息」按需读取：压缩点之上的原文，是**流里的一段历史**，不是抽屉。
 *
 * # 为什么不是「查看被折叠的原文」那种抽屉（2026-12 操作者纠正）
 *
 * 第一版把被折叠的 199 条塞进检查点卡下的一个独立展开区（`.f-folded` 框）。
 * 操作者的要求是另一种形态，原话：
 *
 * > 不进行折叠 而是默认读取的时候从指定消息开始读取 所有消息都在里面 但是按需求读取
 * > 比如 1-200 压缩点 201-300 正在执行 就从压缩点开始读取 类似检查点
 * > 只有用户需要查看 1-200 才进行加载
 *
 * 也就是：数据一条都不少、时间线连续；**默认只读「压缩点 → 最新」这一段**，
 * 点「加载更早」时把那批行取回来，**插到检查点卡上方**（它们时间上更早），
 * 与正常历史行完全一样地渲染。抽屉的问题在于它把同一段时间线拆成两个语境
 * （「现在的对话」与「抽屉里的旧对话」），而那批行本来就是这条时间线的前半段。
 *
 * # 为什么分批的边界就是检查点
 *
 * `superseded_by` 是压缩写库时定下的归属：被某条检查点折叠的行指向它的 id。
 * 于是「加载更早」= 取 `superseded_by === 本卡 id` 的那批——边界由服务端写库时确定，
 * 前端不做 id 范围推断（多次压缩会互相嵌套，范围推断会把上一次折叠的行也拉进来）。
 * 这也天然形成分页：一个压缩点 = 一段，没有压缩的长会话仍然一次读完（现状）。
 *
 * # 顺序
 *
 * 批内顺序**沿用后端返回的顺序**（`/messages?include_superseded=true` 按
 * `COALESCE(surface_seq, id)` 排好），不在这里重排——重排会踩到 `surface_seq`
 * 中值锚定（运行中插入的消息）那套判据。
 */

/**
 * 某条检查点折叠掉的那批原文（批内保持库里的既有顺序；查不到就是空数组）。
 *
 * 查不到有两种真实情况，都必须在界面上说出来（见 `CheckpointCard`）：
 * 硬裁剪降级路径只标 `superseded_by` 不写正文；「从这里重发」会把那段真删掉。
 */
export function earlierBatch(all: readonly ChatMessage[], summaryId: number): ChatMessage[] {
  return all.filter((m) => m.superseded_by === summaryId)
}

/**
 * 把已加载的更早批次合并进可见流：**插在它所属的检查点卡之前**。
 *
 * 为什么插在卡之前而不是之后：卡代表「这一段被压缩了」，它描述的是**上方**那段历史；
 * 原文放上来之后，时间顺序就是 [1-200 原文] → [🗜 压缩点卡] → [201-300 新消息]。
 * 后端把检查点行的 `surface_seq` 定在折叠区间的**起点**（`MIN - 0.5`），
 * 全量一次拉出来时卡在最前面；但我们这里是**按需分段**合并，
 * 由本函数决定插到哪儿，因此不需要动后端的排序语义（也不影响模型上下文：
 * `load_history` 过滤掉被取代的行，模型看到的仍是 [摘要, 201…]）。
 *
 * 未加载的批次（`batches` 里没有这个 id）不插入任何东西——那正是「默认只读压缩点之后」。
 */
export function mergeEarlier(
  visible: readonly ChatMessage[],
  batches: ReadonlyMap<number, readonly ChatMessage[]>,
): ChatMessage[] {
  if (batches.size === 0) return visible as ChatMessage[]
  const out: ChatMessage[] = []
  /**
   * 去重**不可省**：嵌套压缩时，外层批次把内层的检查点行（`role='summary'`）也带了进来，
   * 而那一行同时还在 `visible` 里。不去重就会出现两张一模一样的卡（谁点都会重复加载）。
   */
  const seen = new Set<number>()
  /**
   * **递归展开**（2026-12 审查 P2）：旧实现只对 `visible` 里的 summary 行展开批次，
   * 而内层检查点只存在于**外层批次注入的行**里——于是点了内层卡，那 50 条原文一条也不进流，
   * 卡片却已显示「已加载」（按「数据取到没有」判）。长会话压第二次后，最早那段对话
   * 在界面上永远看不到，而库里有、模型上下文里也有。
   *
   * 深度上限取 64：压缩层数就是会话被压缩的次数，正常远小于此；上限只是防止
   * 脏数据（互相指向）把递归打到栈溢出。
   */
  const MAX_DEPTH = 64
  const pushRow = (m: ChatMessage, depth: number) => {
    if (seen.has(m.id)) return
    seen.add(m.id)
    if (m.role === 'summary' && depth < MAX_DEPTH) {
      const batch = batches.get(m.id)
      if (batch) for (const f of batch) pushRow(f, depth + 1)
    }
    out.push(m)
  }
  for (const m of visible) pushRow(m, 0)
  return out
}
