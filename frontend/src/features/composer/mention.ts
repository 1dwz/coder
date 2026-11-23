/**
 * `@` 文件引用与 `/` 斜杠补全的**纯逻辑**（无 DOM、无 React），可单测。
 *
 * 为什么单独成文件：补全态的识别与候选集的构造是本模块全部可错的地方，而它埋在
 * 组件里就只能靠 e2e 兜。旧树也把这两件事抽在 `mention.js` 里（同名同责）。
 */

/** 候选分组（渲染层按此出分节标题，顺序即展示顺序）。 */
export const SLASH_GROUPS = [
  ['goal', '目标'],
  ['command', '流程命令'],
  ['skill', '技能'],
] as const

type SlashGroup = (typeof SLASH_GROUPS)[number][0]

/** 一个补全候选。`insert` 是选中后写进输入框的文本。 */
export type Candidate = {
  key: string
  /** 展示名（`/name` 或 `@path`） */
  title: string
  /** 一行说明 */
  hint: string
  /** 分组（仅 `/` 用；`@` 恒为 null） */
  group: SlashGroup | null
  insert: string
}

/** 触发态：`kind` 是触发符，`at` 是它在文本里的下标，`query` 是其后已输入的部分。 */
export type Trigger = { kind: '@' | '/'; at: number; query: string }

/**
 * 根据「光标前的文本」判断是否处于补全态。
 *
 * `/` 的判据是**当前行行首**，且 query 内不得含 `/`：
 *
 * - 「行首」而非「整串开头」：用户在第二行打 `/` 也必须弹（旧实现用 `^` 指整串开头，
 *   于是「先换行再打 /」这条路根本走不通）。
 * - query 不含 `/`：`/api/health` 这类路径**不能**被认成命令补全。这不是「多弹一个框」
 *   的噪声——Enter 是选中候选的键，实测会把整段路径替换成 `/apatch-module-dev `，
 *   属于**丢输入**。
 * - `@` 的判据是 `(^|\s)@`，与 `/` 无关（中文正文后面紧跟 @ 时由调用方补空格）。
 *
 * @param before 光标之前的文本
 * @returns 触发态；不处于补全态返回 null
 */
export function detectTrigger(before: string): Trigger | null {
  const at = /(^|\s)@([^\s]*)$/.exec(before)
  if (at) return { kind: '@', at: before.length - (at[2]?.length ?? 0) - 1, query: at[2] ?? '' }
  const sl = /(?:^|\n)\/([^\s/]*)$/.exec(before)
  if (sl) return { kind: '/', at: before.length - (sl[1]?.length ?? 0) - 1, query: sl[1] ?? '' }
  return null
}

/** 把 `key` 当作命令名插入时的文本：`/name `（尾随空格便于继续写正文）。 */
export const slashInsert = (name: string) => `/${name} `
/** 把 `key` 当作文件引用插入时的文本：`@path `（尾随空格同理）。 */
const atInsert = (path: string) => `@${path} `

/** 按名字或说明做大小写不敏感的包含匹配。 */
function matchesQuery(query: string, ...fields: (string | undefined)[]): boolean {
  const q = query.trim().toLowerCase()
  if (!q) return true
  return fields.some((f) => (f ?? '').toLowerCase().includes(q))
}

type SkillLike = { name: string; description?: string }
type CommandLike = { name: string; description?: string; when?: string }

/**
 * 内置的 `/goal` 候选（`/goal` 不是磁盘上的命令，是宿主能力）。
 *
 * 为什么要有它：`/goal` 只在**发送后**才被拦截处理，光看 `/` 菜单用户根本发现不了
 * 这个能力（2026-11-22 真机反馈「没看到 /goal 入口」）。主项插入 `/goal `，用户接着
 * 写目标正文；其余四项是一次性完整命令，选中即可发送。
 */
