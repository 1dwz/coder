import { describe, expect, it } from 'vitest'

import {
  editFileView,
  editsOf,
  listDirView,
  parseAnchors,
  parseEntries,
  parseRangeHeader,
  readFileView,
  writeFileView,
} from './fs'

/**
 * 文件类展示器的回归用例。
 *
 * 每条都钉**一个会静默出错的行为**：展示器错不会抛，只会让用户看到一行「看着像、其实不对」
 * 的卡片——那是最难被发现的一类。
 */

describe('parseRangeHeader：read_file 首行元信息', () => {
  it('行范围 + 总行数', () => {
    expect(parseRangeHeader('[行 1840-1935，全文共 1999 行；行号仅供定位]')).toEqual({
      start: 1840,
      end: 1935,
      total: 1999,
    })
  })

  it('没给 end_line（开放区间）', () => {
    expect(parseRangeHeader('[行 100-，全文共 12345 字节但未读到末尾；…]')).toEqual({
      start: 100,
      end: undefined,
      totalBytes: 12345,
    })
  })

  it('不是元信息行 → null（不猜行号）', () => {
    // 猜错行号比不显示更糟：用户会拿着错行号去 edit_file，然后匹配不到
    expect(parseRangeHeader('fn main() {')).toBeNull()
    expect(parseRangeHeader('')).toBeNull()
  })
})

describe('readFileView', () => {
  const result = JSON.stringify({
    ok: true,
    output: '[行 10-12，全文共 50 行；行号仅供定位]\n   10\tfn a() {\n   11\t    b();\n   12\t}',
    duration_ms: 2,
    encoding: 'utf-8',
  })

  it('首行元信息提到折叠态，正文按行号拆开', () => {
    const v = readFileView({ path: 'crates/app/src/agent/mod.rs' }, result)
    expect(v.verb).toBe('读取')
    expect(v.target).toBe('mod.rs')
    expect(v.detail).toBe('crates/app/src/agent/')
    // 没给 `start_line`：不编「读 1–末」（那会让人以为模型指定了范围），
    // 而结果首行确实写了范围，所以读法仍以后端回的执行读数为准。
    expect(v.targetRange).toBeUndefined()
    expect(v.stats.map((s) => s.text)).toEqual(['读 10–12 行', '共 50 行'])
    expect(v.body.kind).toBe('code')
    if (v.body.kind === 'code') {
      expect(v.body.lines).toEqual([
        { no: 10, text: 'fn a() {' },
        { no: 11, text: '    b();' },
        { no: 12, text: '}' },
      ])
    }
  })

  /**
   * 行范围后缀从**参数**取；读法**优先用后端回的实际执行范围**。
   *
   * 两条来源各有不可替代的地方：结果首行的元信息才是「真的读到了哪几行」
   * （参数里的 `end_line` 可能超出文件末尾，后端会截），而参数是唯一能给出
   * 「未指定末行」这个**意图**的地方（此时后端首行写的是 `行 120-`，要靠参数才知道）。
   *
   * 反向对照：把 `readRange` 的调用删掉（只用结果元信息）→ `:120-` 那一档变红。
   */
  it('行范围后缀三档：都绗 / 只给起点 / 全篇', () => {
    const both = readFileView({ path: 'a.rs', start_line: 100, end_line: 200 }, result)
    expect(both.targetRange).toBe(':100-200')
    expect(both.stats[0]?.role).toBe('range')

    const open = readFileView({ path: 'a.rs', start_line: 120 }, result)
    expect(open.targetRange).toBe(':120-')

    // 全篇读取：无后缀，且后端也没给元信息时第一格空着（格位仍在）
    const all = readFileView({ path: 'a.rs' }, JSON.stringify({ ok: true, output: 'a\nb' }))
    expect(all.targetRange).toBeUndefined()
    expect(all.stats[0]?.text).toBe('')
    expect(all.stats[1]?.text).toBe('2 行')
  })

  /**
   * 没读到末尾时**不得说成「读至末」**。
   *
   * 首行只有 `行 100-`（没有末行号）= 后端自己声明「没读到末尾」；旧实现把它写成
   * 「读 100–末 行」，用户与模型都据此认为内容已经完整，而实际后面还有（2026-12 审查 P3）。
   *
   * 反向对照：把 `end !== undefined` 那一段改回 `读 ${meta.start}–末 行` → 本条红。
   */
  it('未读到末尾时说清未完，并把总量按字节报出', () => {
    const partial = JSON.stringify({
      ok: true,
      output: '[行 100-，全文共 12345 字节但未读到末尾；行号仅供定位]\n   100\tabc',
    })
    const v = readFileView({ path: 'a.rs', start_line: 100 }, partial)
    expect(v.stats[0]?.text).toBe('读 100 起（未读到末尾）')
    expect(v.stats[1]?.text).toBe('共 12345 字节')
  })

  it('元信息首行不得留在代码视图里（否则会渲染成一行假代码）', () => {
    const v = readFileView({ path: 'x.rs' }, result)
    if (v.body.kind === 'code') {
      expect(v.body.lines.some((l) => l.text.includes('全文共'))).toBe(false)
    }
  })

  it('正文含 tab 时不截断内容（只剥行号前缀）', () => {
    const r = JSON.stringify({ ok: true, output: '[行 1-1，全文共 9 行]\n    1\ta\tb\tc' })
    const v = readFileView({ path: 'x' }, r)
    if (v.body.kind === 'code') expect(v.body.lines[0]).toEqual({ no: 1, text: 'a\tb\tc' })
  })

  // 已删：`缺 path 不抛，也不产出空 target 之外的怪东西`（只断言 `.not.toThrow()`，
  // 而 `readFileView` 没有任何可抛分支）。「非字符串参数与缺字段」的真实解析路径由
  // `toolview/index.test.ts::null/undefined 参数被跳过（不显示一堆空行）` 覆盖。
})

