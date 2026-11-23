import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'


beforeEach(() => {
  vi.resetModules()
})

afterEach(() => {
  vi.resetModules()
})

/** 重新加载模块：`lastSignaledRunId` 是模块内防重状态，会跨用例携带。 */
async function fresh() {
  return await import('./runEnd')
}

function harness() {
  const calls: string[] = []
  const bumped: number[] = []
  const sent: { status: string; title?: string | null; sessionId?: string | null; foreground: boolean }[] = []
  let sendResult = true
  return {
    calls,
    bumped,
    sent,
    setSendResult(v: boolean) {
      sendResult = v
    },
    opts: {
      sessionId: 'sid-1',
      runId: 'run-1',
      status: 'done',
      title: '修复登录',
      foreground: false,
      notifyOn: true,
      bump: () => {
        calls.push('bump')
        bumped.push(1)
      },
      send: (o: { status: string; title?: string | null; sessionId?: string | null; foreground: boolean }) => {
        calls.push('send')
        sent.push(o)
        return sendResult
      },
    },
  }
}

describe('signalRunEnd：一条 run 的两条信号', () => {
  it('后台 + 开关开：计数一次并发送（带状态、会话标题与 foreground）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: true, notified: true })
    expect(h.bumped).toHaveLength(1)
    expect(h.sent).toEqual([
      { status: 'done', title: '修复登录', sessionId: 'sid-1', foreground: false },
    ])
  })

  it('同一条 run 重复收尾只算一次（重连重放/重新订阅不得叠徽标、弹两次）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    signalRunEnd(h.opts)
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: false, notified: false })
    expect(signalRunEnd({ ...h.opts, status: 'error' })).toEqual({
      countUnseen: false,
      notified: false,
    })
    expect(h.bumped).toHaveLength(1)
    expect(h.sent).toHaveLength(1)
  })

  it('多条 run 并发收尾后，先结束的那条再次到达也不重复（不是只记最近一条）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    signalRunEnd(h.opts) // run-1
    signalRunEnd({ ...h.opts, runId: 'run-2', title: '另一个' })
    // 列表轮询可能再次看到 run-1 的终态：Set 仍记得它
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: false, notified: false })
    expect(h.bumped).toHaveLength(2)
    expect(h.sent).toHaveLength(2)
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
    expect(signalRunEnd({ ...h.opts, runId: 'run-0' })).toEqual({ countUnseen: true, notified: true })
    // 因此 run-1 现在已被淘汰；run-2 仍在（只淘汰最旧一条，没有清空）
    expect(signalRunEnd({ ...h.opts, runId: 'run-2' })).toEqual({ countUnseen: false, notified: false })
  })

  it('换了 run 就重新计（只记最近一条，内存有界）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    signalRunEnd(h.opts)
    signalRunEnd({ ...h.opts, runId: 'run-2', status: 'cancelled' })
    expect(h.bumped).toHaveLength(2)
    expect(h.sent.map((s) => s.status)).toEqual(['done', 'cancelled'])
  })

  it('前台结束：既不计数也不发送（人就盯着屏幕）', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    expect(signalRunEnd({ ...h.opts, foreground: true })).toEqual({
      countUnseen: false,
      notified: false,
    })
    expect(h.bumped).toHaveLength(0)
    expect(h.sent).toHaveLength(0)
  })

  it('通知关闭：徽标照记，但不发送', async () => {
    const { signalRunEnd } = await fresh()
    const off = harness()
    expect(signalRunEnd({ ...off.opts, notifyOn: false })).toEqual({
      countUnseen: true,
      notified: false,
    })
    expect(off.bumped).toHaveLength(1)
    expect(off.sent).toHaveLength(0)
  })

  it('先计数再发送：通知构造失败也不影响徽标', async () => {
    const { signalRunEnd } = await fresh()
    const h = harness()
    h.setSendResult(false)
    expect(signalRunEnd(h.opts)).toEqual({ countUnseen: true, notified: false })
    expect(h.calls).toEqual(['bump', 'send'])
    expect(h.bumped).toHaveLength(1)
  })
})

describe('signalRunAsk：提问阻塞时的提醒', () => {
  function askHarness() {
    const bumped: number[] = []
    const sent: { status: string; title?: string | null; sessionId?: string | null; foreground: boolean }[] = []
    return {
      bumped,
      sent,
      opts: {
        sessionId: 'sid-ask',
        runId: 'run-ask',
        callId: 'call-1',
        detail: '测试提问',
        foreground: false,
        notifyOn: true,
        bump: () => bumped.push(1),
        send: (o: { status: string; title?: string | null; sessionId?: string | null; foreground: boolean }) => {
          sent.push(o)
          return true
        },
      },
    }
  }

  it('后台 + 开关开 → 计数并发送「需要你作答」', async () => {
    const { signalRunAsk } = await fresh()
    const h = askHarness()
    expect(signalRunAsk(h.opts)).toEqual({ countUnseen: true, notified: true })
    expect(h.bumped).toHaveLength(1)
    expect(h.sent).toEqual([
      { status: 'ask', title: '测试提问', sessionId: 'sid-ask', foreground: false },
    ])
  })

  it('前台不打扰（卡片就在眼前）', async () => {
    const { signalRunAsk } = await fresh()
    const h = askHarness()
    expect(signalRunAsk({ ...h.opts, foreground: true })).toEqual({
      countUnseen: false,
      notified: false,
    })
    expect(h.bumped).toHaveLength(0)
    expect(h.sent).toHaveLength(0)
  })

  it('同一 run+call 只提醒一次；同一 run 的另一个提问仍要提醒', async () => {
    const { signalRunAsk } = await fresh()
    const h = askHarness()
    signalRunAsk(h.opts)
    signalRunAsk(h.opts)
    signalRunAsk({ ...h.opts, callId: 'call-2' })
    expect(h.bumped).toHaveLength(2)
    expect(h.sent).toHaveLength(2)
  })

  it('signalRunAskNow：后台提问按会话记圆点（真实接线，不再是注入桩）', async () => {
    const { signalRunAskNow } = await fresh()
    // `vi.resetModules()` 后动态取 store：与 runEnd 内部拿到的是**同一个新实例**
    const { useUnseen } = await import('@/state/unseen')
    useUnseen.setState({ count: 0, bySession: {} })
    localStorage.removeItem('coder:notifyDesktop')
    const orig = document.hasFocus
    document.hasFocus = () => false
    try {
      signalRunAskNow('sid-x', 'run-x', 'call-x', '测试提问')
    } finally {
      document.hasFocus = orig
    }
    expect(useUnseen.getState().count).toBe(1)
    expect(useUnseen.getState().bySession).toEqual({ 'sid-x': 1 })
  })

  it('与收尾互不挤掉：先提问后跑完，两条信号都要发', async () => {
    const { signalRunAsk, signalRunEnd } = await fresh()
    const h = askHarness()
    signalRunAsk(h.opts)
    const end = signalRunEnd({
      sessionId: 'sid-ask',
      runId: 'run-ask',
      status: 'done',
      title: '会话',
      foreground: false,
      notifyOn: true,
      bump: h.opts.bump,
      send: h.opts.send,
    })
    expect(end).toEqual({ countUnseen: true, notified: true })
    expect(h.bumped).toHaveLength(2)
    expect(h.sent.map((s) => s.status)).toEqual(['ask', 'done'])
  })
})

