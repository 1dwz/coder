import type { LlmModel, Settings, SettingsPatch } from '@/api/types'

/**
 * 设置弹窗的**纯逻辑**（零 React、零 DOM）：分区注册表、搜索、别名解析、字段校验。
 *
 * 为什么要一个注册表而不是散在 JSX 里：三处都要用它——
 * ① 导航项；② 内容区标题与一句话说明；③ 搜索匹配。
 * 散在 JSX 里必然出现「搜得到但点进去没有说明」这类不一致。
 *
 * 设置是覆盖式大弹窗，**八个分区**：`general` / `role` / `models` / `extensions` /
 * `integrations` / `schedules` / `runtime` / `preview`。只读清单归 `preview`（看），能改的按
 * 「改什么」归其余六个（改）——用户找「改什么」时不必先分辨哪个入口是只读的。
 */

export const SETTINGS_TABS = ['general', 'role', 'models', 'extensions', 'integrations', 'schedules', 'runtime', 'preview'] as const

export type SettingsTab = (typeof SETTINGS_TABS)[number]

/**
 * 导航图标的字形族。
 *
 * 只用 U+2000–U+2BFF 的**普通符号字形**（CJK 字体里也有、且是纯线条），
 * 不用 emoji（U+1F300+）：
 * - emoji 是**彩色位图**，在 11px 的导航项里会变成一坨缩小的花斑，与相邻的
 *   `⚙`/`✦` 两类字形混排时基线还对不齐（实测 emoji 宽 17.85px、符号字形 10.96px，
 *   而 `.f-set__nav-ico` 的 `width: 1.1em` = 12.65px → emoji 溢出那一格）；
 * - 三套主题下都不跟随文字色（emoji 不能用 `color` 染），深浅主题里亮度不协调。
 *
 * 反过来说，**不检查字体是否装了某个字形**——本机（Windows + Segoe UI Symbol）
 * 六个都在。换机器缺字时浏览器会回退到别的字体，字形仍是对的，只是笔画风格不同，
 * 比拿一张彩色 emoji 赌「所有平台都长一样」要好。守卫：`settingsContract` 的 ⑥
 * 静态禁止 emoji 码点回到这张表里。
 */

type SettingsTabInfo = {
  key: SettingsTab
  ico: string
  label: string
  /** 内容区标题下方那句话（与导航标签同源，不会两处各写一份） */
  desc: string
  /** 搜索别名表（中文界面 + 英文术语混用，用户可能按任一种找） */
  keywords: string
}

/**
 * 七个分区。
 *
 * `keywords` 是**搜索**的唯一数据源：找「思考强度」的人会输入 `reasoning` 或 `强度`，
 * 两者都必须命中，否则用户只能靠翻。
 */
export const SETTINGS_TAB_INFO: readonly SettingsTabInfo[] = [
  {
    key: 'general',
    ico: '⚙',
    label: '通用',
    desc: '外观与字号、提示音与桌面通知、提问超时、跨会话、技能目录与局域网。',
    keywords:
      'general 通用 常规 ask 提问 timeout 超时 ' +
      '技能 skills 目录 dir 局域网 lan 口令 token 访问 手机 二维码 ' +
      '提示音 sound 声音 音频 audio 桌面通知 notification 通知 未读 badge 徽标 ' +
      '外观 主题 theme 深色 浅色 护眼 字号 font 字体 大小 ' +
      '跨会话 cross-session cross session 唤醒 wake 收件 发件',
  },
  {
    key: 'role',
    ico: '☰',
    label: '角色',
    desc: '主代理以什么身份答：内置默认，或 Agents 目录下的一份 Markdown。',
    keywords:
      'role agent 角色 身份 identity coder Agents md 切换 switch 新会话 default ' +
      '人格 persona 系统提示词 system prompt',
  },
  {
    key: 'models',
    ico: '✦',
    label: '模型',
    desc: '模型库（上游地址 / Key / 上下文窗口 / 思考配置）与每个用途实际用哪一个。',
    keywords:
      'model llm 模型 供应商 provider api key base url 上下文 context 窗口 window 思考 reasoning ' +
      '强度 effort 用途 purpose 绑定 默认 default 视觉 vision 端点 endpoint 来源 自动发现 网关',
  },
  {
    key: 'extensions',
    ico: '⧉',
    label: '扩展',
    desc: '项目规则、技能与命令的清单。',
    keywords:
      '扩展 extensions 规则 rules AGENTS 技能 skills 命令 command 斜杠 slash',
  },
  {
    key: 'integrations',
    ico: '⇄',
    label: '集成',
    desc: 'MCP server 与 HTTP 插件的连接状态、启停、重连与增删改。',
    keywords:
      'mcp server 服务器 连接 重连 reconnect 断开 stop 插件 plugin http manifest 变量 vars ' +
      '工具 tool 注入 lifecycle lazy whenUse 重载 reload',
  },
  {
    key: 'schedules',
    ico: '⟳',
    label: '定时',
    desc: '按「工作目录 + 指令 + 排期」自动开跑的任务：列表、启停、立即运行。',
    keywords:
      '定时 schedule scheduled cron 排期 计划 自动化 automation 周期 interval ' +
      '定时任务 到点 触发 trigger 启动 start 工作目录 cwd 指令 prompt 立即运行 run now ' +
      '每天 每小时 工作日 定时跑',
  },
  {
    key: 'runtime',
    ico: '◷',
    label: '运行',
    desc: '健康读数、后台任务、任务历史与存储占用。',
    keywords:
      '运行 runtime 健康 health 状态 后台 background 任务 task run 历史 取消 cancel 存储 storage ' +
      '数据库 db 体积 快照 snapshot',
  },
  {
    key: 'preview',
    ico: '◉',
    label: '预览',
    desc: '主 agent 的 system 全文（与真实运行同源）与当前可用的工具清单。',
    keywords: 'preview 预览 系统提示词 system prompt 工具 tools 清单 catalog 只读 身份 identity',
  },
] as const

