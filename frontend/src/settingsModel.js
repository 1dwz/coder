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

/// 失效引用：草稿里绑定了、但模型列表里已经没有（或已 `deleted` 待保存）的名字。
///
/// 这是现状最缺的一块可管理性：`llm_active` 指向一个已删模型时，界面完全无感，
/// 只在运行时静默回落——用户看到的是「我配了却不生效」。
export function danglingBindings(rows, models) {
  const names = new Set((Array.isArray(models) ? models : []).map((m) => m?.name))
  return (Array.isArray(rows) ? rows : [])
    .filter((r) => String(r?.bound || '').trim() && !names.has(String(r.bound).trim()))
    .map((r) => ({ key: r.key, title: r.title, bound: String(r.bound).trim() }))
}

/// 是否与已保存值一致（决定保存按钮的可点性）。
///
/// 逐字段比较而不是 `JSON.stringify`：对象键顺序、数字/字符串差异会带来假「有改动」，
/// 让保存按钮在一个什么都没改的界面上常亮。
export function bindingsChanged(saved, draft) {
  const a = bindingsPayload({
    llm_active: saved?.llm_active,
    subagentDefault: saved?.subagent_models?.default,
    subagentTypes: saved?.subagent_models?.types,
  })
  const b = bindingsPayload(draft)
  if (a.llm_active !== b.llm_active) return true
  if (a.subagent_models.default !== b.subagent_models.default) return true
  const ka = Object.keys(a.subagent_models.types).sort()
  const kb = Object.keys(b.subagent_models.types).sort()
  if (ka.length !== kb.length) return true
  return ka.some((k, i) => k !== kb[i] || a.subagent_models.types[k] !== b.subagent_models.types[kb[i]])
}

// ---------------- 思考等级 ----------------
//
// **单一维度**：`thinking_level` 取 `off`..`max`，空串 = 不指定（不发送任何思考参数）。
// 旧实现的「开关 + 等级」两字段已废弃 —— 它天然产生「等级有值但开关是 off」的组合，
// 也无法表达「这个模型不支持 xhigh」这类能力信息。
//
// 语义边界（必须如实呈现在界面上，不得对未生效的能力做假保证）：
//   • 「不指定」（默认）不发送任何思考参数：实测基线下推理模型默认就思考，
//     显式发 enabled 反而被忽略 —— 不干预才是「开」。
//   • 「关闭」要发**上游认的关闭形态**；openai 与 string-thinking 没有公认的关闭值，
//     这两种格式下只能什么都不发（凭空发 `reasoning_effort: "off"` 对多数上游是非法值）。
//   • 「等级」先按模型声明的能力收敛（`thinking_map`），再按上游格式发对应字段；
//     认不得的字段一律不发（发一个被静默忽略的字段只会让人以为它生效了）。

/// 等级全集（后端 `thinking.levels` 缺失时的兜底；顺序从低到高，与后端逐字一致）。
export const THINKING_LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']

/// 等级文案。
const LEVEL_LABEL = {
  off: '关闭思考（off）',
  minimal: 'minimal（最省）',
  low: 'low',
  medium: 'medium',
  high: 'high',
  xhigh: 'xhigh',
  max: 'max',
}

