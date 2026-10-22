// 设置页「模型」分区的纯逻辑（与渲染分离，便于单测）。
//
// 这个模块存在的理由：设置页的模型部分有三块要靠「同一个真值」推导——
//   ① 用途绑定（默认模型 / 子代理默认 / 每个子代理类型）；
//   ② 模型卡上的引用徽标（「被 N 处引用」，删除前要提示）；
//   ③ 保存时的 payload 组装。
// 三者若各算一份，就会出现「界面说没人用、删完发现某用途指向了不存在的模型」。
// 因此全部收敛到这里，并由 `settingsModel.test.mjs` 静态 + 纯函数地钉住。

/// 用途行的 kind（与后端 `PurposeView.kind` 逐字一致）。
export const KIND_CHAT = 'chat'
export const KIND_SUBAGENT = 'subagent'
export const KIND_SUBAGENT_TYPE = 'subagent_type'

/// 生效来源 → 界面文案（后端 `ModelSource` 的 snake_case 值）。
///
/// 每个来源都要有对应文案：漏一个时界面会显示 `undefined`，
/// 而「这条绑定到底生效了没有」正是这个功能最需要说清的事。
const SOURCE_LABEL = {
  session_override: '会话指定',
  subagent_type: '类型专属',
  subagent_default: '子代理默认',
  parent_session: '跟随父会话',
  default: '默认模型',
  first_available: '首个可用模型',
}

export function sourceLabel(source) {
  if (!source) return ''
  return SOURCE_LABEL[source] || source
}

/// 「跟随上一层」的下拉占位值（空串 = 未显式绑定，与后端「空串 = 不覆盖」同口径）。
export const FOLLOW_VALUE = ''

/// 用途行的显示标题（主对话 / 子代理默认 / 子代理：<类型>）。
export function purposeTitle(purpose) {
  if (!purpose) return ''
  if (purpose.kind === KIND_CHAT) return '默认模型（主对话）'
  if (purpose.kind === KIND_SUBAGENT) return '子代理默认模型'
  return `子代理：${purpose.agent_type || '（未知类型）'}`
}

/// 用途行的一句话说明（该用途**为什么**需要单独配模型）。
export function purposeHint(purpose) {
  if (!purpose) return ''
  if (purpose.kind === KIND_CHAT) return '所有未单独指定的对话都用它。'
  if (purpose.kind === KIND_SUBAGENT) return '子代理未按类型单独指定时用它；留空则跟随发起它的会话。'
  return '只对这一个子代理类型生效，优先于「子代理默认模型」。'
}

/// 上游地址的「主机」部分（`host:port`），用于在模型卡上区分同名模型。
///
/// 为什么需要它：本机实测存在两个 `deepseek-v4.1-flash`，唯一区别是网关端口
/// （`127.0.0.1:3002` 与 `127.0.0.1:3099`）。卡上只画「名称 + Model ID」时两行完全一样，
/// 用户无法指出「我要改的是哪一个」——而网关地址恰恰是它们唯一的区别。
///
/// 只去掉协议与路径，保留端口：端口正是这类「同一模型、两个中转」配置里唯一有区分度的部分。
export function upstreamHost(baseUrl) {
  const raw = String(baseUrl || '').trim()
  if (!raw) return ''
  return raw.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '').split('/')[0]
}

/// 在列表里出现多次的 Model ID（`Set`，元素为 `model` 字段的原值）。
///
/// 判据是**逐字相等**，不做大小写归一：`GLM-5.3` 与 `glm-5.3` 是两个上游 id，
/// 归一比较会把「其实是两个不同模型」误判成重名、进而给两张卡都加上地址。
export function duplicateModelIds(models) {
  const seen = new Map()
  for (const m of Array.isArray(models) ? models : []) {
    const id = String(m?.model || '').trim()
    if (!id) continue
    seen.set(id, (seen.get(id) || 0) + 1)
  }
  return new Set([...seen].filter(([, n]) => n > 1).map(([id]) => id))
}

/// 某用途的下拉可选项：全部可用模型 + 「跟随上一层」占位。
///
/// 「不可用」（Base URL 为空）的模型**仍然列出**：用户可能正在编辑它。
/// 但会带 `disabled` 标记，由渲染层用后缀提示——直接隐藏会让「我明明建了这个模型却选不到」
/// 变成无法解释的现象。
export function modelOptions(models) {
  return (Array.isArray(models) ? models : []).map((m) => ({
    value: m?.name || '',
    label: m?.name || '（未命名模型）',
    modelId: m?.model || '',
    usable: !!String(m?.base_url || '').trim(),
  }))
}

/// 由「草稿 + 后端下发的解析视图」构造用途行的展示模型。
///
/// 关键：**生效值以草稿为准重算**，而不是照抄后端的 `effective`。
/// 用户改了下拉还没保存时，界面必须显示「保存后会生效成什么」；照抄后端会让下拉
/// 与右侧的「→ 实际生效」自相矛盾（那种一屏在 MCP 轴那边真实出现过一次）。
///
/// 复刻的正是后端 `resolve_model` 的链（这是**唯一**允许重复的地方，且有测试锁住）：
///   chat：会话级（界面不涉及） → 默认模型 → 首个可用
///   subagent：类型专属 → 子代理默认 → 默认模型 → 首个可用
export function purposeRows(purposes, models, draft) {
  const list = Array.isArray(models) ? models : []
  const byName = new Map(list.map((m) => [m?.name, m]))
  const usable = (name) => {
    const m = byName.get(name)
    return m && String(m.base_url || '').trim() ? m : null
  }
  const firstUsable = list.find((m) => String(m?.base_url || '').trim()) || null

  const chatBound = String(draft?.llm_active || '').trim()
  const subDefaultBound = String(draft?.subagentDefault || '').trim()
  const typeBound = (t) => String(draft?.subagentTypes?.[t] || '').trim()

  // 默认模型这一用途的生效值（其它用途的最后一层都落在它上面）。
  //
  // 注意与 subagent 两层同口径：「绑定的模型不可用（已停用）就跳过并回落首个可用」，
  // 而不是「绑定了就认它」。后端 `resolve_model` 就是这么做的（`take` 失败后走 fallback），
  // 两边不一致会让界面显示「→ 无可用模型」而实际跑着首个可用模型。
  const chatPick = usable(chatBound) || firstUsable
  const chatSource = usable(chatBound) ? 'default' : 'first_available'

  return (Array.isArray(purposes) ? purposes : []).map((p) => {
    if (p.kind === KIND_CHAT) {
      return {
        key: 'chat',
        title: purposeTitle(p),
        hint: purposeHint(p),
        bound: chatBound,
        effective: chatPick?.name || '',
        source: chatPick ? chatSource : '',
        problems: Array.isArray(p.problems) ? p.problems : [],
      }
    }
    if (p.kind === KIND_SUBAGENT) {
      // 子代理默认这一层的“生效值”要剥掉类型专属：它只回答「没按类型配时用谁」
      const pick = usable(subDefaultBound) || chatPick
      const source = usable(subDefaultBound) ? 'subagent_default' : chatPick ? chatSource : ''
      return {
        key: 'subagent',
        title: purposeTitle(p),
        hint: purposeHint(p),
        bound: subDefaultBound,
        effective: pick?.name || '',
        source,
        problems: Array.isArray(p.problems) ? p.problems : [],
      }
    }
    const bound = typeBound(p.agent_type)
    const pick = usable(bound) || usable(subDefaultBound) || chatPick
    const source = usable(bound)
      ? 'subagent_type'
      : usable(subDefaultBound)
        ? 'subagent_default'
        : chatPick
          ? chatSource
          : ''
    return {
      key: `type:${p.agent_type}`,
      title: purposeTitle(p),
      hint: purposeHint(p),
      bound,
      effective: pick?.name || '',
      source,
      problems: Array.isArray(p.problems) ? p.problems : [],
    }
  })
}

