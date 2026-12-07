import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：压缩之后的历史**按需读取**，不是被藏进一个抽屉。
 *
 * 起因是操作者的两次纠正（2026-12）：
 *
 * 1. 第一次：「这个压缩后消息完全看不到了啊」——压缩是替换语义，被折叠的行标
 *    `superseded_by` 但留在库里，而对话流默认只接可见集，界面上一个入口都没有。
 * 2. 第二次（针对第一版的修法）：「不进行折叠 而是默认读取的时候从指定消息开始读取
 *    所有消息都在里面 但是按需求读取 比如 1-200 压缩点 201-300 正在执行 就从压缩点开始读取
 *    类似检查点 只有用户需要查看 1-200 才进行加载」。
 *
 * 所以现在的形态是：默认只读压缩点之后；点「加载更早的 N 条消息」把那批行取回
 * **插到卡片上方**（时间上更早），与正常历史行同一条渲染路径。
 *
 * 判据必须落在**渲染结果与顺序**上，不能落在「函数被调用过」上——本仓记过的形态是
 * 「纯函数单测全绿、界面上什么都没有」，以及「按钮在、点了没内容」。
 *
 * 反向对照（改坏 → 报什么）：
 * - `earlierBatch` 的过滤改成 `m.id < summaryId` → 「只加载本条折叠的」红；
 * - `mergeEarlier` 把批次推到卡之后 → 「原文在卡片之前」红（DOM 顺序断言）；
 * - 去掉 `CheckpointCard` 的 `earlier` 传参 → 「按钮存在」红（没有加载能力的卡上
 *   不许出现死键，这条同时守着那一半）。
 */

const summaryId = 100

function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    session_id: 's1',
    created_at: '2026-12-07T00:00:00Z',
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

const SUMMARY = msg({ id: summaryId, role: 'summary', content: envelope() })
const OLD_USER = msg({ id: 1, role: 'user', content: '早先那句需求', superseded_by: summaryId })
const OLD_AI = msg({ id: 2, role: 'assistant', content: '早先那段回答', superseded_by: summaryId })
const NEW_USER = msg({ id: 101, role: 'user', content: '压缩之后的新一句' })

const visible = [SUMMARY, NEW_USER]
const full = [OLD_USER, OLD_AI, SUMMARY, NEW_USER]

function renderWith(vis: ChatMessage[], all: ChatMessage[]) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages: vis, pending_inputs: [] })
  qc.setQueryData(queryKeys.messagesFull('s1'), { messages: all, pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

const loadBtn = () => screen.getByRole('button', { name: '加载更早的 2 条消息' })

describe('压缩之后：更早的历史按需加载，不是抽屉', () => {
  it('默认只读压缩点之后：原文不在流里，但卡片上有一个能按的键', () => {
    renderWith(visible, full)
    expect(screen.getByText('压缩之后的新一句')).toBeTruthy()
    expect(screen.queryByText('早先那句需求')).toBeNull()
    expect(loadBtn()).toBeTruthy()
    // 文案说清「默认只读了什么、原文在哪」
    expect(screen.getByText(/默认只读这个压缩点之后/)).toBeTruthy()
  })

  it('点一次：「更早」的那批行进入流里，并且在**卡片上方**（时间上更早）', async () => {
    const { container } = renderWith(visible, full)
    fireEvent.click(loadBtn())

    await waitFor(() => expect(screen.getByText('早先那句需求')).toBeTruthy())
    expect(screen.getByText('早先那段回答')).toBeTruthy()

    // 顺序判据：HTML 里原文出现在检查点卡**之前**
    const html = container.querySelector('.f-thread__scroll')!.innerHTML
    expect(html.indexOf('早先那句需求')).toBeLessThan(html.indexOf('上下文检查点'))
    // 加载完之后这不变量：卡片上不再挂着能再点一次的键（重复点会重复请求）
    expect(screen.getByText(/更早的 2 条原文已加载/)).toBeTruthy()
    expect(screen.queryByRole('button', { name: '加载更早的 2 条消息' })).toBeNull()
  })

  it('只加载**本条检查点**折叠的行（另一次压缩的行不能混进来）', async () => {
    // 多次压缩会互相嵌套：更早那次压缩（id=50）折叠的行由那张旧卡代表，
    // 不属于本条检查点——边界是 `superseded_by` 等值，不是「id 比摘要行小」。
    const older = msg({ id: 9, role: 'user', content: '上一次压缩折叠的行', superseded_by: 50 })
    renderWith(visible, [older, ...full])
    fireEvent.click(loadBtn())
    await waitFor(() => expect(screen.getByText('早先那句需求')).toBeTruthy())
    expect(screen.queryByText('上一次压缩折叠的行')).toBeNull()
  })

  it('库里查不到时如实说「查不到」，不假装加载成功', async () => {
    // 硬裁剪降级只标 `superseded_by` 不写正文；「从这里重发」会把那段真删掉。
    // 两种情况都表现为「按 id 过滤后是空的」——说出来，别让按钮看起来没反应。
    renderWith(visible, [SUMMARY, NEW_USER])
    fireEvent.click(loadBtn())
    await waitFor(() => expect(screen.getByText(/库里查不到被这条检查点折叠的消息/)).toBeTruthy())
  })
})
