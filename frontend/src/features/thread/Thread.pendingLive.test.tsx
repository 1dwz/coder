import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import type { Block } from '@/live/reduce'
import { initLive } from '@/live/reduce'
import { useLive } from '@/state/live'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：**流式期不得把已落库内容再渲染一遍**（接线层，从 `Thread` 入口验）。
 *
 * 操作者原话（2026-10-31）：「预期应该在这个后面插入 当前显示实际插入到前面了
 * 但是我停止会话后显示正常了」。
 *
 * 成因与判据在 `pendingLive.ts` 文件头；这里守的是**接线**：`Thread` 必须把
 * `pendingBlocks()` 的结果交给 `LiveView`，而不是直接铺 `mine.blocks`。
 *
 * 为什么必须在渲染层钉（而不是只测 `pendingBlocks`）：纯函数把 diff 算对却不接线，
 * 界面上照样重复——本仓记过的「组件测全绿、用户仍然看不到」形态。
 * 反向对照：把 `Thread` 的 `<LiveView blocks={liveBlocks} …>` 改回
 * `<LiveView blocks={mine.blocks} …>` → 本文件两条用例都红。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    id: p.id ?? seq++,
    session_id: 's1',
    created_at: '2026-10-31T00:00:00Z',
    ...p,
    role: p.role,
  } as ChatMessage
}

function renderWith(messages: ChatMessage[]) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages, pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

/**
 * 注入「本会话本 run」的 live 状态（必须在 render 之前，Thread 首帧就要用到）。
 *
 * `persisted` 就是后端 `block_persisted` 事件累积出的对应关系：本仓的纪律是
 * 「live 块为何能摘」只能由它决定（见 `pendingLive.ts` 文件头）。
 */
function setLive(
  blocks: Block[],
  status: 'running' | 'done' = 'running',
  persisted: Record<string, number> = {},
) {
  const live = initLive({ sessionId: 's1', runId: 'r1', now: Date.now() })
  live.status = status
  live.blocks = blocks
  live.persisted = persisted
  live.seq = 1
  useLive.setState({ owner: 's1:r1', live })
}

/** 按 DOM 顺序取正文文本（用于断言**位置**，不只是「存在」）。 */
function bodyTexts(container: HTMLElement): string[] {
  const out: string[] = []
  container.querySelectorAll('.f-msg__body').forEach((el) => {
    const t = (el.textContent ?? '').trim()
    if (t) out.push(t)
  })
  return out
}