/// 草稿 → 用途绑定写入 payload 的两段（`llm_active` 走既有字段，子代理走新字段）。
export function bindingsPayload(draft) {
  return {
    llm_active: String(draft?.llm_active || '').trim(),
    subagent_models: {
      default: String(draft?.subagentDefault || '').trim(),
      types: Object.fromEntries(
        Object.entries(draft?.subagentTypes || {})
          .map(([k, v]) => [String(k).trim(), String(v || '').trim()])
          // 空值不落盘（与后端「空串 = 不覆盖，落盘时丢掉」同口径）
          .filter(([k, v]) => k && v),
      ),
    },
  }
}

/// 服务端设置 → 用途绑定草稿（`App.jsx` 在打开设置页与保存成功后各调一次）。
///
/// 只挑出用户**可编辑**的三个绑定值：`llm_active` 沿用既有字段名，子代理走新字段。
/// 其余字段（`model_purposes` 之类）不进草稿——它们是算出来的，不是存起来的。
export function draftFromSettings(s) {
  return {
    llm_active: String(s?.llm_active || ''),
    subagentDefault: String(s?.subagent_models?.default || ''),
    subagentTypes: { ...(s?.subagent_models?.types || {}) },
  }
}

/// 每个模型的引用清单：`模型名 → [用途标题]`。
///
/// 渲染层据此显示「被 N 处引用」，并在删除前提示会影响到谁。
/// 与后端 `settings::references` 同口径，但**以草稿为准**（用户改完还没保存就该看到新引用关系）。
export function usageByModel(rows) {
  const out = new Map()
  for (const row of Array.isArray(rows) ? rows : []) {
    const name = String(row?.bound || '').trim()
    if (!name) continue
    if (!out.has(name)) out.set(name, [])
    out.get(name).push(row.title)
  }
  return out
}

/// 失效引用：已绑定了、但模型列表里已经没有的名字。
///
/// 这是现状最缺的一块可管理性：`llm_active` 指向一个已删模型时，界面完全无感，
/// 只在运行时静默回落——用户看到的是「我配了却不生效」。
export function danglingBindings(rows, models) {
  const names = new Set((Array.isArray(models) ? models : []).map((m) => m?.name))
  return (Array.isArray(rows) ? rows : [])
    .filter((r) => String(r?.bound || '').trim() && !names.has(String(r.bound).trim()))
    .map((r) => ({ key: r.key, title: r.title, bound: String(r.bound).trim() }))
}

// ---------------- 思考强度 ----------------
//
// **单一维度**：强度就是 `thinking_level` 一个字段（`off` 是最低那一档；空串 = 不指定）。
// 旧实现的「开关 + 等级」两字段已废弃 —— 它天然产生「等级有值但开关是 off」的组合，
// 也无法表达「这个模型不支持极高」这类能力信息。
//
// 界面形态对齐参考实现（设置页「配置模型能力」）：强度是一排**按钮**，不是下拉。
// 比参考多两个档位，但不能省：
//   • 不指定：不发送任何思考参数（跟随上游默认）。这是历史默认行为，也是「上游默认就思考」
//     的模型下唯一不会帮倒忙的选择；
//   • 关闭：发送该格式的**关闭形态**（实测唯一真正能关掉思考的做法）。
// 加上这两个之后，按钮与后端 `Level` 枚举一一对应，不再有组合歧义。
//
// **文案纪律：界面里不出现内部术语。** 原先那句「等级将收敛」是错的——它描述的是实现动作
// （把不支持的强度挪到最近的可用档位），用户看不出「到底会发什么」。现在一律用白话直接说清。

/// 强度按钮（顺序从低到高；`value` 必须与后端 `thinking::Level` 逐字一致）。
const STRENGTHS = [
  { value: '', label: '不指定' },
  { value: 'off', label: '关闭' },
  { value: 'minimal', label: '最小' },
  { value: 'low', label: '低' },
  { value: 'medium', label: '中' },
  { value: 'high', label: '高' },
  { value: 'xhigh', label: '极高' },
  { value: 'max', label: '最大' },
]

/// 强度值 → 按钮文案（未知值原样返回，便于如实显示手改库里的怪值）。
function strengthLabel(value) {
  const v = String(value ?? '')
  return STRENGTHS.find((s) => s.value === v)?.label || v
}

/// 后端 `thinking.levels` 缺失时的兜底等级表（顺序从低到高，与后端逐字一致）。
export const THINKING_LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']