describe('writeFileView：不假装是 diff', () => {
  it('动词是「写入」，不是「新建」或「覆盖」（结果里推不出来）', () => {
    // 这条守的是一个事实边界：`已写入 <path>（N 字节）` 里没有「新建/覆盖」的信息。
    // 编一个出来就是假信息，而用户会据此判断「我的原文件还在吗」。
    const v = writeFileView({ path: 'a/b.ts', content: 'x\ny\n' }, JSON.stringify({ ok: true, output: '已写入 a/b.ts（4 字节）' }))
    expect(v.verb).toBe('写入')
    expect(v.verb).not.toBe('新建')
    expect(v.verb).not.toBe('覆盖')
  })

  it('末尾换行不多算一行', () => {
    const v = writeFileView({ path: 'a', content: 'x\ny\n' }, undefined)
    expect(v.stats[0]!.text).toBe('2 行')
    expect(v.stats[1]!.text).toBe('共 2 行')
  })

  it('空内容算 0 行', () => {
    const v = writeFileView({ path: 'a', content: '' }, undefined)
    expect(v.stats[0]!.text).toBe('0 行')
  })
})

describe('editsOf：三种参数形态', () => {
  it('旧式 old_string / new_string', () => {
    expect(editsOf({ path: 'a', old_string: 'x', new_string: 'y' })).toEqual([
      { path: 'a', edits: [{ old: 'x', new: 'y' }] },
    ])
  })

  it('批量 edits[]', () => {
    const r = editsOf({ path: 'a', edits: [{ oldText: 'x', newText: 'y' }, { oldText: 'p', newText: 'q' }] })
    expect(r[0]!.edits).toHaveLength(2)
  })

  it('多文件 files[]', () => {
    const r = editsOf({ files: [{ path: 'a', edits: [{ oldText: 'x', newText: 'y' }] }, { path: 'b', edits: [{ oldText: 'm', newText: 'n' }] }] })
    expect(r.map((x) => x.path)).toEqual(['a', 'b'])
  })

  it('replace_all 的 old_string 也认（不是只看 edits）', () => {
    expect(editsOf({ path: 'a', old_string: 'z', new_string: 'w', replace_all: true })[0]!.edits).toEqual([
      { old: 'z', new: 'w' },
    ])
  })

  it('只有 path 时返回空（后端会报「缺少 edits 或 old_string」）', () => {
    expect(editsOf({ path: 'a' })).toEqual([])
  })
})

