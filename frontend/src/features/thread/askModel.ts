import type { AskQuestion, AskDraft, AskSubmission } from '@/api/types'

/**
 * `ask_user_question` 卡片的**纯数据层**：解析参数、维护草稿、生成提交载荷。
 *
 * 无 React / 无 DOM / 无副作用，因此可以直接用 vitest 跑（见 `askModel.test.ts`）。
 *
 * 契约来源是后端 `crates/app/src/ask.rs`。两处字面量必须与后端**逐字一致**，
 * 双方各有测试钉住（门禁 `gates/askContract.test.mjs`）：
 * - `TOOL_NAME` = 后端 `ask::TOOL_NAME`
 * - `CUSTOM_LABEL` = 后端 `ask::CUSTOM_LABEL`
 *
 * 移植自旧树 `frontend-legacy/src/askCard.js`——那边的每条判据都有事故背书，
 * 注释里的「为什么」比代码本身重要，别按「看起来等价」重写。
 */

/** 工具名（与后端 `ask::TOOL_NAME` 同值）。 */
export const TOOL_NAME = 'ask_user_question'

/**
 * 宿主自动追加的「自行输入」行标签（与后端 `ask::CUSTOM_LABEL` 同值）。
 *
 * ⚠️ 这是**保留行**：它由前端渲染、不来自模型的 options。模型若把它当选项 label
 * 提交，后端会按 `ReservedLabel` 拒掉整次提问——所以解析时也要把它滤掉。
 */
export const CUSTOM_LABEL = '其他（自行输入）'

/** 与后端 `ask::MAX_QUESTIONS` / `MAX_OPTIONS` / `MIN_OPTIONS` 同值。 */
export const MAX_QUESTIONS = 4
const MIN_OPTIONS = 2
const MAX_OPTIONS = 4

/**
 * 解析工具参数里的问题清单。返回 `null` = 「这不是一次可渲染的提问」。
 *
 * **刻意不猜**：参数不合法时退回通用工具行（至少显示原始 args），比渲染半张卡片诚实。
 * 后端在校验阶段就会拒非法参数，走到这里的只可能是历史数据或被截断的参数。
 *
 * ## 字段名是 camelCase —— 这里踩过一次真实的坑
 *
 * 后端 `ask::AskQuestion` 的**结构体字段**叫 `multi_select`，但那只是 Rust 内部名字：
 * `AskQuestion` 根本没有 `Deserialize`，参数是**手工解析**的，读的键是
 * `item.get("multiSelect")`（`ask.rs` 里那条 `multi_select: item.get("multiSelect")…`），
 * 工具 JSON Schema 里声明的也是 `"multiSelect"`。
 *
 * 也就是说**跨端传的是 camelCase**。我第一版按结构体字段名写成 `multi_select`，
 * 结果真实数据全部解析失败 → 卡片退化成普通工具行 → 用户看到的就是
 * 「工具一直 running、没有作答入口」（正是本次要修的那个症状）。
 *
 * 判据：`gates/askContract.test.mjs` 直接去 `ask.rs` 里取 `item.get("…")` 的键名比对，
 * 不靠人记住这件事。
 */
export function parseAsk(args: unknown): AskQuestion[] | null {
  if (!args || typeof args !== 'object') return null
  const raw = (args as { questions?: unknown }).questions
  if (!Array.isArray(raw) || raw.length === 0) return null
  if (raw.length > MAX_QUESTIONS) return null

  const out: AskQuestion[] = []
  for (const q of raw) {
    if (!q || typeof q !== 'object') return null
    const o = q as Record<string, unknown>
    if (typeof o.question !== 'string' || !Array.isArray(o.options)) return null
    const options = o.options
      .filter((x): x is Record<string, unknown> => !!x && typeof x === 'object')
      .filter((x) => typeof x.label === 'string' && x.label.length > 0)
      // 保留行由前端自己追加，模型不该提供；滤掉而不是报错——
      // 后端已经拒了新增的，这里只为兼容历史数据。
      .filter((x) => x.label !== CUSTOM_LABEL)
      .map((x) => ({
        label: x.label as string,
        description: typeof x.description === 'string' ? x.description : '',
        preview: typeof x.preview === 'string' && x.preview.trim() ? (x.preview as string) : '',
      }))
    if (options.length < MIN_OPTIONS) return null
    out.push({
      question: o.question,
      header: typeof o.header === 'string' ? o.header : '',
      // camelCase：与后端手工解析 `item.get("multiSelect")` 同键。
      multiSelect: o.multiSelect === true,
      options: options.slice(0, MAX_OPTIONS),
    })
  }
  return out
}