/// 发送格式文案（键必须与后端 `thinking::Format` 的取值逐字一致）。
/// 由 `settingsModel.test.mjs` 解析后端 `thinking/mod.rs` 的枚举逐项比对。
export const FORMAT_LABEL = {
  auto: '自动探测（按地址与模型名）',
  openai: 'openai：顶层 reasoning_effort',
  openrouter: 'openrouter：reasoning.effort',
  deepseek: 'deepseek：thinking.type + reasoning_effort',
  together: 'together：reasoning.enabled + reasoning_effort',
  zai: 'zai / GLM：thinking.type + reasoning_effort',
  qwen: 'qwen / DashScope：enable_thinking',
  'string-thinking': 'string-thinking：顶层 thinking 字符串',
  'chat-template': 'chat-template：chat_template_kwargs',
}

/// 格式的**短**名称（只用于「会发什么」这类句子）。
/// 为什么不直接拼 FORMAT_LABEL：那里面带字段名与冒号（「deepseek：thinking.type + …」），
/// 嵌进句子会变成「会按「deepseek：thinking.type + reasoning_effort」的字段发送」——无法阅读。
const FORMAT_SHORT = {
  auto: '自动探测',
  openai: 'OpenAI',
  openrouter: 'OpenRouter',
  deepseek: 'DeepSeek',
  together: 'Together',
  zai: 'GLM',
  qwen: '通义千问',
  'string-thinking': '字符串',
  'chat-template': '本地模板',
}

/// `reasoning_effort` 三态文案。
const EFFORT_LABEL = {
  auto: '自动（按上游探测）',
  on: '总是发送',
  off: '从不发送',
}

/// 选项表兜底（后端总是下发，这里只为字段缺失时下拉不至于空白）。
const FALLBACK = {
  formats: Object.keys(FORMAT_LABEL),
  effortModes: Object.keys(EFFORT_LABEL),
}

/// 按后端下发的取值表归一一个枚举字段；未知值返回空串（由后端归一为默认）。
function pickEnum(value, list, fallback) {
  const v = String(value || '').trim().toLowerCase()
  const all = Array.isArray(list) && list.length ? list : fallback
  return all.includes(v) ? v : ''
}

/// 归一思考强度：只接受后端下发的等级。
/// 手改数据库写入怪值时，前端不得把它当成有效强度显示（那会与后端归一结果不一致）。
export function normalizeLevel(value, options) {
  const list = Array.isArray(options?.levels) && options.levels.length ? options.levels : THINKING_LEVELS
  const v = String(value || '').trim().toLowerCase()
  return list.includes(v) ? v : ''
}

/// 解析「支持的思考强度」文本，返回 `{ levels, values }`。
///
/// 这是本项目**第二处**允许复刻后端逻辑的地方（第一处是 `purposeRows` 的模型解析链）：
/// 界面必须显示「保存后会实际发出哪个强度」，而照抄后端算好的结果做不到
/// （用户改了声明还没保存时，后端给不出新值）。规则与后端 `thinking::capability` 对齐，
/// 由 `settingsModel.test.mjs` 的「思考强度」组守住。
export function thinkingCapability(spec) {
  const text = String(spec || '').trim()
  if (!text) {
    // 未声明 = 默认支持除 xhigh / max 外的全部等级
    return { levels: THINKING_LEVELS.filter((l) => l !== 'xhigh' && l !== 'max'), values: {} }
  }
  const found = new Map()
  for (const raw of text.split(/[,;\n]/)) {
    const item = raw.trim()
    if (!item) continue
    const eq = item.indexOf('=')
    const name = (eq === -1 ? item : item.slice(0, eq)).trim().toLowerCase()
    if (!THINKING_LEVELS.includes(name)) continue
    // 没有 `=` = 声明支持（取值用等级名本身）；有 `=` 而值为 `-` / 空 = 显式声明不支持。
    // 两者必须分开：写成 `null` 统一处理会把「low」误判成「不支持 low」。
    if (eq === -1) {
      found.set(name, '')
      continue
    }
    const value = item.slice(eq + 1).trim()
    found.set(name, value === '-' || value === '' ? null : value)
  }
  const levels = []
  const values = {}
  for (const l of THINKING_LEVELS) {
    if (!found.has(l)) continue
    const v = found.get(l)
    if (v === null) continue
    levels.push(l)
    if (v) values[l] = v
  }
  return { levels, values }
}

/// 把请求的强度落到模型声明的集合里（复刻后端 `thinking::clamp_level`）：
/// 先向上找最近的更高档位，再向下找，都没有则 `off`。
export function clampLevel(level, cap) {
  const want = String(level || '').trim().toLowerCase()
  const levels = Array.isArray(cap?.levels) ? cap.levels : []
  if (!THINKING_LEVELS.includes(want)) return 'off'
  if (levels.includes(want)) return want
  const from = THINKING_LEVELS.indexOf(want)
  for (let i = from + 1; i < THINKING_LEVELS.length; i++) {
    if (levels.includes(THINKING_LEVELS[i])) return THINKING_LEVELS[i]
  }
  for (let i = from - 1; i >= 0; i--) {
    if (levels.includes(THINKING_LEVELS[i])) return THINKING_LEVELS[i]
  }
  return 'off'
}

/// 一个下拉选项表（后端下发的取值 + 中文文案）。
function optionList(list, fallback, labels) {
  const all = Array.isArray(list) && list.length ? list : fallback
  return all.map((v) => ({ value: v, label: labels[v] || v }))
}

export function thinkingFormats(options) {
  return optionList(options?.formats, FALLBACK.formats, FORMAT_LABEL)
}

export function thinkingEffortModes(options) {
  return optionList(options?.effort_modes, FALLBACK.effortModes, EFFORT_LABEL)
}

/// 强度按钮组：每个按钮在「该模型支持的思考强度」下是否可用，以及谁被选中。
///
/// `supported=false` 的按钮**仍然可点**（灰显 + 标注「不支持」）：用户可能正打算去
/// 「高级 → 该模型支持的思考强度」里把它打开，砍掉点击会让他先改声明再回来选，
/// 白跑一趟。点了之后会发生什么由下面的 `effect` 用白话说明。
export function strengthButtons(model, options) {
  const level = normalizeLevel(model?.thinking_level, options)
  const cap = thinkingCapability(model?.thinking_map)
  return STRENGTHS.map((s) => ({
    ...s,
    active: s.value === level,
    supported: s.value === '' || cap.levels.includes(s.value),
  }))
}

// ---------------- 能力开关（视觉 / 思考模式） ----------------

