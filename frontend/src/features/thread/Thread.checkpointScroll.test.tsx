import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, render, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 接线层回归：**手动压缩上下文之后，视口必须留在底部，不得跳到检查点卡上**。
 *
 * 操作者原话（2026-11-01）：
 *
 * > 手动点击压缩上下文 会聚焦跳转到 🗜 上下文检查点 · 折叠 258 条 · 估算 386k → 33.4k
 * > 预期应该继续保持在底部
 *
 * 成因：第一版 `useCheckpointLanding` 照抄了「运行中插入」的三分布——贴底时产出
 * `focus`，`Thread` 拿到就 `scrollIntoView`。而检查点卡是**对话流第一行**
 * （后端 `surface_seq = MIN - 0.5`），于是那一次滚动就是「从底部跳到最顶」。
 *
 * 为什么必须在**接线层**再钉一遍（`useCheckpointLanding.test.ts` 已钉了纯逻辑）：
 * 本仓反复踩过的形态是「hook 逻辑对但宿主没按契约消费」。把 `Thread` 里的
 * `useCheckpointLanding(...)` 换回第一版（带 `pinned`）时，hook 那层用例可以
 * 照样绿，而用户照样被拽到顶。
 *
 * 四条实现约束（不这么写就是假绿）：
 * 1. **受控 `ResizeObserver`**：happy-dom 不实现布局，真 RO 永不回调。
 * 2. **可写的 `scrollHeight` / `clientHeight` / `scrollTop`**：happy-dom 里前两个是
 *    只读 getter 且不随内容变化，不注入就没法表达「贴底」与「内容长高」。
 * 3. **必须 stub `fetch`**：`useMessages` 是 `refetchOnMount: 'always'`，会用**真实**
 *    fetch 再拉一次；本机没有服务时它 reject，`Thread` 立刻渲染「连不上后端」错误条，
 *    整个对话流被卸载——之后的 `.f-thread__landed` 断言全部读不到（实测踩到）。
 * 4. **`setQueryData` 之后必须 `waitFor`**：React Query 的缓存通知走 notifyManager
 *    批处理，同步断言读到的是**更新前**的 DOM。
 */

type Geo = { scrollHeight: number; clientHeight: number }
let geo: Geo = { scrollHeight: 2000, clientHeight: 400 }

class FakeResizeObserver {
  static instances: FakeResizeObserver[] = []
  targets: Element[] = []
  constructor(public cb: ResizeObserverCallback) {
    FakeResizeObserver.instances.push(this)
  }
  observe(el: Element) {
    this.targets.push(el)
  }
  unobserve() {}
  disconnect() {
    this.targets = []
  }
  fire() {
    this.cb([], this as unknown as ResizeObserver)
  }
}

function patchGeometry(el: HTMLElement) {
  let top = 0
  Object.defineProperty(el, 'scrollHeight', { get: () => geo.scrollHeight, configurable: true })
  Object.defineProperty(el, 'clientHeight', { get: () => geo.clientHeight, configurable: true })
  Object.defineProperty(el, 'scrollTop', {
    get: () => top,
    set: (v: number) => {
      const max = Math.max(0, geo.scrollHeight - geo.clientHeight)
      top = Math.min(Math.max(0, v), max)
    },
    configurable: true,
  })
}

let seq = 100
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return { id: p.id ?? seq++, session_id: 's1', created_at: '2026-11-01T00:00:00Z', ...p, role: p.role } as ChatMessage
}

const envelope = (o: Record<string, unknown> = {}) =>
  JSON.stringify({
    summary: '## 早先做过的事',
    checkpoint: 'checkpoint …',
    tokens_before: 386000,
    tokens_after: 33400,
    dropped_count: 258,
    ...o,
  })

/** 记录每一次 `scrollIntoView` 的目标，用来判断「有没有人把视口拉走」。 */
let scrolled: Element[] = []
/** 后端此刻返回的消息（`fetch` stub 从它取，保证重拉不会把界面翻回旧快照）。 */
let served: ChatMessage[] = []

/**
 * 挂载并**等首屏那次重拉落定**再返回。
 *
 * 不可省：`useMessages` 是 `refetchOnMount: 'always'`，挂载即发一次 `fetch`。
 * 若不等它 resolve 就 `setQueryData`，那次在飞的响应会在稍后把缓存覆写回**旧**列表
 * （stub 读到的是调用时刻的 `served`）——检查点于是凭空消失，用例红在一个
 * 与产品无关的时序上。实测：不等时 `.f-ckpt` / `.f-thread__landed` 全为 null。
 */
