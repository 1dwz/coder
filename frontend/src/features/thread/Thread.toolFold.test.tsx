import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 接线回归：**历史路径**必须把连续的只读调用折成一行摘要。
 *
 * 为什么要从 `Thread` 入口测（而不只测 `ReadOnlyRun`）：`ToolCard` / `ReadOnlyRun`
 * 各自都对、却没接进渲染管线，是「组件测全绿、用户仍然看到十几行」的典型形态
 * （本仓记过同类事故）。这里数的是 DOM 里的 `.f-tool` 数量。
 *
 * 反向对照（改坏 → 本文件红）：
 * ① 把 `HistoryTools` 里的 `ReadOnlyRun` 换回逐条 `RowView`
 *    → `.f-tool` 从 1 张变 4 张，两条用例都红；
 * ② 把 `splitReadOnlyRuns` 的只读集合加上 `edit_file`（并给下面造一条写工具）
 *    → 「写工具不折」那条红；
 * ③ 让折叠态仍渲染成员（只是 CSS 藏起来）→ 第一条用例红（`.f-tool` 会是 5 张）。
 */

let seq = 100

function user(id: number, content: string): ChatMessage {
  return { id, session_id: 's1', role: 'user', content, created_at: '2026-12-05T00:00:00Z' }
}

/** 一次 assistant 回合 + 它那几条工具结果行（`render.view` 由后端声明）。 */
function toolRound(calls: Array<{ name: string; view: string | null; args: unknown }>): ChatMessage[] {
  const ids = calls.map((_, i) => `c${seq++}-${i}`)
  const assistant: ChatMessage = {
    id: seq++,
    session_id: 's1',
    role: 'assistant',
    content: '',
    tool_calls: JSON.stringify(
      calls.map((c, i) => ({ id: ids[i], function: { name: c.name, arguments: JSON.stringify(c.args) } })),
    ),
    created_at: '2026-12-05T00:00:01Z',
  }
  const results = calls.map(
    (c, i) =>
      ({
        id: seq++,
        session_id: 's1',
        role: 'tool',
        tool_call_id: ids[i],
        tool_name: c.name,
        tool_args: JSON.stringify(c.args),
        tool_result: '{"ok":true,"output":"内容"}',
        render: c.view ? { view: c.view } : null,
        created_at: '2026-12-05T00:00:02Z',
      }) as ChatMessage,
  )
  return [assistant, ...results]
}

function renderThread(messages: ChatMessage[]) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages, pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

describe('历史路径的只读折叠（接线）', () => {
  it('4 条读文件折成一行摘要，成员行不在 DOM 里', () => {
    const msgs = [
      user(1, '看几个文件'),
      ...toolRound([
        { name: 'read_file', view: 'read_file', args: { path: 'a.ts' } },
        { name: 'read_file', view: 'read_file', args: { path: 'b.ts' } },
        { name: 'search_code', view: 'search_code', args: { pattern: 'foo' } },
        { name: 'list_dir', view: 'list_dir', args: { path: 'src' } },
      ]),
    ]
    const { container } = renderThread(msgs)
    expect(container.querySelectorAll('.f-tool')).toHaveLength(1)
    const head = container.querySelector('.f-tool--group')
    expect(head, '4 条只读调用没有折成一行').toBeTruthy()
    expect(head!.textContent).toContain('读取 2')
    expect(head!.textContent).toContain('搜索 1')
    expect(head!.textContent).toContain('列目录 1')
  })

  it('点开组头后 4 条成员逐条出现（就地展开，不换行位置）', () => {
    const msgs = [
      user(1, '看几个文件'),
      ...toolRound([
        { name: 'read_file', view: 'read_file', args: { path: 'a.ts' } },
        { name: 'read_file', view: 'read_file', args: { path: 'b.ts' } },
        { name: 'read_file', view: 'read_file', args: { path: 'c.ts' } },
        { name: 'read_file', view: 'read_file', args: { path: 'd.ts' } },
      ]),
    ]
    const { container } = renderThread(msgs)
    fireEvent.click(container.querySelector('.f-tool--group > .f-tool__head')!)
    expect(container.querySelectorAll('.f-tool')).toHaveLength(5)
  })

  it('写工具与命令不进折叠组（有副作用的调用必须逐条可见）', () => {
    const msgs = [
      user(1, '改点东西'),
      ...toolRound([
        { name: 'read_file', view: 'read_file', args: { path: 'a.ts' } },
        { name: 'edit_file', view: 'edit_file', args: { path: 'a.ts', old: 'x', new: 'y' } },
        { name: 'run_command', view: 'run_command', args: { command: 'npm test' } },
        { name: 'read_file', view: 'read_file', args: { path: 'b.ts' } },
      ]),
    ]
    const { container } = renderThread(msgs)
    // 一段连续工具行里：只读段各 1 条（不足 4）不折，另外两条各自成行 → 4 张全在
    expect(container.querySelectorAll('.f-tool')).toHaveLength(4)
    expect(container.querySelector('.f-tool--group')).toBeNull()
  })
})
