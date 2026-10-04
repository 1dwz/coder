// `ask_user_question` 卡片的数据层：解析参数、维护草稿、生成提交载荷。
//
// 纯函数（不依赖 React / DOM），因此可以直接用 node 跑单测（见 `askCard.test.mjs`）。
//
// 契约来源是后端 `crates/app/src/ask.rs`。下面两处字面量必须与后端**逐字一致**，
// 双方各有测试钉住（后端 `工具定义与常量保持同步` / 前端 `保留行标签与后端同值`）：
//   - `TOOL_NAME`：工具名（后端 `ask::TOOL_NAME`）
//   - `CUSTOM_LABEL`：宿主自动追加的「自行输入」行标签（后端 `ask::CUSTOM_LABEL`）
//
// 提交载荷的字段名（`call_id` / `cancelled` / `note` / `answers[].{question_index,selected,custom}`）
// 与后端 `ask::Submission` 同形——后端 `Deserialize` + 校验是这个契约的唯一权威。

export const TOOL_NAME = 'ask_user_question'

/// 宿主自动追加的「自行输入」行标签。模型若把它当选项名提交，后端会拒（保留标签）。
export const CUSTOM_LABEL = '其他（自行输入）'

/// 解析工具参数里的问题清单。
///
/// 返回 `null` = 「这不是一次可渲染的提问」：工具名不匹配，或参数不是可渲染的形状。
/// **刻意不猜**：参数不合法时退回通用工具行（至少显示原始 args），比渲染半张卡片诚实
/// ——后端在校验阶段就会拒绝非法参数，走到这里的只会是历史数据或被截断的参数。
export function parseAsk(toolName, args) {
  if (toolName !== TOOL_NAME) return null
  const raw = args && Array.isArray(args.questions) ? args.questions : null
  if (!raw || raw.length === 0) return null
  const questions = []
  for (const q of raw) {
    if (!q || typeof q.question !== 'string' || !Array.isArray(q.options)) return null
    const options = q.options.filter((o) => o && typeof o.label === 'string' && o.label)
    if (options.length < 2) return null
    questions.push({
      question: q.question,
      header: typeof q.header === 'string' ? q.header : '',
      multiSelect: q.multiSelect === true,
      options: options.map((o) => ({
        label: o.label,
        description: typeof o.description === 'string' ? o.description : '',
        preview: typeof o.preview === 'string' && o.preview.trim() ? o.preview : '',
      })),
    })
  }
  return { questions }
}

/// 空草稿：每题一条 `{selected, custom}`，外加一条全局补充说明。
export function createDraft(questions) {
  const list = Array.isArray(questions) ? questions : []
  return { answers: list.map(() => ({ selected: [], custom: '' })), note: '' }
}

/// 点选一个选项：单选=替换（再点一次取消选择），多选=切换。返回**新**草稿。
///
/// 返回新对象是刻意的：卡片是受控组件，就地变异会让 React 认不出变化。
export function toggleOption(draft, qi, label, multi) {
  const answers = draft.answers.map((a, i) => {
    if (i !== qi) return a
    if (!multi) {
      const same = a.selected.length === 1 && a.selected[0] === label
      return { ...a, selected: same ? [] : [label] }
    }
    const has = a.selected.includes(label)
    return {
      ...a,
      selected: has ? a.selected.filter((x) => x !== label) : [...a.selected, label],
    }
  })
  return { ...draft, answers }
}

/// 写入某题「自行输入」的文本。
///
/// 写**非空**文本时同时清掉该题的勾选：同一题只能有一个答案，而后端的判定规则是
/// 「输入优先于勾选」——留着高亮的选项会让用户以为两个都生效了。
export function setCustom(draft, qi, text) {
  const t = String(text ?? '')
  const answers = draft.answers.map((a, i) =>
    i === qi ? { selected: t.trim() ? [] : a.selected, custom: t } : a,
  )
  return { ...draft, answers }
}

/// 写入全局补充说明。
export function setNote(draft, text) {
  return { ...draft, note: String(text ?? '') }
}

/// 草稿里是否有可提交的内容（决定「提交回答」按钮是否可点）。
///
/// 判据与后端一致：勾了选项、写了输入、或写了补充说明，任何一个都算。
/// 全空时提交等价于「拒绝回答」（后端会把空提交收敛成同一句拒绝说明），
/// 因此按钮必须提前禁用，而不是让用户提交一份语义不同的东西。
export function hasAnswer(draft) {
  if (String(draft.note || '').trim()) return true
  return (draft.answers || []).some(
    (a) => (a.selected || []).length > 0 || String(a.custom || '').trim(),
  )
}

/// 生成提交载荷（与后端 `ask::Submission` 同形）。只带上真正作答的题。
///
/// 「输入优先于勾选」与后端渲染规则一致（后端也这样判定）：同一题里既勾了选项又写了
/// 输入时，以输入为准，避免模型看到两个互相矛盾的答案。
export function buildSubmission(draft) {
  const answers = []
  const list = draft.answers || []
  list.forEach((a, i) => {
    const custom = String(a.custom || '').trim()
    const selected = (a.selected || []).filter((s) => typeof s === 'string' && s)
    if (!custom && selected.length === 0) return
    answers.push({ question_index: i, selected: custom ? [] : selected, custom })
  })
  return { cancelled: false, note: String(draft.note || '').trim(), answers }
}

/// 生成「拒绝回答」载荷（与提交同一条通道，只是 `cancelled=true`）。
/// 补充说明照样带上：用户常说「先别动，因为……」——那句话对模型比空拒绝有用得多。
export function buildDecline(draft) {
  return { cancelled: true, note: String(draft.note || '').trim(), answers: [] }
}

/// 本地作答摘要（每题一行）——提交后、`tool_result` 到达之前展示，
/// 让用户确认「我提交的是这个」。**不解析后端文案**：权威原文由后端信封提供。
export function summarizeAnswers(draft, questions) {
  const out = []
  const answers = draft.answers || []
  const list = questions || []
  answers.forEach((a, i) => {
    const q = list[i]
    if (!q) return
    const custom = String(a.custom || '').trim()
    const selected = (a.selected || []).filter(Boolean)
    if (!custom && selected.length === 0) return
    out.push({
      question: q.question,
      answer: custom || selected.join('、'),
      custom: !!custom,
    })
  })
  return out
}