function isSettingsTab(v: string): v is SettingsTab {
  return (SETTINGS_TABS as readonly string[]).includes(v)
}

/** 任意字符串 → 合法分区（认不出一律 `general`，老书签不白屏）。 */
export function parseSettingsTab(raw: string): SettingsTab {
  const k = String(raw ?? '').trim()
  return isSettingsTab(k) ? k : 'general'
}

export function settingsTabInfo(key: SettingsTab): SettingsTabInfo {
  return SETTINGS_TAB_INFO.find((t) => t.key === key) ?? SETTINGS_TAB_INFO[0]!
}

/**
 * 导航的**分组**（标题 + 属于它的分区 key）。
 *
 * 为什么要有这一层（2026-12 设置页重设计）：八个分区平铺在一列里时，「模型」与「预览」
 * 在视觉上是同一类东西——用户想找「连接 MCP」得从第一项往下逐个读分区名。分三组
 * （常用 / 能力 / 运行）之后，扫读从「读八行」变成「读三行标题」，再往那一组里找。
 *
 * 两条硬约束：
 * 1. **必须与 `SETTINGS_TABS` 逐项一致**（同一个 key 恰好一次、顺序一致）。分组标题是
 *    视觉分类，不改也说不出「哪个分区排在前面」——两份清单漂移的后果是某个分区从
 *    导航里**静默消失**（它不属于任何分组，也就没被渲染），而界面上只是少了一项。
 *    判据：`gates/settingsContract.test.mjs` 的 ④″ 展开本常量与 `SETTINGS_TABS` 逐项比对。
 * 2. **title 用中文短词，不造新名词**：分组标题是路标，不是术语表；「能力」「运行」
 *    都是本仓 `docs/` 里已经在用的词。
 */
export const SETTINGS_NAV_GROUPS: readonly { title: string; keys: readonly SettingsTab[] }[] = [
  { title: '常用', keys: ['general', 'role'] },
  { title: '能力', keys: ['models', 'extensions', 'integrations'] },
  { title: '运行', keys: ['schedules', 'runtime', 'preview'] },
] as const

/**
 * 搜索过滤：按 label / key / keywords 逐词匹配（空白分隔的多个词必须**全部**命中）。
 *
 * 为什么要求全部命中而不是任一：用户输入「mcp 插件」时想要的是同时涉及两者的分区，
 * 任一命中会把六个分区全列出来——那等于没过滤。
 */
export function filterSettingsTabs(query: string): SettingsTabInfo[] {
  const terms = String(query ?? '')
    .toLowerCase()
    .split(/\s+/)
    .map((s) => s.trim())
    .filter(Boolean)
  if (terms.length === 0) return [...SETTINGS_TAB_INFO]
  return SETTINGS_TAB_INFO.filter((t) => {
    const hay = `${t.label} ${t.key} ${t.keywords} ${t.desc}`.toLowerCase()
    return terms.every((w) => hay.includes(w))
  })
}

// ---------------------------------------------------------------------------
// 数值字段的钳制与解析
// ---------------------------------------------------------------------------

/** 一个数字输入的可接受范围（与后端 `clamp` 的区间同源，见各常量）。 */
type NumRange = { min: number; max: number; step?: number; fallback: number }

/** 默认轮次上限的允许取值：Qoder `$fe`（`chatSession.goalMaxTurns`），`-1` = 不限。 */
export const GOAL_TURNS_CHOICES = [5, 10, 15, 20, 50, 100, -1] as const

export const RANGES = {
  /** `ask::ASK_TIMEOUT_MIN_SECS..=ASK_TIMEOUT_MAX_SECS` */
  askTimeout: { min: 10, max: 86400, fallback: 1800 },
  /**
   * `/goal` 单个目标的 token 预算上限。`0` = 不设上限（后端同口径）。
   * 上限取 1 亿：远超任何真实预算，同时挡住粘贴进来的天文数字。
   */
  goalBudget: { min: 0, max: 100_000_000, fallback: 0 },
} as const satisfies Record<string, NumRange>

