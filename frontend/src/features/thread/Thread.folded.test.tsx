import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：「这个压缩后消息完全看不到了啊」（2026-12 操作者原话，附界面截图）。
 *
 * 现象：压缩之后对话流里只剩一条检查点卡，卡上写着「原文仍在库中，可恢复」——
 * 但界面上**没有任何入口**能看见那批行。它不是「找不到」，是「根本没做」：
 * `api.messages` 默认只拉可见集（`include_superseded=false`），而被折叠的行
 * 只存在于全量集里；界面上那句「可恢复」因此是一句空承诺。
 *
 * 判据必须落在**渲染结果**上，不能落在「函数被调用过」上：
 * 本仓记过的形态是「纯函数单测全绿、界面上什么都没有」（`cut.test.ts` 把行切对了
 * 却不接线那次）。所以这里断言的是「原文那几句话在 DOM 里出现/消失」。
 *
 * 反向对照（改坏 → 报什么）：
 * - 把 `FoldedRange` 里的 `m.superseded_by === summaryId` 改成 `!==`（或直接取消过滤）
 *   → 「展开后原文可见」那条红（拿到的是别的行，原文那句话不在）；
 * - 把 `CheckpointSection` 的 `onToggleFolded` 去掉 → 「按钮存在」那条红
 *   （`CheckpointCard` 在没有展开能力时不渲染键，这条同时守着「不许出现死键」）；
 * - 把 `renderRow` 换成 `() => null` → 「展开后原文可见」红（按钮还在、点了没内容），
 *   这正是「接了一半」的形态。
 */

const summaryId = 100

function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    session_id: 's1',
    created_at: '2026-12-05T00:00:00Z',
    ...p,
    role: p.role,
  } as ChatMessage
}

const envelope = (dropped = 2) =>
  JSON.stringify({
    summary: '## 早先做过的事\n- 修了 F5 跳转',
    checkpoint: 'This is an automatically generated checkpoint …',
    tokens_before: 398_000,
    tokens_after: 39_000,
    dropped_count: dropped,
  })

/** 可见集（界面默认拉的那份）与被折叠的原文（全量集里 `superseded_by` 指向本检查点的行）。 */
function renderWith(visible: ChatMessage[], full: ChatMessage[]) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages: visible, pending_inputs: [] })
  qc.setQueryData(queryKeys.messagesFull('s1'), { messages: full, pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

const SUMMARY = msg({ id: summaryId, role: 'summary', content: envelope() })
const OLD_USER = msg({ id: 1, role: 'user', content: '早先那句需求', superseded_by: summaryId })
const OLD_AI = msg({ id: 2, role: 'assistant', content: '早先那段回答', superseded_by: summaryId })
const NEW_USER = msg({ id: 101, role: 'user', content: '压缩之后的新一句' })

const visible = [SUMMARY, NEW_USER]
const full = [OLD_USER, OLD_AI, SUMMARY, NEW_USER]

describe('压缩之后：被折叠的原文能看见', () => {
  it('默认不展开：原文不在对话流里，但卡片上有一个能按的键', () => {
    renderWith(visible, full)
    expect(screen.getByText('压缩之后的新一句')).toBeTruthy()
    expect(screen.queryByText('早先那句需求')).toBeNull()
    // 键上写着条数（与卡头「折叠 N 条」同源，都是后端信封的 `dropped_count`）
    expect(screen.getByRole('button', { name: '查看被折叠的原文（2 条）' })).toBeTruthy()
  })

  it('点开后按原样列出被折叠的原文；再点收起就消失', () => {
    renderWith(visible, full)
    fireEvent.click(screen.getByRole('button', { name: '查看被折叠的原文（2 条）' }))

    // 判据只看「那几句话真的出现在 DOM 里」——不看请求、不看 state
    expect(screen.getByText('早先那句需求')).toBeTruthy()
    expect(screen.getByText('早先那段回答')).toBeTruthy()
    // 摘要与原文是两件东西：展开原文不动摘要（它仍在卡上的 details 里）
    expect(screen.getByText(/修了 F5 跳转/)).toBeTruthy()

    fireEvent.click(screen.getByRole('button', { name: '收起被折叠的原文' }))
    expect(screen.queryByText('早先那句需求')).toBeNull()
  })

  it('只展开**本条检查点**折叠的那些行（另一次压缩的行不能混进来）', () => {
    // 多次压缩会互相嵌套：旧检查点(50) 折叠的行、以及旧检查点自身，都由**新**检查点(100)代表。
    // 判据是 `superseded_by === 100`，不是「id 比摘要行小」这类范围推断——
    // 范围推断会把上一次压缩折叠的行算进来（它们由更早的检查点代表）。
    const older = msg({ id: 9, role: 'user', content: '上一次压缩折叠的行', superseded_by: 50 })
    renderWith(visible, [older, ...full])
    fireEvent.click(screen.getByRole('button', { name: '查看被折叠的原文（2 条）' }))
    expect(screen.getByText('早先那句需求')).toBeTruthy()
    expect(screen.queryByText('上一次压缩折叠的行')).toBeNull()
  })

  it('库里查不到被折叠的行时如实说「查不到」，不装作空列表', () => {
    // 硬裁剪降级路径只标 `superseded_by` 不写正文；「从这里重发」还会把那段真删掉。
    // 两种情况都表现为「按 id 过滤后是空的」——此时必须说出来，
    // 空着什么都不显示，用户会以为按钮没生效。
    renderWith(visible, [SUMMARY, NEW_USER])
    fireEvent.click(screen.getByRole('button', { name: '查看被折叠的原文（2 条）' }))
    expect(screen.getByText(/库里查不到被这条检查点折叠的消息/)).toBeTruthy()
  })
})