describe('parseAnchors：从结果抽行号', () => {
  it('抽出全部 → line N', () => {
    const text = '✓ 已应用 2 个编辑\n── a.rs ──\n  ✓ edit #1 → line 10 (exact)\n  ✓ edit #2 → line 42 (fuzzy)'
    expect(parseAnchors(text)).toEqual([10, 42])
  })

  it('没有锚点时返回空数组', () => {
    expect(parseAnchors('✗ edit failed：1 个失败')).toEqual([])
  })
})

describe('editFileView：折叠读数与 diff 同源', () => {
  const result = JSON.stringify({
    ok: true,
    output: '✓ 已应用 1 个编辑\n── crates/app/src/agent/tests.rs ──\n  ✓ edit #1 → line 3175 (exact)',
    duration_ms: 1,
  })

  it('+N / −M 各占一槽且与逐行 diff 的计数完全一致', () => {
    // 这条是「两份判据必然漂移」的守卫：折叠态与展开体必须用同一个结果算。
    // 判据取展示器自报的 add/del 与其 stats 文案逐字相等——若有人改成「stats 里
    // 另算一遍」，这里立刻红。
    //
    // 2026-11-18 改口径：增与减**各占一个定宽槽**（`[+2] [−1]`），不再挤在同一格里
    // ——那样同一格内的两段文字取父级颜色，屏幕上是两个一样亮的数字（操作者要求
    // 「+3 绿、−3 红」）。槽位数不变（恒两格），所以对齐不受影响。
    const args = { path: 'crates/app/src/agent/tests.rs', old_string: 'a\nb\nc', new_string: 'a\nB\nc' }
    const v = editFileView(args, result)
    const b = v.body
    if (b.kind !== 'diff') throw new Error('应当是 diff')
    expect(v.stats[0]?.text).toBe(`+${b.add}`)
    expect(v.stats[0]?.tone).toBe('add')
    expect(v.stats[1]?.text).toBe(`−${b.del}`)
    expect(v.stats[1]?.tone).toBe('del')
    // 逐行数一遍展开体的红绿，必须与标题读数相等
    expect(b.add).toBe(b.rows.filter((r) => r.t === 'add').length)
    expect(b.del).toBe(b.rows.filter((r) => r.t === 'del').length)
    expect(b.add).toBe(1)
    expect(b.del).toBe(1)
  })

  it('路径拆成目录 + 文件名', () => {
    const v = editFileView({ path: 'crates/app/src/agent/tests.rs', old_string: 'a', new_string: 'b' }, result)
    expect(v.target).toBe('tests.rs')
    expect(v.detail).toBe('crates/app/src/agent/')
  })

  it('锚点来自结果（行号不是凭空从 1 起）', () => {
    const v = editFileView({ path: 'x', old_string: 'a', new_string: 'b' }, result)
    if (v.body.kind === 'diff') {
      expect(v.body.anchor).toBe(3175)
      expect(v.body.rows[0]!.no).toBe(3175)
    }
  })

  it('两格恒定是「增 / 删」，有编辑内容时处数不占槽', () => {
    // 参数里有两处、结果也说应用了两处：两格仍是增删（`+2` / `−2`），不是 `2 处`。
    // 为什么处数让位：两格是定宽的，给它就等于把增或删之一挤掉（操作者要的是
    // 「+3 绿、−3 红」两个数都能一眼看到）；处数只在**算不出增删**时才顶上。
    const twoApplied = JSON.stringify({ ok: true, output: '✓ 已应用 2 个编辑\n  ✓ edit #1 → line 1\n  ✓ edit #2 → line 9' })
    const v = editFileView(
      { path: 'x', edits: [{ oldText: 'a', newText: 'b' }, { oldText: 'c', newText: 'd' }] },
      twoApplied,
    )
    expect(v.stats[0]?.text).toBe('+2')
    expect(v.stats[1]?.text).toBe('−2')
    // 没有可算的增删时（参数里没有两侧原文），处数才占第一格
    const bare = editFileView({ path: 'x' }, twoApplied)
    expect(bare.stats[0]?.text).toBe('2 处')
    expect(bare.stats[1]?.text).toBe('')
  })

  it('没有任何编辑内容时标注出来（不显示一个空 diff）', () => {
    const v = editFileView({ path: 'x' }, result)
    // 参数里一处编辑都没有，但结果说应用了一处：增删算不出来，于是第一格退到
    // 处数（跟结果的落盘计数走）。「无编辑内容」只用于**两侧都没有**的情形。
    expect(v.stats[0]?.text).toBe('1 处')
    const bare = editFileView({ path: 'x' }, JSON.stringify({ ok: true }))
    expect(bare.stats[0]?.text).toBe('无编辑内容')
    expect(bare.stats[1]?.text).toBe('')
    if (v.body.kind === 'diff') expect(v.body.rows).toHaveLength(0)
  })

  it('失败档：增删读数仍报真实计数，而「失败」归左侧语义条与胶囊', () => {
    // 真实失败首行（`edit/mod.rs` 逐字）：一处都没应用成功。
    const failed = JSON.stringify({
      ok: false,
      error: '✗ edit failed：1 个失败，**磁盘未改动**（一处都没应用成功）\n  ✗ edit #1 — 未找到原文',
    })
    const v = editFileView({ path: 'x', old_string: 'a', new_string: 'b' }, failed)
    // 参数侧的两侧原文还在，所以增删照报（不是 `+0 −0`）；两格仍是「增 / 删」
    expect(v.stats[0]?.text).toBe('+1')
    expect(v.stats[1]?.text).toBe('−1')
    // 读数只有两格：旧版第三格的「失败」已归胶囊（`state`），否则会出现
    // 「胶囊写 ok、读数写失败」的自相矛盾
    expect(v.stats).toHaveLength(2)
    expect(v.stats.some((s) => s.text === '失败')).toBe(false)
  })

  it('失败结果不抛，仍产出可读视图', () => {
    const bad = JSON.stringify({ ok: false, error: 'edit #1 — 出现 3 次' })
    expect(() => editFileView({ path: 'x', old_string: 'a', new_string: 'b' }, bad)).not.toThrow()
  })
})

