// 长期目标（goal）每轮注入的**提示词消息**的解析：把 `【长期目标 · …】…` 那段宿主提示词
// 拆成折叠卡片需要的展示信息。纯函数、无 DOM、无 React，便于 `node` 直接单测。
//
// 为什么单独成模块：这段解析如果内联在 `messages.jsx`（`.jsx`）里，`.mjs` 单测就**导不进来**，
// 只能抄一份实现来测——抄的副本拦不住线上代码的回归（本仓已把「抄实现」定为比没测试更糟的
// 假绿灯，见 `scripts/check-imports.mjs` 的 SHADOWED 检查）。抽出来后测试测的是真正跑的那份。
//
// ## 这条消息是什么、为什么要折叠
//
// 后端（`crates/app/src/goal/mod.rs`）在每一轮开始时把这份提示词作为**普通 user 消息**落库：
// 它含目标全文 + 上一轮收尾总结（实测单条 3195 字符）。用户视角它不是自己说的话，
// 而是宿主替目标写的一段指令；以右侧大气泡铺开时，一个 50 轮的目标会往会话里塞 50 块这样的
// 气泡，把真正的对话彻底稀释。
//
// 判据用 `messages.kind === 'goal_round'`（后端写入，唯一来源 `db::GOAL_ROUND_MESSAGE_KIND`），
// **不**按正文前缀现判：正文前缀判据会把「用户自己打了一模一样的开头」误折成卡片。
//
// ## 头部三种形态（三支提示词的唯一差别）
//
// ```
// 【长期目标 · 第 1 轮】（最多 50 轮）               ← 首轮
// 【长期目标 · 第 3 轮】（最多 50 轮）               ← 续跑
// 【长期目标 · 恢复执行 · 第 1 轮】（最多 50 轮）     ← 恢复（未达成终态 → 新周期）
// 【长期目标 · 继续暂停的目标 · 第 3 轮】（最多 50 轮） ← 恢复（paused → 原地续跑）
// ```
//
// 之后的正文按行首 `# ` 分段（`# 目标` / `# 运行方式` / `# 上一轮结果` / `# 指令` /
// `# 上一次执行的中断`）。分段约定与 `contextNotice.js::contextSectionTitles` 同源
// （后端 `system_prompt.rs` 与 goal 提示词都用行首 `#`/`##` 标示标题，正文里的 `#` 在行中）。

/// 后端写入的 `messages.kind` 取值（唯一来源 `crates/app/src/db/mod.rs::GOAL_ROUND_MESSAGE_KIND`）。
/// 由 `goalPrompt.test.mjs` 跨语言解析比对，改名即红。
export const GOAL_ROUND_KIND = 'goal_round'

/// 头部行首（与后端 `goal::PROMPT_TITLE_PREFIX` 同值）。
const TITLE_PREFIX = '【长期目标 · '

/// 标题行的收尾形态（后端 `goal::PROMPT_TITLE_MARK` 的完整上下文）：
/// `… 第 N 轮】（最多 M 轮）` / `… 恢复执行 · 第 1 轮】（最多 M 轮）` /
/// `… 继续暂停的目标 · 第 N 轮】（最多 M 轮）`。
///
/// **两条恢复分支的标题不同**：`paused` 是原地续跑（轮次沿用被中断的那一轮），
/// `cancelled|failed|blocked` 是新周期（第 1 轮）。只认前者时后者正常、只认后者时
/// 前者整张卡退化成通用 Markdown（丢分段与摘要）——两种都必须进这条正则。
const TITLE_RE = /^【长期目标 · (?:(恢复执行|继续暂停的目标) · )?第\s*(\d+)\s*轮】（最多\s*(\d+)\s*轮）/

/// 段标题的行前缀（与正文其它地方的约定一致：标题只出现在行首）。
const SECTION_PREFIX = '# '

/**
 * 解析一条 goal 轮提示词消息。
 *
 * @param {string|undefined|null} content 消息正文
 * @returns {{
 *   phase: 'first'|'continue'|'resume',
 *   turns: number|null,
 *   maxTurns: number|null,
 *   objective: string,
 *   sections: {title: string, body: string}[],
 *   digest: string,
 * }|null} 头部对不上时返回 `null`（调用方退化为通用卡片，**不丢内容**）
 */
