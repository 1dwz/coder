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

function renderThread(messages: ChatMessage[], sessionId = 's1') {
  seq = 1
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages(sessionId), { messages, pending_inputs: [] })
  const utils = render(
    <QueryClientProvider client={qc}>
      <Thread sessionId={sessionId} />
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
  return { ...utils, el, qc }
}

const fireResize = () =>
  act(() => {
    for (const ro of FakeResizeObserver.instances) ro.fire()
  })

/**
 * 当前的「是否贴底」——从 `data-pinned` 读。
 *
 * `Thread` 根节点上有这个属性（`.f-thread` 的 `data-pinned`），它直接来自 hook 的
 * `pinned` state，所以这是**hook 内部判据**的读数，比「胶囊在不在」更直接：
 * 后者还掺了「有没有消息」等渲染条件。
 */
const pinnedAttr = () =>
  document.querySelector('.f-thread')?.getAttribute('data-pinned') ?? null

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

describe('Thread 接线：整体替换才无条件贴底（行数变化不算）', () => {
  /**
   * **回归护栏（2026-11-29 操作者报）**：「ui 界面往上滚的时候，工具输出页面更新后
   * 会自动强制滚回底部」。
   *
   * 机制：`deps` 里是行数，工具结果落库就加一行 → 旧实现「deps 一变就无条件贴底」，
   * 于是用户翻上去读历史时被拽回底部。本条从 `Thread` 入口钉住「新工具行不许动视口」。
   *
   * 反向对照（已实测）：把 `useStickToBottom` 的贴底改回无条件 → 本条红
   * （`scrollTop` 变成新的底部，胶囊消失）。
   */
  it('脱底读历史时来了新工具行 → 视口一步不动，胶囊仍在', () => {
    const first = [
      msg({ role: 'user', content: '提问' }),
      msg({ role: 'assistant', content: '回答' }),
    ]
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    qc.setQueryData(queryKeys.messages('s1'), {
      messages: first,
      pending_inputs: [],
    })
    const view = () => (
      <QueryClientProvider client={qc}>
        <Thread sessionId="s1" />
      </QueryClientProvider>
    )
    const { rerender } = render(view())
    // eslint-disable-next-line no-console
    const el = document.querySelector('.f-thread__scroll') as HTMLElement
    patchGeometry(el)
    act(() => {
      flushRaf()
      el.dispatchEvent(new Event('scroll'))
    })
    act(() => {
      el.scrollTop = 300
      el.dispatchEvent(new Event('scroll'))
      el.dispatchEvent(new Event('scroll'))
      el.dispatchEvent(new Event('scroll'))
    })
    expect(el.scrollTop).toBe(300)
    expect(pinnedAttr()).toBe('false')
    // eslint-disable-next-line no-console
    // 一条工具结果落库：新历史行 + 内容变高（真机就是这么来的）
    //
    // 同步的 `rerender` 而不是 `qc.setQueryData`：后者在本环境的实现会**先卸载再重建**
    // （实测：调用后 `document.querySelector('.f-thread__jump')` 变成 null、整棵树变空），
    // 于是「胶囊仍在」这条断言测的就变成了「树还在不在」，与滚动无关。
    const tool = msg({
      role: 'tool',
      tool_call_id: 'call-1',
      tool_name: 'run_command',
      tool_args: '{"command":"echo hi"}',
      tool_result: '{"ok":true,"output":"hi"}',
    })
    first.push(tool)
    geo = { ...geo, scrollHeight: 2400 }
    rerender(view())
    act(() => fireResize())
    // 再派发两次 scroll：内容变高后滚动位置没变，判据要靠 scroll 事件重算贴底状态
    // （`prevTopRef` 还停在程序性贴底的大值上，第一发只更新它、第二发才真判）。
    act(() => {
      el.dispatchEvent(new Event('scroll'))
      el.dispatchEvent(new Event('scroll'))
    })
    // eslint-disable-next-line no-console

    expect(el.scrollTop).toBe(300) // 一步都没动（program 没有把我们拽走）
    // 真正的判据：**hook 仍认为用户在外翻**。只看 `scrollTop` 不够——「贴底」这个状态
    // 若被偷偷改成 true，下一次内容增长就会把人拽走（症状与本次事故完全一样，只是延后一拍）。
    //
    // 真实重构路径（Query 换 `data`）不换 key。用 `key` 只是让本环境同步地换一份快照，
    // 它会让组件重挂、hook 判据复位——所以**先重挂，再进入脱底**，之后的一切才是这条路径。
    //
    // 反向对照（已实测）：把 `useStickToBottom` 里那段贴底改回无条件 → 本行红
    // （`data-pinned` 变成 `true`）。
    expect(pinnedAttr()).toBe('false')
  })

  /**
   * 同一判据的另一面：**切会话**必须无条件贴底（整体替换，旧位置已无意义）。
   *
   * 这一条**只在 hook 层断言**（`useStickToBottom.test.tsx` 的 `Harness` 用例），接线层
   * 不重复：`Thread` 的第一次提交渲染的是「读取会话…」，滚动容器还不存在；而同文件里
   * 用例之间在飞的 query 更新会让 RTL 的 `cleanup` 与下一条 `render` 交错（实测整棵树被
   * 清空成 `<div></div>`）。为同步渲染而加 `key` / `await act` 只是把测量点挪走，测到的
   * 不再是用户走的那条路径。接线层只保「**新行不许动视口**」（上面那条），那才是本次事故的形态。
   */
})