/** 空草稿：每题一条 `{selected, custom}`，外加一条全局补充说明。 */
export function createDraft(questions: AskQuestion[]): AskDraft {
  return {
    answers: questions.map(() => ({ selected: [], custom: '' })),
    note: '',
  }
}

/**
 * 点选一个选项：单选=替换（再点一次取消选择），多选=切换。返回**新**草稿。
 *
 * 返回新对象是刻意的：卡片是受控组件，就地变异会让 React 认不出变化。
 */
export function toggleOption(draft: AskDraft, qi: number, label: string, multi: boolean): AskDraft {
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

/**
 * 写入某题「自行输入」的文本。
 *
 * 写**非空**文本时同时清掉该题的勾选：同一题只能有一个答案，而后端的判定规则是
 * 「输入优先于勾选」——留着高亮的选项会让用户以为两个都生效了。
 */
export function setCustom(draft: AskDraft, qi: number, text: string): AskDraft {
  const t = String(text ?? '')
  const answers = draft.answers.map((a, i) =>
    i === qi ? { selected: t.trim() ? [] : a.selected, custom: t } : a,
  )
  return { ...draft, answers }
}

/** 写入全局补充说明。 */
export function setNote(draft: AskDraft, text: string): AskDraft {
  return { ...draft, note: String(text ?? '') }
}

/**
 * 草稿里是否有可提交的内容（决定「提交回答」按钮是否可点）。
 *
 * 判据与后端一致：勾了选项、写了输入、或写了补充说明，任何一个都算。
 * 全空时提交等价于「拒绝回答」，因此按钮必须提前禁用，
 * 而不是让用户提交一份语义不同的东西。
 */
export function hasAnswer(draft: AskDraft): boolean {
  if (String(draft.note || '').trim()) return true
  return (draft.answers || []).some((a) => (a.selected || []).length > 0 || String(a.custom || '').trim())
}

/**
 * 生成提交载荷（与后端 `ask::Submission` 同形）。只带上真正作答的题。
 *
 * 「输入优先于勾选」与后端渲染规则一致：同一题里既勾了选项又写了输入时以输入为准，
 * 避免模型看到两个互相矛盾的答案。
 */
export function buildSubmission(draft: AskDraft): AskSubmission {
  const answers: AskSubmission['answers'] = []
  ;(draft.answers || []).forEach((a, i) => {
    const custom = String(a.custom || '').trim()
    const selected = (a.selected || []).filter((s) => typeof s === 'string' && s)
    if (!custom && selected.length === 0) return
    answers.push({ question_index: i, selected: custom ? [] : selected, custom })
  })
  return { cancelled: false, note: String(draft.note || '').trim(), answers }
}

/**
 * 生成「拒绝回答」载荷（与提交同一条通道，只是 `cancelled=true`）。
 *
 * 补充说明照样带上：用户常说「你先别动，因为……」——那句话对模型比空拒绝有用得多。
 */
export function buildDecline(draft: AskDraft): AskSubmission {
  return { cancelled: true, note: String(draft.note || '').trim(), answers: [] }
}

/** 本地作答摘要（每题一行）——提交后、`tool_result` 到达之前展示，让用户确认「我提交的是这个」。 */
export function summarizeAnswers(
  draft: AskDraft,
  questions: AskQuestion[],
): { question: string; answer: string; custom: boolean }[] {
  const out: { question: string; answer: string; custom: boolean }[] = []
  ;(draft.answers || []).forEach((a, i) => {
    const q = questions[i]
    if (!q) return
    const custom = String(a.custom || '').trim()
    const selected = (a.selected || []).filter(Boolean)
    if (!custom && selected.length === 0) return
    out.push({ question: q.question, answer: custom || selected.join('、'), custom: !!custom })
  })
  return out
}
