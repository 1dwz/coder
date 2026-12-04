import { useEffect, useRef, type ReactNode } from 'react'
import { createPortal } from 'react-dom'

import { isImeComposing } from '@/text/keyboard'

/**
 * 打开中的模态栈（按打开顺序）：键盘事件只由**最顶层**处理。
 *
 * 为什么需要：设置弹窗里再开「修改模型」是两层 `Modal`，两个捕获阶段监听都挂在
 * `document` 上。`stopPropagation` 拦不住**同一节点**上的其它监听器，于是旧实现下
 * 内层按 Esc 会把外层一起关掉（用户填到一半的表单整个消失）。栈让外层监听在内层
 * 开着时直接放行；内层关闭后外层自动恢复接管。
 */
const openPanels: HTMLElement[] = []

/**
 * Modal：`role="dialog" aria-modal` + 焦点陷阱 + Esc 关闭 + 焦点还原（I10）。
 *
 * 四条行为都是**门禁级**要求，不是锦上添花：
 * 1. 打开时把焦点移进面板，关闭时还原到打开前的元素——否则键盘用户被丢到 body 开头；
 * 2. Tab / Shift+Tab 在面板内循环——否则焦点会跑到背后的页面上（视觉上「对话框还开着」）；
 * 3. Esc 关闭（`gates/modalEsc.test.mjs` 会静态检查每个 modal 都接了它）；
 * 4. **滚动锁定**：面板开着时背后的会话不该跟着滚（双击空格/滚轮会滚到底下的消息流）。
 *
 * 为什么自己写而不引 focus-trap 包：只需要这几十行，而依赖会带来「谁在管 Esc」的第二套语义。
 * 陷阱用**捕获阶段的 keydown**：面板内的输入框吃掉 Tab 时也能拦住（冒泡阶段会被 stopPropagation 掉）。
 *
 * ## 焦点初始化只在「打开这一刻」做一次（2026-10-29 实测缺陷的修复）
 *
 * 调用方的 `onClose` 几乎都是内联箭头（`onClose={() => setX(null)}`），**祖先每重渲染一次
 * 它就换一个身份**。而祖先重渲染在弹窗开着时是常态：会话列表 3~15s 轮询、SSE 事件、
 * 提示条到期、token 读数刷新都会触发。旧实现把 `onClose` 写进 effect 依赖，于是每隔几秒
 * effect 就重跑一次：`(first ?? panel).focus()` 把焦点从用户正在输入的框里抢回面板第一个
 * 可聚焦件（头部 ✕），后续按键全部落空——用户感知为「有种无形的力量阻止了修改」。
 * 现在：`onClose` 进 ref（监听器随时读最新值），effect 依赖只剩 `open`，
 * 焦点初始化与还原目标记录只发生在 false→true 迁移那一次。
 *
 * `size` 控制面板宽度上限（`sm` 560 / `md` 760 / `lg` 1000 / `xl` 1400）。
 * 设置弹窗用 `xl`：它要在 1440px 窗口里同时放下导航 + 表单；而 `max-width: 100%`
 * 让窄屏自动退化为铺满（外层 scrim 有 padding，所以不是贴边）。
 */
