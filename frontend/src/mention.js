// 输入框补全：@ 引用文件 / / 斜杠命令（内置命令 + 技能）的**纯逻辑**部分。
//
// 从 App.jsx 抽出：识别补全态、以及把候选数据映射成展示项，都是无副作用的纯函数，
// 与主界面 state 无关。抽出的收益是可单测（此前它们埋在 App() 内，无法独立验证）。
//
// 副作用（读 taRef 光标、setInput、requestAnimationFrame、localStorage）仍留在 App() 内——
// 那部分必须与 DOM 交互，不属于本模块。

import { fuzzyMatch } from './fuzzy.js'

/// 内置斜杠命令（不是技能：由输入区直接接管行为，不发给后端）。
/// `key` 即命令名；新增命令时在 App 的命令分派处同步加分支。
export const BUILTIN_SLASH_COMMANDS = [
  {
    key: 'goal',
    description: '启动一个以目标为导向的任务，并持续运行直到完成',
  },
]

/// 候选分组（渲染层按此出分节标题，顺序即展示顺序）。
export const SLASH_GROUP_RECENT = 'recent'
export const SLASH_GROUP_COMMAND = 'command'
export const SLASH_GROUP_CMD = 'cmd'
export const SLASH_GROUP_SKILL = 'skill'
export const SLASH_GROUPS = [
  [SLASH_GROUP_RECENT, '最近使用'],
  [SLASH_GROUP_COMMAND, '命令'],
  [SLASH_GROUP_CMD, '流程命令'],
  [SLASH_GROUP_SKILL, '技能'],
]

/// 「最近使用」最多记录条数。
export const SLASH_RECENT_LIMIT = 5

/**
 * 根据光标前的文本判断是否处于 @ 或 / 补全态。
 *
 * @param {string} text 输入框全文
 * @param {number} pos 光标位置
 * @param {{allowSlash?: boolean}} [opts]
 *   `allowSlash`（缺省 true）= 是否把行首 `/` 当命令补全。**Goal 输入模式下必须传 false**：
 *   那里输入的是目标描述，`/` 是宿主自己的控制命令、与目标无关；若照旧触发，
 *   用户打一个路径或斜杠就把目标输入框变成了命令菜单。
 *   `@` 在两种模式下都允许——「把 src/a.rs 改成 X」这类目标描述本来就需要引用文件。
 * @returns {{type:'@'|'/', start:number, query:string}|null}
 *   `start` 为触发符（@ 或 /）在原文本中的下标，用于替换该段；不处于补全态返回 null。
 */
export function detectMention(text, pos, opts = {}) {
  const { allowSlash = true } = opts || {}
  const before = text.slice(0, pos)
  // `@` 的条件与 `/` 无关：先判它，Goal 模式下也能正常插入文件引用。
  // `\s` 含换行，因此「行首的 @」天然成立。
  let m = before.match(/(^|\s)@([^\s]*)$/)
  if (m) return { type: '@', start: pos - m[2].length - 1, query: m[2] }
  if (!allowSlash) return null
  // `/` 的判据是「**当前行**行首」，不是「整串开头」。
  //
  // 2026-10-21 实测缺陷（三条症状同一个根因，旧判据是 `^\/([^\s]*)$`，`^` 指整串开头）：
  //   ① 点输入区下方的「/ 命令」按钮时正文已有内容 → 得到 `修复bug/` → 候选框**根本不弹**
  //      （用户点了按钮，什么都没发生；对照：同样的操作点「@ 引用文件」能弹出 50 条）；
  //   ② 先换行再打 `/go`（`第一行\n/go`）→ 也不弹：`^` 仍指向整串开头，
  //      所以「把 / 放到行首」这条路同样走不通；
  //   ③ 反过来，行首写一个路径 `/api/health` → **误弹菜单**，而 Enter 是「选中候选」的键：
  //      实测 `/api/health` + Enter → textarea 变成 `/apatch-module-dev `（整段路径被替换掉）。
  //      这不是"多弹一个框"的噪声，是**丢输入**。
  //
  // 因此判据两条：行首（`^` 或 `\n` 之后）+ query 内不得含 `/`（路径特征）。
  // 后者正是 ③ 的护栏：`api/health` 含 `/` → 不认作命令补全，Enter 回到「发送」语义。
  // 「看看 /goal 是怎么实现的」这类句中斜杠仍不触发（不在行首）。
  m = before.match(/(?:^|\n)\/([^\s/]*)$/)
  if (m) return { type: '/', start: pos - m[1].length - 1, query: m[1] }
  return null
}

/// 单个命令/技能对查询的模糊匹配；名称命中优先（描述命中降 5 分）。
function matchSlash(q, key, description) {
  const m = fuzzyMatch(q, key)
  if (m) return { score: m.score, hl: m.idx.map((i) => i + 1) }
  if (description) {
    const d = fuzzyMatch(q, description)
    if (d) return { score: d.score - 5, hl: [] }
  }
  return null
}