export function parseGoalPrompt(content) {
  const text = typeof content === 'string' ? content : ''
  const firstLineEnd = text.indexOf('\n')
  const head = (firstLineEnd < 0 ? text : text.slice(0, firstLineEnd)).trim()
  if (!head.startsWith(TITLE_PREFIX)) return null
  const m = TITLE_RE.exec(head)
  if (!m) return null
  // 标题里的前缀决定这一轮的语义：无前缀 = 首轮/续跑，`恢复执行` = 新周期，
  // `继续暂停的目标` = 原地续跑。三者对用户的含义不同，卡片标题要如实区分。
  const kind = m[1] || ''
  const turns = Number.parseInt(m[2], 10)
  const maxTurns = Number.parseInt(m[3], 10)
  // 头部之后的正文：剥掉空行再按 `# ` 分段
  const body = firstLineEnd < 0 ? '' : text.slice(firstLineEnd + 1)
  const sections = splitSections(body)
  const objective = (sections.find((s) => s.title === '目标') || {}).body || ''
  return {
    // 首轮与恢复都写「第 1 轮」，但它们的**语义不同**（恢复是同一目标的新周期），
    // 因此由标题前缀区分，不能只看轮次。
    phase: kind === '继续暂停的目标' ? 'paused' : kind ? 'resume' : (turns === 1 ? 'first' : 'continue'),
    turns: Number.isFinite(turns) ? turns : null,
    maxTurns: Number.isFinite(maxTurns) ? maxTurns : null,
    objective: objective.trim(),
    sections,
    // 折叠态的一行摘要素材：优先「上一轮结果」，否则取目标描述的首行。
    digest: digestOf(sections, objective),
  }
}

/// 把正文按行首 `# ` 切成段（第一个标题之前的内容丢弃——那里只有空行）。
///
/// 与 `contextNotice.js::contextSectionTitles` 的约定一致：**只认行首**，
/// 正文里出现的 `# ` 不算标题（例如代码块里的注释）。
function splitSections(body) {
  const out = []
  let cur = null
  for (const line of String(body ?? '').split('\n')) {
    if (line.startsWith(SECTION_PREFIX)) {
      if (cur) out.push(cur)
      cur = { title: line.slice(SECTION_PREFIX.length).trim(), lines: [] }
      continue
    }
    if (cur) cur.lines.push(line)
  }
  if (cur) out.push(cur)
  return out.map((s) => ({ title: s.title, body: s.lines.join('\n').trim() }))
}

/// 折叠态的一行摘要：续跑轮给「上一轮结果」的首行（用户最想扫一眼的就是「上轮做到哪」），
/// 首轮/恢复没有那一段时给目标描述的首行。
///
/// 都拿不到时返回空串（渲染层只显示轮次，不编造内容）。
function digestOf(sections, objective) {
  const pick = (title) => {
    const s = sections.find((x) => x.title === title)
    if (!s) return ''
    const line = s.body.split('\n').map((l) => l.trim()).find((l) => l !== '')
    return line || ''
  }
  return pick('上一轮结果') || objective.trim().split('\n')[0] || ''
}

/**
 * 卡片标题：「长期目标 · 第 3/50 轮」/「长期目标 · 恢复执行 · 第 1/50 轮」。
 *
 * 轮次或上限于解析不到时**不编造数字**（只给能确定的那个）；两者都没有时退回「长期目标」。
 * 与目标条的 `goalProgressText` 同一取向：宁可说得更少，不可说错。
 *
 * @param {{phase: string, turns: number|null, maxTurns: number|null}|null} parsed
 * @returns {string}
 */
export function goalPromptHeading(parsed) {
  const phase = parsed?.phase === 'resume' ? '恢复执行 · '
    : parsed?.phase === 'paused' ? '继续暂停的目标 · ' : ''
  const turns = Number.isFinite(parsed?.turns) ? parsed.turns : null
  const max = Number.isFinite(parsed?.maxTurns) ? parsed.maxTurns : null
  if (turns == null && max == null) return `长期目标${phase ? ` · ${phase.replace(' · ', '')}` : ''}`
  const prog = turns == null ? `最多 ${max} 轮` : max == null ? `第 ${turns} 轮` : `第 ${turns}/${max} 轮`
  return `长期目标 · ${phase}${prog}`
}