describe('流式期不重复渲染已落库内容', () => {
  beforeEach(() => {
    useLive.setState({ owner: null, live: null, dropped: 0 })
    seq = 1
  })
  afterEach(() => {
    useLive.setState({ owner: null, live: null })
  })

  it('已落库的正文与工具不再出现第二遍，未落库的流式正文保留', () => {
    const calls = JSON.stringify([
      { id: 'call-A', type: 'function', function: { name: 'run_command', arguments: '{"command":"echo hi"}' } },
    ])
    setLive(
      [
        { id: 'b-asst', kind: 'text', text: '上一轮正文（已落库）', streaming: false },
        { id: 'b-tool', kind: 'tool', callId: 'call-A', tool: 'run_command', args: {}, result: 'hi', status: 'ok' },
        { id: 'b-next', kind: 'text', text: '下一轮正文（流式中）', streaming: true },
      ],
      'running',
      // 后端声明：这两块已成历史行（messages.id 2 / 3）
      { 'b-asst': 2, 'b-tool': 3 },
    )
    const { container } = renderWith([
      msg({ role: 'user', id: 1, content: '开始' }),
      msg({ role: 'assistant', id: 2, content: '上一轮正文（已落库）', tool_calls: calls }),
      msg({
        role: 'tool',
        id: 3,
        tool_call_id: 'call-A',
        tool_name: 'run_command',
        tool_args: '{"command":"echo hi"}',
        tool_result: 'hi',
      }),
    ])

    expect(screen.getAllByText('上一轮正文（已落库）')).toHaveLength(1)
    expect(container.querySelectorAll('.f-tool')).toHaveLength(1)
    expect(screen.getByText('下一轮正文（流式中）')).toBeTruthy()
  })

  it('插入消息之后才是流式正文，且已落库正文只出现一次（顺序断言）', () => {
    // 操作者报「预期应该在这个后面插入，实际插到前面了」：真实成因是插入消息（已落库、
    // 在历史末尾）被夹在「历史里那一遍」与「live 里重复的那一遍」之间。
    //
    // **必须断言完整序列**，不能只比两个下标：重复渲染时"流式正文"仍然排在插入消息之后
    // （重复的是它前面那段），只比 relative order 会得到假绿——本轮实测过这条。
    // 反向对照：不接线 pendingBlocks → 序列变成
    //   ['开始','上一轮正文','run_command','中途插入的话','上一轮正文',…]
    // 与下面的 toEqual 不等 → 本用例红。
    const calls = JSON.stringify([
      { id: 'call-A', type: 'function', function: { name: 'run_command', arguments: '{}' } },
    ])
    setLive(
      [
        { id: 'b-asst', kind: 'text', text: '上一轮正文', streaming: false },
        { id: 'b-next', kind: 'text', text: '流式正文', streaming: true },
      ],
      'running',
      { 'b-asst': 2 },
    )
    const { container } = renderWith([
      msg({ role: 'user', id: 1, content: '开始' }),
      msg({ role: 'assistant', id: 2, content: '上一轮正文', tool_calls: calls }),
      msg({
        role: 'tool',
        id: 3,
        tool_call_id: 'call-A',
        tool_name: 'run_command',
        tool_args: '{}',
        tool_result: 'ok',
      }),
      msg({ role: 'user', id: 4, kind: 'input', content: '中途插入的话' }),
    ])

    expect(bodyTexts(container)).toEqual(['开始', '上一轮正文', '中途插入的话', '流式正文'])
  })

  it('任务在跑但本轮内容都已落库时，「正在生成」指示器仍在', () => {
    // 判据是状态而不是「有没有块可渲染」：工具轮间隙里所有块都已落库，
    // 若按块数判断，指示器会闪灭 → 用户以为卡住了。
    setLive([{ id: 'b-asst', kind: 'text', text: '已落库', streaming: false }], 'running', { 'b-asst': 2 })
    const { container } = renderWith([msg({ role: 'assistant', id: 2, content: '已落库' })])
    expect(container.querySelector('.f-thread__typing')).toBeTruthy()
  })

  it('进行中的工具调用只渲染一张卡（历史占位行让位给 live 卡）', () => {
    // `cut()` 对「assistant 声明了 tool_calls、结果行还没落库」也会产出一行 tool
    // （`result` 为 undefined）——那是**进行中**的占位。若与 live 卡同时渲染，
    // 同一次调用会出现两张卡：历史那张拿不到 `runId`，没有作答入口也没有进度。
    // 反向对照：去掉 `Thread` 里的 `renderRows` 过滤 → `.f-tool` 变 2 张，本用例红。
    const calls = JSON.stringify([
      { id: 'call-ask', type: 'function', function: { name: 'ask_user_question', arguments: '{}' } },
    ])
    setLive(
      [{ id: 'b-ask', kind: 'tool', callId: 'call-ask', tool: 'ask_user_question', args: {}, status: 'running' }],
      'running',
      // 后端还没声明它落库（阻塞工具要等用户作答后才落 tool 结果行）
      {},
    )
    const { container } = renderWith([
      msg({ role: 'assistant', id: 2, content: null, tool_calls: calls }),
    ])
    expect(container.querySelectorAll('.f-tool')).toHaveLength(1)
    // 而且留下的必须是 live 那张（可作答）。历史占位行没有 runId，不会有提交按钮。
    expect(container.querySelector('.f-live .f-tool')).toBeTruthy()
  })

  it('订阅起点快照里的历史工具块从第一帧起就不渲染（重放不再闪出「运行中」）', () => {
    // 操作者症状（2026-12-08）：「有时候会瞬间渲染出一大堆等待的命令 又瞬间消失」。
    // 成因：`since=0` 重放按事件日志顺序先发 `block_start`、后发 `block_persisted`，
    // 逐帧渲染会把**早已落库**的历史工具块先画成「运行中」卡片，声明到达后再摘掉。
    // 修法：服务端在重放前先发 `blocks_persisted` 快照（`block_id → messages.id`），
    // 前端把快照里的块从第一帧起就判为历史（`pendingLive.ts`）。
    //
    // 这里按真实到达顺序驱动 store：快照 → block_start（声明还没到）→ 渲染。
    // 历史快照故意**不含结果行**（切回会话时读到的是旧缓存）：此时 `cut()` 会为
    // assistant 的 tool_calls 产出一张「等待」占位行——它和重放出来的运行中卡一样是
    // 假事实，两张都必须不出现（都由「全部 live 块」的 `pendingCallIds` 兜住）。
    // 反向对照：删掉 `persistedAtSubscribe.has(b.id)` → 运行中卡出现（1 张）；
    // 把 `pendingCallIds` 改回只吃过滤后的 `liveBlocks` → 占位行出现（1 张）。两条都红。
    const calls = JSON.stringify([
      {
        id: 'call-A',
        type: 'function',
        function: { name: 'run_command', arguments: '{"command":"echo hi"}' },
      },
    ])
    useLive.getState().begin('s1', 'r1')
    useLive.getState().apply({ type: 'blocks_persisted', blocks: { 'b-tool': 3 } }, null)
    useLive.getState().apply(
      {
        type: 'block_start',
        block_id: 'b-tool',
        block_type: 'tool',
        status: 'running',
        data: { call_id: 'call-A', tool: 'run_command', args: { command: 'echo hi' } },
      },
      1,
    )
    const { container } = renderWith([
      msg({ role: 'user', id: 1, content: '开始' }),
      msg({ role: 'assistant', id: 2, content: null, tool_calls: calls }),
    ])

    expect(container.querySelectorAll('.f-tool')).toHaveLength(0)
    expect(container.querySelector('.f-live .f-tool')).toBeNull()
  })
})
