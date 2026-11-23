import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：**压缩上下文之后，对话流里必须出现一条检查点**。
 *
 * 操作者原话（2026-10-31）：「压缩上下文后应该插入一条消息」。
 *
 * 实测结论：后端一直是对的——检查点行落在被折叠区间的起点
 * （`surface_seq = MIN - 0.5`），`load_history` 也一直把它当可见行返回
 * （该会话可见流第 1/56 位就是它）。缺的是前端这一行：`cut.ts` 把
 * `role='summary'` 归进「system 等其它角色：不渲染」丢掉了。
 *
 * 于是用户看到的完整时间线是——「点压缩 → 输入区一句提示 5 秒后消失 →
 * 对话框里那批消息凭空没了，什么都没说明」。最自然的解读是「历史被删了」。
 *
 * 为什么必须在**渲染层**再钉一遍：`cut.test.ts` 把行切对了却不接线，
 * 界面上照样什么都没有——纯函数单测全绿、用户仍然看不见，是本仓记过的形态。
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

const envelope = (o: Record<string, unknown> = {}) =>
  JSON.stringify({
    summary: '## 早先做过的事\n- 修了 F5 跳转',
    checkpoint: 'This is an automatically generated checkpoint …',
    tokens_before: 266324,
    tokens_after: 47087,
    dropped_count: 470,
    ...o,
  })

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

describe('压缩后：对话流里出现检查点卡', () => {
  it('卡片渲染出来，并写明折叠了多少条、token 变化', () => {
    const { container } = renderWith([
      msg({ role: 'summary', content: envelope() }),
      msg({ role: 'user', content: '继续' }),
    ])
    expect(container.querySelector('.f-ckpt')).toBeTruthy()
    const head = container.querySelector('.f-ckpt__head')!
    expect(head.textContent).toContain('上下文检查点')
    expect(head.textContent).toContain('折叠 470 条')
    // 口径来自 `text/format.ts`，不在此另算一套：47087 < 100000 → 保留一位小数（`47.1k`），
    // 266324 ≥ 100000 → 取整（`266k`）。这条断言就是「别自己写一套 tok 格式」的化身。
    expect(head.textContent).toContain('266k')
    expect(head.textContent).toContain('47.1k')
  })

  it('摘要正文可展开看（默认折叠，不把压缩后的对话推走几屏）', () => {
    // 实测摘要 19381 字符：整段铺开会把「压缩之后真正发生了什么」推到几屏之外，
    // 而用户来这里就是要接着看那段。
    const { container } = renderWith([msg({ role: 'summary', content: envelope() })])
    const details = container.querySelector('details.f-ckpt__fold') as HTMLDetailsElement
    expect(details).toBeTruthy()
    expect(details.open).toBe(false)
    const body = container.querySelector('.f-ckpt__body')!
    expect(body.textContent).toContain('修了 F5 跳转')
  })

  it('被折叠的消息**不在**列表里（判据是后端 superseded_by，不是前端过滤）', () => {
    // 这条守的是「别在渲染层再算一遍该藏谁」：可见性只有一个权威（后端），
    // 前端只负责把检查点画出来。
    renderWith([msg({ role: 'summary', content: envelope() }), msg({ role: 'user', content: '压缩之后的新一句' })])
    expect(screen.getByText('压缩之后的新一句')).toBeTruthy()
    expect(screen.queryByText('压缩之前的旧一句')).toBeNull()
  })

  it('没有正文的检查点如实说「没有可显示的摘要」，不装作有', () => {
    // 空卡 + 「已折叠」徽标会让人以为摘要生成失败了。硬裁剪降级路径
    // （`apply_hard_trim`）与坏信封都会走到这里。
    const { container } = renderWith([msg({ role: 'summary', content: JSON.stringify({ summary: '' }) })])
    expect(container.querySelector('.f-ckpt__empty')).toBeTruthy()
    expect(container.querySelector('.f-ckpt__body')).toBeNull()
  })

  it('普通消息里不会冒出检查点卡（反向对照：判据不能放宽到「所有非 user 行」）', () => {
    const { container } = renderWith([
      msg({ role: 'user', content: '问一句' }),
      msg({ role: 'assistant', content: '答一句' }),
    ])
    expect(container.querySelector('.f-ckpt')).toBeNull()
  })

  it('检查点卡带稳定 DOM id（提示条的「查看检查点」靠它定位）', () => {
    // 这张卡落在对话流**最上面**，而用户盯着底部。没有 id，提示条上的按钮就是死键。
    const { container } = renderWith([msg({ id: 258056, role: 'summary', content: envelope() })])
    const card = container.querySelector('.f-ckpt')!
    expect(card.id).toBe('ck-258056')
  })
})

/**
 * 回归：「压缩后界面没有任何反馈」。
 *
 * 操作者手动驱动实测：压缩**成功**（220k → 56.1k）、检查点卡**渲染了**
 * （CDP 探针在对话流里数出 3 张 `.f-ckpt`），但用户的反应仍是
 * 「没有变化 没有反应」——因为那张卡在对话流的第一行，中间隔着整个被折叠区间
 * （实测 343 条），而用户在底部。
 *
 * 所以需要一条**能看见并点过去**的提示，与「已插入 N 条」同一形态。
 * 这里只钉「首屏不弹」（那会一进会话就说「刚压缩过」）；
 * 「重拉后多出检查点 → 弹提示」的完整链路由 `useCheckpointLanding.test.ts`
 * 用 `renderHook` 精确驱动（与插入那边同一分工）。
 */
describe('压缩落地后：给出「检查点在上方」的去处', () => {
  it('首屏就有的检查点不弹提示（那是几天前压的，不是刚发生的）', () => {
    const { container } = renderWith([
      msg({ id: 258056, role: 'summary', content: envelope() }),
      msg({ id: 258057, role: 'user', content: '继续' }),
    ])
    expect(container.querySelector('.f-ckpt')).toBeTruthy()
    expect(container.querySelector('.f-thread__landed')).toBeNull()
  })
})
