import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { ChatEvent } from '@/api/types'

/**
 * 回归：`ask_user_question` 卡片出现时响一次提问提示音（新树）。
 *
 * 触发点是 typed `block_start(block_type='tool', data.tool='ask_user_question')`——
 * 旧树的 `tool_start` 事件已被删除（一个事实只发一条事件），按旧事件名接线会永远不响。
 *
 * 三条必须分开验证（任一坏掉都只有真机上才听得出来）：
 * ① 首次出现要响；
 * ② 重放/重复投递不得再响（否则每次 F5 / 切回都响一遍）；
 * ③ 换了一条 run 后同一 call_id 不受旧去重影响（集合按 run 收敛，且有界）。
 */

const { playCue, readSoundEnabled, signalRunAskNow } = vi.hoisted(() => ({
  playCue: vi.fn(() => true),
  readSoundEnabled: vi.fn(() => true),
  signalRunAskNow: vi.fn(),
}))

vi.mock('@/app/sound', () => ({
  CUE: { DONE: 'done', ASK: 'ask' },
  playCue,
  readSoundEnabled,
}))

// 只验接线：信号本身的判据在 `live/runEnd.test.ts`
vi.mock('@/live/runEnd', () => ({ signalRunAskNow }))

vi.mock('@/api/sse', () => ({
  isTerminalEvent: vi.fn(() => false),
  subscribeRun: vi.fn(() => () => {}),
}))

import { askDetail, useLive } from './live'

function askStart(runId: string, callId: string): ChatEvent {
  return {
    type: 'block_start',
    block_id: `block-${callId}`,
    block_type: 'tool',
    status: 'running',
    session_id: 's',
    run_id: runId,
    data: { tool: 'ask_user_question', call_id: callId, args: {} },
  } as unknown as ChatEvent
}

function otherToolStart(runId: string): ChatEvent {
  return {
    type: 'block_start',
    block_id: 'block-write',
    block_type: 'tool',
    status: 'running',
    session_id: 's',
    run_id: runId,
    data: { tool: 'write_file', call_id: 'c-write', args: {} },
  } as unknown as ChatEvent
}

beforeEach(() => {
  useLive.setState({
    owner: null,
    live: null,
    dropped: 0,
    reconnects: 0,
    streamError: null,
  })
  playCue.mockClear()
  signalRunAskNow.mockClear()
  readSoundEnabled.mockReturnValue(true)
})

describe('提问提示音', () => {
  it('提问卡首次出现时播放 ASK', () => {
    useLive.getState().begin('s', 'ask-run-1')
    useLive.getState().apply(askStart('ask-run-1', 'call-1'), 1)
    expect(playCue).toHaveBeenCalledTimes(1)
    expect(playCue).toHaveBeenCalledWith('ask', { enabled: true })
    // 「需要你作答」的徽标/通知与音效同时接线（前台不打扰由信号内部判）
    expect(signalRunAskNow).toHaveBeenCalledTimes(1)
    expect(signalRunAskNow).toHaveBeenCalledWith('s', 'ask-run-1', 'call-1', null)
  })

  it('通知正文取第一个问题（折叠空白、截断），没有问题时为 null', () => {
    expect(askDetail({ questions: [{ question: '  要发到\n哪个分支？ ' }] })).toBe(
      '要发到 哪个分支？',
    )
    expect(askDetail({ questions: [{ question: 'x'.repeat(80) }] })?.endsWith('…')).toBe(true)
    expect(askDetail({ questions: [{ question: 'x'.repeat(80) }] })?.length).toBe(61)
    expect(askDetail({ questions: [] })).toBeNull()
    expect(askDetail({ questions: [{ header: '无正文' }] })).toBeNull()
    expect(askDetail(null)).toBeNull()
  })

  it('同一条 block_start 重复投递不重复响、也不重复发提问信号', () => {
    useLive.getState().begin('s', 'ask-run-2')
    useLive.getState().apply(askStart('ask-run-2', 'call-2'), 1)
    useLive.getState().apply(askStart('ask-run-2', 'call-2'), 2)
    expect(playCue).toHaveBeenCalledTimes(1)
    expect(signalRunAskNow).toHaveBeenCalledTimes(1)
  })

  it('切走再切回同一 run 并全量重放：不重复响（本端已经听过）', () => {
    useLive.getState().begin('s', 'ask-run-3')
    useLive.getState().apply(askStart('ask-run-3', 'call-3'), 1)
    useLive.getState().end()
    useLive.getState().begin('s', 'ask-run-3')
    useLive.getState().apply(askStart('ask-run-3', 'call-3'), 1)
    expect(playCue).toHaveBeenCalledTimes(1)
  })

  it('非提问工具不触发提示音', () => {
    useLive.getState().begin('s', 'ask-run-4')
    useLive.getState().apply(otherToolStart('ask-run-4'), 1)
    expect(playCue).not.toHaveBeenCalled()
    expect(signalRunAskNow).not.toHaveBeenCalled()
  })

  it('换一条 run 后同一 call_id 重新计数（去重集合按 run 收敛）', () => {
    useLive.getState().begin('s', 'ask-run-5a')
    useLive.getState().apply(askStart('ask-run-5a', 'call-5'), 1)
    useLive.getState().begin('s', 'ask-run-5b')
    useLive.getState().apply(askStart('ask-run-5b', 'call-5'), 1)
    expect(playCue).toHaveBeenCalledTimes(2)
  })

  it('开关关闭时把 enabled=false 传给 playCue', () => {
    readSoundEnabled.mockReturnValue(false)
    useLive.getState().begin('s', 'ask-run-6')
    useLive.getState().apply(askStart('ask-run-6', 'call-6'), 1)
    expect(playCue).toHaveBeenCalledWith('ask', { enabled: false })
  })

  it('归属不符的事件根本不进入 apply', () => {
    useLive.getState().begin('s', 'ask-run-7')
    const ev = askStart('ask-run-7', 'call-7')
    useLive
      .getState()
      .apply({ ...ev, session_id: 'other-session' } as ChatEvent, 1)
    expect(playCue).not.toHaveBeenCalled()
    expect(useLive.getState().dropped).toBe(1)
  })
})
