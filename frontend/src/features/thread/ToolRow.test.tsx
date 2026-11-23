import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { ToolRow } from './ToolRow'

/**
 * 回归：`ToolRow` 必须把 `ask_user_question` **接入**提问卡。
 *
 * 为什么单独写这条（2026-10-28 实测教训）：我先写了 `AskCard.test.tsx`，
 * 它直接渲染 `<AskCard>` 组件，全部通过。但把 `ToolRow` 里的接入条件改坏
 * （等价于「这张卡根本没被用到」）之后，**45 个用例仍然全绿** ——
 * 因为没有任何一条用例走过「工具行 → 卡片」这一步。
 *
 * 这正是「测了组件、没测接线」的假绿：组件再完美，只要没接进去，
 * 用户看到的还是那个永远 `running` 的工具行。
 *
 * 判据是**从 ToolRow 入口渲染**，断言出现「等待回答」与选项，
 * 而不是去断言 AskCard 的内部实现。
 */

function wrap(ui: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } })
  return render(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>)
}

const ASK_ARGS = {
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

describe('ToolRow 接线：阻塞工具必须有对应卡片', () => {
  it('ask_user_question 渲染成提问卡（不是普通工具行）', () => {
    wrap(<ToolRow name="ask_user_question" args={ASK_ARGS} running runId="r1" callId="c1" />)
    // 卡片特征：等待提示 + 提交入口
    expect(screen.getByText('等待回答')).toBeTruthy()
    expect(screen.getByText('提交回答')).toBeTruthy()
    // 普通工具行的特征（折叠箭头 + ok/进行中 徽标）不该出现
    expect(screen.queryByText('进行中')).toBeNull()
  })

  it('缺 callId 时退回普通工具行（卡片无法提交，渲染它只会误导）', () => {
    wrap(<ToolRow name="ask_user_question" args={ASK_ARGS} running runId="r1" />)
    expect(screen.queryByText('提交回答')).toBeNull()
    expect(screen.getByText('进行中')).toBeTruthy()
  })

  it('缺 runId 且未作答 → 退回普通工具行（无法提交，渲染可点卡只会拿到 409）', () => {
    wrap(<ToolRow name="ask_user_question" args={ASK_ARGS} running callId="c1" />)
    expect(screen.queryByText('提交回答')).toBeNull()
  })

  it('缺 runId 但**已作答** → 显示只读摘要（不能让历史里的提问凭空消失）', () => {
    // 历史路径拿不到 runId（消息表只有 call_id），而 run 早已结束。
    // 此时必须给只读摘要，否则用户回看时看不到「模型问了什么、我答了什么」，
    // 历史里只剩一行裸 tool 行 —— 本轮实测踩到。
    wrap(
      <ToolRow
        name="ask_user_question"
        args={ASK_ARGS}
        result={'「要继续吗」=「继续」'}
        running={false}
        callId="c1"
        answeredOnly
      />,
    )
    expect(screen.getByText('询问用户')).toBeTruthy()
    expect(screen.getByText(/要继续吗/)).toBeTruthy()
    // 摘要里不给可点提交
    expect(screen.queryByText('提交回答')).toBeNull()
  })

  it('参数不合法时退回普通工具行（不渲染半张卡）', () => {
    wrap(<ToolRow name="ask_user_question" args={{ questions: [] }} running runId="r1" callId="c1" />)
    expect(screen.queryByText('提交回答')).toBeNull()
    expect(screen.getByText('进行中')).toBeTruthy()
  })

})
