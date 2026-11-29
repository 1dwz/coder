import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'


beforeEach(() => {
  vi.resetModules()
})

afterEach(() => {
  vi.resetModules()
})

/** 重新加载模块：去重集合是模块内状态，会跨用例携带。 */
async function fresh() {
  return await import('./runEnd')
}

function harness() {
  const calls: string[] = []
  const bumped: number[] = []
  return {
    calls,
    bumped,
    opts: {
      sessionId: 'sid-1',
      runId: 'run-1',
      foreground: false,
      bump: () => {
        calls.push('bump')
        bumped.push(1)
      },
    },
  }
}

describe('signalRunEnd：一条 run 的「没在看」信号', () => {
  it('后台：计数一次', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: true })
    expect(h.bumped).toHaveLength(1)
  })

  it('同一条 run 重复收尾只算一次（重连重放/重新订阅不得叠徽标）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    signalRunEnd(h.opts)
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: false })
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: false })
    expect(h.bumped).toHaveLength(1)
  })

  it('多条 run 并发收尾后，先结束的那条再次到达也不重复（不是只记最近一条）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    signalRunEnd(h.opts) // run-1
    signalRunEnd({ ...h.opts, runId: 'run-2' })
    // 列表轮询可能再次看到 run-1 的终态：Set 仍记得它
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: false })
    expect(h.bumped).toHaveLength(2)
  })

  /**
   * **有界性**：去重集合最多记 `MAX_SIGNALED`（64）条，超出淘汰最旧。
   *
   * 为什么必须有这条（2026-11-24 反向对照发现）：把淘汰逻辑整段删掉，12 条用例
   * **一条都不红**——这个 7x24 内存上界此前零覆盖。集合随进程寿命单调增长，
   * 长期运行必然涨上去，而症状只是「内存缓慢上升」，没有任何读数会提示。
   *
   * 判据：灌 64 条后再灌 1 条，**最早那条应被淘汰**（重新到达时又会计数）；
   * 第 64 条仍在（未被提前淘汰）。
   */
  it('去重集合有界：超过 64 条后最早的被淘汰（否则随进程寿命单调增长）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    for (let i = 0; i < 64; i++) signalRunEnd({ ...h.opts, runId: `run-${i}` })
    expect(h.bumped).toHaveLength(64)
    // 再灌一条：集合满 65 → 淘汰最旧的 run-0
    signalRunEnd({ ...h.opts, runId: 'run-64' })
    expect(h.bumped).toHaveLength(65)
    // run-0 已被淘汰 → 再次到达时重新计数（这次又把它加回去，于是淘汰下一条最旧的 run-1）
    expect(signalRunEnd({ ...h.opts, runId: 'run-0' })).toEqual({ countUnseen: true })
    // 因此 run-1 现在已被淘汰；run-2 仍在（只淘汰最旧一条，没有清空）
    expect(signalRunEnd({ ...h.opts, runId: 'run-2' })).toEqual({ countUnseen: false })
  })

  it('换了 run 就重新计', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    signalRunEnd(h.opts)
    signalRunEnd({ ...h.opts, runId: 'run-2' })
    expect(h.bumped).toHaveLength(2)
  })

  it('前台结束：不计数（人就盯着屏幕）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    expect(signalRunEnd({ ...h.opts, foreground: true })).toEqual({
      countUnseen: false,
    })
    expect(h.bumped).toHaveLength(0)
  })
})

describe('signalRunAsk：提问阻塞时的提醒', () => {
  function askHarness() {
    const bumped: number[] = []
    return {
      bumped,
      opts: {
        sessionId: 'sid-ask',
        runId: 'run-ask',
        callId: 'call-1',
        foreground: false,
        bump: () => bumped.push(1),
      },
    }
  }

  it('后台 → 计数一次', async () => {
    const { signalRunAsk } = await fresh()
    const h = askHarness()
    expect(signalRunAsk(h.opts)).toEqual({ countUnseen: true })
    expect(h.bumped).toHaveLength(1)
  })

  it('前台不打扰（卡片就在眼前）', async () => {
    const { signalRunAsk } = await fresh()
    const h = askHarness()
    expect(signalRunAsk({ ...h.opts, foreground: true })).toEqual({
      countUnseen: false,
    })
    expect(h.bumped).toHaveLength(0)
  })

  it('同一 run+call 只提醒一次；同一 run 的另一个提问仍要提醒', async () => {
    const { signalRunAsk } = await fresh()
    const h = askHarness()
    signalRunAsk(h.opts)
    signalRunAsk(h.opts)
    signalRunAsk({ ...h.opts, callId: 'call-2' })
    expect(h.bumped).toHaveLength(2)
  })

  it('signalRunAskNow：后台提问按会话记圆点（真实接线，不再是注入桩）', async () => {
    const { signalRunAskNow } = await fresh()
    // `vi.resetModules()` 后动态取 store：与 runEnd 内部拿到的是**同一个新实例**
    const { useUnseen } = await import('@/state/unseen')
    useUnseen.setState({ count: 0, bySession: {} })
    const orig = document.hasFocus
    document.hasFocus = () => false
    try {
      signalRunAskNow('sid-x', 'run-x', 'call-x')
    } finally {
      document.hasFocus = orig
    }
    expect(useUnseen.getState().count).toBe(1)
    expect(useUnseen.getState().bySession).toEqual({ 'sid-x': 1 })
  })

  it('与收尾互不挤掉：先提问后跑完，两条信号各自计数', async () => {
    const { signalRunAsk, signalRunEnd } = await fresh()
    const h = askHarness()
    signalRunAsk(h.opts)
    const end = signalRunEnd({
      sessionId: 'sid-ask',
      runId: 'run-ask',
      foreground: false,
      bump: h.opts.bump,
    })
    expect(end).toEqual({ countUnseen: true })
    expect(h.bumped).toHaveLength(2)
  })
})