/// 两个能力开关。`key` 与落盘字段的对应关系写在一处，渲染层不重复映射规则。
export const CAPABILITIES = [
  { key: 'vision', label: '视觉', ico: '👁', title: '该模型能读图片（关掉后贴图会被拒绝）' },
  { key: 'thinking', label: '思考模式', ico: '✦', title: '该模型是推理模型：回答前会先思考' },
]

/// 从模型读出能力开关状态。
///
/// 「思考模式」落在 `thinking_map` 上：关 = `"off"`（该模型一个思考强度都不支持），
/// 开 = 空串（默认集合）。这样能力声明与开关是同一个事实，不需要第二个字段。
export function capabilityState(model) {
  const map = String(model?.thinking_map || '').trim().toLowerCase()
  return { vision: !!model?.vision, thinking: map !== 'off' }
}

/// 把能力集合写回 `thinking_map` 文本（与后端 `normalize_map_spec` 同口径：
/// 按等级从低到高、逗号分隔，显式写了上游取值的写成 `等级=值`）。
export function levelsToSpec(levels, values = {}) {
  const set = new Set(Array.isArray(levels) ? levels : [])
  return THINKING_LEVELS.filter((l) => set.has(l))
    .map((l) => (values[l] ? `${l}=${values[l]}` : l))
    .join(',')
}

/// 点强度按钮：设当前档位；若它不在该模型的**支持集合**里，把它加进去。
///
/// 为什么点一下要顺手改声明：用户点「极高」的意图就是「我要用极高」。若只把值设上、
/// 却让它因为一条看不见的声明而实际发「高」，那就变成「界面显示极高、上游收到高」——
/// 本功能最坏的失效形态。声明保持与点击一致，按钮上的说明才能说实话。
///
/// 两个前提：
/// • 未声明时（`thinking_map` 为空）支持集合是**默认集合**，而默认集合不含极高/最大
///   （对齐 pi：它们只在显式声明时可用）。因此空值走同一条「加进去」分支，
///   而不是特殊处理 —— 否则会出现「声明为空时点了不加、声明非空时点一下却加」这种
///   自相矛盾的行为。
/// • 「不指定」不是档位而是「不参预」，只改值、不动声明。
export function applyStrength(model, value) {
  const v = String(value ?? '')
  if (!v) return { thinking_level: '' }
  const cap = thinkingCapability(model?.thinking_map)
  if (cap.levels.includes(v)) return { thinking_level: v }
  return { thinking_level: v, thinking_map: levelsToSpec([...cap.levels, v], cap.values) }
}

/// 切换能力开关，返回要合并进模型的字段。
///
/// 「思考模式」只表达**能力**（这个模型是不是推理模型），不表达「这一轮想不想思考」：
/// 关掉只是声明「一个思考档位都不支持」，因此不发送任何思考参数（非推理模型没什么可关的）。
/// 「让一个会思考的模型这一轮不要思考」是另一件事，由强度里的「关闭」按钮承担 ——
/// 两个控件各只有一个含义，不会出现「关了两个地方才真的关掉」那种要试才知道的界面。
export function applyCapability(key, on) {
  if (key === 'vision') return { vision: !!on }
  if (key === 'thinking') {
    return on
      // 开：回到默认集合（除极高/最大外全部支持），强度仍保持「不指定」。
      ? { thinking_map: '', thinking_level: '' }
      // 关：该模型不是推理模型 —— 声明「一个档位都不支持」，且不发任何思考参数。
      : { thinking_map: 'off', thinking_level: '' }
  }
  return {}
}

// ---------------- 上下文窗口 ----------------

/// 上下文窗口的常用档位（对齐参考实现的「默认上下文窗口」下拉）。
export const CONTEXT_PRESETS = [
  { value: '0', label: '不限制' },
  { value: '32000', label: '32K' },
  { value: '64000', label: '64K' },
  { value: '128000', label: '128K' },
  { value: '200000', label: '200K' },
  { value: '256000', label: '256K' },
  { value: '1000000', label: '1M' },
]

/// 上下文窗口的展示模型：命中档位就选中它，否则标为「自定义」。
///
/// 下拉只是**快捷填入**，真值始终是 `context_window` 这个数字；因此下面同时保留一个
/// 数字输入框。两者同源、无隐藏状态——「选了自定义之后值存在哪」这种问题不会出现。
export function contextWindowChoice(value) {
  const n = Number(value) || 0
  const hit = CONTEXT_PRESETS.find((p) => Number(p.value) === n)
  return { value: n, preset: hit ? hit.value : 'custom', custom: !hit, label: hit ? hit.label : '自定义' }
}

/// 最大输出的常用档位（对齐参考实现的「默认最大输出」）。
///
/// `0` 排第一并写作「上游默认」：**这是默认行为**（`max_tokens = 0` 时后端一个字段都不发，
/// 由上游自己决定能出多长）。把它列在档位里而不是藏起来，用户才能一眼看到「现在没限制」。
export const MAX_OUTPUT_PRESETS = [
  { value: '0', label: '上游默认' },
  { value: '4096', label: '4K' },
  { value: '8192', label: '8K' },
  { value: '16384', label: '16K' },
  { value: '32768', label: '32K' },
  { value: '65536', label: '64K' },
  { value: '131072', label: '128K' },
]

/// 最大输出的展示模型（与 [`contextWindowChoice`] 同构：真值始终是那一个数字）。
export function maxOutputChoice(value) {
  const n = Number(value) || 0
  const hit = MAX_OUTPUT_PRESETS.find((p) => Number(p.value) === n)
  return { value: n, preset: hit ? hit.value : 'custom', custom: !hit, label: hit ? hit.label : '自定义' }
}

// ---------------- 模型目录自动填充 ----------------

/// 自动填充时给「接口地址」填的默认值。
///
/// 目录里的 `api` 是**供应商官方地址**，而本机用法是走本地网关中转，填官方地址反而会把
/// 请求打到需要另一套 Key 的地方。因此留空时填这个默认网关；候选行上仍显示官方地址
/// 供用户自己判断要不要直连。
export const DEFAULT_BASE_URL = 'http://127.0.0.1:3099/v1'