describe('parseEntries / listDirView', () => {
  const text = [
    '{"name":"ToolRow.tsx","type":"file","size":7585}',
    '{"name":"toolview","type":"dir","size":0}',
    '{"name":"hooks.ts","type":"link","target":"file","size":7700}',
    '—— 共见 3 项、已列出 3 项；继续看请用 path 指定子目录。',
  ].join('\n')

  it('三种 type 都认，说明行单独抽出来', () => {
    const { entries, note } = parseEntries(text)
    expect(entries.map((e) => e.type)).toEqual(['file', 'dir', 'link'])
    expect(note).toContain('共见 3 项')
  })

  it('坏 JSON 行跳过，不影响其它行', () => {
    const r = parseEntries('{"name":"a","type":"file","size":1}\n{坏行\n{"name":"b","type":"file","size":2}')
    expect(r.entries.map((e) => e.name)).toEqual(['a', 'b'])
  })

  it('折叠态报项数与目录数（两格各说一件事）', () => {
    const v = listDirView({ path: 'frontend/src/features/thread' }, JSON.stringify({ ok: true, output: text }))
    expect(v.target).toBe('thread')
    expect(v.detail).toBe('frontend/src/features/')
    expect(v.stats.map((s) => s.text)).toEqual(['3 项', '1 目录'])
  })

  it('空目录不崩', () => {
    expect(() => listDirView({ path: '.' }, JSON.stringify({ ok: true, output: '(空目录)' }))).not.toThrow()
  })
})
