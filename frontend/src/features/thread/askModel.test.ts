import { describe, expect, it } from 'vitest'

import {
  CUSTOM_LABEL,
  MAX_QUESTIONS,
  TOOL_NAME,
  buildDecline,
  buildSubmission,
  createDraft,
  hasAnswer,
  parseAsk,
  setCustom,
  setNote,
  summarizeAnswers,
  toggleOption,
} from './askModel'

/**
 * 造一份合法的工具参数。
 *
 * ⚠️ `multiSelect` 是 **camelCase** —— 后端 `AskQuestion` 没有 `Deserialize`，
 * 参数是手工解析的，读的键就是 `item.get("multiSelect")`。按结构体字段名
 * （`multi_select`）写会让真实数据全部解析失败（本轮实测踩过：卡片退化成裸工具行）。
 */
function args(over: Record<string, unknown> = {}) {
  return {
    questions: [
      {
        question: '要不要继续',
        header: '继续',
        multiSelect: false,
        options: [
          { label: '继续', description: '往下做' },
          { label: '停下', description: '到此为止' },
        ],
      },
    ],
    ...over,
  }
}

/** 取第 i 题的草稿（越界即断言失败，而不是静默 undefined）。 */
function ans(draft: ReturnType<typeof createDraft>, i = 0) {
  const a = draft.answers[i]
  if (!a) throw new Error(`草稿里没有第 ${i} 题`)
  return a
}

describe('parseAsk：参数解析', () => {
  it('正常参数能解析出问题与选项', () => {
    const qs = parseAsk(args())!
    expect(qs).toHaveLength(1)
    expect(qs[0]!.question).toBe('要不要继续')
    expect(qs[0]!.header).toBe('继续')
    expect(qs[0]!.options.map((o) => o.label)).toEqual(['继续', '停下'])
  })

  it('多选键是 camelCase multiSelect（写成 snake_case 会让真实数据全部解析失败）', () => {
    // 后端 AskQuestion 没有 Deserialize，参数手工解析读的是 item.get("multiSelect")。
    // 按结构体字段名写 snake_case 是我第一版的错，后果是卡片退化成裸工具行。
    const base = args().questions[0]!
    const camel = parseAsk({ questions: [{ ...base, multiSelect: true }] })!
    expect(camel[0]!.multiSelect).toBe(true)

    // 反证：snake_case **不该**被认作多选（后端读的也不是它）。
    const snake = parseAsk({ questions: [{ ...base, multiSelect: undefined, multi_select: true }] })!
    expect(snake[0]!.multiSelect).toBe(false)
  })

  it('参数不合法时返回 null（退回通用工具行，不渲染半张卡）', () => {
    expect(parseAsk(null)).toBeNull()
    expect(parseAsk({})).toBeNull()
    expect(parseAsk({ questions: [] })).toBeNull()
    expect(parseAsk({ questions: 'nope' })).toBeNull()
    // 只有 1 个选项 < MIN_OPTIONS
    expect(parseAsk({ questions: [{ question: 'q', options: [{ label: 'a' }] }] })).toBeNull()
    // 缺 question
    expect(parseAsk({ questions: [{ options: [{ label: 'a' }, { label: 'b' }] }] })).toBeNull()
    // 问题数超过上限
    const many = { questions: Array.from({ length: MAX_QUESTIONS + 1 }, () => args().questions[0]) }
    expect(parseAsk(many)).toBeNull()
  })

  it('滤掉模型误塞的保留行「其他（自行输入）」', () => {
    // 保留行由前端自己渲染；模型提供它会让后端按 ReservedLabel 拒掉整次提问。
    const qs = parseAsk({
      questions: [
        {
          question: 'q',
          options: [{ label: 'a' }, { label: 'b' }, { label: CUSTOM_LABEL }],
        },
      ],
    })!
    expect(qs[0]!.options.map((o) => o.label)).toEqual(['a', 'b'])
  })
})