/**
 * 构造 `/` 补全候选：最近使用 → 内置命令 → 流程命令 → 技能（每项带 `group`，渲染层分节）。
 *
 * 同一命令可以**同时**出现在「最近使用」和它自己的分组里（与常见启动器一致：
 * 最近区是快捷入口，不是从原分组里移走）。
 *
 * 「流程命令」来自 `GET /api/commands`（内置 + 全局 + 项目级三层层叠），与模型的
 * `use_command` 读的是**同一份定义**——人机双入口不各写一遍。它们的 `when`（触发条件）
 * 进 `sub`，使人在选之前就能看出「这条命令是干什么用的」。
 *
 * @param {string} query 当前输入的查询串
 * @param {Array<{name:string, description?:string}>} skills 技能清单
 * @param {string[]} [recentKeys] 最近使用过的命令/技能名（最新在前，由宿主持久化）
 * @param {Array<{name:string, description?:string, when?:string}>} [commands] 流程命令清单
 */
export function buildSlashItems(query, skills, recentKeys = [], commands = []) {
  const q = query || ''

  // 全集键 → 候选（用于「最近使用」按名取回，并校验最近记录没有指向已删除的技能）。
  const catalog = new Map()
  const builtins = BUILTIN_SLASH_COMMANDS.map((c) => ({
    key: c.key,
    title: `/${c.key}`,
    sub: c.description,
    kind: '命令',
    group: SLASH_GROUP_COMMAND,
    builtin: c.key,
  }))
  for (const c of builtins) catalog.set(c.key, c)
  // 流程命令与内置命令同属「命令」这一大类，但显示上分开：前者是宿主/用户定义的流程，
  // 后者是输入区自己接管行为的控制命令（如 /goal）——混在一组会让人分不清点哪个。
  const flow = (commands || []).map((c) => ({
    key: c.name,
    title: `/${c.name}`,
    sub: [c.description, c.when].filter(Boolean).join(' · '),
    kind: '流程',
    group: SLASH_GROUP_CMD,
    flow: c.name,
  }))
  for (const c of flow) catalog.set(c.key, c)
  for (const s of skills || []) {
    catalog.set(s.name, {
      key: s.name,
      title: `/${s.name}`,
      sub: s.description,
      kind: '技能',
      group: SLASH_GROUP_SKILL,
    })
  }

  const items = []

  // 最近使用：按记录顺序，仍须命中当前过滤（指向已删技能的残留记录自然被跳过）。
  for (const key of recentKeys || []) {
    const base = catalog.get(key)
    if (!base) continue
    if (q && !matchSlash(q, key, base.sub)) continue
    items.push({ ...base, group: SLASH_GROUP_RECENT, score: 1e9, hl: [] })
  }

  // 内置命令：空查询全列；有查询时模糊过滤。
  for (const c of builtins) {
    if (q && !matchSlash(q, c.key, c.sub)) continue
    const hit = q ? matchSlash(q, c.key, c.sub) : { score: 0, hl: [] }
    items.push({ ...c, score: hit.score, hl: hit.hl })
  }

  // 流程命令：与技能同一套模糊匹配（名称命中优先，触发条件/描述命中降分）。
  const flowItems = flow
    .map((c) => {
      if (q) {
        const hit = matchSlash(q, c.key, c.sub)
        return hit ? { ...c, score: hit.score, hl: hit.hl } : null
      }
      return { ...c, score: 0, hl: [] }
    })
    .filter(Boolean)
    .sort((a, b) => b.score - a.score)
  items.push(...flowItems)

  // 技能：名称/描述模糊匹配 → 得分降序 → 最多 50 条。
  const skillItems = (skills || [])
    .map((s) => {
      if (q) {
        const hit = matchSlash(q, s.name, s.description)
        return hit ? {
          key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能',
          group: SLASH_GROUP_SKILL, score: hit.score, hl: hit.hl,
        } : null
      }
      return {
        key: s.name, title: `/${s.name}`, sub: s.description, kind: '技能',
        group: SLASH_GROUP_SKILL, score: 0, hl: [],
      }
    })
    .filter(Boolean)
    .sort((a, b) => b.score - a.score)
    .slice(0, 50)
  items.push(...skillItems)

  return items
}

/// 把新使用的命令/技能名并入最近记录：最新在前、去重、截断到上限。纯函数（持久化在宿主）。
export function pushSlashRecent(recentKeys, key) {
  const rest = (recentKeys || []).filter((k) => k !== key)
  return [key, ...rest].slice(0, SLASH_RECENT_LIMIT)
}

/**
 * 解析发送文本开头的内置斜杠命令（用户不走补全菜单、直接手打 `/goal 做某事` 的兜底入口）。
 *
 * @returns {{command:string, rest:string}|null}
 *   `/goal` → `{ command:'goal', rest:'' }`；`/goal 把事做完` → rest 为命令后文本；
 *   非内置命令（技能名等）或不带 `/` 前缀返回 null（按普通消息发送）。
 */
export function parseLeadingSlashCommand(text) {
  const m = String(text || '').match(/^\/([a-zA-Z0-9_-]+)(?:[\s\n]+([\s\S]*))?$/)
  if (!m) return null
  const known = BUILTIN_SLASH_COMMANDS.some((c) => c.key === m[1])
  if (!known) return null
  return { command: m[1], rest: (m[2] || '').trim() }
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