/// 该字段是否还是「空的」——**只有空字段才被自动填充覆盖**。
///
/// 判据必须与 `emptyModel()` 的默认值逐字段对齐：把「默认值」当成「用户没填」，
/// 自动填充才敢写；一旦用户动过（哪怕改成 0 以外的任何值）就不再碰。
/// 这条是「为空自动智能参数、输入覆盖自定义参数」的**唯一实现**；
/// 唯一的例外是 [`catalogWritable`]：目录自己刚写进去的值不算「用户动过」。
export function blankField(model, field) {
  const m = model || {}
  switch (field) {
    case 'base_url':
      return !String(m.base_url || '').trim()
    case 'context_window':
      return !(Number(m.context_window) > 0)
    case 'max_tokens':
      return !(Number(m.max_tokens) > 0)
    case 'vision':
      // 布尔字段的「空」= 还是默认的 false（能力开关是二值的，没有第三种「未填」）
      return m.vision !== true
    case 'thinking_map':
      return !String(m.thinking_map || '').trim()
    default:
      return false
  }
}

/// 目录数据能写的字段（顺序固定，记账与写入共用这一份，避免两处各列一遍）。
///
/// 不含 `base_url`：它由 `catalogFill` 按「地址为空」单独填本机默认网关，
/// 与目录内容无关，也没有「被后一条目录数据纠正」的需求。
const AUTO_FIELDS = ['context_window', 'max_tokens', 'vision', 'thinking_map']

/// 目录自动填写过的字段及其取值（`prev`）。
///
/// 存在的理由：`blankField` 只看「现在是不是空」，因此**先写进去的目录值会把后写的挡住**。
/// 而 Model ID 是逐字符输入的，一个 id 的真前缀常常本身就是另一个真实 id——输入
/// `GLM-5.3` 时，`GLM-5` 已经逐字相等并把**旧型号**的参数写了进去（实测 202752，
/// 而 `GLM-5.3` 是 1000000），之后 `GLM-5.3` 的正确值因「字段不空」而永远进不来。
/// 有 `prev` 就能分辨「这个值是目录写的」与「这个值是用户自己改的」：
/// 前者允许被下一条目录数据覆盖，后者一个都不动。
///
/// 形态是 `{ 字段名: 写入值 }`，由 [`catalogAutoMark`] 产出（调用方持有的草稿之外的状态）。
export function catalogWritable(model, field, prev) {
  if (blankField(model, field)) return true
  const wrote = prev ? prev[field] : undefined
  // 值仍等于上次目录写入的那一个 ⇒ 用户没碰过，可以被新的目录数据纠正。
  return wrote !== undefined && (model || {})[field] === wrote
}

/// 目录条目 → 它能提供的字段值（`{}` 表示这条数据给不出任何可写值）。
///
/// 「目录给 0 不写」在这里落一次：`0` 在 `context_window` / `max_tokens` 里是
/// 「不限制 / 上游默认」这种**有语义的值**，与「目录没这个数据」不是一回事。
function catalogValues(entry) {
  if (!entry) return {}
  const out = {}
  if (Number(entry.context) > 0) out.context_window = Number(entry.context)
  if (Number(entry.output) > 0) out.max_tokens = Number(entry.output)
  if (entry.vision === true) out.vision = true
  // 目录说「不做推理」→ 声明一个档位都不支持（等于关掉思考能力开关）；
  // 目录给了具体档位 → 写成白名单；只说支持思考但没给档位 → 留空（= 默认集合）。
  const levels = Array.isArray(entry.effort) ? entry.effort.filter(Boolean) : []
  if (levels.length) out.thinking_map = levelsToSpec(levels)
  else if (entry.reasoning !== true) out.thinking_map = 'off'
  return out
}

/// 写入之后更新「哪些字段是目录写的」这份记账：本次写入的记下，
/// 上次写入且**当前值仍等于它**的继续保留（可被后续纠正），其余（用户已改）丢弃。
export function catalogAutoMark(model, patch, prev) {
  const m = model || {}
  const out = {}
  for (const f of AUTO_FIELDS) {
    if (patch && patch[f] !== undefined) {
      out[f] = patch[f]
      continue
    }
    const wrote = prev ? prev[f] : undefined
    if (wrote !== undefined && m[f] === wrote) out[f] = wrote
  }
  return out
}

/// 由目录条目算出**要填进草稿的字段**（没有可填的返回 `{}`）。
///
/// 刻意不填 `name` / `model`：名称是用户的本地引用键（自动填会在用户改过之后又被他覆盖），
/// `model` 是用户正在输入的那一项本身——候选行点击时才由调用方显式写入。
///
/// `prev` 是上一次自动填写的记账（见 [`catalogWritable`]）：它决定「已非空的字段能不能被
/// 纠正」，缺省 `null` 时退化为纯「只填空字段」。
export function catalogFill(model, entry, prev = null) {
  if (!entry) return {}
  const out = {}
  const values = catalogValues(entry)
  for (const f of AUTO_FIELDS) {
    if (values[f] === undefined) continue
    if (catalogWritable(model, f, prev)) out[f] = values[f]
  }
  // 地址与目录无关（留空时填本机默认网关），因此**不**参与记账纠正：
  // 它每次填都是同一个常量，覆盖不覆盖结果一样。
  if (blankField(model, 'base_url')) out.base_url = DEFAULT_BASE_URL
  return out
}

/// 目录条目 → 候选行上的一句摘要（用户据此判断选哪一条）。
export function catalogSummary(entry) {
  if (!entry) return ''
  const parts = []
  if (entry.provider_name || entry.provider) parts.push(entry.provider_name || entry.provider)
  if (Number(entry.context) > 0) parts.push(`上下文 ${fmtCount(entry.context)}`)
  if (Number(entry.output) > 0) parts.push(`输出 ${fmtCount(entry.output)}`)
  parts.push(entry.vision ? '图片' : '无图片')
  if (Array.isArray(entry.effort) && entry.effort.length) {
    parts.push(`思考 ${entry.effort.join('/')}`)
  } else {
    parts.push(entry.reasoning ? '可思考' : '不思考')
  }
  if (Number(entry.providers) > 1) parts.push(`${entry.providers} 家供应商`)
  return parts.join(' · ')
}

/// 目录条目的数字展示：**按千分位原样显示**（`1000000` → `1,000,000`）。
///
/// 为什么不做 `1M` / `131K` 这类压缩：这些数字要拿去与档位下拉里的 `128K` / `1M` 对照，
/// 而目录里的 131072 与 128000 都会被压成「131K」「128K」——同一个量级的两种口径长得
/// 几乎一样，用户据此判断「该选哪一档」时会选错。精确显示没有这个问题。
function fmtCount(n) {
  const s = String(Math.max(0, Math.round(Number(n) || 0)))
  return s.replace(/\B(?=(\d{3})+(?!\d))/g, ',')
}

