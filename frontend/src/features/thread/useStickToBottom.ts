/**
 * 贴底跟随 + 「↓ 跳到最新」胶囊的唯一实现。
 *
 * # 它解决的实测缺陷（2026-10-31，操作者报「前端滚动出现 bug / 就是滚动重叠」）
 *
 * 原实现的跟随只有一条入口——`Thread.tsx` 里一个依赖
 * `[rows.length, liveBlocks.length, pinned, sessionId]` 的 effect。以下三类内容增长
 * **一个都不改这些依赖**，于是视口停在半路，新内容堆到下方，
 * `↓ 跳到最新` 浮出来压在正文上：
 *
 * | 增长来源 | 改 `rows.length`? | 改 `liveBlocks.length`? |
 * |---|---|---|
 * | 展开结论卡 `files` / 工具行输出 / 思考过程 | 否 | 否 |
 * | 图片、KaTeX、字体异步撑高 | 否 | 否 |
 * | 流式文本在同一个块里变长 | 否 | **否**（同一个 text 块） |
 *
 * 真机读数（会话 `67505f73`，贴底时依次展开三张卡，
 * `gap = scrollHeight - scrollTop - clientHeight`）：
 *
 * ```
 * 展开 #1  高度 18 → 58    增长 39px    gap 0 → 39
 * 展开 #2  高度 18 → 264   增长 246px   gap 0 → 246
 * 展开 #3  高度 18 → 78    增长 60px    gap 0 → 60
 * ```
 *
 * 反向对照（同一会话、同一动作，把 `content-visibility` 改 `visible`）：
 * `gap` 仍是 `39 / 246 / 60` —— **`content-visibility` 不是成因**，别再去改它。
 *
 * # 修法
 *
 * 跟随不能只靠「渲染数据变了」，必须**观察内容实际高度**：`ResizeObserver` 观察
 * 滚动容器的每一个直接子项（对话行与 `.f-live`）。子项撑高未必让容器
 * `scrollHeight` 在同一帧变化，观察子项才能在撑高的那一帧就跟随。
 *
 * 三条不变量：
 *
 * 1. **只在贴底时跟随**。用户往上翻读历史时，任何增长都不许把他拽走。
 * 2. **程序性贴底不得把自己判成脱底**（判据在 `stick.ts::nextPinned`，唯一实现）。
 * 3. **贴底恒用即时滚动**（直接赋 `scrollTop`），不用 `smooth`：流式期每几十毫秒增长
 *    一次，`smooth` 动画每次都重启，滚动条来回抖（本仓已记过这条事故）。
 *
 * # 第四条：用户点开的卡必须**就地展开**（2026-11 操作者报）
 *
 * 原话：「当前打开展开容易，但是遇到长卡片展开后不方便收缩」→ 澄清后是：
 * 「有问题的是**运行中的**：只有在顶部才持续滚动；在底部的时候是**向上**展开的，
 * 在非底部的是**向下**展开的，这个就是体验差异」。
 *
 * 即：脱底（静态阅读）时点开一张卡，内容向下长、开关就在原地——好操作；
 * 贴底（运行中）时点开同一张卡，上面那条「增长就贴到新底部」立刻把视口拽下去，
 * 于是卡片标题被顶出视口上沿，**内容看起来是向上展开的**，刚点的那个开关也跑掉了。
 *
 * ## 为什么不能靠几何分辨
 *
 * 「流式吐字」与「用户点开最后一张卡」在容器看来是同一个事实：最后一个子项长高了。
 * 前者必须跟到新底部，后者必须原地不动——**同一形状、相反处理**，几何里没有任何量
 * 能区分它们。唯一可靠的信号是**用户的手势**：这次增长由一次点击折叠开关发起。
 *
 * ## 判据（本文件唯一实现）
 *
 * 在滚动容器上挂**一个**捕获阶段 click 监听，命中 `summary`（原生 `<details>`）或
 * `[aria-expanded]`（自管折叠态的卡片）就记下该控件的屏幕位置；下一次内容增长
 * **不贴底**，而是把这个控件钉回它原来的屏幕位置（增长在它下方时差值为 0 = 原地不动；
 * 增长/收缩在它上方时补回差值）。随后按几何重算是否仍贴底（`stick.ts::isAtBottom`，
 * 严格 2px：80px 容差会把「展开一张短卡后离底 30px」仍算贴底，下一发流式增长又推上去）。
 *
 * 为什么用 DOM 委派而不是给每个折叠组件传回调：本仓的折叠点有九处（原生 `<details>`
 * 五处 + `aria-expanded` 四处），逐个接线必然漏一处，而漏掉哪一处就从哪一处复发。
 * 一个捕获监听把「原生 details」与「自管 state」两种形态一起盖住。
 *
 * 为何只吃**一次**：`ResizeObserver` 把同一帧内的尺寸变化合为一个回调，展开本身
 * 两次布局（details 重开 + 内部内容展开）落在同一帧内就是一次。之后若还有独立增长
 * （卡内图片解码完成），它与流式增长在信号上不可区分，按原有语义跟随——那是改动前
 * 的行为，不是本轮引入的回归。
 *
 * # 第五条：**行数变化不得无条件贴底**（2026-11-29 操作者报）
 *
 * 原话：「ui 界面往上滚的时候，工具输出页面更新后会自动强制滚回底部」。
 *
 * 成因：`deps`（`renderRows.length` / `liveBlocks.length`）**一变就无条件贴底**那段代码。
 * 而这两个数在流式过程中几乎每条工具事件都会变——工具开始（新 live 块）、
 * 工具结果落库（新历史行）。于是「用户翻上去读刚才那段输出」与「来了一条新工具输出」
 * 撞在一起时，视口被强行拽回底部，滚轮白转。
 *
 * 判据（本文件唯一实现）：**无条件贴底只属于「整体替换」**——首次挂载与切会话
 * （`sessionKey` 变了）。行数变化只做两件事：重新观察子项集合、以及**贴底时**补一次跟随。
 * 用户翻上去时，内容增长一律不动他的视口（这条与第一条不变量同一个方向）。
 *
 * 这条曾经由一条**写在测试里的错误契约**守着（`deps 变化（换会话 / 新行）时重新贴底，
 * 即使之前脱底`）——测试把缺陷当成了预期，于是它长期全绿。所以现在那条用例被拆成两条：
 * 换会话必须贴底、**新行绝不许动视口**。
 *
 * # 为什么「是否贴底」用 ref 而不是只用 state
 *
 * 内容增长的回调（ResizeObserver / scroll）不在 React 事件流里，读 state 会拿到
 * 上一轮渲染的旧值。而判据必须用**当前**值：否则「刚滚到底部、内容立刻增长」这一帧
 * 读到过期的 `pinned=false`，跟随就失效（主路径坏掉）。state 只用于驱动胶囊显隐。
 */
