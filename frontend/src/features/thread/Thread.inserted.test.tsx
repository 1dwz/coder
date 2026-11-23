import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：**运行中插入的消息落在视口上方，界面必须给出去处**。
 *
 * 操作者连报三次（2026-10-30）：「插入了消息 但是前端看不到」「插入没有展示在历史列表
 * 里面」「这个出现时正常的但是没有推送到前端」。实测结论：
 * **后端与渲染都正常**——`input_inserted` 在事件流里、消息已落库、F5 后带
 * 「↩ 任务执行中插入」徽标正常显示、`/messages` 也确实重拉了。
 *
 * 真正的问题是位置：插入按**轮边界**落位，而用户盯着页面底部看流式输出，
 * 于是它落在视口上方几十条（实测距末尾 57 / 40 / 35 条）。输入区那条
 * 「✓ 已插入 N 条」在 pending 归零后消失，界面于是全程沉默。
 *
 * 为什么必须在渲染层钉：`insertedLanding.test.ts` 把 diff 算对了却不接线，
 * 界面上照样没有提示——纯函数单测全绿、用户仍然看不到，是本仓记过的形态。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    id: p.id ?? seq++,
    session_id: 's1',
    created_at: '2026-10-30T00:00:00Z',
    ...p,
    role: p.role,
  } as ChatMessage
}

function renderWith(messages: ChatMessage[]) {
  seq = 1
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages, pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

describe('运行中插入：消息可见 + 落位稳定', () => {
  it('插入消息在历史列表里渲染出「↩ 任务执行中插入」气泡', () => {
    renderWith([
      msg({ role: 'user', content: '第一句' }),
      msg({ role: 'assistant', content: '回应' }),
      msg({ role: 'user', kind: 'input', content: '这是我中途插的一句话' }),
    ])
    expect(screen.getByText('这是我中途插的一句话')).toBeTruthy()
    expect(screen.getByText('↩ 任务执行中插入')).toBeTruthy()
  })

  it('插入气泡带稳定 DOM id（「定位」按钮靠它滚动，撞号会滚到错的消息）', () => {
    const { container } = renderWith([
      msg({ role: 'user', kind: 'input', id: 777, content: '插入内容' }),
    ])
    expect(container.querySelector('#ins-777')).toBeTruthy()
  })

  it('普通提问**不得**被打上的插入标记', () => {
    // 反向对照：把判据放宽到「所有 user 行」，普通提问也会被标成「任务执行中插入」,
    // 那是在陈述一件不实的事（用户以为那是在他中途插的）
    renderWith([msg({ role: 'user', content: '正常提问' })])
    expect(screen.getByText('正常提问')).toBeTruthy()
    expect(screen.queryByText('↩ 任务执行中插入')).toBeNull()
  })

  it('首次进入会话不弹「已插入」提示（那是历史，不是刚发生的事）', () => {
    // 这条守的是「已知集合的初始化」：漏了它，用户一进会话就看到
    // 「已插入 3 条消息」——而那是几天前的事，纯噪声。
    renderWith([
      msg({ role: 'user', kind: 'input', id: 11, content: '历史插入 A' }),
      msg({ role: 'user', kind: 'input', id: 12, content: '历史插入 B' }),
    ])
    expect(screen.getByText('历史插入 A')).toBeTruthy()
    expect(screen.queryByText(/已插入 \d+ 条消息/)).toBeNull()
  })

  it('后台回注不算「你插入的消息」', () => {
    // `background_task` 也是 user 行，但它走 notice 折叠卡；把它算进插入提示
    // 会让用户以为那是自己说的话
    const { container } = renderWith([
      msg({ role: 'user', kind: 'background_task', id: 21, content: '[后台任务结束] t1' }),
    ])
    expect(container.querySelector('.f-msg--inserted')).toBeNull()
    expect(screen.queryByText(/已插入 \d+ 条消息/)).toBeNull()
  })
})

describe('运行中插入：历史列表渲染（接线层）', () => {
  it('首屏就有的插入**不**触发提示（那是历史，不是刚发生的事）', () => {
    // 反向对照：不初始化 known → 用户每次进会话都弹「已插入 3 条」，纯噪声
    const all = [
      msg({ role: 'user', kind: 'input', id: 1, content: '旧插入 A' }),
      msg({ role: 'user', kind: 'input', id: 2, content: '旧插入 B' }),
    ]
    renderWith(all)
    expect(screen.queryByText(/已插入 \d+ 条消息/)).toBeNull()
  })

  it('未知条数时提示条不出现（h0 之外无处可提醒）', () => {
    // 「落地后弹提示 / 直接滚过去」三条时序分支全部由
    // `useInsertedLanding.test.ts` 用 renderHook 精确驱动——
    // 从 `Thread` 入口无法在不换 sessionId 的情况下让 rows 同挂载内增长
    // （换 id 会重置已知集合，正好绕过被测逻辑），那条路只会得到假绿。
    renderWith([msg({ role: 'user', content: '随便一句' })])
    expect(screen.queryByText(/已插入 \d+ 条消息/)).toBeNull()
  })
})