async function mount(messages: ChatMessage[]) {
  seq = 100
  scrolled = []
  served = messages
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages, pending_inputs: [] })
  const utils = render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
  await waitFor(() => expect(qc.getQueryState(queryKeys.messages('s1'))?.fetchStatus).toBe('idle'))
  const el = document.querySelector('.f-thread__scroll') as HTMLElement
  patchGeometry(el)
  // 挂几何属性之后补一次贴底（hook 的首次布局计算发生在 patch 之前）
  act(() => {
    el.dispatchEvent(new Event('scroll'))
    for (const ro of FakeResizeObserver.instances) ro.fire()
  })
  return { ...utils, qc, el }
}

const atBottom = () => geo.scrollHeight - geo.clientHeight

/** 压缩落地：多出一张检查点卡，按后端的位置落在对话流**第一行**。 */
const landCheckpoint = (qc: QueryClient, checkpoint: ChatMessage) => {
  served = [checkpoint, msg({ id: 1, role: 'user', content: '提问' })]
  act(() => {
    qc.setQueryData(queryKeys.messages('s1'), { messages: served, pending_inputs: [] })
  })
}

beforeEach(() => {
  geo = { scrollHeight: 2000, clientHeight: 400 }
  FakeResizeObserver.instances = []
  served = []
  vi.stubGlobal('ResizeObserver', FakeResizeObserver)
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => {
    cb(0)
    return 0
  })
  vi.stubGlobal('cancelAnimationFrame', () => {})
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input)
      // 只关心消息端点；其余（health / sessions）给空数组，避免它们把界面推进错误分支。
      if (url.includes('/messages')) {
        return new Response(JSON.stringify({ messages: served, pending_inputs: [] }), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      return new Response(JSON.stringify([]), { status: 200, headers: { 'Content-Type': 'application/json' } })
    }),
  )
  Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
    scrolled.push(this)
  } as typeof Element.prototype.scrollIntoView
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('压缩落地：视口留在底部（不得跳到检查点卡上）', () => {
  /**
   * 核心回归。**反向对照**（已实测会红）：把 `Thread.tsx` 的
   * `useCheckpointLanding(rows, sessionId, isSuccess)` 换成第一版的三参形态
   * （带 `pinned`、贴底即 `setFocus`）→ 本条立刻变红：`scrollIntoView` 命中 `#ck-900`。
   */
  it('新检查点落地时：不发起任何滚动，位置仍在底部', async () => {
    const { qc, el } = await mount([msg({ id: 1, role: 'user', content: '提问' })])
    expect(el.scrollTop).toBe(atBottom())

    landCheckpoint(qc, msg({ id: 900, role: 'summary', content: envelope() }))
    await waitFor(() => expect(document.querySelector('.f-ckpt')).toBeTruthy())
    act(() => {
      el.dispatchEvent(new Event('scroll'))
      for (const ro of FakeResizeObserver.instances) ro.fire()
    })

    // 一次滚动都不该发生——尤其不该滚到那张卡上
    expect(scrolled.map((e) => e.id)).toEqual([])
    expect(el.scrollTop).toBe(atBottom())
    // 也不该出现「↓ 跳到最新」（那意味着被判成脱底了）
    expect(document.querySelector('.f-thread__jump')).toBeNull()
  })

  it('提示条如实报「折叠了多少条」，而不是检查点卡的个数', async () => {
    // 第一版写成 `已折叠 {prompt.length} 段`：一次压缩只产生 1 张卡，
    // 于是折掉 258 条的压缩被说成「已折叠 1 段」，而卡片头写「折叠 258 条」。
    const { qc } = await mount([msg({ id: 1, role: 'user', content: '提问' })])
    landCheckpoint(qc, msg({ id: 900, role: 'summary', content: envelope() }))
    await waitFor(() => expect(document.querySelector('.f-thread__landed')).toBeTruthy())
    const bar = document.querySelector('.f-thread__landed')!
    expect(bar.textContent).toContain('已折叠 258 条')
    expect(bar.textContent).toContain('视图停留在底部不变')
  })

  it('点「查看检查点」才滚动——这是唯一的滚动来源（人的明确动作）', async () => {
    const { qc } = await mount([msg({ id: 1, role: 'user', content: '提问' })])
    landCheckpoint(qc, msg({ id: 900, role: 'summary', content: envelope() }))
    await waitFor(() => expect(document.querySelector('.f-thread__landed')).toBeTruthy())
    const btn = [...document.querySelectorAll('.f-thread__landed button')].find(
      (b) => b.textContent === '查看检查点',
    ) as HTMLButtonElement
    expect(btn).toBeTruthy()
    act(() => {
      btn.click()
    })
    expect(scrolled.map((e) => e.id)).toEqual(['ck-900'])
    // 滚过去之后必须同步退出贴底（否则下一次流式增长会把人拽回底部，
    // 卡又被推到屏外）——观测点是「↓ 跳到最新」出现。
    expect(document.querySelector('.f-thread__jump')).toBeTruthy()
  })
})
