import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, render } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 接线层：`Thread` 必须真的用上 `useStickToBottom`。
 *
 * 为什么单有 `useStickToBottom.test.tsx` 不够：那个文件测的是 hook 自身对不对。
 * 而本仓反复踩过的形态是「逻辑写对了但没接线」——把 `Thread` 里的
 * `useStickToBottom(...)` 删掉、换回旧的「依赖 rows.length 的 effect」，
 * hook 的用例照样全绿，用户照样看到滚动错位。
 *
 * 守的真实事故（2026-10-31，操作者报「前端滚动出现 bug / 就是滚动重叠」）：
 * 贴底时展开一张卡片，视口停在半路（真机 `gap = 39 / 246 / 60px`），
 * 新内容堆到下方、浮动胶囊压在工具行文字上。
 *
 * 两条实现约束（不这么写就是假绿）：
 * 1. **受控 `ResizeObserver`**：happy-dom 不实现布局，真 RO 永不回调。
 * 2. **可写的 `scrollHeight`**：happy-dom 里它是只读 getter，不注入就没法
 *    模拟「展开卡片把内容撑高」。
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

/**
 * 受控帧队列（帧序见 `beforeEach` 里的注释）。
 *
 * 首屏那两次「下一帧再贴一次」也在这条队列里，所以**渲染之后必须冲一次**，
 * 否则后续读数停在未贴底的状态（实测 `scrollTop` 停在 0）。
 */
let rafQueue: FrameRequestCallback[] = []
const flushRaf = () => {
  const q = rafQueue
  rafQueue = []
  for (const cb of q) cb(0)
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

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return { id: p.id ?? seq++, session_id: 's1', created_at: '2026-10-31T00:00:00Z', ...p, role: p.role } as ChatMessage
}

function renderThread(messages: ChatMessage[]) {
  seq = 1
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages, pending_inputs: [] })
  const utils = render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
  const el = document.querySelector('.f-thread__scroll') as HTMLElement
  // 只装一次，且**必须在渲染之后**：`Thread` 在 `useMessages` 未就绪时渲染的是
  // 「读取会话…」，那个 div 根本不是滚动区。装早了会挂到一个即将被卸载的节点上。
  if (el && !(el as unknown as { __geo?: boolean }).__geo) {
    patchGeometry(el)
    ;(el as unknown as { __geo?: boolean }).__geo = true
    // 挂上几何属性后再让 hook 贴一次底（它的首次布局计算发生在 patch 之前）
    act(() => {
      el.dispatchEvent(new Event('scroll'))
      flushRaf()
      for (const ro of FakeResizeObserver.instances) ro.fire()
    })
  }
  return { ...utils, el }
}

const fireResize = () =>
  act(() => {
    for (const ro of FakeResizeObserver.instances) ro.fire()
  })

beforeEach(() => {
  geo = { scrollHeight: 2000, clientHeight: 400 }
  FakeResizeObserver.instances = []
  rafQueue = []
  vi.stubGlobal('ResizeObserver', FakeResizeObserver)
  // rAF 入队而不是立即执行：就地结算发生在 rAF 里，而真实帧序是
  // 「click → 默认动作/内容长高 → rAF 结算 → ResizeObserver」。
  // 同步执行会把结算挤到内容长高之前，与真机行为相反（hook 那组已踩过）。
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => {
    rafQueue.push(cb)
    return rafQueue.length
  })
  vi.stubGlobal('cancelAnimationFrame', () => {})
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('Thread 接线：展开卡片后贴底跟随必须生效', () => {
  /**
   * 核心回归。**反向对照**：把 `Thread.tsx` 里的
   * `const stick = useStickToBottom([...])` 换回旧的「依赖 rows.length 的 effect」，
   * 本条即红（`scrollTop` 停在原处）。
   */
  it('贴底时内容长高（展开卡片的等价物）→ 视口跟到新底部', () => {
    const { el } = renderThread([
      msg({ role: 'user', content: '提问' }),
      msg({ role: 'assistant', content: '回答' }),
    ])
    // 首屏已贴底：2000 - 400
    expect(el.scrollTop).toBe(1600)

    // 展开一张结论卡 / 思考过程：内容 +246（真机实测读数）
    geo = { ...geo, scrollHeight: 2246 }
    fireResize()

    expect(el.scrollTop).toBe(1846)
    // 跟得上就不该出现「↓ 跳到最新」
    expect(document.querySelector('.f-thread__jump')).toBeNull()
  })

  it('脱底读历史时内容增长 → 不动视口，并出现「↓ 跳到最新」', () => {
    const { el } = renderThread([msg({ role: 'user', content: '提问' })])
    act(() => {
      el.scrollTop = 300
      el.dispatchEvent(new Event('scroll'))
      el.dispatchEvent(new Event('scroll'))
    })

    geo = { ...geo, scrollHeight: 2246 }
    fireResize()

    expect(el.scrollTop).toBe(300)
    expect(document.querySelector('.f-thread__jump')).toBeTruthy()
  })

  /**
   * 贴底时点开真实的折叠卡（`Thread` 里的「思考过程」`<details>`）：
   * 视口必须**一步不动**，卡头留在原地。
   *
   * 为何接线层必须再测一遍（除了 hook 那组）：本仓反复踩的形态是「逻辑写对了但没接线」——
   * 把 `useStickToBottom(...)` 换掉、或把容器的 click 监听从 hook 里去掉，
   * hook 的单测照样全绿，而用户看到的仍是卡头被顶出去。
   *
   * **反向对照**（已实测会红）：注掉 `useStickToBottom` 里的
   * `el.addEventListener('click', onFoldClick, true)`，本条即红（`scrollTop` 变 1846）。
   */
  it('贴底时点开思考过程卡 → 视口不动，卡头不被顶出视口', () => {
    const { el } = renderThread([
      msg({ role: 'user', content: '提问' }),
      msg({ role: 'assistant', content: '回答', reasoning: '我先看看文件，再决定改哪里' }),
    ])
    expect(el.scrollTop).toBe(1600) // 首屏贴底：2000 - 400

    const summary = document.querySelector('.f-reasoning > summary') as HTMLElement
    expect(summary).toBeTruthy() // 思考过程卡真的渲染了
    // 真实几何：卡头在视口中部（不装这个就测不出「被顶出上沿」）
    Object.defineProperty(summary, 'getBoundingClientRect', {
      value: () => {
        const top = 100 - el.scrollTop
        return { top, bottom: top + 20, left: 0, right: 400, width: 400, height: 20, x: 0, y: top, toJSON: () => ({}) }
      },
      configurable: true,
    })
    const before = summary.getBoundingClientRect().top

    act(() => {
      summary.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    geo = { ...geo, scrollHeight: 2246 }
    act(() => flushRaf())
    fireResize()

    expect(el.scrollTop).toBe(1600) // 一步未动（不是 1846）
    expect(summary.getBoundingClientRect().top).toBe(before)
  })
})
