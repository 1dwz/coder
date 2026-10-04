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

// ---------------- 思考开关与等级 ----------------
//
// 语义边界（必须如实呈现在界面上，不得对未生效的能力做假保证）：
//   • 「关闭」是真能力：发 `thinking.type = "disabled"`，实测生效（reasoning 帧降为 0）。
//   • 「跟随上游」（默认）**不发送任何参数**：实测基线里推理模型默认就思考，
//     显式发 enabled 反而被忽略——所以「开」的正确实现就是不干预。
//   • 等级按 OpenAI / Anthropic 惯例发 `reasoning_effort` + `thinking.budget_tokens`；
//     实测本机网关忽略它们，因此**只能**说「取决于上游是否支持」。

/// 思考开关的取值（必须与后端常量逐字一致）。
export const THINKING_ON = 'on'
export const THINKING_OFF = 'off'

/// 思考开关的可选项（含各自的后果说明）。
export function thinkingModes() {
  return [
    { value: THINKING_ON, label: '跟随上游（默认）', hint: '不发送任何思考参数；多数推理模型默认就会思考。' },
    { value: THINKING_OFF, label: '关闭思考', hint: '发送 thinking.type=disabled；对不认该字段的上游无效。' },
  ]
}

/// 思考等级的可选项：空串（不指定）+ 后端下发的等级表（从低到高）。
///
/// 等级表由后端下发（`thinking.efforts` / `thinking.budgets`），前端不硬编码——
/// 改预算值只需改 `settings::EFFORT_BUDGETS` 一处。
export function thinkingEfforts(options) {
  const list = Array.isArray(options?.efforts) ? options.efforts : []
  const budgets = options?.budgets || {}
  return [
    { value: '', label: '不指定等级', budget: null },
    ...list.map((e) => ({ value: e, label: e, budget: budgets[e] ?? null })),
  ]
}

/// 某模型当前的思考展示模型（含「关掉时等级被忽略」的如实提示）。
export function thinkingModel(model, options) {
  const mode = model?.thinking === THINKING_OFF ? THINKING_OFF : THINKING_ON
  const opts = thinkingEfforts(options)
  const effort = opts.some((o) => o.value === (model?.thinking_effort || ''))
    ? model?.thinking_effort || ''
    : ''
  const selected = opts.find((o) => o.value === effort)
  const disabled = mode === THINKING_OFF
  return {
    mode,
    effort,
    // 关掉思考时等级不发送 —— 界面必须把下拉置灰，否则用户会以为「设了 max 又关了思考」
    // 会有某种特殊效果（实际是等级被完全忽略）。
    effortDisabled: disabled,
    effortNote: disabled
      ? '已关闭思考：等级不会发送（一个请求不能既不想思考、又要思考预算）。'
      : effort
        ? `将发送 reasoning_effort=${effort} 与 thinking.budget_tokens=${selected?.budget ?? 0}（是否生效取决于上游是否支持该字段）。`
        : '不指定等级：只跟随上游默认。',
  }
}

/// 模型设置 payload 里要带上思考两字段（缺字段会被后端按默认处理，等于静默重置）。
export function thinkingPayload(model) {
  const mode = model?.thinking === THINKING_OFF ? THINKING_OFF : THINKING_ON
  const effort = String(model?.thinking_effort || '').trim().toLowerCase()
  return { thinking: mode, thinking_effort: effort }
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
    // 折叠时的徽标优先级：被引用 > 未启用 > 关闭思考
    flagged: refs.length > 0,
    thinkingOff: th.mode === THINKING_OFF,
  }
}

/// 思考相关字段的静态自检：`thinking_effort` 只接受后端下发的等级。
/// 手改数据库写入怪值时，前端不得把它当成有效等级显示（那会与后端归一结果不一致）。
export function normalizeEffort(value, options) {
  const v = String(value || '').trim().toLowerCase()
  return thinkingEfforts(options).some((o) => o.value === v) ? v : ''
}
