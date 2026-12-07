import { readFileSync } from 'node:fs'
import { join } from 'node:path'

import { describe, expect, it } from 'vitest'

import type { SessionRow } from '@/api/types'
import { endedRuns, newPendingAsks, pendingAskTargets, snapshotSessions } from './runWatch'

// vitest 以 `frontend/` 为根运行
const ROOT = process.cwd()

function row(
  id: string,
  active: {
    id: string
    status: string
    pending_ask?: boolean
    pending_ask_text?: string
  } | null,
  title = `会话 ${id}`,
): SessionRow {
  return {
    id,
    cwd: '/ws',
    cwd_exists: true,
    title,
    created_at: '',
    updated_at: '',
    active_run: active ? { ...active } : null,
  }
}

describe('endedRuns：只认「见过 running、现在结束了」', () => {
  it('首帧只建基线：历史里已经是 done 的不得当成刚完成', () => {
    const prev = new Map()
    expect(endedRuns(prev, [row('a', { id: 'r1', status: 'done' })])).toEqual([])
  })

  it('running → 同 id 终态：带真实状态与会话标题', () => {
    const prev = snapshotSessions([row('a', { id: 'r1', status: 'running' }, '修复登录')])
    expect(endedRuns(prev, [row('a', { id: 'r1', status: 'error' }, '修复登录')])).toEqual([
      { sessionId: 'a', runId: 'r1', status: 'error', title: '修复登录' },
    ])
  })

  it('仍在 running：不提醒', () => {
    const prev = snapshotSessions([row('a', { id: 'r1', status: 'running' })])
    expect(endedRuns(prev, [row('a', { id: 'r1', status: 'running' })])).toEqual([])
  })

  it('active_run 消失：算结束，状态未知用 ended（正文回落到「已结束」）', () => {
    const prev = snapshotSessions([row('a', { id: 'r1', status: 'running' })])
    expect(endedRuns(prev, [row('a', null)])).toEqual([
      { sessionId: 'a', runId: 'r1', status: 'ended', title: '会话 a' },
    ])
  })

  it('运行中被换成另一条 run：旧的那条结束（新 run 继续跑）', () => {
    const prev = snapshotSessions([row('a', { id: 'r1', status: 'running' })])
    expect(endedRuns(prev, [row('a', { id: 'r2', status: 'running' })])).toEqual([
      { sessionId: 'a', runId: 'r1', status: 'ended', title: '会话 a' },
    ])
  })

  it('基线本来就是 done / 没有 active：之后变 done 也不提醒（不是这一次跑完的）', () => {
    const prev = snapshotSessions([
      row('a', { id: 'r1', status: 'done' }),
      row('b', null),
    ])
    expect(
      endedRuns(prev, [row('a', { id: 'r1', status: 'done' }), row('b', { id: 'r9', status: 'done' })]),
    ).toEqual([])
  })

  it('会话被删除：不提醒', () => {
    const prev = snapshotSessions([row('a', { id: 'r1', status: 'running' })])
    expect(endedRuns(prev, [])).toEqual([])
  })

  it('多个会话并发收尾：各算各的', () => {
    const prev = snapshotSessions([
      row('a', { id: 'r1', status: 'running' }),
      row('b', { id: 'r2', status: 'running' }),
      row('c', { id: 'r3', status: 'done' }),
    ])
    expect(
      endedRuns(prev, [
        row('a', { id: 'r1', status: 'done' }),
        row('b', { id: 'r2', status: 'running' }),
        row('c', { id: 'r3', status: 'done' }),
      ]),
    ).toEqual([{ sessionId: 'a', runId: 'r1', status: 'done', title: '会话 a' }])
  })
})

describe('newPendingAsks：别的会话里新挂起的提问', () => {
  it('false → true：报一次（带会话标题）；持续 true 不再报', () => {
    const prev = snapshotSessions([row('a', { id: 'r1', status: 'running' })])
    const next = [
      row(
        'a',
        { id: 'r1', status: 'running', pending_ask: true, pending_ask_text: '要发到哪个分支？' },
        '修登录',
      ),
    ]
    expect(newPendingAsks(prev, next, null)).toEqual([
      // 不再带 `detail`：提问正文由服务端从 AskRegistry 现读，客户端不转发副本
      { sessionId: 'a', runId: 'r1', title: '修登录' },
    ])
    // 下一轮仍是 true（人还没答）：不重复
    const now = snapshotSessions(next)
    expect(newPendingAsks(now, next, null)).toEqual([])
  })

  it('当前会话排除：它的提问由 live 的 cueAsk 负责（带问题正文）', () => {
    const prev = snapshotSessions([row('a', { id: 'r1', status: 'running' })])
    const next = [row('a', { id: 'r1', status: 'running', pending_ask: true })]
    expect(newPendingAsks(prev, next, 'a')).toEqual([])
  })

  it('首帧就挂着提问也报（陈旧不影响：没人回答就一直阻塞）', () => {
    expect(
      newPendingAsks(
        new Map(),
        [row('b', { id: 'r2', status: 'running', pending_ask: true, pending_ask_text: '用哪种鉴权？' })],
        null,
      ),
    ).toEqual([{ sessionId: 'b', runId: 'r2', title: '会话 b' }])
  })

  it('没有 active_run / 未设置 pending_ask：不报', () => {
    const prev = new Map()
    expect(newPendingAsks(prev, [row('a', null)], null)).toEqual([])
    expect(newPendingAsks(prev, [row('a', { id: 'r1', status: 'running' })], null)).toEqual([])
  })

  it('回答后 true → false → 新提问再次 true：重新报（新的一次阻塞）', () => {
    const asking = [row('a', { id: 'r1', status: 'running', pending_ask: true })]
    const asked = snapshotSessions(asking)
    expect(newPendingAsks(asked, asking, null)).toEqual([])
    // 回答后 pending 变 false
    const answered = [row('a', { id: 'r1', status: 'running' })]
    expect(newPendingAsks(snapshotSessions(asking), answered, null)).toEqual([])
    // 同一 run 的第二次提问
    expect(newPendingAsks(snapshotSessions(answered), asking, null)).toEqual([
      { sessionId: 'a', runId: 'r1', title: '会话 a' },
    ])
  })
})

