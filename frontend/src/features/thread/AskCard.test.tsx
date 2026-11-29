import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { AskCard } from './AskCard'
import { CUSTOM_LABEL } from './askModel'

/**
 * 回归：**`ask_user_question` 必须有可作答的卡片**。
 *
 * 真实事故（2026-10-28，操作者截图）：工具卡永久停在 `running`、没有任何输出。
 * 根因不是后端——后端 `ask_user_question` 是**阻塞工具**，它挂起在提问注册表上
 * 等 `POST /api/runs/:id/answer`，然后才返回。而新树（`frontend/`）从来没有实现
 * 这张卡（旧树有 `toolCards.jsx::AskCard`）。
 *
 * 于是：工具在等 → 界面上没有作答入口 → 永远等不到 → 看起来像「卡住了」。
 * 它不会让任何既有用例变红，因为那些用例都不涉及阻塞工具。
 *
 * 本文件守两件事：
 * ① 卡片真的渲染出来（有选项可点、有提交入口）；
 * ② 提交载荷里**必须带 call_id** —— 后端第一件事就是判空并 400。
 */

function wrap(ui: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } })
  return render(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>)
}

const ARGS = {
  questions: [
    {
      question: '要继续吗',
      header: '确认',
      multi_select: false,
      options: [
        { label: '继续', description: '往下做' },
        { label: '停下', description: '到此为止' },
      ],
    },
  ],
}

describe('AskCard：阻塞提问必须有作答入口', () => {
  it('渲染出问题、选项、保留行与两个提交按钮', () => {
    wrap(<AskCard runId="r1" callId="c1" args={ARGS} />)

    expect(screen.getByText('要继续吗')).toBeTruthy()
    expect(screen.getByText('继续')).toBeTruthy()
    expect(screen.getByText('停下')).toBeTruthy()
    // 保留行由宿主渲染
    expect(screen.getByText(CUSTOM_LABEL)).toBeTruthy()
    expect(screen.getByText('提交回答')).toBeTruthy()
    expect(screen.getByText('暂不回答')).toBeTruthy()
    // 「等待回答」必须明确写出来：否则用户不知道是模型在等他
    expect(screen.getByText('等待回答')).toBeTruthy()
    // 未作答时提交必须禁用（空提交语义是「拒绝」，走「暂不回答」那个独立按钮）。
    // 这条原先是独立用例，并进这里：同一个渲染、同一个判据，省掉一次完整挂载。
    expect((screen.getByText('提交回答') as HTMLButtonElement).disabled).toBe(true)
  })

  // 已删：`已有结果时收起为只读摘要`。同一行为在**历史回看**的真实入口上由
  // `ToolRow.test.tsx::缺 runId 但已作答 → 显示只读摘要` 断言（历史路径唯一到达卡片的
  // 方式，且断言的是同样两条：`询问用户` 在、`提交回答` 不在）。

  it('点选后「提交回答」启用，且提交载荷带上 call_id', async () => {
    const fetchSpy = vi.fn(async () => new Response(JSON.stringify({ ok: true }), { status: 202 }))
    vi.stubGlobal('fetch', fetchSpy)

    wrap(<AskCard runId="run-9" callId="call-7" args={ARGS} />)
    fireEvent.click(screen.getByText('继续'))
    const submit = screen.getByText('提交回答') as HTMLButtonElement
    expect(submit.disabled).toBe(false)
    fireEvent.click(submit)

    // 等一轮微任务让 request 发出去
    await vi.waitFor(() => expect(fetchSpy).toHaveBeenCalled())

    const [url, init] = fetchSpy.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toContain('/api/runs/run-9/answer')
    const body = JSON.parse(String(init?.body ?? '{}'))
    // ★ 这条是本 bug 的核心：缺 call_id 后端会 400，工具永远等不到投递
    expect(body.call_id).toBe('call-7')
    expect(body.cancelled).toBe(false)
    expect(body.answers).toEqual([{ question_index: 0, selected: ['继续'], custom: '' }])

    vi.unstubAllGlobals()
  })

  it('参数不合法时返回 null（退回通用工具行，不渲染半张卡）', () => {
    const { container } = wrap(<AskCard runId="r1" callId="c1" args={{ questions: [] }} />)
    expect(container.innerHTML).toBe('')
  })

  // 已删：`已有结果时收起为只读摘要`。同一行为在**历史回看**的真实入口上由
  // `ToolRow.test.tsx::缺 runId 但已作答 → 显示只读摘要` 断言（那是历史路径唯一到达卡片的
  // 方式）；本文件另写一遍等于为 `answered` prop 单独守一份形态。
})
