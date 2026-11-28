/**
 * `team_wait_tasks` 的折叠行读数：**等待本身必须可见**。
 *
 * 为什么单独钉它：队长在这个工具上阻塞最长 600s，期间它自己的 run 没有任何事件可发。
 * 旧版折叠行只有一个「等待」二字，用户盯着一片空白，分不清成员是活着、卡住了，
 * 还是早就做完了在等超时（2026-11-28 操作者报「结果都出来了还在等」）。
 *
 * 反向对照：把 `stats` 里的 `已等 Ns` 删掉 → 「已等」断言红；
 * 把 `state` 的超时档改成 `tone:'fail'` → 「超时不是失败」断言红。
 */
import { describe, expect, it } from 'vitest'

import { teamWaitView } from './protocol'

describe('team_wait_tasks 展示器', () => {
  it('超时：给出已等秒数与在跑数，且不谎报失败', () => {
    const r = teamWaitView(
      { timeout_secs: 120 },
      JSON.stringify({ ok: true, timed_out: true, tasks: [], pending: 2, elapsed_secs: 120 }),
    )
    expect(r.verb).toBe('等成员')
    expect(r.stats[0]!.text).toBe('等了 120s')
    expect(r.stats[1]!.text).toBe('2 项在跑')
    expect(r.state?.label).toBe('超时')
    // 超时不是失败：胶囊不能是 fail，左侧语义条也不能亮红档
    expect(r.state?.tone).not.toBe('fail')
    expect(r.sev ?? 0).toBe(0)
    expect(r.body.kind).toBe('text')
  })

  it('有结果：列出每项任务与成员，读数给「已等」而不是「等了」', () => {
    const r = teamWaitView(
      {},
      JSON.stringify({
        ok: true,
        timed_out: false,
        pending: 1,
        elapsed_secs: 8,
        tasks: [{ id: 'tt-1', member: 'worker', status: 'completed', result: '做完了' }],
      }),
    )
    expect(r.stats[0]!.text).toBe('已等 8s')
    expect(r.stats[1]!.text).toBe('1 项在跑')
    expect(r.state?.label).toBe('有结果')
    if (r.body.kind === 'text') {
      expect(r.body.text).toContain('tt-1')
      expect(r.body.text).toContain('worker')
      expect(r.body.text).toContain('completed')
    }
  })

  it('用户点停止：说「任务未受影响」，不报错', () => {
    const r = teamWaitView({}, JSON.stringify({ ok: true, cancelled: true, tasks: [] }))
    expect(r.target).toContain('任务未受影响')
    expect(r.state?.tone).not.toBe('fail')
  })

  it('结果缺失（还在跑）：不编造读数', () => {
    const r = teamWaitView({}, undefined)
    expect(r.stats[0]!.text).toBe('')
    expect(r.stats[1]!.text).toBe('')
    // 没有结果时不能假装成功或失败——胶囊给 ok（这次调用本身没报错）
    expect(r.state?.tone).not.toBe('fail')
  })
})
