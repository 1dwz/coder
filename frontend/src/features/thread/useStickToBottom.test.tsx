import { act, render } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { useStickToBottom } from './useStickToBottom'

/**
 * 贴底跟随的接线层。
 *
 * 守的真实事故（2026-10-31，操作者报「前端滚动出现 bug / 就是滚动重叠」）：
 * 旧实现的跟随只依赖 `[rows.length, liveBlocks.length, ...]`，而**展开一张卡片**
 * 不改这两个 length → effect 不跑 → 视口停在半路，新内容堆到下方，
 * `↓ 跳到最新` 浮出来压在正文上。
 *
 * 真机读数（会话 `67505f73`，贴底时依次展开三张卡）：
 * `gap = 39 / 246 / 60 px`，三次全部没跟上。
 *
 * 两条实现约束（不这么写就是假绿）：
 * 1. **必须用受控的假 `ResizeObserver`**：happy-dom 不实现布局，真实 RO 永不回调，
 *    整组测试会「全绿但什么都没验」。
 * 2. **必须给元素装上可写的 `scrollHeight` / `clientHeight`**：happy-dom 里它们
 *    只有 getter，且不随内容变化——不注入就没法模拟「展开卡片把内容撑高」。
 */

/** 受控几何：测试通过改它来模拟内容长高。 */
type Geo = { scrollHeight: number; clientHeight: number }
let geo: Geo = { scrollHeight: 1000, clientHeight: 400 }

/** 受控 ResizeObserver：手动触发回调。 */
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
  /** 手动触发「被观察内容的尺寸变了」。 */
  fire() {
    this.cb([], this as unknown as ResizeObserver)
  }
}

/**
 * 受控帧队列。
 *
 * **不能把 rAF 写成同步执行**（旧写法就是）：本轮的就地结算发生在 rAF 里，
 * 而真实浏览器的帧序是
 *   1. 派发 click（监听器快照位置）
 *   2. 默认动作应用（`<details>` 展开、内容变高）
 *   3. rAF 回调（布局已结算，能读到展开后的真实位置）
 *   4. ResizeObserver 回调
 * 同步 rAF 会把第 3 步挤到第 2 步之前，结算时内容还没长高 → 结算被跳过，
 * 测试于是与真机行为相反。所以回调入队，由用例在「内容已长高」后调 `flushRaf()`。
 */
let rafQueue: FrameRequestCallback[] = []
const flushRaf = () => {
  const q = rafQueue
  rafQueue = []
  for (const cb of q) cb(0)
}

/** 触发所有观察者的回调（= 内容长高的那一帧）。
 *
 * 先补一条**浏览器语义**：内容变短时，真实浏览器在布局阶段就把 `scrollTop`
 * 钳制到新的 `scrollHeight - clientHeight`。本测试的假几何只在 `set` 里钳制，
 * 不会因 `scrollHeight` 变小而主动收缩——不补这一步，「收起一张卡」会留下一个
 * 超过上限的 `scrollTop`（实测 846，上限已降到 600），后续判据全部失真。
 * 增长时这一句是 no-op（`scrollTop` 不会超上限），不影响其它用例。
 */
const fireResize = () => {
  const sc = document.querySelector('.f-thread__scroll') as HTMLElement | null
  if (sc) sc.scrollTop = sc.scrollTop // 自赋值即可触发 setter 里的钳制
  act(() => {
    for (const ro of FakeResizeObserver.instances) ro.fire()
  })
}

/**
 * 给真实 DOM 元素装上浏览器语义：
 * - `scrollHeight` / `clientHeight` 读 `geo`
 * - `scrollTop` 写入时按 `scrollHeight - clientHeight` 钳制（浏览器就是这么做的）
 */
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

function Harness({
  deps = [] as unknown[],
  sessionKey,
}: {
  deps?: unknown[]
  sessionKey?: unknown
}) {
  const stick = useStickToBottom(deps, sessionKey)
  return (
    <div className="f-thread">
      <div
        className="f-thread__scroll"
        ref={(el) => {
          // 只装一次：ref 回调每次重渲染都会跑，重装会把 scrollTop 重置为 0
          if (el && !(el as unknown as { __geoPatched?: boolean }).__geoPatched) {
            patchGeometry(el)
            ;(el as unknown as { __geoPatched?: boolean }).__geoPatched = true
          }
          stick.scrollRef.current = el
        }}
        data-pinned={String(stick.pinned)}
      >
        <div className="row" />
      </div>
      {!stick.pinned ? (
        <button type="button" className="f-thread__jump" onClick={stick.jumpToLatest}>
          ↓ 跳到最新
        </button>
      ) : null}
    </div>
  )
}