describe('草稿操作', () => {
  const qs = parseAsk(args())!

  it('单选：点选替换，再点同一个取消', () => {
    let d = createDraft(qs)
    d = toggleOption(d, 0, '继续', false)
    expect(ans(d).selected).toEqual(['继续'])
    d = toggleOption(d, 0, '停下', false)
    expect(ans(d).selected).toEqual(['停下'])
    d = toggleOption(d, 0, '停下', false)
    expect(ans(d).selected).toEqual([])
  })

  it('多选：切换而不替换', () => {
    let d = createDraft(qs)
    d = toggleOption(d, 0, '继续', true)
    d = toggleOption(d, 0, '停下', true)
    expect(ans(d).selected).toEqual(['继续', '停下'])
    d = toggleOption(d, 0, '继续', true)
    expect(ans(d).selected).toEqual(['停下'])
  })

  it('勾选与自行输入互斥：写非空文本会清掉勾选', () => {
    // 后端判定「输入优先于勾选」。留着高亮会让用户以为两个都生效了。
    let d = createDraft(qs)
    d = toggleOption(d, 0, '继续', false)
    d = setCustom(d, 0, '我自己写')
    expect(ans(d).selected).toEqual([])
    expect(ans(d).custom).toBe('我自己写')
  })

  it('返回的是新对象（受控组件靠引用变化重渲染）', () => {
    const d = createDraft(qs)
    expect(toggleOption(d, 0, '继续', false)).not.toBe(d)
    expect(setNote(d, 'x')).not.toBe(d)
  })
})

describe('hasAnswer：提交按钮判据', () => {
  const qs = parseAsk(args())!
  it('全空时不可提交（空提交语义是「拒绝」，走独立按钮）', () => {
    expect(hasAnswer(createDraft(qs))).toBe(false)
  })
  it('勾了选项 / 写了输入 / 写了补充说明，任一即可', () => {
    expect(hasAnswer(toggleOption(createDraft(qs), 0, '继续', false))).toBe(true)
    expect(hasAnswer(setCustom(createDraft(qs), 0, '答案'))).toBe(true)
    expect(hasAnswer(setNote(createDraft(qs), '一句话'))).toBe(true)
  })
  it('纯空白不算作答', () => {
    expect(hasAnswer(setCustom(createDraft(qs), 0, '   '))).toBe(false)
    expect(hasAnswer(setNote(createDraft(qs), '  '))).toBe(false)
  })
})

describe('提交载荷（形状必须与后端 ask::Submission 同形）', () => {
  const qs = parseAsk(args())!

  it('只带上真正作答的题，且字段名与后端一致', () => {
    const d = toggleOption(createDraft(qs), 0, '继续', false)
    const sub = buildSubmission(d)
    expect(sub.cancelled).toBe(false)
    expect(sub.note).toBe('')
    expect(sub.answers).toEqual([{ question_index: 0, selected: ['继续'], custom: '' }])
  })

  it('输入优先于勾选（同一题不允许两个矛盾答案）', () => {
    let d = toggleOption(createDraft(qs), 0, '继续', false)
    d = setCustom(d, 0, '自定义')
    const sub = buildSubmission(d)
    expect(sub.answers[0]!.selected).toEqual([])
    expect(sub.answers[0]!.custom).toBe('自定义')
  })

  it('未作答的题不出现在载荷里', () => {
    const two = parseAsk({ questions: [args().questions[0], args().questions[0]] })!
    const d = toggleOption(createDraft(two), 1, '停下', false)
    const sub = buildSubmission(d)
    expect(sub.answers).toHaveLength(1)
    expect(sub.answers[0]!.question_index).toBe(1)
  })

  it('拒绝回答：cancelled=true 且 answers 为空，但补充说明照带', () => {
    const d = setNote(createDraft(qs), '先别动')
    const sub = buildDecline(d)
    expect(sub.cancelled).toBe(true)
    expect(sub.answers).toEqual([])
    expect(sub.note).toBe('先别动')
  })
})

describe('summarizeAnswers：提交后的本地确认摘要', () => {
  const qs = parseAsk(args())!
  it('多选答案用顿号连接', () => {
    let d = toggleOption(createDraft(qs), 0, '继续', true)
    d = toggleOption(d, 0, '停下', true)
    expect(summarizeAnswers(d, qs)).toEqual([{ question: '要不要继续', answer: '继续、停下', custom: false }])
  })
  it('未作答的题不进摘要', () => {
    expect(summarizeAnswers(createDraft(qs), qs)).toEqual([])
  })
})

describe('与后端常量的字面量', () => {
  it('工具名与保留行标签是跨端契约（改名即红，gate 会核对后端）', () => {
    expect(TOOL_NAME).toBe('ask_user_question')
    expect(CUSTOM_LABEL).toBe('其他（自行输入）')
  })
})