import { useCallback, useLayoutEffect, useRef, useState } from 'react'

import { followTarget, isAtBottom, nextPinned } from '@/features/thread/stick'

type StickApi = {
  /** 挂到滚动容器上 */
  scrollRef: React.RefObject<HTMLDivElement | null>
  /** 当前是否贴底（驱动「↓ 跳到最新」胶囊的显隐） */
  pinned: boolean
  /** 滚到底部并把状态置为贴底（点胶囊时调用） */
  jumpToLatest: () => void
  /** 手动标记为「已离开底部」（点「定位」跳到上方某条消息之后调用） */
  markDetached: () => void
}

/**
 * @param deps 渲染内容的标识（行数、live 块数）。变化时**重新观察**子项集合
 *             （子项是动态增删的），并补一次跟随——**但只在贴底时**。
 * @param sessionKey 会话标识。**只有它变了**（或首次挂载）才无条件贴底：
 *             整体替换时旧滚动位置已无意义。行数变化**不算**整体替换——那正是
 *             「往上翻读历史时被工具输出拽回底部」的成因（见下）。
 */
export function useStickToBottom(deps: readonly unknown[], sessionKey?: unknown): StickApi {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const pinnedRef = useRef(true)
  /** 上一次观察到的 `scrollTop`，用于识别「用户真的往上翻了」。 */
  const prevTopRef = useRef(0)
  const [pinned, setPinnedState] = useState(true)
  /**
   * 上一次「无条件贴底」对应的会话标识，以及本效果是否已经跑过。
   *
   * 为什么必须有：`deps` 里含着行数，而**行数变化几乎都发生在流式过程中**
   * （工具结果落库 → 新工具行；工具开始 → 新 live 块）。旧实现是「`deps` 一变就
   * 无条件贴底」，于是用户往上翻读历史时，只要来一条工具输出，视口就被强制拽回底部
   * （2026-11-29 操作者报：「ui 界面往上滚的时候，工具输出页面更新后会自动强制
   * 滚回底部」）。
   *
   * 无条件贴底只该发生在**整体替换**的时刻：首次挂载与切会话。内容增长本身由
   * `ResizeObserver` 的 `follow` 负责，而它只在贴底时动手（用户翻上去就不动）。
   */
  const sessionRef = useRef<unknown>(undefined)
  const startedRef = useRef(false)

  /** 同步 ref 与 state：判据读 ref（当前值），渲染读 state。 */
  const setPinned = useCallback((v: boolean) => {
    if (pinnedRef.current === v) return
    pinnedRef.current = v
    setPinnedState(v)
  }, [])

  /** 贴底。赋 `scrollTop` 后浏览器会自行钳制，随后把真实值记进 `prevTopRef`。 */
  const stick = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    el.scrollTop = followTarget(el)
    prevTopRef.current = el.scrollTop
  }, [])

  const jumpToLatest = useCallback(() => {
    stick()
    setPinned(true)
  }, [stick, setPinned])

  const markDetached = useCallback(() => setPinned(false), [setPinned])

  // 挂载 / 子项集合变化：重新观察 + 首屏或切会话无条件贴底。
  useLayoutEffect(() => {
    const el = scrollRef.current
    if (!el) return

    /**
     * 上一次就地结算后的几何快照。
     *
     * 为何必需：结算发生在 `requestAnimationFrame` 里，而 `ResizeObserver` 回调在
     * **同一帧更晚**（规范的渲染帧序：先跑 rAF 回调，再派发 RO）。于是 RO 随后必然
     * 来一发，那一发若走普通跟随分支 `stick()`，刚钉好的位置立刻被抹掉。
     *
     * 判据只能看几何：**几何与结算后完全相同 = 这一发不是新变化**，跳过。
     * 不能靠时间窗（流式增量就是几十毫秒级），也不能靠「用一次就清」
     * （清了之后同一帧的第二发就又变回跟随）。
     */
    let settledGeo: { h: number; top: number } | null = null

    /**
     * 用户点开/收起一张卡：**就地展开**，不贴底。
     *
     * 为何必须等一帧：`<details>` 的默认动作与 React 的状态更新都发生在本次事件之后，
     * 而布局要到下一次渲染才结算。rAF 回调正好落在「默认动作已应用、可强制刷新布局」
     * 那一刻，在里头读 `getBoundingClientRect()` 就能拿到展开后的真实位置。
     *
     * **不能用 `setTimeout(0)`**：真机实测（Chrome CDP 探针）发现宏任务常常**早于**
     * 下一帧的渲染，于是它会在一张卡真的展开之前就把锚点丢掉——
     * 症状是 `scrollTop` 依旧被拉到新底部（实测 21px），修复完全失效。
     */
    const settleFold = (ctl: Element, topBefore: number, hBefore: number) => {
      if (!ctl.isConnected) return
      // 没真变化就不结算（点了但没有可展开内容：可点但无可展开体的行）
      if (el.scrollHeight === hBefore) return
      // 把控件钉回它原来的屏幕位置：增长在它下方时 delta=0（完全原地不动，
      // 这就是操作者要的「向下展开」）；增长/收缩在它上方时补回差值。
      const delta = ctl.getBoundingClientRect().top - topBefore
      // 1px 以下不值得动：亚像素取整会在每次滚动后抖出一个假差值。
      if (Math.abs(delta) >= 1) el.scrollTop += delta
      prevTopRef.current = el.scrollTop
      settledGeo = { h: el.scrollHeight, top: el.scrollTop }
      // 重算贴底：只在原本贴底时。原本脱底说明用户正在读历史，点一下折叠
      // 不该悄悄把他改成「贴底」，那会让下一次流式增长把他拽走。
      //
      // 必须用**严格**判据（`AT_BOTTOM_TOLERANCE_PX` 的 80px 太宽）：
      // 展开一张短卡后离底只剩 30px 时，宽容差仍算贴底，
      // 下一发流式增长立刻又把开关推上去，等于没修。
      if (pinnedRef.current) setPinned(isAtBottom({
        scrollTop: el.scrollTop,
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
      }))
    }

    /** 内容增长（或子项增删）后的跟随入口：**贴底才动**；刚结算过的同一批变化不重复处理。 */
    const follow = () => {
      // 几何与上一次结算后完全相同 → 这是同一批变化的第二发（rAF 已结过账）
      if (settledGeo && settledGeo.h === el.scrollHeight && settledGeo.top === el.scrollTop) return
      settledGeo = null
      if (!pinnedRef.current) return
      stick()
    }

    /**
     * 记下「用户点了折叠开关」这个意图（捕获阶段，**在默认动作与重渲染之前**读位置）。
     *
     * 捕获阶段不是可选项：`<details>` 的默认动作与 React 的 `onClick` 都发生在
     * 事件走完捕获、进入冒泡之后，晚一拍读到的就是**已经**移动过的位置。
     *
     * 为何用 DOM 委派而不是给每个折叠组件传回调：本仓折叠点有九处（原生 `<details>`
     * 五处 + `aria-expanded` 四处），逐个接线必然漏一处，而漏掉哪一处就从哪一处复发。
     */
    const onFoldClick = (ev: Event) => {
      const t = ev.target
      if (!(t instanceof Element)) return
      const ctl = t.closest('summary, [aria-expanded]')
      if (!ctl) return
      const topBefore = ctl.getBoundingClientRect().top
      const hBefore = el.scrollHeight
      requestAnimationFrame(() => settleFold(ctl, topBefore, hBefore))
    }
    el.addEventListener('click', onFoldClick, true)

    const ro = new ResizeObserver(follow)
    const observeAll = () => {
      ro.disconnect()
      ro.observe(el)
      for (const child of Array.from(el.children)) ro.observe(child)
    }
    observeAll()

    const onScroll = () => {
      const top = el.scrollTop
      const next = nextPinned({
        scrollTop: top,
        prevTop: prevTopRef.current,
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
      })
      prevTopRef.current = top
      if (next !== null) setPinned(next)
    }
    el.addEventListener('scroll', onScroll, { passive: true })

    // 子项集合变了（新行 / 新 live 块）：重新观察，并补一次跟随。
    const mo = new MutationObserver(() => {
      observeAll()
      follow()
    })
    mo.observe(el, { childList: true })

    // 首屏 / 切会话 = 整体替换：旧滚动位置已无意义，无条件贴底。
    //
    // **判据只有「第一次跑」与「会话变了」两种**。行数变化不算整体替换：它是流式推进，
    // 用户可能正因为要看刚才那段输出而翻了上去——那时把他拽回底部就是在抢他的滚动位置
    // （2026-11-29 操作者报的「往上滚时工具输出更新后被强制拉回底部」）。
    // 内容增长本身由上面的 `follow`（`ResizeObserver`）负责，而它只在贴底时动手。
    const sessionChanged = !startedRef.current || sessionRef.current !== sessionKey
    startedRef.current = true
    sessionRef.current = sessionKey
    let raf1 = 0
    if (sessionChanged) {
      pinnedRef.current = true
      setPinnedState(true)
      stick()
      // 下一帧再贴一次：首次提交时布局还没结算完，`scrollTop = scrollHeight` 会被钳到 0
      // （实测 1137 条消息的会话里 `scrollTop` 恒为 0，就是漏了这一步）。
      raf1 = requestAnimationFrame(() => {
        stick()
        // 第二帧：图片/字体等异步撑高后再贴一次，成本可忽略
        requestAnimationFrame(stick)
      })
    }

    return () => {
      if (raf1) cancelAnimationFrame(raf1)
      mo.disconnect()
      ro.disconnect()
      el.removeEventListener('scroll', onScroll)
      el.removeEventListener('click', onFoldClick, true)
    }
  }, [stick, setPinned, sessionKey, ...deps])

  return { scrollRef, pinned, jumpToLatest, markDetached }
}
