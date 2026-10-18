// 上下文压缩的按钮态与反馈文案（纯函数，可单测）。
//
// ## 为什么单独成模块
//
// 这个按钮会**改写会话历史**（把早期消息标记 superseded、换成一条摘要行），
// 而被折叠的原文在界面上不再可见。所以两件事必须说准，且不能靠感觉：
//
// 1. **按钮的禁用理由**：后端在「有任务正在跑」时会直接拒绝——不是因为怕排队，而是
//    agent 手里握着一份内存消息表，此刻改库会让内存与 DB 分叉（下一轮把已取代的行
//    又发给模型）。所以运行中禁用是**如实反映后端约束**，不是保守；理由要说清
//    「等任务结束」而不是含糊的「暂不可用」。
// 2. **结果文案**：后端有三种结局（压了 / 没压 / 失败）。把「什么都没改」显示成
//    「已压缩」是最坏的一种失效——用户以为上下文变小了，于是继续往里塞内容。
//    三种结局各一句，且「没压」必须明说历史未被改动。
//
// ## 为什么是一个状态机而不是几个散装 bool
//
// 这个动作有三个并发风险：
// ① 连点两次（后端是同步的，要等一次摘要 LLM 调用，期间重复请求白烧 token）；
// ② 切会话后，上一个会话的结果回写到当前会话（张冠李戴）；
// ③ 任务开跑后预览值过期（还显示「估算 12k」，实际已经涨上去）。
// 三处都靠 `owner`（发起方会话 id）这**一个**字段来挡，而不是靠每个调用点记得检查。
//
// 本项目前端测试跑在纯 Node 下（`node src/*.test.mjs`，无 JSX 转译、无 jsdom），
// 因此需要被断言的纯函数必须住在 `.js` 里，测的才是线上真正跑的那一份。

// token 缩写直接复用顶栏那一份（`format.js::fmtToken`）：同一个界面里出现两种缩写
// （顶栏「13k」vs 这里「12.5k」）会让人以为读的是两个不同的数，进而怀疑顶栏在骗人。
import { fmtToken as fmtK } from './format.js'

/// 初始状态。`preview` 为 null = 还没拿到（按钮仍可点，只是提示少一行——
/// 预览是可选信息，不能因为拉取失败就把功能藏掉）。
export const compactIdle = () => ({
  phase: 'idle',        // idle | running | done | skipped | failed
  note: '',             // 一行结果说明
  error: '',
  preview: null,        // { est_tokens, context_window, auto_threshold_reached } | null
  owner: null,          // 发起方会话 id：回写前核对，切走会话即丢弃
})

/**
 * 发起压缩：置 running 并记录归属会话。
 *
 * 已在 running 时**原样返回**（连点被挡住，不发第二个请求）——后端没有去重，
 * 两次并发摘要调用会把同一批历史压两遍（第二次的 `superseded_range` 已不含第一次
 * 折叠掉的行，结果是白烧一次 token 并多出一条检查点）。
 */
export function compactBegin(st, sessionId) {
  const s = st || compactIdle()
  if (s.phase === 'running') return s
  return { ...s, phase: 'running', note: '', error: '', owner: sessionId || null }
}

/**
 * 压缩前后的占用写法：`13k → 8k`。
 *
 * 单独成函数有两个理由：
 * ① `fmtK` 必须出现在**模板字符串之外**的表达式位置。`scripts/check-unused-imports.mjs`
 *    用 `stripNoise` 剥字面量，而模板字符串会被折成空壳，只写在插值里的导入
 *    对它完全不可见 → 会被误报「导了没用」。把它提出来，检查与阅读都对得上。
 * ② 没有可靠的前后值时不许画箭头（`{ compacted: true }` 缺统计字段时，
 *    写「估算 0 → 0」是把「不知道」说成「压完是 0」）。
 */
function fmtShift(before, after) {
  const b = Number(before) || 0
  const a = Number(after) || 0
  if (b <= 0 || a <= 0 || b <= a) return ''
  return `，估算 ${fmtK(b)} → ${fmtK(a)}`
}

