import { describe, expect, it } from 'vitest'

import { diffLines, diffStats, foldRows, numberRows, splitLines } from './diff'

/**
 * diff 纯逻辑的回归用例。
 *
 * 取向：每条都钉**一个会静默出错的行为**。diff 算错不会抛异常、不会报警——
 * 它只是让用户看到一行「看着对但其实错」的红绿，而人无从发现。
 */

describe('splitLines：行数口径', () => {
  it('末尾换行不产生多一行（`a\\n` 是 1 行）', () => {
    // 口径错了会让 +N/−M 全部多 1，而那是最容易被当成「改了一行空行」的假读数
    expect(splitLines('a\n')).toEqual(['a'])
    expect(splitLines('a')).toEqual(['a'])
    expect(splitLines('a\nb\n')).toEqual(['a', 'b'])
  })

  it('CRLF 与 CR 都归一（Windows 文件不能算出整篇 diff）', () => {
    expect(splitLines('a\r\nb')).toEqual(['a', 'b'])
    expect(splitLines('a\rb')).toEqual(['a', 'b'])
  })

  it('空串是 0 行', () => {
    expect(splitLines('')).toEqual([])
  })
})

describe('diffLines：内容与计数', () => {
  it('单行替换给出 1 删 1 增', () => {
    const rows = diffLines('a\nb\nc', 'a\nB\nc')
    expect(diffStats(rows)).toEqual({ add: 1, del: 1 })
    expect(rows.filter((r) => r.t === 'ctx').map((r) => r.text)).toEqual(['a', 'c'])
  })

  it('纯插入：只有 add，没有 del', () => {
    const rows = diffLines('a\nc', 'a\nb\nc')
    expect(diffStats(rows)).toEqual({ add: 1, del: 0 })
  })

  it('纯删除：只有 del，没有 add', () => {
    const rows = diffLines('a\nb\nc', 'a\nc')
    expect(diffStats(rows)).toEqual({ add: 0, del: 1 })
  })

  it('两侧相同 → 全 ctx、零增删', () => {
    const rows = diffLines('a\nb', 'a\nb')
    expect(diffStats(rows)).toEqual({ add: 0, del: 0 })
    expect(rows.every((r) => r.t === 'ctx')).toBe(true)
  })

  it('相同前缀与后缀都保留为 ctx（剥离不能把上下文吞掉）', () => {
    // 这条守的是「前后缀剥离实现」：剥错了会让 diff 只看中间，
    // 用户以为整个文件只有那几行——而实际上下下文都在。
    const oldText = ['h1', 'h2', 'X', 't1', 't2'].join('\n')
    const newText = ['h1', 'h2', 'Y', 't1', 't2'].join('\n')
    const rows = diffLines(oldText, newText)
    expect(rows.map((r) => r.text)).toEqual(['h1', 'h2', 'X', 'Y', 't1', 't2'])
    expect(rows.map((r) => r.t)).toEqual(['ctx', 'ctx', 'del', 'add', 'ctx', 'ctx'])
  })

  it('多段不相邻的改动都算到（LCS 不是只找第一处）', () => {
    const rows = diffLines('a\nb\nc\nd\ne', 'a\nB\nc\nD\ne')
    expect(diffStats(rows)).toEqual({ add: 2, del: 2 })
  })

  it('新增内容全是新行（旧侧为空）', () => {
    const rows = diffLines('', 'x\ny')
    expect(diffStats(rows)).toEqual({ add: 2, del: 0 })
  })

  it('删除全部内容（新侧为空）', () => {
    const rows = diffLines('x\ny', '')
    expect(diffStats(rows)).toEqual({ add: 0, del: 2 })
  })
})

describe('numberRows：行号锚点', () => {
  it('给了锚点就从锚点起算，且 add 行的号只在新侧推进', () => {
    const rows = numberRows(
      [
        { t: 'ctx', text: 'a' },
        { t: 'del', text: 'b' },
        { t: 'add', text: 'B' },
      ],
      100,
    )
    expect(rows.map((r) => r.no)).toEqual([100, 101, 101])
  })

  it('没有锚点时从 1 起（渲染层据此知道行号是片段内的）', () => {
    const rows = numberRows([{ t: 'add', text: 'x' }])
    expect(rows[0]!.no).toBe(1)
  })
})

describe('foldRows：超长文本收敛', () => {
  /** 造 n 行，第 `at` 行是变动行。 */
  function build(n: number, at: number) {
    const oldLines: string[] = []
    const newLines: string[] = []
    for (let i = 0; i < n; i++) {
      oldLines.push(`line ${i}`)
      newLines.push(i === at ? `LINE ${i}` : `line ${i}`)
    }
    return diffLines(oldLines.join('\n'), newLines.join('\n'))
  }

  it('远处的大段上下文被折叠成一条 gap（并报出跳过了多少行）', () => {
    const rows = build(200, 100)
    const folded = foldRows(rows, 2)
    const gaps = folded.filter((r) => r.t === 'gap') as Array<{ t: 'gap'; skipped: number }>
    expect(gaps.length).toBeGreaterThan(0)
    const skipped = gaps.reduce((n, g) => n + g.skipped, 0)
    expect(skipped).toBeGreaterThan(180)
  })

  it('折叠后仍保留全部变动行（不能把手要读的红绿藏掉）', () => {
    const rows = build(200, 100)
    const folded = foldRows(rows, 2)
    const changes = folded.filter((r) => r.t === 'add' || r.t === 'del')
    expect(changes.length).toBe(2)
  })

  it('没有变动行时原样返回（不把纯上下文整段折没）', () => {
    const rows = diffLines('a\nb\nc', 'a\nb\nc')
    expect(foldRows(rows, 1)).toHaveLength(3)
  })

  it('短 diff 不产生 gap（几行就别叠省略号了）', () => {
    const rows = diffLines('a\nb', 'a\nB')
    expect(foldRows(rows, 3).some((r) => r.t === 'gap')).toBe(false)
  })
})