/**
 * 把输入框里的字符串变成**可提交的数字**。
 *
 * 三条判据（缺一个就会静默写坏配置）：
 * 1. **空串 = 不提交**（`undefined`）：输入框被清空的瞬间不该把 0 写进库；
 * 2. **非数字 = 不提交**：`inputMode="numeric"` 挡不住粘贴进来的字母；
 * 3. **超范围钳到边界**：与后端 `clamp` 同口径——写超限值会被后端改掉，
 *    而界面上显示的是原值，于是「显示 200、实际 64」这种半生效状态会一直在。
 */
export function parseNum(raw: string, range: NumRange): number | undefined {
  const t = String(raw ?? '').trim()
  if (!t) return undefined
  const n = Number(t)
  if (!Number.isFinite(n)) return undefined
  return Math.min(range.max, Math.max(range.min, Math.trunc(n)))
}

/** 数字输入框只允许数字（含前导负号由范围钳制处理，故这里只留数字）。 */
export function digitsOnly(raw: string): string {
  return String(raw ?? '').replace(/[^\d]/g, '')
}

// ---------------------------------------------------------------------------
// 模型库
// ---------------------------------------------------------------------------

/** 一个模型在列表里的可编辑字段（`llm_models` 整份提交，字段名与后端 `ModelCfg` 对齐）。 */
export function emptyModel(): LlmModel {
  return { name: '', base_url: '', api_key: '', model: '', context_window: 0, max_tokens: 0, vision: false }
}

/** 来源标记：与后端 `settings::discovery::SOURCE_LOCAL_GATEWAY` 逐字一致。 */
export const MODEL_SOURCE_LOCAL_GATEWAY = 'local_gateway'

/** 这条配置是否由「本机网关自动发现」导入（空/未知来源一律算手工）。 */
export function isLocalGatewayModel(m: LlmModel): boolean {
  return String(m.source ?? '').trim() === MODEL_SOURCE_LOCAL_GATEWAY
}

/**
 * 模型周期同步的可选间隔（秒；`0` = 关闭）。
 *
 * 为何是固定档位而不是自由输入：同步间隔是**调度参数**，写错一个数字（5 → 5 秒）
 * 会让循环每轮都在发 HTTP 请求。档位下限 300 与后端 `MIN_SYNC_INTERVAL_SECS`
 * 同口径；后端还会再钳一次，两边钳同一个值是为了让界面显示的就是生效值。
 */
export const SYNC_INTERVAL_CHOICES: { secs: number; label: string }[] = [
  { secs: 0, label: '关闭（只手动同步）' },
  { secs: 300, label: '每 5 分钟' },
  { secs: 1800, label: '每 30 分钟' },
  { secs: 3600, label: '每 1 小时' },
  { secs: 21600, label: '每 6 小时' },
]