describe('pendingAskTargets：离开前台时的补提醒', () => {
  it('当前会话也包含（提问出现时人在界面前，提醒被静默，切走要补）', () => {
    expect(
      pendingAskTargets([
        row(
          'a',
          { id: 'r1', status: 'running', pending_ask: true, pending_ask_text: '选哪个库？' },
          '会话 A',
        ),
        row('b', { id: 'r2', status: 'running' }),
      ]),
    ).toEqual([{ sessionId: 'a', runId: 'r1', title: '会话 A' }])
  })

  it('没有挂起提问时为空', () => {
    expect(pendingAskTargets([row('a', { id: 'r1', status: 'running' }), row('b', null)])).toEqual(
      [],
    )
  })
})

describe('snapshotSessions：压成最小读数', () => {
  it('保留标题与 active_run 的 id/status，丢掉其余字段', () => {
    const m = snapshotSessions([row('a', { id: 'r1', status: 'running' }, '标题 A')])
    expect(m.get('a')).toEqual({
      title: '标题 A',
      active: { id: 'r1', status: 'running' },
      pendingAsk: false,
    })
  })
})

describe('接线不变量（解析函数在、但没人挂上去时纯逻辑用例全绿）', () => {
  it('App 真的把会话列表交给监听（否则别的会话跑完永远不提醒）', () => {
    const src = readFileSync(join(ROOT, 'src/app/App.tsx'), 'utf8')
    expect(src).toContain('useRunEndWatch(sessions, sessionId)')
  })

  it('会话列表必须允许后台轮询（hidden 时停表 = 切走后永远收不到提醒）', () => {
    const src = readFileSync(join(ROOT, 'src/state/query.ts'), 'utf8')
    expect(src).toContain('refetchIntervalInBackground: true')
  })

  it('监听走与 finalize 同一套判据与去重，不得自己造一份', () => {
    const src = readFileSync(join(ROOT, 'src/live/runWatch.ts'), 'utf8')
        expect(src).toContain('signalRunEnd({')
    // 别处会话的提问：轮询发现 false→true 后走同一个提问信号（带会话标题）
    expect(src).toContain('newPendingAsks(before, sessions, currentSessionId)')
    expect(src).toContain('signalRunAskNow(')
    // 不再转交提问正文/会话标题副本：服务端自己从 AskRegistry 与库里读
    expect(src).not.toContain('a.detail')
    // 离开前台时补一次：提问可能早在用户还在界面前时就出现了（提醒被静默）
    expect(src).toContain("window.addEventListener('blur', onLeave)")
    expect(src).toContain('pendingAskTargets(rows)')
    // 非当前会话的提问不经过 cueAsk：轮询/离台**两条**路径都要补提问音
    expect(src.match(/playCue\(CUE\.ASK/g)).toHaveLength(2)
  })
})

/**
 * 一次离开前台只记一次未读。
 *
 * `blur` 与 `visibilitychange` 是同一件事的两个信号源，一次离开会两者都触发；而
 * `signaledAsks` 的去重只认 key 相等。旧实现把 `Date.now()` 拼进 leave 的 key，去重
 * 永不命中——同一条挂起提问被记**两次**未读，标题变成 `(2)`；三条挂起一次离开就是 `(6)`，
 * 而实际只有三条在等人（2026-12 审查 P2）。
 *
 * 反向对照：把 key 改回 `leave-${a.runId}-${Date.now()}` → 第一条红。
 */
describe('离开前台的未读去重', () => {
  it('leave 的 key 不掺时间戳', () => {
    const src = readFileSync(join(ROOT, 'src/live/runWatch.ts'), 'utf8')
    expect(src).not.toMatch(/leave-[^\n]*Date\.now\(\)/)
    expect(src).toContain('`leave-${a.runId}`')
  })
})