/**
 * 预览那一行提示：估算占用 / 窗口 / 是否已到自动阈值。
 *
 * 没配窗口时不能画一个 `/0`——那是个不存在的分母，而用户会据此判断还能塞多少。
 */
function fmtPreviewLine(p) {
  if (!p || typeof p !== 'object') return ''
  const est = Number(p.est_tokens) || 0
  const win = Number(p.context_window) || 0
  if (win <= 0) {
    return `上下文估算 ${fmtK(est)}（未配置上下文窗口，自动压缩不会触发，只能手动）`
  }
  const hit = p.auto_threshold_reached ? '（已到自动压缩阈值）' : ''
  return `上下文估算 ${fmtK(est)} / ${fmtK(win)}${hit}`
}

/**
 * 收到结果。`sessionId` 与 `st.owner` 不符（用户已切会话）时整个丢弃，
 * 避免把上一个会话的「已折叠 37 条」显示在当前会话上。
 *
 * `compacted: false` **不是失败**：库里什么都没动，但必须给出原因
 * （内容太少 / 压不动），否则用户会反复按一个看上去毫无反应的按钮。
 */
export function compactSettled(st, sessionId, result) {
  const s = st || compactIdle()
  if (s.owner !== (sessionId || null)) return s
  // **只有 `compacted` 是真正的布尔值时才认这份响应**。
  // 缺字段 / 类型不对（数组、字符串、旧版后端）一律按「失败」处理而不是「没压成」：
  // 「没压成」是在**断言后端告诉我们它没动历史**，而我们根本不知道。
  // 宁可让用户以为失败了再点一次（幂等：再压一次最多是重复摘要），
  // 也不能替后端说一句它没说过的话。
  if (!result || typeof result !== 'object' || typeof result.compacted !== 'boolean') {
    return { ...s, phase: 'failed', error: '压缩请求没有返回结果' }
  }
  if (result.compacted) {
    const dropped = Number(result.dropped_count) || 0
    const after = Number(result.tokens_after) || 0
    const saved = fmtShift(result.tokens_before, result.tokens_after)
    return {
      ...s,
      phase: 'done',
      note: `已折叠 ${dropped} 条早期消息${saved}`,
      error: '',
      // 后端刚算出的 tokens_after 就是新的估算值：直接更新预览，省一次请求，
      // 也让提示立刻反映新占用（不更新就会继续显示压缩前的旧值，像是没生效）。
      // 但只在拿到**正数**时才更新：缺字段时写 0 等于宣称「压完是 0 token」，
      // 那比留着旧值更误导（旧值顶多是过时，新值是假事实）。
      preview: s.preview && after > 0
        ? { ...s.preview, est_tokens: after, auto_threshold_reached: false }
        : s.preview,
    }
  }
  return {
    ...s,
    phase: 'skipped',
    note: `没有压缩：${result.reason || '当前内容压不动'}（会话历史未被改动）`,
    error: '',
  }
}

/// 请求失败（网络问题 / 后端拒绝）。归属不符时同样丢弃。
export function compactRejected(st, sessionId, message) {
  const s = st || compactIdle()
  if (s.owner !== (sessionId || null)) return s
  return { ...s, phase: 'failed', error: String(message || '压缩失败'), note: '' }
}

/**
 * 预览到达。
 *
 * 与结果文案不同，预览是**只读展示值**，不要求归属（切会话时调用方的 effect 会重拉一份）；
 * 唯一的例外是「压缩正在途中」：那时按钮提示里写的占用值必须是发起那次压缩的会话的，
 * 否则会出现「用 s2 的占用解释 s1 的压缩结果」。
 */
export function compactPreviewSet(st, sessionId, preview) {
  const s = st || compactIdle()
  if (!preview || typeof preview !== 'object') return s
  if (s.phase === 'running' && s.owner !== (sessionId || null)) return s
  return { ...s, preview }
}