/// 点击候选行要写进草稿的字段：**Model ID 一定写**（那是用户点它的意图），
/// 其余只填还空着的（[`catalogFill`]），显示名称也只在空着时用目录名兜底。
///
/// 顺序有意为之：`model` 放最后展开，保证它不会被目录数据里的同名字段覆盖。
export function catalogPick(draft, entry, prev = null) {
  if (!entry) return {}
  const out = { ...catalogFill(draft, entry, prev) }
  if (!String(draft?.name || '').trim() && entry.name) out.name = String(entry.name)
  out.model = String(entry.id || '').trim()
  return out
}

/// 候选表里是否存在与 `model` 逐字相等的条目（**为空自动填**的触发判据）。
///
/// 只认精确相等：输入到一半（`glm-5`）就自动填会让人以为「这个模型就叫 glm-5」，
/// 而它是另一条目录数据；等用户敲完或点了候选再填才符合「输入覆盖自定义」的预期。
export function catalogExact(entries, model) {
  const want = String(model || '').trim().toLowerCase()
  if (!want) return null
  const list = Array.isArray(entries) ? entries : []
  return list.find((e) => String(e?.id || '').trim().toLowerCase() === want) || null
}

/// 目录时间戳（Unix 秒）→ `YYYY-MM-DD HH:MM`（本地时区）。
///
/// 不用 `toLocaleString`：它的输出随运行环境变化（语言、时区名），
/// 而这条文案只回答「目录多久没更新了」，固定格式更利于人眼比对与测试断言。
export function fmtCatalogTime(secs) {
  const n = Number(secs)
  if (!Number.isFinite(n) || n <= 0) return ''
  const d = new Date(n * 1000)
  const p = (v) => String(v).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}

// ---------------- 新建 / 校验 ----------------

/// 新建模型的默认值（与后端 `ModelCfg::default()` 同形）。
///
/// `thinking_level` 与 `thinking_map` 都留空 = 不指定强度 + 默认能力集合：
/// 与历史配置逐字节一致（不发送任何思考参数），新模型不会因为默认值而改变上游收到的东西。
export function emptyModel() {
  return {
    name: '',
    base_url: '',
    api_key: '',
    model: '',
    context_window: 0,
    max_tokens: 0,
    vision: false,
    thinking_level: '',
    thinking_map: '',
    thinking_format: 'auto',
    effort_mode: 'auto',
  }
}

/// HTTP 明文地址的警告（对齐参考实现那条琥珀色提示，文案逐字照抄其含义）。
///
/// 出现条件是「地址以 http:// 开头」——包括 127.0.0.1：参考实现对本机地址也给这条提示，
/// 因为 Key 与对话内容确实以明文经过该连接。
export function httpWarning(baseUrl) {
  const u = String(baseUrl || '').trim().toLowerCase()
  if (!u.startsWith('http://')) return ''
  return '可使用 HTTP 地址，但数据以明文传输，存在 API Key 和对话内容泄露风险。建议使用 HTTPS 以保障数据安全。'
}

/// 第 1 步 → 第 2 步：Model ID 填了但显示名称还空着时，用 Model ID 兜底。
///
/// 参考实现里「显示名称」在第 2 步，默认就等于 Model ID；这样第 1 步不必多问一个名字，
/// 而又不会出现「没有名字的模型」——用途绑定是按名称引用模型的。
export function advanceFromStep1(draft) {
  const name = String(draft?.name || '').trim()
  if (name) return draft
  return { ...(draft || {}), name: String(draft?.model || '').trim() }
}

/// 向导里拦住保存的问题（`field` 用于按步骤分发到对应输入框下方）。
///
/// 只拦**真的会让功能坏掉**的两类：没有 Model ID（请求体里的 `model` 字段就是它）、
/// 显示名称缺失或重名（用途绑定按名称定位，重名会指向不确定的那个）。
/// 其余（Base URL 为空 = 该模型不参与调用）是合法状态，只提示不拦。
export function wizardProblems(draft, models, index) {
  const out = []
  const name = String(draft?.name || '').trim()
  const id = String(draft?.model || '').trim()
  if (!id) out.push({ field: 'model', message: 'Model ID 不能为空（它就是请求体里的 model 字段）' })
  if (!name) out.push({ field: 'name', message: '显示名称不能为空（用途绑定按名称引用模型）' })
  const list = Array.isArray(models) ? models : []
  const dup = list.findIndex((m, i) => i !== index && name && String(m?.name || '').trim() === name)
  if (dup >= 0) {
    out.push({ field: 'name', message: `显示名称「${name}」已被另一个模型占用，重名会让用途绑定指向不确定的那个` })
  }
  return out
}

/// 某一步要显示的问题：第 1 步只管 Model ID，第 2 步管其余。
export function stepProblems(problems, step) {
  const list = Array.isArray(problems) ? problems : []
  return step === 1 ? list.filter((p) => p.field === 'model') : list.filter((p) => p.field !== 'model')
}

// ---------------- 思考展示与 payload ----------------

/// 一句话说清「保存后实际会发什么」。
///
/// 这里是原先「等级将收敛」那句错文案的替代：**只讲结果，不讲实现动作**。
function strengthEffect({ level, effective, adjusted, format, formatName, degraded, thinking }) {
  if (degraded) {
    return '上游拒绝过思考参数，宿主已自动改为不发送；保存一次模型设置会重新尝试。'
  }
  if (!thinking) return '未开启思考模式：不会发送任何思考参数。'
  if (!level) return '不发送任何思考参数（跟随上游默认，上游可能仍然思考）。'
  // 字段名写在哪里由后端按地址与模型名探测，前端拿不到那个结果。
  // 因此 `auto` 下不能报一个具体格式名（报了就是编），只能说「自动探测到的字段」。
  const fmt = format === 'auto' ? '自动探测到的字段' : `「${formatName}」的字段`
  if (level === 'off') {
    return format === 'openai' || format === 'string-thinking'
      ? '关闭：该格式没有公认的关闭写法，因此实际不发任何参数（等于不干预上游默认）。'
      : `关闭：按${fmt}发送关闭写法，明确要求上游不思考。`
  }
  if (adjusted) {
    return `「${strengthLabel(level)}」该模型未声明支持，实际会发「${strengthLabel(effective)}」（取最接近的支持档位）。`
  }
  return `会按${fmt}发送强度「${strengthLabel(effective)}」。`
}