/** 千位分隔（不依赖 `toLocaleString` 的本地化结果：测试与截图上要稳定）。 */
export function fmtTokens(n: number): string {
  return String(Math.trunc(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ',')
}

/**
 * 一处「本地值与上游读数不一致」。
 *
 * **纯读时投影**：不存库、不参与执行。`local` 是当前生效值（用户的决定），
 * `upstream` 是上次同步记下的上游读数。
 */
export type ModelDrift = {
  field: 'context_window' | 'max_tokens' | 'vision'
  label: string
  local: number | boolean
  upstream: number | boolean
}

/**
 * 这条模型有哪些字段与上游读数不一致（空数组 = 一致，或从未同步过）。
 *
 * 为什么要它：用户把 `deepseek-v4.1-flash` 的窗口从上游报的 1,000,000 改成 400,000
 * 是一个**合法决定**（压开销），同步永远不覆盖它。但界面上从此看不出上游报多少，
 * 上游真变了也看不见——于是「我明明设了 400k」与「上游偷偷升到 2M 了」两件事
 * 都只能靠记忆。这个函数把两份读数摆在一起。
 *
 * 判据只比较**上游真的报过**的字段（`undefined` / `0` 视为未报，不算歧义）：
 * `vision` 上游总报（`input_modalities`），`max_tokens` / `context_window` 在
 * 「有数据」判据下恒 > 0，所以不会把「未报」误报成「不一致」。
 */
export function modelDrift(m: LlmModel): ModelDrift[] {
  const up = m.synced
  if (!up) return []
  const out: ModelDrift[] = []
  const ctx = Number(up.context_window ?? 0)
  if (ctx > 0 && ctx !== Number(m.context_window ?? 0)) {
    out.push({ field: 'context_window', label: '上下文窗口', local: Number(m.context_window ?? 0), upstream: ctx })
  }
  const max = Number(up.max_tokens ?? 0)
  if (max > 0 && max !== Number(m.max_tokens ?? 0)) {
    out.push({ field: 'max_tokens', label: '最大输出', local: Number(m.max_tokens ?? 0), upstream: max })
  }
  if (typeof up.vision === 'boolean' && up.vision !== Boolean(m.vision)) {
    out.push({ field: 'vision', label: '视觉输入', local: Boolean(m.vision), upstream: up.vision })
  }
  return out
}

/**
 * 把上游读数套到这条模型上（「按上游」按钮）。
 *
 * 只动 `modelDrift` 报的那几个字段，其余原样——尤其是 `api_key` / 思考参数 / 名字：
 * 一个「恢复上游值」的动作没有资格顺手改用户的适配决定。
 * `synced` 保留：它是「上游报过什么」的记录，不是待清空的草稿。
 */
export function applyUpstream(m: LlmModel): LlmModel {
  const up = m.synced
  if (!up) return m
  return {
    ...m,
    context_window: Number(up.context_window ?? m.context_window ?? 0),
    max_tokens: Number(up.max_tokens ?? m.max_tokens ?? 0),
    vision: typeof up.vision === 'boolean' ? up.vision : Boolean(m.vision),
  }
}

/**
 * 用途绑定下拉里的一项。**必须带端点**：显示名是用户可改的标签，不同端点上完全可能
 * 出现两个看起来一样的模型（同一个上游 id、相近的名字）；只写名字时用户只能靠记忆
 * 区分「这条是 3099 的还是 3002 的」——这正是 2026-12 操作者报「完全看不出来不同」。
 */
export function modelOptionLabel(m: LlmModel): string {
  const host = upstreamHost(m.base_url)
  return host ? `${m.name} · ${host}` : m.name
}

export type ModelGroup = {
  /** 归一化后的分组键（空串 = 未填 Base URL 的那一组）。 */
  key: string
  /** 组内第一条的原始 Base URL（用于展示，不改写）。 */
  baseUrl: string
  models: LlmModel[]
  /** 组内自动发现 / 手工添加的条数。 */
  auto: number
  manual: number
}

/**
 * 按端点分组：同一 `base_url` 的模型归到一组。
 *
 * 为什么必须分组（2026-12 操作者报「自动采集没有区分」）：网关自动发现会把同一
 * 地址下的 50 个模型逐个展开成卡片，每条都重复一遍协议、主机与 Key 状态——
 * 用户看不出「这些是同一条上游」「哪些是自动扫进来的」。分组后组头只说一次端点，
 * 组内用来源计数区分自动/手工。
 *
 * 归一化只用于**判等**（去尾斜杠、小写），展示仍用组内第一条的原文。
 * 组的顺序 = 端点首次出现的顺序（不重排：用户刚添加的那条不会突然跳走）。
 */
export function groupModelsByEndpoint(models: readonly LlmModel[]): ModelGroup[] {
  const groups = new Map<string, ModelGroup>()
  for (const m of models) {
    const key = String(m.base_url ?? '')
      .trim()
      .replace(/\/+$/, '')
      .toLowerCase()
    let g = groups.get(key)
    if (!g) {
      g = { key, baseUrl: String(m.base_url ?? '').trim(), models: [], auto: 0, manual: 0 }
      groups.set(key, g)
    }
    g.models.push(m)
    if (isLocalGatewayModel(m)) g.auto += 1
    else g.manual += 1
  }
  return [...groups.values()]
}

/**
 * 模型草稿的问题清单（空数组 = 可以保存）。
 *
 * **两个弹窗/表单共用这一份**：新建与修改各判一遍必然分叉，而分叉的表现是
 * 「新建拦住了、修改没拦住」→ 存进去一个名字为空的模型，界面上是一行没有名字的卡。
 */
export function modelProblems(draft: LlmModel, all: LlmModel[], selfName?: string): string[] {
  const out: string[] = []
  const name = draft.name.trim()
  if (!name) out.push('显示名称不能为空（它是用途绑定与模型选择器里显示的那个名字）')
  else if (all.some((m) => m.name === name && m.name !== selfName)) {
    // 名字是用途绑定的键，必须唯一；但只报「已被占用」会让用户在两个端点间无路可走。
    // 直接给出带端点的建议名，把「怎么区分」变成一次点击就能照抄的答案。
    const host = upstreamHost(draft.base_url)
    out.push(
      host
        ? `显示名称「${name}」已被占用；建议写成「${name}@${host}」以标明端点`
        : `显示名称「${name}」已被占用；建议在名称后加上端点，如「${name}@127.0.0.1:3002」`,
    )
  }
  if (!String(draft.model ?? '').trim()) out.push('Model ID 不能为空（上游认识的那个 id，如 deepseek-v4.1-flash）')
  if (!String(draft.base_url ?? '').trim()) out.push('Base URL 不能为空（含协议与端口，如 http://127.0.0.1:3099/v1）')
  const cw = Number(draft.context_window ?? 0)
  if (!Number.isFinite(cw) || cw < 0) out.push('上下文窗口必须是非负整数（0 = 未知，不参与自动压缩判据）')
  const mt = Number(draft.max_tokens ?? 0)
  if (!Number.isFinite(mt) || mt < 0) out.push('最大输出必须是非负整数（0 = 不指定）')
  return out
}

/**
 * 把草稿并进模型库，返回**新数组**（不改入参）。
 *
 * `selfName` 给了就是「改已有的那一条」：按**原名**定位后替换——按新名定位会让
 * 改名变成「新增一条 + 留下一条旧的」，而用户以为只是改了名字。
 */
export function upsertModel(all: LlmModel[], draft: LlmModel, selfName?: string): LlmModel[] {
  const row: LlmModel = {
    ...draft,
    name: draft.name.trim(),
    model: String(draft.model ?? '').trim(),
    base_url: String(draft.base_url ?? '').trim(),
    api_key: String(draft.api_key ?? ''),
  }
  if (selfName === undefined) return [...all, row]
  const idx = all.findIndex((m) => m.name === selfName)
  if (idx < 0) return [...all, row]
  /*
   * 上游基线必须跟着**旧行**走，不能跟着表单草稿走。
   *
   * `synced` 不在表单里（它是服务端写的事实），而 `row` 是 `{...draft}`——草稿里没有这个字段，
   * 直接替换就等于「改一下显示名，这条的上游读数就没了」。表单里加一个隐藏字段也解决不了：
   * 那会让「它不是表单字段」这条界线消失，而下一个改表单的人会把它当成可编辑项渲染出来。
   */
  const prev = all[idx]!
  const kept: LlmModel = { ...row, ...(row.synced === undefined && prev.synced !== undefined ? { synced: prev.synced } : {}) }
  return all.map((m, i) => (i === idx ? kept : m))
}

/**
 * 删掉**这一条**模型（按下标）。返回新数组；下标越界时原样返回。
 *
 * 为什么按下标而不按名字：显示名留空时会兜底成 Model ID，而那个兜底值可能撞上另一条
 * 配置的显示名（重名校验在兜底**之前**算，拦不住）。按名字删会把两条一起删掉——
 * 用户点的是「那一行」的删除，结果丢了两份配置（2026-12 审查发现）。
 */
export function removeModelAt(all: LlmModel[], index: number): LlmModel[] {
  if (index < 0 || index >= all.length) return all
  return all.filter((_, i) => i !== index)
}

/** 「哪几个字段算模型引用」的唯一清单：新增用途只改这里。 */
const MODEL_REF_FIELDS = [
  ['llm_active', '默认模型'],
  ['llm_title_model', '会话标题'],
  ['llm_polish_model', '指令优化'],
] as const

type ModelRefSettings = Pick<Settings, (typeof MODEL_REF_FIELDS)[number][0]>

/**
 * 模型改名时要一起改写的用途绑定（返回空对象 = 没有任何用途引用它）。
 *
 * 只改 `llm_active` 会让其余用途继续指向旧名——执行期**静默回落**到上一层，
 * 界面上只剩一行很小的「失效引用」。判据必须能被单测直接断言，所以是纯函数。
 */
export function migrateModelName(
  settings: ModelRefSettings,
  from: string,
  to: string,
): SettingsPatch {
  const patch: SettingsPatch = {}
  const next = to.trim()
  if (!from || !next || from === next) return patch
  for (const [field] of MODEL_REF_FIELDS) {
    if (settings[field] === from) patch[field] = next
  }
  return patch
}

/** 清除所有指向该名字的绑定（失效引用恢复动作），与改名共用同一份字段清单。 */
export function clearModelRefs(settings: ModelRefSettings, name: string): SettingsPatch {
  const patch: SettingsPatch = {}
  for (const [field] of MODEL_REF_FIELDS) {
    if (settings[field] === name) patch[field] = ''
  }
  return patch
}

/**
 * 仍在被引用的模型名 → 引用它的用途描述。
 *
 * 后端 `model_references` 已经是这个视图（前端**不再自己算一遍**，否则与执行期
 * 解析链分叉）。这里只做一件事：给删除动作取「谁在用」的文案。
 */
export function refsOf(settings: Settings | undefined, name: string): string[] {
  return settings?.model_references?.[name] ?? []
}

/** 设置里出现过的所有模型名（模型库 + 各处绑定），用于「失效引用」的判据。 */
function configuredReferences(settings: Settings): Map<string, string[]> {
  const out = new Map<string, string[]>()
  const add = (name: string, who: string) => {
    const k = name.trim()
    if (!k) return
    const arr = out.get(k) ?? []
    arr.push(who)
    out.set(k, arr)
  }
  for (const [field, who] of MODEL_REF_FIELDS) add(settings[field] ?? '', who)
  return out
}

/**
 * 失效引用：绑了但模型库里没有的名字。
 *
 * 为什么要单独列出来：后端解析期会**跳过**失效绑定并回落上一层，任务照常能跑，
 * 界面上完全看不出「你为这个用途指定的模型一个字段都没用上」。
 */
export function danglingRefs(settings: Settings): { name: string; who: string[] }[] {
  const have = new Set(settings.llm_models.map((m) => m.name))
  const out: { name: string; who: string[] }[] = []
  for (const [name, who] of configuredReferences(settings)) {
    if (!have.has(name)) out.push({ name, who })
  }
  return out.sort((a, b) => a.name.localeCompare(b.name))
}

// ---------------------------------------------------------------------------
// 端点与能力标记
// ---------------------------------------------------------------------------
//
// 这一组服务于「模型」分区的**端点行**形态（2026-11 改版，参考 Cline 的
// API Configuration 页）：一行的主标题是配置名，副标题是「协议 · 上游主机 · 上游 id」，
// 再一行是能力标记。判据全部是 `ModelCfg` 的既有字段，**不查任何派生状态**——
// 派生读数（谁在用哪个模型、哪条降级了）各有自己的权威来源，这里不重算。

/**
 * 上游主机（含端口）。解析不出返回空串。
 *
 * 为什么不用 `new URL()` 一把梭：用户手写的 Base URL 常省掉协议
 * （`127.0.0.1:3099/v1`），`new URL()` 会抛异常。补一个协议再试，仍失败才退回
 * 正则取第一段。这一行的唯一用途是「两条配置指向同一个上游时靠它分辨」，
 * 取不到就**不画这一段**，绝不猜一个假值填上。
 */
export function upstreamHost(baseUrl: string): string {
  const raw = String(baseUrl ?? '').trim()
  if (!raw) return ''
  const hasScheme = /^[a-z][a-z0-9+.-]*:\/\//i.test(raw)
  try {
    return new URL(hasScheme ? raw : `http://${raw}`).host || ''
  } catch {
    const stripped = raw.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '')
    const m = /^[^/?#]+/.exec(stripped)
    return m ? m[0] : ''
  }
}

/**
 * 实际会被请求的端点（`POST <base>/chat/completions`）。
 *
 * **与后端逐字同源**：`crates/app/src/llm/http.rs::endpoint` 是
 * `format!("{}/chat/completions", base_url.trim_end_matches('/'))`——去掉**全部**尾斜杠
 * 再加路径。界面上把它显示出来，是因为「Base URL 该不该带 `/v1`」是本仓最高频的
 * 配置疑问：看一眼拼出来的完整地址，比解释十句话有效。
 *
 * 空 Base URL 返回空串（调用方据此显示「先填 Base URL」，而不是画一条假 URL）。
 */
export function endpointPreview(baseUrl: string): string {
  const raw = String(baseUrl ?? '').trim()
  if (!raw) return ''
  return `${raw.replace(/\/+$/, '')}/chat/completions`
}

/** 一条能力标记。`tone` 决定观感，`title` 是悬停时的完整解释。 */
type ModelCap = {
  key: string
  label: string
  tone: 'ok' | 'warn' | 'dim'
  title?: string
}

/**
 * 列表行上的能力标记（一眼看出「这个模型能做什么 / 哪一项没配好」）。
 *
 * 三条判据取向：
 * 1. **默认值不占位**：`thinking_format` / `effort_mode` 是 `auto` 时不出标记——
 *    `auto` 是绝大多数配置的取值，写出来只会把真正需要注意的那几项挤下去。
 * 2. **0 = 未设置**（后端 `ModelCfg` 的约定），不出标记而不是显示「0k 上下文」。
 * 3. **缺 Base URL 排最前**：那是唯一会让这个模型彻底不可用的项（`is_usable()` 判它）。
 */
export function modelCaps(m: LlmModel, defaultLevel = ''): ModelCap[] {
  const out: ModelCap[] = []
  if (!String(m.base_url ?? '').trim()) {
    out.push({
      key: 'no-base',
      label: '未填 Base URL',
      tone: 'warn',
      title: 'Base URL 为空：这个模型无法发起请求（后端 is_usable() 判它不可用）',
    })
  }
  const cw = Number(m.context_window ?? 0)
  if (Number.isFinite(cw) && cw > 0) {
    out.push({ key: 'ctx', label: `${Math.round(cw / 1000)}k 上下文`, tone: 'dim' })
  }
  const mt = Number(m.max_tokens ?? 0)
  if (Number.isFinite(mt) && mt > 0) {
    out.push({ key: 'max', label: `最多 ${mt}`, tone: 'dim', title: '最大输出 tokens' })
  }
  if (m.vision) {
    out.push({ key: 'vision', label: '视觉', tone: 'ok', title: '这个模型能看图（图片以 image_url 形式发过去）' })
  }
  const own = String(m.thinking_level ?? '').trim()
  if (own) {
    out.push({ key: 'think', label: `思考 ${own}`, tone: 'dim', title: '思考等级（实际发送哪个字段取决于上游）' })
  } else if (String(defaultLevel ?? '').trim()) {
    // 模型自己没指定等级、但全局默认有值时，**必须把实际会发什么显示出来**：
    // 否则「模型行写着没设思考」与「请求里其实带着全局默认的等级」两者在界面上
    // 长得一模一样，而它们的行为完全不同。
    out.push({
      key: 'think',
      label: `思考 跟随默认 ${String(defaultLevel).trim()}`,
      tone: 'dim',
      title: '这条没有单独指定等级，跟随全局默认思考等级（设置 → 模型 → 思考默认值）',
    })
  }
  const fmt = String(m.thinking_format ?? '').trim()
  if (fmt && fmt !== 'auto') out.push({ key: 'fmt', label: `格式 ${fmt}`, tone: 'dim' })
  const eff = String(m.effort_mode ?? '').trim()
  if (eff && eff !== 'auto') out.push({ key: 'effort', label: `强度 ${eff}`, tone: 'dim' })
  return out
}

/**
 * 该模型的思考参数是否被上游拒绝过（后端已自动降级为不发送）。
 *
 * **匹配键是上游 id（`ModelCfg.model`），不是配置名**：降级记忆写的是
 * `llm::mark_thinking_rejected(&cfg.model)`，`GET /api/settings` 的 `thinking.degraded`
 * 就是这份清单原样下发。拿 `name` 去比会在「配置名 ≠ 上游 id」时恒不命中
 * （本仓的 `name="qwen3.8-flash"` / `model="Qwen3.8-Flash"` 正是这种形态），
 * 而那恰恰是最需要看到降级徽标的模型——用户为它配了思考等级，一个字段都没发出去。
 */
export function isThinkingDegraded(m: LlmModel, degraded: readonly string[] | undefined): boolean {
  const id = String(m.model ?? '').trim()
  if (!id) return false
  return (degraded ?? []).includes(id)
}

/**
 * 按**配置名**查降级状态（用途绑定区用：那里拿到的是 `effective` 配置名，不是模型对象）。
 *
 * 找不到该名字（失效引用）时返回 false：那个用途本来就在「无可用模型」这一档，
 * 再标一个降级徽标只会误导。
 */
export function isModelNameDegraded(
  models: readonly LlmModel[],
  name: string,
  degraded: readonly string[] | undefined,
): boolean {
  const key = String(name ?? '').trim()
  if (!key) return false
  const m = models.find((x) => x.name === key)
  return m ? isThinkingDegraded(m, degraded) : false
}

/**
 * 出现多次的上游 Model ID（列表里要靠上游主机区分的那一批）。
 *
 * 判据是**逐字相等**，不做大小写归一：`GLM-5.3` 与 `glm-5.3` 是两个上游 id
 * （本机网关的 model id 大小写敏感，实测 `qwen3.8-flash` 被判 400），
 * 归一会把两条完全不同的配置误判成重名、只给其中一个画主机，
 * 于是另一个看起来「没有主机」——恰好反过来。
 */
export function duplicateModelIds(models: readonly LlmModel[]): Set<string> {
  const seen = new Map<string, number>()
  for (const m of models) {
    const id = String(m.model ?? '').trim()
    if (!id) continue
    seen.set(id, (seen.get(id) ?? 0) + 1)
  }
  return new Set([...seen.entries()].filter(([, n]) => n > 1).map(([id]) => id))
}

// ---------------------------------------------------------------------------
// 思考能力声明（`thinking_map` 的勾选式编辑）
// ---------------------------------------------------------------------------
//
// `thinking_map` 是**已存在的存储字段**（`ModelCfg.thinking_map`），语义见
// `crates/app/src/thinking/mod.rs::capability`：留空 = 未声明 = 默认支持除 `xhigh` /
// `max` 外的全部；非空 = 白名单。界面上此前**完全没有入口**——它只能手改 JSON，
// 于是「这个模型不支持 max」这类能力信息在实践中永远不会被填，收敛（clamp）
// 就一直按默认集合走，发出上游不认的等级再等它报错。
//
// 勾选式编辑的两个必须照顾到的形态：
// 1. **`等级=上游取值` 的映射不能丢**：手写过 `max=xhigh` 的配置，若勾选组只按
//    「等级在不在」重写这一段，那一行的映射会被静默抹掉（保存成功、行为变了）。
//    所以重写时保留原有映射，只增删等级本身。
// 2. **「不支持任何等级」不可表达**：后端 `normalize_map_spec` 在「一项都没解析出来」
//    时回落空串（= 默认集合），所以全不勾会被读成「全都支持」——正好相反。
//    故 `off` 恒为勾选且不可取消（`off` 就是「不思考」这一档，任何模型都表达得出）。

/** 一个等级在声明文本里的形态。 */
type MapEntry = { level: string; value: string; off: boolean }

/** 拆 `thinking_map` 文本（逗号/分号/换行分隔；`等级=上游值`；`-`/空值 = 不支持）。 */
function parseMapSpec(spec: string): MapEntry[] {
  const out: MapEntry[] = []
  for (const raw of String(spec ?? '').split(/[,;\n]/)) {
    const piece = raw.trim()
    if (!piece) continue
    const eq = piece.indexOf('=')
    if (eq < 0) {
      out.push({ level: piece.toLowerCase(), value: '', off: false })
      continue
    }
    const level = piece.slice(0, eq).trim().toLowerCase()
    const value = piece.slice(eq + 1).trim()
    // `-` 与「等号后为空」都是**显式声明不支持**
    out.push({ level, value, off: value === '-' || value === '' })
  }
  return out
}

/**
 * 该模型声明支持的思考等级集合。
 *
 * 传 `levels`（后端 `thinking.levels`，从低到高）是为了让「留空」这一档能按同一份
 * 顺序表展开：留空 = 支持除 `xhigh` / `max` 外的全部（与后端 `Level::is_opt_in` 同口径）。
 * 那两个等级是「需要显式声明才可用」的——大多数上游不认它们。
 */
export function capabilityLevels(spec: string, levels: readonly string[]): Set<string> {
  const all = levels.length > 0 ? [...levels] : ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']
  const raw = String(spec ?? '').trim()
  if (!raw) return new Set(all.filter((l) => l !== 'xhigh' && l !== 'max'))
  const supported = new Set<string>()
  for (const e of parseMapSpec(raw)) {
    if (!all.includes(e.level)) continue
    if (!e.off) supported.add(e.level)
  }
  // 一项都没解析出来（全是未知等级名）时按「未声明」处理：与后端
  // `normalize_map_spec` 的回落一致，界面不能显示成「一个等级都不支持」。
  if (supported.size === 0) return new Set(all.filter((l) => l !== 'xhigh' && l !== 'max'))
  return supported
}

/**
 * 由勾选结果算出新的 `thinking_map` 文本（按等级从低到高、逗号分隔）。
 *
 * - 保留 `prevSpec` 里同等级的 `=上游取值` 映射（勾选状态不影响取值映射）；
 * - 勾选集合恰为「默认集合」且没有任何映射 → 返回空串（= 未声明，与显式列出等价，
 *   但更短、且不会在事后被误读成「这个模型只支持这五档」）；
 * - `off` 由调用方保证恒被勾选（见本节顶部第 2 条）。
 */
export function buildThinkingMap(
  checked: Iterable<string>,
  levels: readonly string[],
  prevSpec: string,
): string {
  const all = levels.length > 0 ? [...levels] : ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']
  const on = new Set(checked)
  const prev = new Map(parseMapSpec(prevSpec).map((e) => [e.level, e]))
  const parts: string[] = []
  let hasMapping = false
  for (const level of all) {
    if (!on.has(level)) continue
    const mapped = prev.get(level)?.value ?? ''
    if (mapped && mapped !== '-') {
      parts.push(`${level}=${mapped}`)
      hasMapping = true
    } else {
      parts.push(level)
    }
  }
  const def = all.filter((l) => l !== 'xhigh' && l !== 'max')
  const isDefaultSet = !hasMapping && def.length === parts.length && def.every((l) => on.has(l) && on.size === def.length)
  if (isDefaultSet) return ''
  return parts.join(',')
}

/**
 * 端点协议的一句话说明（列表副标题的第一段）。
 *
 * 本仓只有一种上游形态：OpenAI 兼容 `chat/completions`（`llm/http.rs` 里端点
 * 就是 `<base_url>/chat/completions`，没有任何协议选择）。所以这里**不是**
 * 一个可选字段的展示，而是一句事实陈述——不要把它做成看起来能改的下拉。
 */
export const UPSTREAM_PROTOCOL = 'OpenAI 兼容'

// ---------------------------------------------------------------------------
// 一次保存的补丁构造（只发**改动的那几项**）
// ---------------------------------------------------------------------------

/**
 * 只把**真正变化**的字段放进补丁。
 *
 * 为什么不能整份回传：`PUT /api/settings` 现在 `deny_unknown_fields`，而
 * `GET` 的响应里有 `model_purposes` / `model_references` / `thinking` / `lan_urls`
 * 等派生只读字段——原样回传会 422。这是有意的摩擦：它把「写错字段名」从静默变成必现。
 */
export function diffPatch(current: Settings | undefined, next: SettingsPatch): SettingsPatch {
  const out: SettingsPatch = {}
  if (!current) return next
  for (const [k, v] of Object.entries(next) as [keyof SettingsPatch, unknown][]) {
    if (v === undefined) continue
    const before = current[k as keyof Settings]
    if (JSON.stringify(before) === JSON.stringify(v)) continue
    ;(out as Record<string, unknown>)[k] = v
  }
  return out
}
