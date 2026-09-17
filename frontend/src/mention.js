// 输入框补全：@ 引用文件 / / 调用技能 的**纯逻辑**部分。
//
// 从 App.jsx 抽出：识别补全态、以及把候选数据映射成展示项，都是无副作用的纯函数，
// 与主界面 state 无关。抽出的收益是可单测（此前它们埋在 App() 内，无法独立验证）。
//
// 副作用（读 taRef 光标、setInput、requestAnimationFrame）仍留在 App() 内——
// 那部分必须与 DOM 交互，不属于本模块。

import { fuzzyMatch } from './fuzzy.js'

/// Goal 是宿主命令，不是技能；与技能一起进入 / 补全，但执行路径独立。
const GOAL_ITEMS = [
  { key: 'goal', title: '/goal ', sub: '设置或管理持久目标：/goal <目标>、set、edit、status、resume、pause、clear', kind: 'Goal', score: 1000, hl: [] },
  { key: 'goal-resume', title: '/goal-resume ', sub: '恢复暂停或阻塞的 Goal', kind: 'Goal', score: 999, hl: [] },
]

/**
 * 根据光标前的文本判断是否处于 @ 或 / 补全态。
 *
 * @param {string} text 输入框全文
 * @param {number} pos 光标位置
 * @returns {{type:'@'|'/', start:number, query:string}|null}
 *   `start` 为触发符（@ 或 /）在原文本中的下标，用于替换该段；不处于补全态返回 null。
 */
export function detectMention(text, pos) {
  const before = text.slice(0, pos)
  let m = before.match(/(^|\s)@([^\s]*)$/)
  if (m) return { type: '@', start: pos - m[2].length - 1, query: m[2] }
  // `/` 只在整行开头生效（避免把路径里的斜杠当成命令）
  m = before.match(/^\/([^\s]*)$/)
  if (m) return { type: '/', start: 0, query: m[1] }
  return null
}

/**
 * 构造 `/` 补全候选：Goal 宿主命令 + 技能清单（按模糊匹配得分降序，最多 50 条）。
 *
 * 技能匹配优先比名称，其次比描述（描述命中降权 5 分）；
 * 名称命中时 `hl` 为描述文本里需要高亮的下标（+1 偏移，因标题带前导 `/`）。
 */
export function buildSlashItems(query, skills) {
  const q = query || ''
  const goalItems = GOAL_ITEMS.filter(
    (x) => !q || x.title.toLowerCase().includes(`/${q.toLowerCase()}`),
  )
  const skillItems = (skills || [])
    .map((s) => {
      const m = fuzzyMatch(q, s.name)
      if (m) {
        return { key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能', score: m.score, hl: m.idx.map((i) => i + 1) }
      }
      const d = s.description ? fuzzyMatch(q, s.description) : null
      if (d) {
        return { key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能', score: d.score - 5, hl: [] }
      }
      return null
    })
    .filter(Boolean)
    .sort((a, b) => b.score - a.score)
    .slice(0, 50)
  return goalItems.concat(skillItems)
}

/**
 * 构造 `@` 补全候选：按子串过滤文件清单（不区分大小写），最多 50 条。
 */
export function buildAtItems(query, files) {
  const q = (query || '').toLowerCase()
  return (files || [])
    .filter((f) => f.toLowerCase().includes(q))
    .slice(0, 50)
    .map((f) => ({ key: f, title: f, sub: '', kind: '文件' }))
}