/// 开新回合（提交任务）时作废一次性反馈与预览。
///
/// 上一轮的「已折叠 N 条」挂在新任务头上会误导；预览值也不再代表现在
/// （上下文刚被这条新输入撑大）。保留 `owner`，其余清零。
export function compactResetForTurn(st) {
  return { ...compactIdle(), owner: (st || compactIdle()).owner }
}

/**
 * 按钮是否可点 + 为什么不可点。
 *
 * `busy` 的判据是**本会话有任务在跑**，与后端 `session_has_active_run` 同一含义。
 * 前端只把后端已有的拒绝提前成「不可点 + 说明」，**不额外发明限制**：
 * 在这里多加一条（例如「消息太少就别让按」）就等于永久剥夺用户手动压缩的能力，
 * 而他完全可能明知接下来要读一大堆文件、先把旧对话收起来。
 */
export function compactButtonState(st, { busy, hasSession } = {}) {
  const s = st || compactIdle()
  if (!hasSession) return { enabled: false, reason: '先选一个会话' }
  if (busy) return { enabled: false, reason: '该会话有任务正在执行，等它结束（或先取消）再压缩上下文' }
  if (s.phase === 'running') return { enabled: false, reason: '正在压缩：要等一次模型生成摘要' }
  return { enabled: true, reason: '把早期对话折叠成摘要，腾出上下文（不改任何文件、不删原始记录）' }
}

/**
 * 按钮的完整提示：可用性理由 + 预览（估算占用）+ 上一条结果。
 *
 * `est_tokens` 是**估算**（与自动压缩同一口径），不是账单数字，所以明写「估算」——
 * 写成真实值会让人拿它跟顶栏（真实 usage）对比，然后怀疑顶栏在骗人。
 */
export function compactTooltip(st, { busy, hasSession } = {}) {
  const s = st || compactIdle()
  const parts = [compactButtonState(s, { busy, hasSession }).reason]
  const line = fmtPreviewLine(s.preview)
  if (line) parts.push(line)
  if (s.error) parts.push(`上次失败：${s.error}`)
  if (s.note) parts.push(s.note)
  return parts.filter(Boolean).join('\n')
}

/**
 * 这一行说明要显示的文字：结果说明优先，其次是失败原因。
 *
 * 为什么要合并成一个出口：状态里 `note` / `error` 是两个字段（语义不同：一个是
 * 「后端说了什么」，一个是「请求没成功」），但渲染只有一个位置。若渲染只读 `note`，
 * **失败就完全没有可见反馈**——用户点一下按钮，转圈结束，界面像什么都没发生过，
 * 只能把鼠标悬到按钮上看 title 才知道是 409「有任务在跑」。这是本项目反复踩过的
 * 「静默失败」形态（同 `withFailureNotice`）。
 */
export function compactNoteText(st) {
  const s = st || compactIdle()
  if (s.note) return s.note
  if (s.error) return `压缩失败：${s.error}`
  return ''
}

/**
 * 这条说明是否属于当前会话。
 *
 * 与 `runChanges.js::isUndoForSession` 同一手法：**渲染处自己验归属**，
 * 不依赖「每个切换路径都记得清」。靠清空去挡，每多一条切换路径（新建会话、
 * 删除会话、从侧栏点开、移动端返回…）就漏一次，漏的结果是把上一个会话的
 * 「已折叠 37 条」显示在当前会话上——一个关于别人会话的假事实。
 *
 * 判据是 `note || error`（两者都是「这个会话刚发生的一次压缩的结果」），
 * 且 `compactSettled`/`compactRejected` 都要求 `owner === 发起时的会话`
 * （不符即整个丢弃），所以有文字必有正确 owner。
 */
export function isCompactNoteForSession(st, sessionId) {
  const s = st || compactIdle()
  if (!sessionId) return false
  return !!compactNoteText(s) && !!s.owner && s.owner === sessionId
}
