/**
 * 会话标题编辑态的**纯逻辑**（`state/renameModel.ts`）。
 *
 * 这一组守两件真实会出事的东西：
 * 1. **两个入口不能同时进入编辑态**：顶栏与侧栏编辑同一个字段，各持一份 state 时
 *    会出现两个 `autoFocus` 的输入框抢焦点——用户敲的字随机落到其中一个；
 * 2. **归一化不许自己截断**：截断规则（按 Unicode 字符到 60）只在后端一处定义，
 *    前端按 `String.length` 截一刀会与后端结果差几个字符，用户会看到「保存后尾巴被吃掉了」。
 *
 * 另外三条是交互语义：Esc 取消（不是提交）、失焦提交（这里没有保存按钮）、
 * 归一后为空不提交（后端会 400，本地先说清）。
 */
import { describe, expect, it } from 'vitest'

import {
  canSubmitTitle,
  close,
  keyAction,
  normalizeTitle,
  open,
  setDraft,
  shouldEdit,
  submitPayload,
} from '@/state/renameModel'

describe('归一化', () => {
  it('折叠空白（含换行）为单空格并去首尾', () => {
    expect(normalizeTitle('  a   b  ')).toBe('a b')
    expect(normalizeTitle('a\n\nb')).toBe('a b')
    expect(normalizeTitle('\t x \r\n y \t')).toBe('x y')
  })

  it('**不做截断**（截断只在后端一处定义）', () => {
    // 反向对照：在这里加 `.slice(0, 60)` → 本用例红。
    // 按什么计数（字节/字符/字素）必须单点定义，否则前端按 length 截一刀会与后端差几个字。
    const long = '字'.repeat(200)
    expect(normalizeTitle(long)).toHaveLength(200)
  })

  it('**不剥引号、不剥 Markdown 前缀**（那是清洗模型输出的规则，不是用户的字符）', () => {
    expect(normalizeTitle('"标题"')).toBe('"标题"')
    expect(normalizeTitle('# 标题')).toBe('# 标题')
    expect(normalizeTitle('标题。')).toBe('标题。')
  })
})

describe('可提交判据', () => {
  it('归一后为空不能提交（后端会 400「标题不能为空」）', () => {
    expect(canSubmitTitle('')).toBe(false)
    expect(canSubmitTitle('   ')).toBe(false)
    expect(canSubmitTitle('\n\t')).toBe(false)
    expect(canSubmitTitle('x')).toBe(true)
  })
})

describe('编辑态的归属', () => {
  it('打开后只有发起入口渲染输入框（挡住两个 autoFocus 抢焦点）', () => {
    const s = open(null, 's1', 'head', '旧标题')
    expect(shouldEdit(s, 's1', 'head')).toBe(true)
    expect(shouldEdit(s, 's1', 'sidebar')).toBe(false)
    expect(shouldEdit(s, 's2', 'head')).toBe(false)
  })

  it('同一会话换入口打开时**不重置草稿**（用户可能刚敲了半句）', () => {
    // 反向对照：把 `return { ...state, origin }` 改成 `return { sessionId, origin, draft: current }`
    // → 本用例红（那会把用户敲了一半的字冲掉）。
    const a = open(null, 's1', 'head', '旧标题')
    const b = setDraft(a, 's1', '我正在改的新名字')
    const c = open(b, 's1', 'sidebar', '旧标题')
    expect(c?.draft).toBe('我正在改的新名字')
    expect(c?.origin).toBe('sidebar')
  })

  it('换一个会话打开会换掉草稿（不能把 A 的输入带进 B）', () => {
    const a = setDraft(open(null, 's1', 'head', 'A'), 's1', 'A 的新名字')
    const b = open(a, 's2', 'head', 'B')
    expect(b?.sessionId).toBe('s2')
    expect(b?.draft).toBe('B')
  })

  it('`setDraft` 归属不符时原样返回（别把 A 的输入写进 B）', () => {
    const a = open(null, 's1', 'head', 'A')
    expect(setDraft(a, 's2', '乱写')).toBe(a)
    expect(setDraft(null, 's1', '乱写')).toBeNull()
  })

  it('关闭后两处都不再编辑', () => {
    const s = close()
    expect(s).toBeNull()
    expect(shouldEdit(s, 's1', 'head')).toBe(false)
    expect(shouldEdit(s, 's1', 'sidebar')).toBe(false)
  })
})

describe('提交载荷', () => {
  it('与当前标题逐字相同 → 不提交（否则用户没改也会看到侧栏重排）', () => {
    const s = setDraft(open(null, 's1', 'head', '同一个'), 's1', '同一个')
    expect(submitPayload(s, 's1', '同一个')).toBeNull()
  })

  it('归一后相同也算"没改"（只补了个空格不该写库）', () => {
    const s = setDraft(open(null, 's1', 'head', '同一个'), 's1', '  同一个  ')
    expect(submitPayload(s, 's1', '同一个')).toBeNull()
  })

  it('归一后为空 → 不提交', () => {
    const s = setDraft(open(null, 's1', 'head', '旧'), 's1', '   ')
    expect(submitPayload(s, 's1', '旧')).toBeNull()
  })

  it('有实质改动 → 提交**归一后**的标题（不是用户敲的原文）', () => {
    const s = setDraft(open(null, 's1', 'head', '旧'), 's1', '  新   标题  ')
    expect(submitPayload(s, 's1', '旧')).toEqual({ title: '新 标题' })
  })

  it('归属不符 → 不提交', () => {
    const s = open(null, 's1', 'head', '旧')
    expect(submitPayload(s, 's2', '旧')).toBeNull()
    expect(submitPayload(null, 's1', '旧')).toBeNull()
  })
})

describe('键盘行为表', () => {
  it('Enter 提交、Esc 取消、其余不管', () => {
    expect(keyAction('Enter', false)).toBe('submit')
    expect(keyAction('Escape', false)).toBe('cancel')
    expect(keyAction('a', false)).toBe('ignore')
    expect(keyAction('Tab', false)).toBe('ignore')
  })

  it('Shift+Enter 不提交（保留"我要换行"的语义）', () => {
    expect(keyAction('Enter', true)).toBe('ignore')
  })

  it('Esc 优先于一切（连 Shift 也是取消）', () => {
    expect(keyAction('Escape', true)).toBe('cancel')
  })
})
