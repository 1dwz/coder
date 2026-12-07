import { describe, expect, it } from 'vitest'

import {
  READ_ONLY_COLLAPSE_MIN,
  READ_ONLY_VIEWS,
  collapseDecision,
  isReadOnlyView,
  splitReadOnlyRuns,
  summarizeRun,
  type ToolProbe,
} from './toolGroup'

/**
 * 只读折叠判据（纯函数）。
 *
 * 反向对照（改坏 → 本文件红）：
 * ① 把 `write_file` 加进 `READ_ONLY_VIEWS` → 「写工具不算只读」那条红；
 * ② 把 `collapseDecision` 的第一条（失败不许折）删掉 → 「有失败必须展开」红；
 * ③ 把 `latched` 分支删掉 → 「锁存后新来的进行中仍保持折叠」红；
 * ④ 把 `summarizeRun` 的动词换成写死的表 → 「动词取自展示器」红（它会与 fs.ts 漂移）。
 */

function probe(over: Partial<ToolProbe> = {}): ToolProbe {
  return { view: 'read_file', args: { path: 'a.ts' }, result: '{"ok":true,"output":"x"}', ...over }
}

describe('只读集合', () => {
  it('只收读文件 / 列目录 / 搜代码三个展示器键', () => {
    expect([...READ_ONLY_VIEWS]).toEqual(['read_file', 'list_dir', 'search_code'])
  })

  it('写工具、命令、MCP 都不算只读（折叠它们等于把「做了什么」藏起来）', () => {
    for (const view of ['write_file', 'edit_file', 'run_command', 'mcp__web__search', 'finish_task']) {
      expect(isReadOnlyView(view), `${view} 被误判成只读`).toBe(false)
    }
  })

  it('没有声明 view 的一律不算只读（缺席 = 猜，猜错方向会把有副作用的行折走）', () => {
    expect(isReadOnlyView(undefined)).toBe(false)
    expect(isReadOnlyView('')).toBe(false)
  })
})

describe('切段', () => {
  it('按「连续只读」切，顺序与条目一个不丢', () => {
    const items = [
      probe(),
      probe({ view: 'search_code' }),
      probe({ view: 'edit_file' }),
      probe({ view: 'list_dir' }),
    ]
    const parts = splitReadOnlyRuns(items)
    expect(parts.map((p) => p.readonly)).toEqual([true, false, true])
    expect(parts.map((p) => p.items.length)).toEqual([2, 1, 1])
    expect(parts.flatMap((p) => p.items)).toEqual(items)
  })

  it('空输入不产段', () => {
    expect(splitReadOnlyRuns([])).toEqual([])
  })

  it('一条都不只读时只有一个非只读段', () => {
    const parts = splitReadOnlyRuns([probe({ view: 'run_command' }), probe({ view: 'edit_file' })])
    expect(parts).toHaveLength(1)
    expect(parts[0]!.readonly).toBe(false)
  })
})

describe('摘要', () => {
  it('动词取自展示器（不另立「工具 → 中文」表）', () => {
    const s = summarizeRun([
      probe(),
      probe(),
      probe({ view: 'search_code' }),
      probe({ view: 'list_dir' }),
    ])
    expect(s.total).toBe(4)
    expect(s.text).toBe('读取 2 · 搜索 1 · 列目录 1')
    expect(s.failed).toBe(0)
    expect(s.running).toBe(false)
  })

  it('后端信封 ok:false 记为失败（走 present 的唯一判据，不自己解析一遍）', () => {
    const s = summarizeRun([probe(), probe({ result: '{"ok":false,"output":"ENOENT"}' })])
    expect(s.failed).toBe(1)
  })

  it('事件层已判定的失败（live 的 status=error）也计入', () => {
    expect(summarizeRun([probe({ failed: true })]).failed).toBe(1)
  })

  it('任一条在跑就算进行中', () => {
    expect(summarizeRun([probe(), probe({ running: true })]).running).toBe(true)
  })
})

describe('折叠决策', () => {
  const done = (n: number) => summarizeRun(Array.from({ length: n }, () => probe()))

  it('条数不够不折（折 1–3 条只让人多点一次）', () => {
    for (let n = 1; n < READ_ONLY_COLLAPSE_MIN; n += 1) {
      expect(collapseDecision(done(n), false)).toBe('expanded')
    }
    expect(collapseDecision(done(READ_ONLY_COLLAPSE_MIN), false)).toBe('collapsed')
  })

  it('有失败必须展开，且压过锁存（失败行是用户必须看见的东西）', () => {
    const failed = summarizeRun([
      probe(),
      probe(),
      probe(),
      probe({ result: '{"ok":false,"output":"ENOENT"}' }),
    ])
    expect(collapseDecision(failed, false)).toBe('expanded')
    expect(collapseDecision(failed, true)).toBe('expanded')
  })

  it('首次定型前不折（还在跑时把行收走，用户会以为任务卡住了）', () => {
    const running = summarizeRun([probe(), probe(), probe(), probe({ running: true })])
    expect(collapseDecision(running, false)).toBe('expanded')
  })

  it('锁存后新来的进行中仍保持折叠（否则屏幕会随每条新调用来回跳）', () => {
    const running = summarizeRun([probe(), probe(), probe(), probe({ running: true })])
    expect(collapseDecision(running, true)).toBe('collapsed')
  })
})

/**
 * 「没有结果」与「正在跑」必须分成两档。
 *
 * `ToolProbe.result === undefined` 只说明「这次调用没有结果」（被中断、或 live 层里
 * 工具已结束但结果还没到），而 `running` 才是「此刻真有人在等它」。合成一档的后果是
 * 只读段头对一段永远不会有结果的调用写「进行中」，或者（另一头）当成全部成功的 `ok`。
 *
 * 反向对照：
 * - 删掉 `summarizeRun` 里 `else if (it.result === undefined) interrupted += 1`
 *   → 第一条红（interrupted 变 0）；
 * - 删掉 `collapseDecision` 里 `if (s.interrupted > 0) return 'expanded'` → 第二条红。
 */
describe('中断与进行中分家', () => {
  const readonly = (n: number, result?: string) => ({
    view: 'read_file',
    args: { path: `a${n}.rs` },
    result,
  })

  it('有 view、无结果、没人等在等 = 中断（不是进行中）', () => {
    const s = summarizeRun([readonly(1), readonly(2), readonly(3), readonly(4)])
    expect(s.running).toBe(false)
    expect(s.interrupted).toBe(4)
  })

  it('段内有中断就不折叠（折了等于把四条没有结果的调用藏掉）', () => {
    const s = summarizeRun([readonly(1), readonly(2), readonly(3), readonly(4)])
    expect(collapseDecision(s, false)).toBe('expanded')
  })

  it('running 仍是独立一档：有人等它时才叫进行中', () => {
    const s = summarizeRun([{ ...readonly(1), running: true }, readonly(2), readonly(3), readonly(4)])
    expect(s.running).toBe(true)
    expect(s.interrupted).toBe(3)
  })
})
