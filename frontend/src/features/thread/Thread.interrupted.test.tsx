import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'

import { cut } from './cut'
import { RowList } from './RowView'

/**
 * 历史里「被中断的工具调用」必须说成**已中断**，不能说成「进行中」、更不能说成 `ok`。
 *
 * 库里的形态只有「有没有结果行」：`messages` 表没有状态列，一次调用若在它跑完之前
 * 就被停止（用户点停止 / 服务重启 / run 被取消），那只剩一条「有调用、没结果」的痕迹。
 * 旧实现直接把「没有结果」当成「进行中」，于是这类行**永久**显示「进行中」——
 * 刷新多少次都一样，因为数据本身就是那个形状（2026-12 审查发现）。
 *
 * 判据拆成两条：
 * 1. 没有结果 + 当前没有任何 run 在等这个 call → 「已中断」；
 * 2. 没有结果 + live 层此刻确实在等它 → 「进行中」（刚发出、结果还没落库的那一瞬）。
 *
 * 反向对照：把 `RowView` 的 `noResult` 固定成 `false` → 第一条用例红（胶囊变成「进行中」）；
 * 把它固定成 `row.result === undefined`（不看 `liveCalls`）→ 第二条用例红。
 */

let seq = 1
function assistantWithCall(callId: string, name = 'run_command'): ChatMessage {
  return {
    id: seq++,
    session_id: 's1',
    role: 'assistant',
    content: null,
    tool_calls: JSON.stringify([
      { id: callId, type: 'function', function: { name, arguments: '{"command":"echo hi"}' } },
    ]),
    created_at: '2026-12-08T00:00:00Z',
  } as ChatMessage
}

/** 取折叠行上的状态胶囊文本（按 DOM 顺序）。 */
function pills(container: HTMLElement): string[] {
  return [...container.querySelectorAll('.f-tool__pill')].map((el) => (el.textContent ?? '').trim())
}

/** `RowView` 里有 `useRewindAndSend`，绕不开 query client。 */
function renderRows(rows: ReturnType<typeof cut>, liveCalls?: ReadonlySet<string>, runActive?: boolean) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={qc}>
      <RowList rows={rows} sessionId="s1" liveCalls={liveCalls} runActive={runActive} />
    </QueryClientProvider>,
  )
}

describe('历史里被中断的工具调用', () => {
  it('没有任何 run 在等它 → 显示已中断，而不是进行中', () => {
    const rows = cut([assistantWithCall('call-A')])
    const { container } = renderRows(rows)
    expect(pills(container)).toEqual(['已中断'])
  })

  it('live 层确实还在等它 → 显示进行中（刚发出、结果还没落库）', () => {
    const rows = cut([assistantWithCall('call-B')])
    const { container } = renderRows(rows, new Set(['call-B']))
    expect(pills(container)).toEqual(['进行中'])
  })

  it('有结果的行不受影响：仍按展示器与成败判状态', () => {
    const rows = cut([
      assistantWithCall('call-C'),
      {
        id: seq++,
        session_id: 's1',
        role: 'tool',
        tool_call_id: 'call-C',
        tool_name: 'run_command',
        tool_result: JSON.stringify({ exit_code: 0, stdout: 'hi', stderr: '' }),
        created_at: '2026-12-08T00:00:01Z',
      } as ChatMessage,
    ])
    const { container } = renderRows(rows)
    expect(pills(container)).toEqual(['ok'])
  })


  /**
   * 事件裁剪后 `liveCalls` 会漏掉真正在跑的调用（2026-12 审查 P3）。
   *
   * 活跃 run 超过 `ACTIVE_RUN_EVENT_CAP` 后，服务端为内存/磁盘有界会裁掉旧的
   * `block_start`/`block_done`；重连重放于是拿不到那个块，`liveCalls` 里就没有它。
   * 旧判据只有 `liveCalls` 一个信号 → 一个**正在跑**的调用被标成「已中断」。
   *
   * 判据改成「还有 run 在跑也不报已中断」（`runActive` 来自服务端 `sessions[].active_run`）。
   *
   * 反向对照：把 `RowView` 的 `noResult` 里 `!runActive` 那一项删掉 → 本条红。
   */
  it('还有 run 在跑、但 live 层没这个 call（事件被裁）→ 不判已中断', () => {
    const rows = cut([assistantWithCall('call-D')])
    const { container } = renderRows(rows, new Set(), true)
    expect(pills(container)).toEqual(['进行中'])
  })
})