const scroller = () => document.querySelector('.f-thread__scroll') as HTMLElement
const pinnedOf = () => scroller().getAttribute('data-pinned')
/** 模拟「内容长高 N px」（展开卡片 / 图片加载 / 流式吐字）。 */
const grow = (by: number) => {
  geo = { ...geo, scrollHeight: geo.scrollHeight + by }
}
/** 模拟用户往上翻到某个位置（派发 scroll，让判据看到 scrollTop 变小）。 */
const scrollUpTo = (top: number) => {
  act(() => {
    scroller().scrollTop = top
    scroller().dispatchEvent(new Event('scroll'))
    // 事件处理里会读 scrollTop 与上次值比较；再派发一次让 prevTop 落定
    scroller().dispatchEvent(new Event('scroll'))
  })
}

beforeEach(() => {
  geo = { scrollHeight: 1000, clientHeight: 400 }
  FakeResizeObserver.instances = []
  rafQueue = []
  vi.stubGlobal('ResizeObserver', FakeResizeObserver)
  // rAF 入队而不是立即执行（帧序见 `rafQueue` 的注释）；用例在内容长高后自己 `flushRaf()`。
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => {
    rafQueue.push(cb)
    return rafQueue.length
  })
  vi.stubGlobal('cancelAnimationFrame', () => {})
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('贴底跟随：内容增长（展开卡片）后必须跟上', () => {
  /**
   * 核心回归。**反向对照**：把 hook 里的 `new ResizeObserver(follow)` 那条订阅
   * 删掉（回到「只在 deps 变化时贴底」），本组即红。
   */
  it('贴底时内容长高 → 自动跟到新底部（这就是「展开卡片」的场景）', () => {
    render(<Harness />)
    const el = scroller()
    expect(el.scrollTop).toBe(600) // 1000 - 400

    // 模拟「展开结论卡 files」：内容 1000 → 1246（真机实测 +246）
    grow(246)
    fireResize()

    expect(el.scrollTop).toBe(846)
    expect(pinnedOf()).toBe('true')
  })

  it('连续多次增长都跟得上（真机三次展开 39 / 246 / 60）', () => {
    render(<Harness />)
    const el = scroller()
    for (const by of [39, 246, 60]) {
      grow(by)
      fireResize()
      expect(el.scrollTop).toBe(geo.scrollHeight - geo.clientHeight)
    }
    expect(pinnedOf()).toBe('true')
  })

  /**
   * 反向：用户往上翻读历史时，任何增长都不许把他拽走。
   * **反向对照**：删掉 `follow` 里的 `if (!pinnedRef.current) return` → 本组必红。
   */
  it('脱底（用户翻上去了）时内容增长 → 绝不跟随，并给出胶囊', () => {
    render(<Harness />)
    const el = scroller()
    scrollUpTo(200)
    expect(pinnedOf()).toBe('false')

    grow(246)
    fireResize()

    expect(el.scrollTop).toBe(200) // 一步都没动
    expect(pinnedOf()).toBe('false')
    expect(document.querySelector('.f-thread__jump')).toBeTruthy()
  })

  it('点「↓ 跳到最新」回到底部并重新进入跟随', () => {
    render(<Harness />)
    const el = scroller()
    scrollUpTo(200)
    act(() => {
      ;(document.querySelector('.f-thread__jump') as HTMLButtonElement).click()
    })
    expect(el.scrollTop).toBe(600)
    expect(pinnedOf()).toBe('true')

    grow(246)
    fireResize()
    expect(el.scrollTop).toBe(846)
  })

  /**
   * 程序性贴底不得把自己判成脱底。
   *
   * **反向对照**：把 `stick.ts::nextPinned` 改回「不在底部就返回 false」
   * （旧实现的无条件覆盖语义）→ 本组必红。
   */
  it('跟随自身引起的离底（内容又长了）不把状态打成脱底', () => {
    render(<Harness />)
    // 贴底写入后、异步 scroll 事件到达之前，内容又长高了
    grow(1000) // scrollHeight 2000，此刻 scrollTop 仍是 600，距底 1000
    act(() => {
      scroller().dispatchEvent(new Event('scroll'))
    })
    expect(pinnedOf()).toBe('true')
  })

  it('内容不足一屏时不出现胶囊（没有可滚动的余地）', () => {
    render(<Harness />)
    geo = { scrollHeight: 300, clientHeight: 400 }
    act(() => {
      scroller().dispatchEvent(new Event('scroll'))
    })
    expect(pinnedOf()).toBe('true')
    expect(document.querySelector('.f-thread__jump')).toBeNull()
  })
})

describe('首屏 / 切会话：整体替换时无条件贴底，行数变化不算', () => {
  it('切会话（sessionKey 变了）时重新贴底，即使之前脱底', () => {
    const { rerender } = render(<Harness deps={[0]} sessionKey="s1" />)
    const el = scroller()
    scrollUpTo(100)
    expect(pinnedOf()).toBe('false')

    geo = { scrollHeight: 3000, clientHeight: 400 }
    rerender(<Harness deps={[0]} sessionKey="s2" />)
    expect(el.scrollTop).toBe(2600)
    expect(pinnedOf()).toBe('true')
  })

  /**
   * **回归护栏（2026-11-29 操作者报）**：「ui 界面往上滚的时候，工具输出页面更新后
   * 会自动强制滚回底部」。
   *
   * 成因就是「`deps` 一变就无条件贴底」：`deps` 里是行数，而工具开始（新 live 块）与
   * 工具结果落库（新历史行）都会改它——用户在翻读历史时，每来一条工具输出就被拽回底部。
   *
   * 反向对照（已实测）：把 `useStickToBottom` 里那段贴底改回「无条件执行」（去掉
   * `if (sessionChanged)`）→ 本条即红（`scrollTop` 变 600，胶囊消失）。
   */
  it('同一会话里来了新行 / 新工具块（deps 变）→ 绝不动视口，仍为脱底', () => {
    const { rerender } = render(<Harness deps={[1]} sessionKey="s1" />)
    const el = scroller()
    scrollUpTo(200)
    expect(pinnedOf()).toBe('false')

    // 工具开始 → live 块 +1；工具结果落库 → 历史行 +1：内容也随之上移变高
    geo = { scrollHeight: 1246, clientHeight: 400 }
    rerender(<Harness deps={[2]} sessionKey="s1" />)
    rerender(<Harness deps={[3]} sessionKey="s1" />)

    expect(el.scrollTop).toBe(200) // 一步都没动
    expect(pinnedOf()).toBe('false')
    expect(document.querySelector('.f-thread__jump')).toBeTruthy()
  })

  /** 同一会话里新行到达，但用户本就贴底 → 照常跟到新底部（别把跟随一起弄坏）。 */
  it('贴底时来了新行 → 跟到新底部', () => {
    const { rerender } = render(<Harness deps={[1]} sessionKey="s1" />)
    const el = scroller()
    expect(el.scrollTop).toBe(600) // 1000 - 400

    geo = { scrollHeight: 1246, clientHeight: 400 }
    rerender(<Harness deps={[2]} sessionKey="s1" />)
    // 真实浏览器：新子项被观察后，RO 会对它派发一次初始通知 → 跟随。
    // 本测试的假 RO 不会自己回调，所以这里显式补一发（不补就是「跟着测了个假的」）。
    fireResize()

    expect(el.scrollTop).toBe(846)
    expect(pinnedOf()).toBe('true')
  })
})

/**
 * 展开一张卡：**贴底时必须就地展开，不得把开关顶出视口**（2026-11 操作者报）。
 *
 * 原话：「遇到长卡片展开后不方便收缩」——澄清后：静态（脱底）时开关就在原地很好操作，
 * 有问题的是**运行中（贴底）**：内容看起来是**向上**展开的，刚点的开关跑掉了。
 *
 * 真机成因：`follow()` 把「流量吐字」与「用户点开卡片」当成同一类事件（都是子项长高），
 * 两者都贴到新底部 → 卡头被顶出上沿。几何上无法区分，只能靠**用户手势**（点击）识别。
 *
 * 这组用例的几何模型（happy-dom 不排版，必须自己算）：
 *   控件屏幕位置 = 滚动区上沿 - scrollTop + 它在内容里的偏移
 * 于是「控件被往上推」只在 scrollTop 变大时发生——正是我们要区分的那个量。
 */
describe('用户点开一张卡：贴底时就地展开（开关留在原地）', () => {
  /** 滚动区上沿在屏幕上的 y（固定值，只用于算相对位移） */
  const SCREEN_TOP = 100

  /** 给控件装上真实几何：它在内容里的偏移固定，屏幕位置随 scrollTop 变化。 */
  function patchRect(el: Element, offsetInContent: number) {
    Object.defineProperty(el, 'getBoundingClientRect', {
      value: () => {
        const top = SCREEN_TOP - scroller().scrollTop + offsetInContent
        return { top, bottom: top + 20, left: 0, right: 400, width: 400, height: 20, x: 0, y: top, toJSON: () => ({}) }
      },
      configurable: true,
    })
  }

  /** 带一张折叠卡的接线：卡头偏移 900（内容高 1000 时它的底就是内容底）。 */
  function FoldHarness() {
    const stick = useStickToBottom([])
    return (
      <div className="f-thread">
        <div
          className="f-thread__scroll"
          ref={(el) => {
            if (el && !(el as unknown as { __geoPatched?: boolean }).__geoPatched) {
              patchGeometry(el)
              ;(el as unknown as { __geoPatched?: boolean }).__geoPatched = true
            }
            stick.scrollRef.current = el
          }}
          data-pinned={String(stick.pinned)}
        >
          <div className="row" />
          <details className="f-card" data-testid="card">
            <summary>展开卡</summary>
            <div className="body" />
          </details>
        </div>
        {!stick.pinned ? (
          <button type="button" className="f-thread__jump" onClick={stick.jumpToLatest}>
            ↓ 跳到最新
          </button>
        ) : null}
      </div>
    )
  }

  const card = () => document.querySelector('[data-testid="card"]') as HTMLDetailsElement
  const summaryOf = () => card().querySelector('summary') as HTMLElement

  /**
   * 点一下折叠开关。
   *
   * **不得手动翻转 `card().open`**：happy-dom 的 `<details>` 已实现默认动作，
   * 派发 `click` 后 `open` 会自行翻转（实测 `click` 前 `false` → 后 `true`）。
   * 手动再翻一次等于把开关拨回去，测试会「看着跑完但什么都没验」。
   *
   * 另一个实测事实：默认动作发生在**任何监听器之后**——捕获阶段与冒泡阶段的
   * 监听器读到的都还是旧值（`open@container-capture=false` / `open@bubble=false`），
   * 所以 hook 在捕获阶段快照位置是安全的。
   */
  const clickFold = () => {
    act(() => {
      summaryOf().dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
  }

  /**
   * 完整的「用户展开一张卡」一帧，按真实浏览器帧序执行：
   *   1. click（监听器快照）2. 默认动作 + 内容变高 3. rAF 结算 4. ResizeObserver
   * 漏掉第 3 步（`flushRaf()`）结算就不发生；把第 3 步提到第 2 步之前也等于没发生。
   */
  const expandCard = (by: number) => {
    clickFold()
    grow(by)
    act(() => flushRaf())
    fireResize()
  }

  it('贴底时点开卡 → 开关的屏幕位置不变（内容向下长，不跟到新底部）', () => {
    render(<FoldHarness />)
    const el = scroller()
    patchRect(summaryOf(), 900)
    expect(el.scrollTop).toBe(600) // 1000 - 400
    const before = summaryOf().getBoundingClientRect().top

    // 展开：内容 1000 → 1246（真机实测 +246）
    expandCard(246)

    // 核心断言：**视口一步未动**，所以开关一个像素也没被推上去
    expect(el.scrollTop).toBe(600)
    expect(summaryOf().getBoundingClientRect().top).toBe(before)
    // 内容已到视口下方 246px → 不再贴底，改为出胶囊（与脱底读历史完全一致的形态）
    expect(pinnedOf()).toBe('false')
    expect(document.querySelector('.f-thread__jump')).toBeTruthy()
  })

  /**
   * 反向对照（已实测会红）：把 `onFoldClick` 里的
   * `requestAnimationFrame(() => settleFold(...))` 整行删掉，本条即红（卡头被顶上去 246px）。
   */
  it('点开后卡头仍在视口内（不得被顶出上沿）', () => {
    render(<FoldHarness />)
    const el = scroller()
    patchRect(summaryOf(), 500) // 卡头在视口中部
    const before = summaryOf().getBoundingClientRect().top
    const viewTop = SCREEN_TOP - el.scrollTop // 视口上沿的屏幕 y
    expect(before).toBeGreaterThan(viewTop)

    expandCard(246)

    const after = summaryOf().getBoundingClientRect().top
    expect(after).toBeGreaterThan(viewTop) // 仍在视口内，没被顶出上沿
    expect(after).toBe(before)
  })

  it('展开后剩下的增长（流式吐字）不再把视口拽走', () => {
    render(<FoldHarness />)
    const el = scroller()
    patchRect(summaryOf(), 900)
    expandCard(246)
    expect(el.scrollTop).toBe(600)

    // 继续流式增长：此时已脱底，绝不跟随（守住「读历史不被拽走」）
    grow(300)
    fireResize()
    expect(el.scrollTop).toBe(600)
  })

  it('点开后又点「↓ 跳到最新」→ 回到底部并重新进入跟随', () => {
    render(<FoldHarness />)
    const el = scroller()
    patchRect(summaryOf(), 900)
    expandCard(246)

    act(() => {
      ;(document.querySelector('.f-thread__jump') as HTMLButtonElement).click()
    })
    expect(el.scrollTop).toBe(846)
    expect(pinnedOf()).toBe('true')

    // 重新贴底后，流式增长照旧跟随（回到原来的行为）
    grow(100)
    fireResize()
    expect(el.scrollTop).toBe(946)
  })

  /**
   * 点了开关但**什么都没变**（可点但没有可展开内容时）不得吞掉下一次跟随。
   *
   * 为何必需：`settleFold` 里有一条「`scrollHeight` 没变就不结算」的兑底。
   * 它没有时，一次无效果的点击会在 rAF 里把 `settledGeo` 记成「现在的几何」，
   * 而紧接着的流式增长因为几何已变会走跟随——看似对了；但若那发 RO 在 rAF **之前**
   * 到达（真机上时序不确定），它就会被当成「同一批变化」而跳过，跟随静默失效。
   *
   * **反向对照**（已实测会红）：把 `settleFold` 里的
   * `if (el.scrollHeight === hBefore) return` 删掉，本条即红。
   */
  it('点了开关却没改变尺寸 → 不得吞掉下一次流式跟随', () => {
    render(<FoldHarness />)
    const el = scroller()
    patchRect(summaryOf(), 900)
    // 点击但内容没变高（等价于一个没有可展开内容的头部）：rAF 必须拒绝结算
    act(() => {
      summaryOf().dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    act(() => flushRaf())

    // 真正的流式增长：必须照旧跟随
    grow(246)
    fireResize()
    expect(el.scrollTop).toBe(846)
    expect(pinnedOf()).toBe('true')
  })

  /** 脱底时点开卡：不许把状态改成「贴底」（否则下一次流式增长把人拽走）。 */
  it('脱底读历史时点开卡 → 仍为脱底（不悄悄变成跟随）', () => {
    render(<FoldHarness />)
    const el = scroller()
    patchRect(summaryOf(), 200)
    scrollUpTo(200)
    expect(pinnedOf()).toBe('false')

    expandCard(246)

    expect(el.scrollTop).toBe(200)
    expect(pinnedOf()).toBe('false')
  })

  it('收起（内容变短）也把开关钉回原位', () => {
    render(<FoldHarness />)
    const el = scroller()
    patchRect(summaryOf(), 900)
    // 先展开（默认动作自己翻 open）
    expandCard(246)
    expect(card().open).toBe(true)

    act(() => {
      ;(document.querySelector('.f-thread__jump') as HTMLButtonElement).click()
    })
    expect(el.scrollTop).toBe(846)

    // 收起：内容变短
    clickFold()
    geo = { ...geo, scrollHeight: 1000 }
    act(() => flushRaf())
    fireResize()
    expect(card().open).toBe(false)
    // 内容回到 1000（上限 600），钉在原位不会超出可滚范围
    expect(el.scrollTop).toBe(600)
  })
})
