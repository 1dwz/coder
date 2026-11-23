import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { cut } from '@/features/thread/cut'

/**
 * 目标相关的两条宿主消息必须走 `notice`（折叠卡），不是用户气泡。
 *
 * 反向对照：从 `cut.ts` 的 notice 分支里删掉 `goal_continuation` / `goal_objective`
 * → 它们落到 `kind === 'user'` 兜底，本用例红。
 */
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    id: p.id ?? 1,
    session_id: 's1',
    created_at: '2026-11-22T00:00:00Z',
    ...p,
    role: p.role,
  } as ChatMessage
}

describe('目标宿主消息的分流', () => {
  it('续跑提示与目标更新提示都走 notice', () => {
    const rows = cut([
      msg({ id: 1, role: 'user', kind: 'goal_continuation', content: '[目标续跑] 继续推进当前目标。' }),
      msg({ id: 2, role: 'user', kind: 'goal_objective', content: 'The active goal objective was edited by the user.' }),
      msg({ id: 3, role: 'user', content: '用户自己说的话' }),
    ])
    expect(rows.map((r) => r.kind)).toEqual(['notice', 'notice', 'user'])
  })
})