const GOAL_CANDIDATES = [
  {
    key: 'goal',
    title: '/goal',
    hint: '设置并开始一个持久目标：/goal <目标正文>；留空直接用工作区的 .coder/goal.md（或 .pi/goal.md）',
    insert: '/goal ',
    terms: ['goal', '目标', '持久目标', '设置'],
  },
  {
    key: 'goal-pause',
    title: '/goal pause',
    hint: '暂停当前目标（停止自动续跑，已跑完的一轮不受影响）',
    insert: '/goal pause',
    terms: ['goal', '目标', '暂停'],
  },
  {
    key: 'goal-resume',
    title: '/goal resume',
    hint: '恢复当前目标（空闲时立即续跑）',
    insert: '/goal resume',
    terms: ['goal', '目标', '恢复'],
  },
  {
    key: 'goal-clear',
    title: '/goal clear',
    hint: '清除当前目标',
    insert: '/goal clear',
    terms: ['goal', '目标', '清除', '删除'],
  },
  {
    key: 'goal-view',
    title: '/goal view',
    hint: '查看当前目标（等同输入区上方的目标条）',
    insert: '/goal view',
    terms: ['goal', '目标', '查看'],
  },
] as const

/**
 * 构造 `/` 补全候选：**目标命令 + 流程命令 + 技能**。
 *
 * 为什么必须是这三类而不是只读一个端点：`/` 菜单是「我能叫谁干活」的入口，
 * 技能（`use_skill` 按需加载）与流程命令（`use_command`）是模型侧同一套能力的人机入口，
 * 只列其中一个，另一个就只能靠用户背名字手打；`/goal` 是宿主内置能力（不在磁盘命令里），
 * 不单独列就完全没有入口。
 *
 * @param query 触发符之后已输入的过滤串
 * @param skills `GET /api/skills` 的 `skills`
 * @param commands `GET /api/commands` 的 `commands`（可为空数组——本机没有命令定义时就是空）
 * @param limit 每组上限（超出截断，避免一屏几百条候选把输入区顶掉）
 */
export function buildSlashCandidates(
  query: string,
  skills: SkillLike[] = [],
  commands: CommandLike[] = [],
  limit = 8,
): Candidate[] {
  const out: Candidate[] = []
  // 目标排第一：它是本机少有的「发送后会产生持续行为」的命令，最该被看见。
  for (const g of GOAL_CANDIDATES) {
    if (!matchesQuery(query, ...g.terms)) continue
    out.push({
      key: g.key,
      title: g.title,
      hint: g.hint,
      group: 'goal',
      insert: g.insert,
    })
  }
  for (const c of commands) {
    // 说明优先拼上 `when`（触发条件）：选之前就能看出「这条是干什么用的」
    if (!matchesQuery(query, c.name, c.description, c.when)) continue
    out.push({
      key: c.name,
      title: `/${c.name}`,
      hint: [c.description, c.when].filter(Boolean).join(' · ') || '流程命令',
      group: 'command',
      insert: slashInsert(c.name),
    })
    if (out.filter((x) => x.group === 'command').length >= limit) break
  }
  let nSkill = 0
  for (const s of skills) {
    if (nSkill >= limit) break
    if (!matchesQuery(query, s.name, s.description)) continue
    out.push({
      key: s.name,
      title: `/${s.name}`,
      hint: s.description || '技能',
      group: 'skill',
      insert: slashInsert(s.name),
    })
    nSkill += 1
  }
  return out
}

/** 构造 `@` 文件候选（按路径包含匹配，上限同上）。 */
export function buildFileCandidates(query: string, files: string[] = [], limit = 8): Candidate[] {
  const q = query.trim().toLowerCase()
  return files
    .filter((f) => f.toLowerCase().includes(q))
    .slice(0, limit)
    .map((f) => ({ key: f, title: f, hint: '文件', group: null, insert: atInsert(f) }))
}

/**
 * 用 `insert` 替换掉「触发符 + query」那一段，返回新文本。
 *
 * 唯一实现：调用点有两处（点候选、按 Tab/Enter）时各写一份 `slice` 必然漂移，
 * 而漂移的症状是「插入位置差一个字符」——看起来像光标乱跳。
 */
export function spliceTrigger(text: string, trigger: Trigger, insert: string): string {
  const end = trigger.at + 1 + trigger.query.length
  return `${text.slice(0, trigger.at)}${insert}${text.slice(end)}`
}