export function Modal({
  open,
  title,
  onClose,
  children,
  footer,
  labelledBy,
  size = 'sm',
  className,
  /** 关掉 scrim 点击关闭（设置弹窗用：里面有正在填的表单，误点背景丢输入太贵） */
  dismissOnScrim = true,
  /** 关闭按钮的 aria-label 文案（缺省「关闭」） */
  closeLabel = '关闭',
  initialFocus,
}: {
  open: boolean
  title: ReactNode
  onClose: () => void
  children: ReactNode
  footer?: ReactNode
  /** 需要更强的标题语义时传 id（默认用内部生成的 aria-label） */
  labelledBy?: string
  size?: 'sm' | 'md' | 'lg' | 'xl'
  className?: string
  dismissOnScrim?: boolean
  closeLabel?: string
  /**
   * 打开时**优先聚焦**的元素：面板内的 CSS 选择器（如 `"#new-session-cwd"`）。
   *
   * 为什么需要这个口子（2026-11 实测缺陷）：缺省策略是「聚焦面板里第一个可聚焦控件」，
   * 而那个永远是头部的 ✕ —— 于是「新建会话」弹窗里输入框的 `autoFocus` **一定会被
   * 本组件的 effect 踢掉**（React 先按 autoFocus 聚一次，effect 随后又聚一次）。
   * 症状是打开后焦点在 ✕ 上：在一个「只有一个输入框」的弹窗里，用户想打字得先 Tab 一次。
   *
   * 不要用「调用方写一个 `useEffect` 手工 focus」代替：那会与本组件的 effect 竞争、
   * 依赖执行顺序，且下次 Modal 内部调整（例如加搜索框）时静默失效。
   * 选择器只在面板内解析；**找不到时回落到原来的首可聚焦件**，不会把焦点留给 body。
   */
  initialFocus?: string
}) {
  const panelRef = useRef<HTMLDivElement | null>(null)
  const restoreRef = useRef<HTMLElement | null>(null)
  /**
   * `onClose` 的最新引用。写进 ref 而不是 effect 依赖：内联箭头的身份随祖先重渲染变化，
   * 进依赖会让焦点初始化反复重跑（见文件头「焦点初始化只做一次」段）。
   */
  const onCloseRef = useRef(onClose)
  useEffect(() => {
    onCloseRef.current = onClose
  })

  useEffect(() => {
    if (!open) return
    restoreRef.current = document.activeElement as HTMLElement | null
    const panel = panelRef.current
    if (panel) openPanels.push(panel)
    // 优先聚焦 `initialFocus` 指定的控件，否则取第一个可聚焦控件；都没有就聚焦面板
    // 本身（保证键盘事件有落点）。选择器只在面板内查（不会误中背后页面的同名 id）。
    const focusables = panel?.querySelectorAll<HTMLElement>(
      'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
    )
    const preferred = initialFocus ? panel?.querySelector<HTMLElement>(initialFocus) : null
    const first = preferred ?? (focusables && focusables.length > 0 ? focusables[0] : null)
    ;(first ?? panel)?.focus()

    // 滚动锁定：只设 overflow，不改 padding-right（后者会在有滚动条的页面上引起跳动，
    // 而弹窗本身就是一层新上下文，跳动比「背后那一条滚动条消失」更显眼）。
    const prevOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'

    const onKeyDown = (e: KeyboardEvent) => {
      // 只由最顶层模态处理：否则内层的 Esc / Tab 会被外层监听同时拦截。
      if (openPanels[openPanels.length - 1] !== panel) return
      /**
       * 输入法组字期间的 Esc **不得关弹窗**。
       *
       * 弹窗里有输入框（新建会话的工作区目录、模型 ID、插件名），而中文输入法下
       * 用户按 Esc 的本意是「取消这次候选」。不拦就会把整个弹窗关掉——
       * 正在填的表单连同光标位置一起没了，而反馈只有「弹窗消失」这一个信号。
       */
      if (isImeComposing(e)) return
      if (e.key === 'Escape') {
        e.stopPropagation()
        onCloseRef.current()
        return
      }
      if (e.key !== 'Tab' || !panel) return
      const items = Array.from(
        panel.querySelectorAll<HTMLElement>(
          'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
        ),
      ).filter((el) => el.offsetParent !== null || el === document.activeElement)
      if (items.length === 0) {
        e.preventDefault()
        panel.focus()
        return
      }
      const firstEl = items[0] as HTMLElement
      const lastEl = items[items.length - 1] as HTMLElement
      if (!e.shiftKey && document.activeElement === lastEl) {
        e.preventDefault()
        firstEl.focus()
      } else if (e.shiftKey && document.activeElement === firstEl) {
        e.preventDefault()
        lastEl.focus()
      }
    }
    document.addEventListener('keydown', onKeyDown, true)
    return () => {
      document.removeEventListener('keydown', onKeyDown, true)
      if (panel) {
        const i = openPanels.indexOf(panel)
        if (i >= 0) openPanels.splice(i, 1)
      }
      document.body.style.overflow = prevOverflow
      // 还原焦点：只还原仍在文档里的元素（它可能已被卸载）。
      const back = restoreRef.current
      if (back && document.contains(back)) back.focus()
    }
    // 依赖**只有 `open`**：焦点初始化/还原点记录只在 false→true 迁移做。
    // 不要把 `onClose` 加回来——见文件头与 `onCloseRef` 的注释。
    // `initialFocus` 同理不进依赖：它要在「打开那一刻」读一次（只有 open 突变时重跑），
    // 把选择器写进依赖会让调用方每改一次字就抢一次焦点。
  }, [open])

  if (!open) return null
  /*
   * **必须 portal 到 `document.body`**（2026-12 真机实测的缺陷）。
   *
   * 原实现把 `.u-modal-scrim`（`position: fixed; inset: 0`）直接当成调用方子树里的一个
   * 元素渲染。它一直“能用”，直到调用方把它渲染到**滚动容器**里——文件预览（`FilePeek`）
   * 就挂在对话流的一行上，而 `.f-thread__scroll` 带着 `content-visibility: auto`
   * （等价于 `contain: layout style paint`）。那玩意一上，`position: fixed` 就不再相对
   * 视口，而是相对那个容器，并且**跟着内容一起滚**。
   *
   * 实测（headless Chrome 1440×900，`.tmp` 里的探针）：
   * 打开预览时 scrim 的 rect 是 `{top:33,left:253,w:893,h:569}`（而视口是 1424×805）；
   * 点一下「↓ 跳到最新」后变成 `{top:−7657,…}` —— 整个弹窗被滚到视口上方七千多像素，
   * 而它的 React state 仍是“开着”，于是再点别的文件路径什么也看不见，
   * 用户读到的就是「打不开」。
   *
   * portal 之后 scrim 是 `document.body` 的直接子项（下面有用例把守），
   * 宿主子树里的 `contain` / `transform` / 滚动上下文一概影响不到它。
   */
  return createPortal(
    <div
      className="u-modal-scrim"
      onMouseDown={(e) => {
        if (!dismissOnScrim) return
        if (e.target === e.currentTarget) onClose()
      }}
    >
      <div
        className={`u-modal u-modal--${size}${className ? ` ${className}` : ''}`}
        role="dialog"
        aria-modal="true"
        aria-label={labelledBy ? undefined : typeof title === 'string' ? title : '对话框'}
        aria-labelledby={labelledBy}
        tabIndex={-1}
        ref={panelRef}
      >
        <header className="u-modal__head">
          <span className="u-modal__title">{title}</span>
          <span className="u-modal__grow" />
          <button type="button" className="u-modal__x" aria-label={closeLabel} title={`${closeLabel}（Esc）`} onClick={onClose}>
            ✕
          </button>
        </header>
        <div className="u-modal__body">{children}</div>
        {footer ? <footer className="u-modal__foot">{footer}</footer> : null}
      </div>
    </div>,
    document.body,
  )
}