/// 某模型当前的思考展示模型。
export function thinkingModel(model, options) {
  const formats = Array.isArray(options?.formats) && options.formats.length ? options.formats : FALLBACK.formats
  const effortModes = Array.isArray(options?.effort_modes) && options.effort_modes.length
    ? options.effort_modes
    : FALLBACK.effortModes
  const level = normalizeLevel(model?.thinking_level, options)
  const cap = thinkingCapability(model?.thinking_map)
  const effective = level ? clampLevel(level, cap) : ''
  // 只有「开启思考且档位被换掉」才算调整过；关闭（off）不算。
  const adjusted = !!level && level !== 'off' && effective !== level
  const format = pickEnum(model?.thinking_format, formats, FALLBACK.formats) || 'auto'
  const effort = pickEnum(model?.effort_mode, effortModes, FALLBACK.effortModes) || 'auto'
  const degraded = (Array.isArray(options?.degraded) ? options.degraded : []).includes(model?.name)
  const thinking = capabilityState(model).thinking
  const formatName = FORMAT_SHORT[format] || format
  return {
    level,
    effective,
    adjusted,
    format,
    formatName,
    effort,
    degraded,
    off: level === 'off',
    declared: cap.levels,
    effect: strengthEffect({ level, effective, adjusted, format, formatName, degraded, thinking }),
  }
}

/// 模型设置 payload 里要带上四个思考字段（缺字段会被后端按默认处理 = 静默重置用户的配置）。
///
/// 这里**不做**取值校验：后端 `ModelCfg::normalize` 才是唯一权威的归一实现
/// （前端再归一一次就会与后端分叉）。
/// 当前会话**实际生效的模型**与相关派生量（顶栏标签、上下文窗口都读它）。
///
/// 从 App.jsx 抽出：这组判据原先内联在组件体里，且**零测试覆盖**。
/// 它错一次的症状全是静默的——顶栏显示错的模型名、`/api/chat` 按错的上下文窗口算占用、
/// 「会话级覆盖」标记该亮不亮（用户就不知道自己在用哪个模型）。
///
/// 取用顺序（与后端 `resolve_model` 同一口径）：
/// ① 会话级指定 `sessionModels[sid]`；② 全局 `settings.llm_active`；③ 列表第一条。
///
/// @param {object} p
/// @param {string} [p.sessionId]        当前会话 id（无会话时传空）
/// @param {object} [p.sessionModels]    `{ [sessionId]: modelName }`
/// @param {object} [p.settings]         `GET /api/settings` 的响应
/// @returns {{name: string, model: object|null, label: string, overridden: boolean, contextWindow: number}}
export function effectiveModel({ sessionId, sessionModels, settings }) {
  const sid = sessionId || ''
  const models = Array.isArray(settings?.llm_models) ? settings.llm_models : []
  const globalActive = String(settings?.llm_active || '').trim()
  const perSession = sid ? String((sessionModels || {})[sid] || '').trim() : ''
  const name = perSession || globalActive
  // 找不到指定名时回落列表第一条：没有它的话顶栏会显示「内置 mock」，
  // 而任务其实用的是某个真实模型（列表非空即证明有模型可用）。
  const model = models.find((m) => m.name === name) || models[0] || null
  return {
    name,
    model,
    label: model ? (model.name || model.model || '未命名模型') : '内置 mock',
    // 「会话用了独立于全局的模型」——只在**真的不同**时才算覆盖：
    // 会话显式选了与全局同名的那一个，不算覆盖（提示文案会给用户错误印象）。
    overridden: !!(perSession && perSession !== globalActive),
    // 0 表示未配置（不显示 `/context_window`），负值与 NaN 一并归零
    contextWindow: Math.max(0, Number(model?.context_window) || 0),
  }
}

/// 设置页左栏的导航徽标数：只在**有意义的计数**上显示，`null` = 不占位。
///
/// 与各分区卡片同一份判据（存储用 `warnCount`），否则会出现「侧栏有红点、进去无异常」。
/// **不列 `catalog`**：它是一份只读清单，条数多且不表达「需要你处理什么」——
/// 徽标一多，真正该看的红色警告就被淹没了。
///
/// @param {string} key  分区 key（`settingsModel.js::SETTINGS_GROUPS` 里的 item.key）
/// @param {object} p    `{ settings, mcpCount, pluginCount, modeCount, agentCount, storageWarns }`
///                      （`storageWarns` = `storageStats.js::warnCount(storageRows(health))` 的读数；
///                       刻意不叫 `warnCount`，否则测试里写同名键会被静态门禁误判成「抄了实现」）
export function navBadgeCount(key, { settings, mcpCount, pluginCount, modeCount, agentCount, storageWarns } = {}) {
  if (key === 'model') return (settings?.llm_models || []).length
  // `null` = 清单**没读到**（`useMcpPlugins` 的失败哨兵）：给 `—` 而不是 `0`。
  // `0` 在这里是「一个都没配」的事实陈述，而请求失败并不等于这个事实成立
  // （2026-10-20 实测：`/api/mcp/servers` 失败时徽标是 `0`，后端其实有 6 个 server）。
  // `undefined`（调用方没传该键，如单测与旧调用点）仍按 `0`——那不是「读不到」，是「不知道有这一项」。
  if (key === 'mcp') return mcpCount === null ? '—' : (Number(mcpCount) || 0)
  if (key === 'plugin') return pluginCount === null ? '—' : (Number(pluginCount) || 0)
  if (key === 'modes') return (Number(modeCount) || 0) > 0 ? Number(modeCount) : null
  if (key === 'agents') return (Number(agentCount) || 0) > 0 ? Number(agentCount) : null
  if (key === 'storage') return (Number(storageWarns) || 0) > 0 ? Number(storageWarns) : null
  return null
}

export function thinkingPayload(model) {
  const str = (v) => String(v ?? '').trim().toLowerCase()
  return {
    thinking_level: str(model?.thinking_level),
    thinking_map: String(model?.thinking_map ?? '').trim(),
    thinking_format: str(model?.thinking_format),
    effort_mode: str(model?.effort_mode),
  }
}

