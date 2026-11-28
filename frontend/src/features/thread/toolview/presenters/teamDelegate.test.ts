/**
 * `team_delegate_task` 的折叠行读数：**一次调用就是一段完整委派**。
 *
 * 为什么单独钉它：这个工具会阻塞到这一批成员全部结束（可能十几分钟），期间它自己的 run
 * 没有任何事件可发。折叠行必须回答三件事：派了几个、几个完成、等了多久——否则用户面对
 * 的就是一行「进行中」加一片空白。
 *
 * 反向对照：把 `stats[0]` 的完成进度删掉 → 「1/2 完成」断言红；
 * 把超时档改成 `tone:'fail'` → 「超时不是失败」断言红；
 * 把 `agentsOf` 里对 `tasks` 的解析删掉 → 成员条数与正文断言红。
 */
import { describe, expect, it } from 'vitest'

import { teamDelegateView } from './protocol'

describe('team_delegate_task 展示器', () => {
  it('结果就绪：给出完成进度、耗时与每位成员的流水', () => {
    const r = teamDelegateView(
      { tasks: [{ member: 'worker', task: 'A' }, { member: 'task-acceptance', task: 'B' }] },
      JSON.stringify({
        ok: true,
        timed_out: false,
        elapsed_secs: 42,
        pending: 0,
        tasks: [
          {
            id: 'tt-1',
            member: 'worker',
            status: 'completed',
            task: '实现登录页',
            result: '做完了',
            error: null,
            tools: [
              { tool: 'read_file', view: 'read_file', target: 'src/a.ts', state: 'ok', elapsed_ms: 8 },
            ],
          },
          {
            id: 'tt-2',
            member: 'task-acceptance',
            status: 'failed',
            task: '验收登录页',
            result: null,
            error: '发现 P0',
            tools: [],
          },
        ],
      }),
    )
    expect(r.verb).toBe('委派')
    expect(r.stats[0]!.text).toBe('1/2 完成')
    expect(r.stats[1]!.text).toBe('耗时 42s')
    // 有失败要如实亮红，而不是只说「完成 1 个」
    expect(r.state?.tone).toBe('fail')
    expect(r.sev).toBe(3)
    expect(r.body.kind).toBe('team')
    if (r.body.kind === 'team') {
      expect(r.body.agents).toHaveLength(2)
      expect(r.body.agents[0]!.tools[0]!.target).toBe('src/a.ts')
      expect(r.body.agents[1]!.error).toBe('发现 P0')
    }
  })

  it('超时：说「未齐」且不谎报失败', () => {
    const r = teamDelegateView(
      { member: 'worker', task: 'A' },
      JSON.stringify({
        ok: true,
        timed_out: true,
        pending: 1,
        elapsed_secs: 900,
        tasks: [{ id: 'tt-1', member: 'worker', status: 'running', task: 'A', result: null, error: null, tools: [] }],
      }),
    )
    expect(r.stats[1]!.text).toBe('等了 900s 未齐')
    expect(r.state?.label).toBe('超时')
    // 超时不是失败：胶囊不能 fail，左侧语义条也不亮红档
    expect(r.state?.tone).not.toBe('fail')
    expect(r.sev ?? 0).toBe(0)
  })

  it('用户点停止：说「已停止」，任务未受影响', () => {
    const r = teamDelegateView({}, JSON.stringify({ ok: true, cancelled: true, tasks: [] }))
    expect(r.state?.label).toBe('已停止')
    expect(r.state?.tone).not.toBe('fail')
  })

  it('结果还没到：按参数画骨架（已派出），不编造成绩', () => {
    const r = teamDelegateView(
      { tasks: [{ member: 'worker', task: 'A' }, { member: 'task-acceptance', task: 'B' }] },
      undefined,
    )
    expect(r.stats[0]!.text).toBe('0/2 完成')
    expect(r.stats[1]!.text).toBe('')
    expect(r.target).toContain('2 个成员')
    if (r.body.kind === 'team') {
      expect(r.body.agents.map((a) => a.member)).toEqual(['worker', 'task-acceptance'])
      expect(r.body.agents[0]!.status).toBe('running')
    }
  })

  it('一个都没派出去：如实给出拒收原因', () => {
    const r = teamDelegateView(
      { member: 'worker', task: 'A' },
      JSON.stringify({
        ok: false,
        error: '本会话的团队任务已达上限',
        rejected: [{ member: 'worker', error: '本会话的团队任务已达上限' }],
      }),
    )
    expect(r.target).toContain('被拒')
    if (r.body.kind === 'team') {
      expect(r.body.rejected?.[0]?.error).toContain('上限')
    }
  })
})