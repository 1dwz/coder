import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import type { Row } from '@/features/thread/cut'
import { insertedDomId, insertedIds, newlyLanded } from './insertedLanding'

/**
 * 「运行中插入」消息落位后的位置线索（纯逻辑）。
 *
 * 守的真实缺陷（2026-10-30 操作者连报三次「插入了消息 但是前端看不到」）：
 * 后端与渲染都正常（实测：`input_inserted` 在事件流里、消息已落库、F5 后带徽标显示、
 * `/messages` 确实重拉了 2 次），出问题的是**消息落在视口上方**——
 * 实测三条插入分别距末尾 57 / 40 / 35 条，而用户盯着页面底部看流式输出。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return { id: p.id ?? seq++, session_id: 's1', created_at: '2026-10-30T00:00:00Z', ...p, role: p.role } as ChatMessage
}

function insertRow(id: number): Row {
  return { kind: 'inserted', msg: msg({ id, role: 'user', kind: 'input', content: `i${id}` }), key: `i-${id}` }
}
function userRow(id: number): Row {
  return { kind: 'user', msg: msg({ id, role: 'user', content: `u${id}` }), key: `u-${id}` }
}
function noticeRow(id: number): Row {
  return { kind: 'notice', msg: msg({ id, role: 'user', kind: 'background_task', content: `n${id}` }), key: `n-${id}` }
}
function assistantRow(id: number): Row {
  return {
    kind: 'assistant',
    msg: msg({ id, role: 'assistant', content: `a${id}` }),
    key: `a-${id}`,
    processText: false,
  }
}

describe('insertedIds：只认 inserted 行', () => {
  it('按行顺序取出插入消息的 id', () => {
    const rows = [userRow(1), insertRow(2), assistantRow(3), insertRow(4)]
    expect(insertedIds(rows)).toEqual([2, 4])
  })

  it('普通提问、后台回注、assistant 都不算', () => {
    // 反向对照：把这些也算进来，一进会话就会弹「已插入 N 条」——那是历史，不是刚发生的事
    const rows = [userRow(1), noticeRow(2), assistantRow(3)]
    expect(insertedIds(rows)).toEqual([])
  })

  it('空列表返回空', () => {
    expect(insertedIds([])).toEqual([])
  })
})

describe('newlyLanded：滚动提示的判据', () => {
  it('已知集合之外的插入消息才算新落地', () => {
    const known = new Set([1, 2])
    expect(newlyLanded(known, [insertRow(1), insertRow(2), insertRow(3)])).toEqual([3])
  })

  it('全部已知时不返回任何 id（避免每次重拉都重弹）', () => {
    const known = new Set([1, 2])
    expect(newlyLanded(known, [insertRow(1), insertRow(2)])).toEqual([])
  })

  it('批量落地时**保序**（提示里的 N 条与「定位到第一条」都依赖顺序）', () => {
    const known = new Set<number>()
    expect(newlyLanded(known, [insertRow(7), insertRow(9), insertRow(11)])).toEqual([7, 9, 11])
  })

  it('只认 inserted：同 id 的普通提问不算', () => {
    // 反向对照：按 id 盲比会把它当成「插入落地」而弹出误导提示
    const known = new Set<number>()
    expect(newlyLanded(known, [userRow(5), noticeRow(6)])).toEqual([])
  })

  it('不修改入参 known（合并由调用方决定）', () => {
    const known = new Set([1])
    const before = [...known]
    newlyLanded(known, [insertRow(1), insertRow(2)])
    expect([...known]).toEqual(before)
  })
})

describe('insertedDomId：滚动定位用的稳定 id', () => {
  it('按消息 id 生成，同一 id 稳定', () => {
    expect(insertedDomId(42)).toBe('ins-42')
    expect(insertedDomId(42)).toBe(insertedDomId(42))
  })

  it('不同消息不撞号', () => {
    // 撞号会让「定位」滚到错的那条消息上
    expect(insertedDomId(1)).not.toBe(insertedDomId(11))
  })
})
