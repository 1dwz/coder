import type { Row } from '@/features/thread/cut'

/**
 * 「运行中插入」消息**落地**之后的位置线索（纯逻辑，无 DOM）。
 *
 * # 它要解决的问题（2026-10-30 实测，不是推测）
 *
 * 插入的消息按**轮边界**落进历史——也就是「上一轮输出结束、下一轮开始」那条缝里。
 * 而用户此刻正盯着页面底部看模型的流式输出，于是那条消息落在**视口上方几十条**的位置：
 * 实测同一会话里三条插入分别是「距末尾 57 / 40 / 35 条」。
 *
 * 界面在这件事上全程沉默：输入区的「✓ 已插入 N 条」在 pending 归零后消失，
 * 而消息本身出现在上方屏外。用户看到的完整时间线是——
 * 「提示条出现 → 提示条消失 → 什么都没发生」。于是真的有「插入了消息 但是前端看不到」。
 *
 * 注意**后端与渲染都没问题**（实测：`input_inserted` 事件在流里、消息已落库、
 * F5 后带「↩ 任务执行中插入」徽标正常显示、`/messages` 也确实重拉了 2 次）。
 * 缺的只是「它在上面，给你个去处」这一句。
 *
 * 本模块只算「哪些 id 是刚出现的」，视觉与滚动留给组件——
 * 判据必须是纯函数才测得动，而它有三个容易写错的点（见下）。
 */

/**
 * 上下文检查点卡的 DOM id（按消息 id 稳定，供滚动定位）。
 *
 * 为何需要（2026-10-31 操作者报「压缩了但没有变化 没有反应」）：
 * 检查点行落在被折叠区间的**起点**（后端 `surface_seq = MIN - 0.5`），
 * 而它在对话流里的实际位置是最上面。用户盯着底部看时，那张卡在
 * 视口上方几十屏——卡片确实渲染了，但没人看得到它。
 */
export function checkpointDomId(messageId: number): string {
  return `ck-${messageId}`
}

/** 当前所有检查点消息的 id，按行顺序。 */
export function checkpointIds(rows: readonly Row[]): number[] {
  const out: number[] = []
  for (const r of rows) {
    if (r.kind === 'checkpoint') out.push(r.msg.id)
  }
  return out
}

/** 相对已知集合，**新出现**的检查点 id（保序）。与 `newlyLanded` 同一形态。 */
export function newlyCompacted(known: ReadonlySet<number>, rows: readonly Row[]): number[] {
  const out: number[] = []
  for (const r of rows) {
    if (r.kind !== 'checkpoint') continue
    if (!known.has(r.msg.id)) out.push(r.msg.id)
  }
  return out
}

/**
 * 这批检查点一共折掉了多少条早期消息（提示条上那句「已折叠 N 条」的唯一取数口径）。
 *
 * 为什么要它：第一版提示条写的是 `已折叠 {prompt.length} 段早期对话`——
 * 把**检查点个数**当成**被折叠消息条数**。一次压缩只产生 1 张卡，于是一次折掉
 * 258 条历史的压缩，界面说的是「已折叠 1 段」，而卡片头上写的是「折叠 258 条」。
 * 两个数字同屏不一致，用户只能怀疑其中一个在骗人。
 *
 * 取数必须与卡片同源（`CheckpointInfo.dropped`，来自后端信封），不得在前端另算：
 * 被折叠的行已经不可见（`superseded_by` 非空，前端默认不拉），想自己数根本数不出。
 */
export function collapsedCount(rows: readonly Row[], ids: readonly number[]): number {
  const want = new Set(ids)
  let n = 0
  for (const r of rows) {
    if (r.kind !== 'checkpoint') continue
    if (!want.has(r.msg.id)) continue
    if (r.summary.dropped > 0) n += r.summary.dropped
  }
  return n
}

/**
 * 检查点落地提示条的那一句话（纯函数，唯一出处）。
 *
 * 两件事必须说准：
 * - **条数**取后端信封里的 `dropped`（被折叠的消息条数，与卡片头同源），
 *   不是检查点卡的个数——一次压缩只产生 1 张卡，写成「已折叠 1 段」而卡片头写
 *   「折叠 258 条」就是两个数字同屏矛盾（第一版的原样缺陷）；
 * - **视图没动**必须说出来。2026-11-01 之前这里是「贴底就直接滚到卡上」，
 *   而卡在对话流第一行，于是那一次滚动 = 从底部跳到最顶。现在改成只提示不滚，
 *   用户看到提示条的第一反应是「它把我滚走了吗」，一句话就能消掉这个疑问。
 */
export function checkpointBanner(dropped: number): string {
  const n = dropped > 0 ? `${dropped} 条` : '一段'
  return `🗜 已折叠 ${n} 早期对话，检查点在上方（原文可在卡上「查看被折叠的原文」展开；视图停留在底部不变）`
}

/** 插入气泡的 DOM id（按消息 id 稳定，供滚动定位）。 */
export function insertedDomId(messageId: number): string {
  return `ins-${messageId}`
}

/** 当前所有「运行中插入」消息的 id，按行顺序。 */
export function insertedIds(rows: readonly Row[]): number[] {
  const out: number[] = []
  for (const r of rows) {
    if (r.kind === 'inserted') out.push(r.msg.id)
  }
  return out
}

/**
 * 相对已知集合，**新出现**的插入消息 id。
 *
 * 三个易错点，都有对应用例：
 * 1. **只认 `kind === 'inserted'`**：`background_task` / `context` 也是 user 行，
 *    但它们走 `notice`，不该触发「你插入的消息」提示。
 * 2. **保序**：一次重拉可能同时带来多条（跨轮边界批量注入），提示里的「N 条」
 *    与「定位到第一条」都依赖顺序稳定。
 * 3. **不修改入参**：`known` 由调用方在 diff 之后自行合并——把合并写进来会让
 *    「先算 diff 再决定要不要提示」变成不可能（算完就忘了原状）。
 */
export function newlyLanded(known: ReadonlySet<number>, rows: readonly Row[]): number[] {
  const out: number[] = []
  for (const r of rows) {
    if (r.kind !== 'inserted') continue
    if (!known.has(r.msg.id)) out.push(r.msg.id)
  }
  return out
}
