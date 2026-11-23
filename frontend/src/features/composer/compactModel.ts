/**
 * 手动压缩上下文的状态机（纯函数、可单测）。
 *
 * 「压缩」是**会话级的一次性动作**：点一下 → 后端把早期消息折叠成一份检查点 →
 * 对话流里那一批行不再可见、多出一条检查点卡。它有三个并发风险，全部由
 * `owner`（发起方会话 id）**一个**字段挡住——这是旧树 `compactContext.js` 的
 * 教训，新树照搬同一条判据，不另立一套：
 *
 * 1. **连点**：后端没有去重。两次并发摘要会把同一批历史压两遍——第二次的
 *    `superseded_range` 已不含第一次折叠掉的行，白烧一次 token 并多一条检查点。
 *    所以 `running` 时 `begin` 原样返回。
 * 2. **切会话**：`settled` / `rejected` 归属不符即整个丢弃；渲染处再验一次
 *    （`isNoteForSession`），不靠「每个切换路径都记得清」。
 * 3. **预览过期**：开新回合时作废旧估算。
 *
 * 脏响应（缺 `compacted` 字段 / 类型不对）一律判**失败**，不判「没压成」：
 * 「没压成」是在断言后端告诉我们它没动历史，而我们根本不知道——不能替后端
 * 说一句它没说过的话。
 */

export type CompactPlan = {
  /** 发起方会话 id：所有状态转移的归属判据 */
  owner: string
  phase: 'running' | 'settled' | 'failed'
  /** 结果一句话（成功/没压成/失败统一放这里，渲染只有一个位置） */
  note: string
  /** 成功时的读写读数 */
  droppedCount?: number
  tokensBefore?: number
  tokensAfter?: number
  /** 失败或「没压成」的原文 */
  error?: string
}

/** 千分位缩写：180000 → `180k`（人读估算值用，不追求精度）。 */
export function fmtTokens(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '?'
  if (n >= 1000) return `${Math.round(n / 1000)}k`
  return String(Math.round(n))
}

/**
 * 结果行文案。**只有这一个出处**：`note` 与 `error` 都经它汇成一句话。
 *
 * 为什么必须合并：失败信息住在 `error` 字段而渲染只有一个位置，只读 `note`
 * 就会让「点了按钮界面毫无反应」成为常态（本项目反复踩过的静默失败形态）。
 */
export function compactNoteText(p: CompactPlan | null): string {
  if (!p) return ''
  if (p.phase === 'running') return '压缩中…（会调用模型生成检查点）'
  if (p.phase === 'failed') return p.note || '压缩失败'
  return p.note
}

/** 会话归属校验：渲染处再验一次，避免把别的会话的反馈画到当前会话上。 */
export function isNoteForSession(p: CompactPlan | null, sessionId: string | null): boolean {
  if (!p || !sessionId) return false
  return p.owner === sessionId
}

/** 开始一次压缩。`running` 时原样返回（连点保护，见文件头第 1 条）。 */
export function begin(prev: CompactPlan | null, sessionId: string): CompactPlan {
  if (prev && prev.owner === sessionId && prev.phase === 'running') return prev
  return { owner: sessionId, phase: 'running', note: '' }
}

/**
 * 结算。`raw` 是后端 `POST /api/sessions/:id/compact` 的响应体。
 *
 * 三条判据（顺序不可换）：
 * 1. 归属不符 → 整个丢弃（返回原值，调用方据此判断「是不是我的」）。
 * 2. 没有 `compacted: true` → **失败**（脏响应），不是「没压成」。
 * 3. `compacted: true` 但 `dropped_count` 为 0 → 后端明确说它没动历史，这才是「没压成」。
 */
export function settle(prev: CompactPlan | null, sessionId: string, raw: unknown): CompactPlan | null {
  if (!prev || prev.owner !== sessionId || prev.phase !== 'running') return prev
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return { owner: sessionId, phase: 'failed', note: '压缩失败：响应不是对象', error: '响应不是对象' }
  }
  const r = raw as Record<string, unknown>
  if (typeof r.compacted !== 'boolean') {
    // 脏响应：缺字段或类型不对。**不能**说「没有压缩」——那是在替后端断言。
    return {
      owner: sessionId,
      phase: 'failed',
      note: '压缩失败：响应缺少 compacted 字段',
      error: '响应缺少 compacted 字段',
    }
  }
  const reason = typeof r.reason === 'string' ? r.reason : ''
  const dropped = Number(r.dropped_count ?? 0)
  const before = Number(r.tokens_before ?? 0)
  const after = Number(r.tokens_after ?? 0)
  if (!r.compacted) {
    // 后端明确说「没动库」。这句话要如实转述，并点明会话历史未被改动。
    return {
      owner: sessionId,
      phase: 'settled',
      note: reason ? `没有压缩：${reason}（会话历史未被改动）` : '没有压缩（会话历史未被改动）',
    }
  }
  void dropped
  return {
    owner: sessionId,
    phase: 'settled',
    note: `已折叠 ${Number(r.dropped_count ?? 0)} 条早期消息，估算 ${fmtTokens(before)} → ${fmtTokens(after)}`,
    droppedCount: Number(r.dropped_count ?? 0),
    tokensBefore: before,
    tokensAfter: after,
  }
}

/** 失败（网络/400/404）。带原文，不吞成因。 */
export function reject(prev: CompactPlan | null, sessionId: string, message: string): CompactPlan | null {
  if (!prev || prev.owner !== sessionId || prev.phase !== 'running') return prev
  return { owner: sessionId, phase: 'failed', note: `压缩失败：${message}`, error: message }
}
