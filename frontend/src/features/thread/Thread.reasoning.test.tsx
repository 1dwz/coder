import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：**刷新后思考过程必须还在**。
 *
 * 真实缺陷：思考块在流式期只经 SSE 事件下发（`live/reduce.ts` 收 `block_done`
 * 的 reasoning 块），前端渲染在内存里；F5 之后一切以 `messages` 表重建，
 * 而那张表当时**没有**存思考的列 —— 于是整段思考永久消失。
 *
 * 为什么这条只有用户能发现：正文、工具卡、错误提示全都照旧正确，任何既有用例
 * 都不会变红。症状是「我刚看到的思考过程，刷新一下就没了」。
 *
 * 后端侧护栏是 `db::tests::思考过程能落库并原样读回`（守落库）；
 * 本用例守**渲染侧**：`ChatMessage.reasoning` 非空时，历史路径必须真的把它显示出来。
 * 两个都缺一不可——只落库不渲染，用户看到的还是「没有」。
 */

function msg(over: Partial<ChatMessage>): ChatMessage {
  return {
    id: 1,
    session_id: 's1',
    role: 'assistant',
    content: '正文答案',
    created_at: '2026-10-28T00:00:00Z',
    ...over,
  } as ChatMessage
}

function renderThread(messages: ChatMessage[]) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), {
    messages,
    pending_inputs: [],
  })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

describe('历史重建：思考过程不得丢失', () => {
  it('messages.reasoning 非空时必须渲染出「思考过程」折叠块与原文', () => {
    renderThread([msg({ reasoning: '我先看看文件，再决定改哪里' })])

    // 折叠块的标题
    expect(screen.getByText(/思考过程/)).toBeTruthy()
    // 原文必须在 DOM 里（`<details>` 未展开时内容仍在 DOM，只是视觉折叠）
    expect(screen.getByText('我先看看文件，再决定改哪里')).toBeTruthy()
    // 正文不能被思考挤掉
    expect(screen.getByText('正文答案')).toBeTruthy()
  })

  it('reasoning 为 null（模型没吐思考）时不渲染空的思考块', () => {
    renderThread([msg({ reasoning: null })])
    expect(screen.queryByText(/思考过程/)).toBeNull()
    expect(screen.getByText('正文答案')).toBeTruthy()
  })

  it('reasoning 只有空白时也不渲染空折叠块', () => {
    // 模型偶尔吐一个只有换行的 reasoning_content；存了就会渲染出一个点开什么都没有的块。
    renderThread([msg({ reasoning: '   \n\t ' })])
    expect(screen.queryByText(/思考过程/)).toBeNull()
  })

  it('只思考、无正文的那一轮：思考块照样显示（这是最容易整条丢掉的形态）', () => {
    renderThread([msg({ content: null, reasoning: '只有思考没有正文' })])
    expect(screen.getByText(/思考过程/)).toBeTruthy()
    expect(screen.getByText('只有思考没有正文')).toBeTruthy()
  })

  /**
   * 回归：**「只思考、无正文」的轮次不得被折成空行**（2026-11-22 操作者截图）。
   *
   * 截图里是一列只有「思考过程」字样的细行，中间大片空白。真实 DOM 实测：每个这样的行
   * 是 `<details><summary></summary>`——当时的 `decorateProcessText` 把推理轮也标成了
   * 过程叙述，而折叠行只渲染正文的首行，正文为空时 summary 是空的。一个跑了 40 轮的
   * 会话就是 40 条 18px 空行（另有 108 个空的 `.f-msg__body` 容器）。
   *
   * 判据：这些行必须是**正常**行（`.f-msg--ai`，思考可展开），不是折叠行；
   * 且没有正文时不得渲染空的 `.f-msg__body`。
   *
   * 折叠判据 2026-11 已搬到服务端（`agent::message_view`）：「正文为空不折」那一档
   * 由 `message_view::tests::只思考无正文的轮次不得被折成空行` 钉住。本用例继续守
   * **渲染侧**：即使收到 `folded`，没有正文时也不得出现空 summary / 空 body
   * （反向对照：把 `AssistantText` 的 `hasText` 判断去掉 → `.f-msg__body` 计数变红）。
   */
  it('成功收尾之后，「只思考无正文」的轮次也不得折成空行', () => {
    const finishCalls = JSON.stringify([
      { id: 'f1', type: 'function', function: { name: 'finish_task', arguments: '{}' } },
    ])
    const { container } = renderThread([
      msg({ id: 1, role: 'user', content: '开始' }),
      msg({ id: 2, content: null, reasoning: '想一' }),
      msg({ id: 3, content: null, reasoning: '想二' }),
      msg({ id: 4, content: null, tool_calls: finishCalls }),
      msg({
        id: 5,
        role: 'tool',
        content: '{"ok":true,"finished":true,"summary":"结论"}',
        tool_call_id: 'f1',
        tool_name: 'finish_task',
        tool_result: '{"ok":true,"finished":true,"summary":"结论"}',
      } as Partial<ChatMessage>),
    ])

    expect(container.querySelectorAll('.f-msg--folded')).toHaveLength(0)
    expect(container.querySelectorAll('.f-msg--ai')).toHaveLength(2)
    // 助手行没有正文 → 不得渲染空的 markdown 容器（用户气泡的 body 不算）
    expect(container.querySelectorAll('.f-msg--ai .f-msg__body')).toHaveLength(0)
    // 思考本身仍在（可见内容不得因修折叠而丢）
    expect(screen.getByText('想一')).toBeTruthy()
    expect(screen.getByText('想二')).toBeTruthy()
  })
})
