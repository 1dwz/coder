import { describe, expect, it } from 'vitest'

import type { SessionRow } from '@/api/types'
import { groupByWorkspace, normalizeWorkspace, recentWorkspaces, shortTime } from './workspaceModel'

/**
 * 工作区纯视图模型。
 *
 * 为什么这些用例值得写：侧栏与新建会话弹窗现在**共用**这一份判据（`groupByWorkspace`
 * 决定分组与短名、`recentWorkspaces` 决定弹窗里的顺序）。判据一旦分叉，症状是
 * 「侧栏里叫 rust/coder、弹窗里叫 D:\…\rust\coder」——两处对同一个工作区给出不同
 * 答案，而没有任何测试会变红。这里钉住三件最容易漂的事：
 * 1. 归一的三个维度（正反斜杠 / 大小写 / 尾斜杠）；
 * 2. 「最近」的排序键是**组内最新会话时间**，不是目录名、不是置顶；
 * 3. 无会话的置顶工作区排在最后（它的「最近使用」无从谈起，不该压过正在用的目录）。
 */

function row(over: Partial<SessionRow>): SessionRow {
  return {
    id: 'id-1',
    cwd: 'C:\\ws\\a',
    cwd_exists: true,
    title: 't',
    created_at: '2026-10-26T10:00:00+08:00',
    updated_at: '2026-10-26T10:00:00+08:00',
    ...over,
  }
}

describe('normalizeWorkspace', () => {
  it('正反斜杠、大小写、尾斜杠归一到同一个 key', () => {
    const a = normalizeWorkspace('D:\\Ws\\A')
    expect(normalizeWorkspace('d:/ws/a/')).toBe(a)
    expect(normalizeWorkspace('D:\\Ws\\A\\\\')).toBe(a)
    expect(normalizeWorkspace('')).toBe('')
  })
})

describe('groupByWorkspace', () => {
  it('同一目录的多种写法归成一组，会话按更新时间倒序', () => {
    const groups = groupByWorkspace(
      [
        row({ id: '1', cwd: 'D:\\Ws\\A', updated_at: '2026-10-26T10:00:00+08:00' }),
        row({ id: '2', cwd: 'd:/ws/a/', updated_at: '2026-10-27T10:00:00+08:00' }),
      ],
      [],
      [],
    )
    expect(groups).toHaveLength(1)
    expect(groups[0]?.sessions.map((s) => s.id)).toEqual(['2', '1'])
  })

  it('同名目录补最短可区分后缀（`rust/coder` 而不是两个 `coder`）', () => {
    const groups = groupByWorkspace(
      [row({ id: '1', cwd: 'D:\\rust\\coder' }), row({ id: '2', cwd: 'D:\\go\\coder' })],
      [],
      [],
    )
    expect(groups.map((g) => g.label).sort()).toEqual(['go/coder', 'rust/coder'])
  })

  it('别名优先于目录名；未设别名的组不受影响', () => {
    const groups = groupByWorkspace(
      [row({ id: '1', cwd: 'C:\\ws\\a' }), row({ id: '2', cwd: 'D:\\ws\\b' })],
      [{ cwd: 'c:/WS/a/', name: '我的工作区' }],
      [],
    )
    const byCwd = new Map(groups.map((g) => [g.cwd, g.label]))
    expect(byCwd.get('C:\\ws\\a')).toBe('我的工作区')
    expect(byCwd.get('D:\\ws\\b')).toBe('b')
  })

  it('无会话的置顶工作区也常驻，并排在非置顶之前', () => {
    const groups = groupByWorkspace([row({ id: '1', cwd: 'C:\\ws\\a' })], [], ['D:\\ws\\empty'])
    expect(groups[0]?.cwd).toBe('D:\\ws\\empty')
    expect(groups[0]?.pinned).toBe(true)
    expect(groups[0]?.sessions).toEqual([])
  })

  it('子代理会话不进侧栏（但工作区组本身照常因为父会话在）', () => {
    // 子代理跑在独立会话里，那个会话由父会话右栏的「子代理」块呈现；侧栏只列顶层会话，
    // 否则用户会看到一堆「子代理 · 改个 bug」之类他自己没建过的条目。
    //
    // 为什么过滤在这里而不是后端：列表本身必须带回子会话（点开它时 cwd 与存在性读数
    // 靠它），取舍只是**呈现**决定。
    // 反向对照：删掉 `groupByWorkspace` 里的 `if (r.parent_session_id) continue`
    // → 本用例红（组里会多出 sub 那条）。
    const groups = groupByWorkspace(
      [
        row({ id: 'main', cwd: 'D:\\ws\\a' }),
        row({ id: 'sub', cwd: 'D:\\ws\\a', parent_session_id: 'main' }),
      ],
      [],
      [],
    )
    expect(groups).toHaveLength(1)
    expect(groups[0]?.sessions.map((s) => s.id)).toEqual(['main'])
    // 反证：只有子会话的工作区**不会**凭空多出一个空组（那是「只剩子代理」时的形态）
    const onlyChild = groupByWorkspace(
      [row({ id: 'sub2', cwd: 'D:\\ws\\b', parent_session_id: 'gone' })],
      [],
      [],
    )
    expect(onlyChild).toHaveLength(0)
  })
})