/// 发送格式文案（键必须与后端 `thinking::Format` 的取值逐字一致）。
const FORMAT_LABEL = {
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

/// 归一思考等级：只接受后端下发的等级。
/// 手改数据库写入怪值时，前端不得把它当成有效等级显示（那会与后端归一结果不一致）。
export function normalizeLevel(value, options) {
  const list = Array.isArray(options?.levels) && options.levels.length ? options.levels : THINKING_LEVELS
  const v = String(value || '').trim().toLowerCase()
  return list.includes(v) ? v : ''
}

/// 解析 `thinking_map` 能力声明，返回 `{ levels, values }`。
///
/// 这是本项目**第二处**允许复刻后端逻辑的地方（第一处是 `purposeRows` 的模型解析链）：
/// 界面必须显示「保存后会实际发出哪个等级」，而照抄后端算好的结果做不到
/// （用户改了能力声明还没保存时，后端给不出新值）。规则与后端 `thinking::capability` 对齐，
/// 由 `settingsModel.test.mjs` 的「思考等级」组守住。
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

/// 把请求的等级收敛到模型声明的等级（复刻后端 `thinking::clamp_level`）：
/// 先向上找最近的更高等级，再向下找，都没有则 `off`。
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

/// 等级下拉的可选项：空串（不指定）+ 后端下发的等级表（从低到高）。
export function thinkingLevels(options) {
  const list = Array.isArray(options?.levels) && options.levels.length ? options.levels : THINKING_LEVELS
  return [
    { value: '', label: '不指定（跟随上游）' },
    ...list.map((l) => ({ value: l, label: LEVEL_LABEL[l] || l })),
  ]
}

export function thinkingFormats(options) {
  return optionList(options?.formats, FALLBACK.formats, FORMAT_LABEL)
}

export function thinkingEffortModes(options) {
  return optionList(options?.effort_modes, FALLBACK.effortModes, EFFORT_LABEL)
}

/// 界面上一句话说明「保存后会发什么」。
function thinkingNote({ level, effective, clamped, format, degraded }) {
  if (degraded) {
    return '上游拒绝过思考参数，宿主已自动降级为「不发送」；保存一次模型设置会重新尝试。'
  }
  if (!level) return '不指定等级：不发送任何思考参数（多数推理模型默认就会思考）。'
  if (level === 'off') {
    return (
      '关闭思考：按格式发送关闭形态；openai 与 string-thinking 没有公认的关闭值，' +
      '这两种格式下不发送任何参数（等于不干预上游默认）。'
    )
  }
  const clampedHint = clamped
    ? `（你选的 ${level} 未被该模型声明支持，已回落到最近的可用等级）`
    : ''
  return `将按「${format}」格式发送等级 ${effective}${clampedHint}。`
}

/// 某模型当前的思考展示模型。
export function thinkingModel(model, options) {
  const formats = Array.isArray(options?.formats) && options.formats.length ? options.formats : FALLBACK.formats
  const effortModes = Array.isArray(options?.effort_modes) && options.effort_modes.length ? options.effort_modes : FALLBACK.effortModes
  const level = normalizeLevel(model?.thinking_level, options)
  const cap = thinkingCapability(model?.thinking_map)
  const effective = level ? clampLevel(level, cap) : ''
  const clamped = !!level && effective !== level
  const format = pickEnum(model?.thinking_format, formats, FALLBACK.formats) || 'auto'
  const effort = pickEnum(model?.effort_mode, effortModes, FALLBACK.effortModes) || 'auto'
  const degraded = (Array.isArray(options?.degraded) ? options.degraded : []).includes(model?.name)
  return {
    level,
    effective,
    clamped,
    format,
    effort,
    degraded,
    off: level === 'off',
    declared: cap.levels,
    note: thinkingNote({ level, effective, clamped, format, degraded }),
  }
}

/// 模型设置 payload 里要带上四个思考字段（缺字段会被后端按默认处理 = 静默重置用户的配置）。
///
/// 这里**不做**取值校验：后端 `ModelCfg::normalize` 才是唯一权威的归一实现
/// （前端再归一一次就会与后端分叉）。
export function thinkingPayload(model) {
  const str = (v) => String(v ?? '').trim().toLowerCase()
  return {
    thinking_level: str(model?.thinking_level),
    thinking_map: String(model?.thinking_map ?? '').trim(),
    thinking_format: str(model?.thinking_format),
    effort_mode: str(model?.effort_mode),
  }
}

/// 模型卡上的一行摘要（折叠时显示）。
export function modelSummary(model, usage, options) {
  const name = model?.name || '未命名模型'
  const id = String(model?.model || '').trim()
  const usable = !!String(model?.base_url || '').trim()
  const refs = usage?.get?.(name) || []
  const th = thinkingModel(model, options)
  return {
    name,
    id: id || '未配置模型 ID',
    usable,
    refs,
    // 折叠时的徽标优先级：被引用 > 未启用 > 思考相关
    flagged: refs.length > 0,
    thinkingOff: th.off,
    thinkingEffort: th.effective,
    thinkingClamped: th.clamped,
    thinkingDegraded: th.degraded,
  }
}

