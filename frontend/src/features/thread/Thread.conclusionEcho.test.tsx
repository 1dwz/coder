import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：**完成任务会重复显示**（2026-10-28 操作者实测报）。
 *
 * 现场：后端 `persist_finish_summary`（`crates/app/src/agent/mod.rs`）在「本轮正文与卡正文
 * 不同」时把卡正文**另落一条 assistant 消息**，紧跟在 finish 的 tool 行之后。目的是让
 * F5 之后结论还在（`finish_run` 会删掉终态 run 的重型事件）。但结论卡已经渲染了同一段
 * 文字 —— 于是用户看到「卡片顶部一遍、卡片下方又一遍」。
 *
 * 为什么必须在**渲染层**钉：判据（`cut.ts::decorateConclusionEcho`）算对了却不被
 * `Thread` 消费，界面上照样重复——纯函数单测全绿，用户仍看到两遍。这类「算对了但没接线」
 * 是本仓记过的形态。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return { id: p.id ?? seq++, session_id: 's1', created_at: '2026-10-28T00:00:00Z', ...p, role: p.role } as ChatMessage
}

function renderThread(messages: ChatMessage[]) {
  seq = 1
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages, pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

const SUMMARY = '「优化指令」按钮已上线并部署验证；同时修掉横幅永不消失的真实缺陷。'

describe('完成任务：结论不得显示两遍', () => {
  it('结论卡正文与落库回声逐字相同时，页面上只出现一遍', () => {
    renderThread([
      msg({ role: 'user', content: '做个事' }),
      msg({ role: 'assistant', content: '做完了，一句话交代。' }),
      msg({
        role: 'tool',
        tool_call_id: 'c1',
        tool_name: 'finish_task',
        tool_result: JSON.stringify({
          ok: true,
          finished: true,
          v: 3,
          summary: SUMMARY,
          status: 'done',
          report: { blocks: [{ t: 'text', v: '正文块' }] },
        }),
      }),
      // ← 后端另落的回声（与卡 summary 逐字相同），后端读时投影已把它标成 echo
      msg({ role: 'assistant', content: SUMMARY, render: { echo: true } }),
    ])

    // 判据：整页里这段文字**恰好一次**（卡片正文）。出现两次就是用户报的那个缺陷。
    expect(screen.getAllByText(SUMMARY)).toHaveLength(1)
  })

  it('没有 echo 声明时照常显示（判据只认后端，前端不按正文全等自己藏）', () => {
    // 反向对照：把前端改回「正文与卡 summary 全等就藏」→ 本用例红（会只剩 1 次）。
    renderThread([
      msg({
        role: 'tool',
        tool_call_id: 'c1',
        tool_name: 'finish_task',
        tool_result: JSON.stringify({ ok: true, finished: true, v: 3, summary: SUMMARY }),
      }),
      msg({ role: 'assistant', content: SUMMARY }),
    ])
    expect(screen.getAllByText(SUMMARY)).toHaveLength(2)
  })

  it('反向保护：finish 之后模型确实又说了别的 → 那句话必须照常显示（不能被误藏）', () => {
    renderThread([
      msg({ role: 'tool', tool_call_id: 'c1', tool_name: 'finish_task', tool_result: JSON.stringify({ ok: true, finished: true, v: 3, summary: SUMMARY }) }),
      msg({ role: 'assistant', content: '另外还有一件事需要你确认。' }),
    ])
    expect(screen.getByText('另外还有一件事需要你确认。')).toBeTruthy()
  })

  it('没有结论卡（普通对话）时一条正文都不藏', () => {
    renderThread([
      msg({ role: 'user', content: '问个事' }),
      msg({ role: 'assistant', content: '答：就是这样。' }),
    ])
    expect(screen.getByText('答：就是这样。')).toBeTruthy()
  })
})