describe('recentWorkspaces（弹窗候选）', () => {
  it('按组内最新会话时间倒序，且带 count / lastUsed / 短名', () => {
    const groups = groupByWorkspace(
      [
        row({ id: '1', cwd: 'D:\\ws\\old', updated_at: '2026-10-01T10:00:00+08:00' }),
        row({ id: '2', cwd: 'D:\\ws\\new', updated_at: '2026-10-27T10:00:00+08:00' }),
        row({ id: '3', cwd: 'D:\\ws\\new', updated_at: '2026-10-20T10:00:00+08:00' }),
      ],
      [],
      [],
    )
    const recent = recentWorkspaces(groups)
    expect(recent.map((r) => r.label)).toEqual(['new', 'old'])
    expect(recent[0]?.count).toBe(2)
    expect(recent[0]?.lastUsed).toBe('2026-10-27T10:00:00+08:00')
    expect(recent[1]?.count).toBe(1)
  })

  it('无会话的置顶工作区排在最后，lastUsed 为空串（不拿置顶时间凑）', () => {
    // 判据不是「置顶优先」：弹窗要回答「我刚才在哪个目录」，置顶只用一个 ★ 标出来。
    const groups = groupByWorkspace(
      [row({ id: '1', cwd: 'D:\\ws\\used', updated_at: '2026-10-01T10:00:00+08:00' })],
      [],
      ['D:\\ws\\pinned-empty'],
    )
    const recent = recentWorkspaces(groups)
    expect(recent.map((r) => r.label)).toEqual(['used', 'pinned-empty'])
    expect(recent[1]?.lastUsed).toBe('')
    expect(recent[1]?.pinned).toBe(true)
  })

  it('limit 生效（弹窗高度不随历史增长）', () => {
    const rows = Array.from({ length: 12 }, (_, i) =>
      row({ id: `s${i}`, cwd: `D:\\ws\\w${i}`, updated_at: `2026-10-${String(i + 1).padStart(2, '0')}T10:00:00+08:00` }),
    )
    const groups = groupByWorkspace(rows, [], [])
    expect(groups).toHaveLength(12)
    expect(recentWorkspaces(groups, 8)).toHaveLength(8)
    // 取的是**最新的 8 个**，不是前 8 个
    expect(recentWorkspaces(groups, 8)[0]?.label).toBe('w11')
  })

  it('时间相同（或都没有）时按名字定序，避免每次渲染顺序抖动', () => {
    const groups = groupByWorkspace(
      [row({ id: '1', cwd: 'D:\\ws\\b' }), row({ id: '2', cwd: 'D:\\ws\\a' })],
      [],
      ['D:\\ws\\c'],
    )
    const recent = recentWorkspaces(groups)
    // a / b 的 updated_at 相同（都是 2026-10-26T10:00），按 label 定序
    expect(recent.slice(0, 2).map((r) => r.label)).toEqual(['a', 'b'])
  })
})

describe('shortTime', () => {
  it('今天 HH:MM，同年 MM-DD，跨年 YYYY-MM-DD', () => {
    const now = Date.parse('2026-10-27T12:00:00+08:00')
    expect(shortTime('2026-10-27T04:05:00+08:00', now)).toBe('04:05')
    expect(shortTime('2026-10-26T23:59:00+08:00', now)).toBe('10-26')
    expect(shortTime('2025-12-31T23:59:00+08:00', now)).toBe('2025-12-31')
    // 解析不了返回空串（不冒充「刚刚」）
    expect(shortTime('not-a-date', now)).toBe('')
  })
})