/// 模型列表一行要显示的徽标（折叠态也要能看出「它在发什么」）。
///
/// 原来的「等级将收敛」徽标已删除：它只说明「发生了调整」，看不出**发的是什么**。
/// 现在直接显示实际会发的档位（「极高→高」），信息量更大且不含术语。
export function modelBadges(model, options) {
  const th = thinkingModel(model, options)
  if (th.degraded) {
    return [{ kind: 'warn', text: '思考 降级', title: '上游拒绝过思考参数，宿主已自动改为不发送' }]
  }
  if (th.off) {
    return [{ kind: 'flag', text: '思考 已关', title: th.effect }]
  }
  if (!th.level) return []
  const text = th.adjusted
    ? `思考 ${strengthLabel(th.level)}→${strengthLabel(th.effective)}`
    : `思考 ${strengthLabel(th.effective)}`
  return [{ kind: th.adjusted ? 'flag' : 'plain', text, title: th.effect }]
}

/// 模型卡上的一行摘要（列表行用）。
export function modelSummary(model, usage, options) {
  const name = model?.name || '未命名模型'
  const id = String(model?.model || '').trim()
  const usable = !!String(model?.base_url || '').trim()
  const refs = usage?.get?.(name) || []
  return {
    name,
    id: id || '未配置 Model ID',
    usable,
    refs,
    flagged: refs.length > 0,
    badges: modelBadges(model, options),
  }
}

// ---------------- 设置页导航 ----------------

/// 设置分区目录：分组 → 项目。
///
/// 每一组、每一项都在**数据里**定义（而不是散在 JSX 里），因为三处都要用到：
/// 侧栏导航、内容区顶部的「标题 + 一句话说明」、以及搜索匹配。
/// 散在 JSX 里就必然出现「搜索能搜到但点进去没有说明」这类不一致。
///
/// `keywords` 是搜索的**别名表**（中文界面 + 英文术语混用，用户可能按任一种找）：
/// 例如找「思考强度」的人会输入 `reasoning` 或 `强度`，两者都必须命中。
export const SETTINGS_GROUPS = [
  {
    title: '应用',
    items: [
      {
        key: 'model',
        ico: '✦',
        label: '模型',
        desc: '使用自有 API Key 管理自定义模型，并指定每个用途用哪一个。',
        keywords:
          'model llm 模型 api key 供应商 provider base url 上下文窗口 context 思考 强度 reasoning effort 用途绑定 子代理 subagent',
      },
      {
        key: 'general',
        ico: '⚙',
        label: '常规',
        desc: '外观主题、技能目录、写路径限制与局域网访问口令。',
        keywords: 'general 常规 外观 主题 theme dark light 暗色 亮色 深色 浅色 明暗 跟随系统 技能 skills 目录 dir 局域网 lan 口令 token 访问 手机 写路径 sandbox 沙箱 write workspace 写入 越界 限制',
      },
      {
        key: 'goal',
        ico: '★',
        label: '提问与目标',
        desc: '提问工具的超时自动回应，以及长期目标（goal）的轮数上限、token 预算与目标内提问时限。',
        keywords:
          'goal 目标 长期目标 提问 ask question 超时 timeout 自动回应 auto answer 秒 seconds 轮数 turns 上限 max 无人值守 unattended token 预算 budget 用量 限额',
      },
    ],
  },
  {
    title: '集成',
    items: [
      {
        key: 'mcp',
        ico: '🔌',
        label: 'MCP 服务器',
        desc: '外部 MCP server 的连接状态、重连与工具注入。',
        keywords: 'mcp server 服务器 连接 重连 reconnect 工具 tool 注入 失败',
      },
      {
        key: 'plugin',
        ico: '🧩',
        label: '工具插件',
        desc: 'HTTP 插件：它的工具与变量声明。',
        keywords: 'plugin 插件 http manifest 变量 vars 工具 tool',
      },
      {
        key: 'modes',
        ico: '🎯',
        label: '模式',
        desc: '新建/编辑/删除自定义模式，配置专属系统指令与工具白名单（写入 .coder/modes/<name>.md）。',
        keywords: '模式 modes 运行模式 自定义 系统指令 prompt 工具白名单 只读 readonly 外部 external 锁定 lock',
      },
      {
        key: 'agents',
        ico: '🤖',
        label: '子代理',
        desc: '新建/编辑/删除自定义子代理类型，配置其专属指令与工具建议（写入 .coder/agents/<name>.md）。',
        keywords: '子代理 智能体 agents subagent 类型 自定义 系统指令 instructions 何时用 when_to_use 工具建议 并行 派发',
      },
      {
        key: 'catalog',
        ico: '📋',
        label: '工具与能力',
        desc: '内置 / MCP / 插件工具、技能、子代理类型与项目规则的只读清单。',
        keywords:
          '工具 tools 清单 catalog 内置 builtin mcp 插件 plugin 技能 skills 子代理 subagent agent 规则 rules 命名空间',
      },
    ],
  },
  {
    title: '运行',
    items: [
      {
        key: 'tasks',
        ico: '🗂',
        label: '任务监控',
        desc: '进行中与已结束的任务、后台任务。',
        keywords: '任务 task run 运行 后台 background 取消 cancel 重试 retry',
      },
      {
        key: 'storage',
        ico: '💾',
        label: '存储',
        desc: '数据库、快照与磁盘占用。',
        keywords: '存储 storage 数据库 database 快照 snapshot 磁盘 空间 health 健康',
      },
    ],
  },
]

/// 按 key 取分区定义（内容区顶部要用它的 `label` / `desc`）。
export function settingsItem(key) {
  for (const g of SETTINGS_GROUPS) {
    const hit = g.items.find((i) => i.key === key)
    if (hit) return { ...hit, group: g.title }
  }
  return null
}

/// 搜索过滤：命中 label / key / 关键词别名 / 说明 任意一处即保留。
///
/// 返回**去掉空组**的分组（一个只留组标题、下面什么都没有的侧栏看起来像坏了）。
/// 空查询返回全部分组。
export function filterSettingsGroups(query) {
  const q = String(query || '').trim().toLowerCase()
  if (!q) return SETTINGS_GROUPS
  const hit = (item) =>
    [item.label, item.key, item.keywords, item.desc]
      .filter(Boolean)
      .some((s) => String(s).toLowerCase().includes(q))
  return SETTINGS_GROUPS.map((g) => ({ ...g, items: g.items.filter(hit) })).filter(
    (g) => g.items.length > 0,
  )
}

