import { fireEvent, render, screen } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { Badge, Bar, Box, Button, Field, Modal, Row, Toolbar } from '@/ui'

describe('ui/Box', () => {
  it('有标题时是带名字的 group；无标题时不冒充分组', () => {
    const { rerender } = render(
      <Box title="验证">
        <span>x</span>
      </Box>,
    )
    expect(screen.getByRole('group', { name: '验证' })).toBeTruthy()
    rerender(
      <Box>
        <span>x</span>
      </Box>,
    )
    expect(screen.queryByRole('group')).toBeNull()
  })

  /**
   * 标题是 JSX 时也得有可访问名。
   *
   * 右栏四块全是 JSX 标题（`<span className="f-panels__title">待办…</span>`，
   * `GitBlock` 更是纯 `<span>`）。旧实现写 `aria-label: typeof title === 'string' ? title : undefined`，
   * 于是那些块 `role="group"` 照加、名字却是空的——读屏只念「分组」，而注释还在声明
   * 「语义等价」（2026-12 审查 P3）。本判据用 `aria-labelledby`：由读屏去读 header。
   *
   * 反向对照：把 `aria-labelledby` 改回那个 `typeof title === 'string'` 的写法 → 本条红。
   */
  it('JSX 标题也能作为可访问名', () => {
    const { container } = render(
      <Box title={<span className="f-set__grp">待办</span>}>
        <span>x</span>
      </Box>,
    )
    const group = screen.getByRole('group')
    const id = group.getAttribute('aria-labelledby')
    expect(id, '必须用 aria-labelledby 指向标题元素').toBeTruthy()
    expect(container.querySelector(`#${CSS.escape(id!)}`)?.textContent).toBe('待办')
  })

  it('三种 tone 都落到类名上（样式由 CSS 层决定）', () => {
    const { container } = render(
      <Box tone="band">
        <span>x</span>
      </Box>,
    )
    expect(container.querySelector('.u-box--band')).toBeTruthy()
  })
})

describe('ui/Row', () => {
  it('between/top/wrap/grow 各自映射一个类，未开启的不出现', () => {
    const { container } = render(
      <Row between wrap>
        <span>a</span>
      </Row>,
    )
    const el = container.firstElementChild as HTMLElement
    expect(el.className).toContain('u-row--between')
    expect(el.className).toContain('u-row--wrap')
    expect(el.className).not.toContain('u-row--top')
    expect(el.className).not.toContain('u-row--grow')
  })
})

describe('ui/Bar', () => {
  it('错误横幅默认可播报为 status，显式 alert 时立刻朗读', () => {
    const { rerender } = render(<Bar tone="err">失联</Bar>)
    expect(screen.getByRole('status').textContent).toContain('失联')
    rerender(
      <Bar tone="err" role="alert">
        失联
      </Bar>,
    )
    expect(screen.getByRole('alert').textContent).toContain('失联')
  })

  it('role=plain 时没有任何 live region 语义（装饰性信息不该被朗读）', () => {
    const { container } = render(
      <Bar role="plain" tone="info">
        提示
      </Bar>,
    )
    expect(container.firstElementChild?.getAttribute('role')).toBeNull()
  })

  it('action 渲染在右侧（不被当成正文）', () => {
    render(
      <Bar tone="warn" action={<Button size="sm">重试</Button>}>
        连接失败
      </Bar>,
    )
    expect(screen.getByRole('button', { name: '重试' })).toBeTruthy()
  })
})

describe('ui/Badge', () => {
  it('title 作为悬停说明透传', () => {
    render(<Badge tone="ok" title="7/7 通过">✓ 通过</Badge>)
    expect(screen.getByTitle('7/7 通过').textContent).toBe('✓ 通过')
  })
})

describe('ui/Button', () => {
  it('默认 type=button（放在 form 里不会意外提交）', () => {
    render(<Button>取消</Button>)
    expect(screen.getByRole('button', { name: '取消' }).getAttribute('type')).toBe('button')
  })

  it('禁用态不可点', () => {
    const fn = vi.fn()
    render(
      <Button disabled onClick={fn}>
        保存
      </Button>,
    )
    const btn = screen.getByRole('button', { name: '保存' }) as HTMLButtonElement
    expect(btn.disabled).toBe(true)
    fireEvent.click(btn)
    expect(fn).not.toHaveBeenCalled()
  })

  it('调用方的 className 只**追加**，不覆盖 tone / size（2026-11 实测缺陷）', () => {
    // 旧实现 `<button className={cls} {...rest}>`：rest 里的 className 会把 tone/size
    // 整个盖掉，于是「实心主按钮」悄悄退化成一个默认按钮——没有任何报错。
    // 反向对照：把 Button.tsx 改回 `{...rest}` 在前 → 本条变红。
    render(
      <Button tone="primary" size="sm" className="f-composer__send">
        发送
      </Button>,
    )
    const btn = screen.getByRole('button', { name: '发送' })
    expect(btn.className).toContain('u-btn')
    expect(btn.className).toContain('u-btn--primary')
    expect(btn.className).toContain('u-btn--sm')
    expect(btn.className).toContain('f-composer__send')
  })
})

describe('ui/Field 的无障碍接线', () => {
  it('Field 把 id / aria-describedby / aria-invalid 注入到控件上', () => {
    render(
      <Field label="模型" id="m1" hint="留空即默认" error="必填" control={<input />} />,
    )
    const input = screen.getByLabelText('模型') as HTMLInputElement
    expect(input.id).toBe('m1')
    expect(input.getAttribute('aria-describedby')).toBe('m1-hint m1-error')
    expect(input.getAttribute('aria-invalid')).toBe('true')
    expect(screen.getByRole('alert').textContent).toBe('必填')
  })
})

describe('ui/Toolbar', () => {
  it('是 toolbar 角色（键盘用户可预期其中是一组控件）', () => {
    render(
      <Toolbar>
        <Button>a</Button>
      </Toolbar>,
    )
    expect(screen.getByRole('toolbar')).toBeTruthy()
  })
})

describe('ui/Modal（I10：焦点陷阱 + Esc）', () => {
  it('打开时把焦点移进面板，关闭时还原到打开前元素', () => {
    const before = document.createElement('button')
    before.textContent = '之前'
    document.body.appendChild(before)
    before.focus()

    const { rerender } = render(
      <Modal open title="确认" onClose={() => {}}>
        <Button>确定</Button>
      </Modal>,
    )
    // 注意：首焦点是头部那个 ✕（面板里第一个可聚焦控件），不是正文里的「确定」。
    // 判据写「焦点在对话框内部」而不是「等于某个具体按钮」——后者会在
    // 任何一次头部调整（加一个图标按钮）时假红，而它要守的只是「键盘用户进得来」。
    const dlg = screen.getByRole('dialog')
    expect(dlg.contains(document.activeElement)).toBe(true)
    rerender(
      <Modal open={false} title="确认" onClose={() => {}}>
        <Button>确定</Button>
      </Modal>,
    )
    expect(document.activeElement).toBe(before)
    before.remove()
  })

  it('初建焦点：缺省落在头部的 ✕（第一个可聚焦件），`initialFocus` 可指定', () => {
    // 为什么要把「缺省 = ✕」写成断言：它是一个**真实的坑**。曾经把 `autoFocus` 写在
    // 对话框正文的输入框上并以为生效——React 先按 autoFocus 聚一次，本组件的 effect
    // 随后又聚到 ✕，最终焦点在 ✕ 上，而界面上看不出任何异常（只有一个「想打字先按 Tab」）。
    // 反向对照（已实测）：把 `const preferred = …` 那两行删掉，下面的第二条即红。
    const { unmount } = render(
      <Modal open title="缺省" onClose={() => {}}>
        <Button>确定</Button>
      </Modal>,
    )
    expect(document.activeElement).toBe(screen.getByRole('button', { name: '关闭' }))
    unmount()

    render(
      <Modal open title="指定" onClose={() => {}} initialFocus="#the-input">
        <input id="the-input" aria-label="路径" defaultValue="" />
        <Button>确定</Button>
      </Modal>,
    )
    // 指定时首焦点就是那个控件（不是 ✕）
    expect(document.activeElement).toBe(screen.getByLabelText('路径'))
  })

  it('`initialFocus` 选择器找不到时回落到首可聚焦件（不把焦点留给 body）', () => {
    render(
      <Modal open title="回退" onClose={() => {}} initialFocus="#not-there">
        <Button>确定</Button>
      </Modal>,
    )
    const dlg = screen.getByRole('dialog')
    expect(dlg.contains(document.activeElement)).toBe(true)
  })

  it('Esc 触发 onClose；点遮罩也关闭，点面板内部不关', () => {
    const onClose = vi.fn()
    render(
      <Modal open title="确认" onClose={onClose}>
        <p>内容</p>
      </Modal>,
    )
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledTimes(1)

    // 弹窗 portal 到 `document.body`，所以从 `document` 上查（`container` 里永远找不到）。
    const scrim = document.querySelector('.u-modal-scrim') as HTMLElement
    fireEvent.mouseDown(scrim)
    expect(onClose).toHaveBeenCalledTimes(2)

    const panel = document.querySelector('.u-modal') as HTMLElement
    fireEvent.mouseDown(panel)
    expect(onClose).toHaveBeenCalledTimes(2)
  })

  /*
   * 遮罩必须直接挂在 `document.body` 上（2026-12 真机实测的缺陷）。
   *
   * 反例是文件预览：它挂在对话流的一行里，而 `.f-thread__scroll` 带
   * `content-visibility: auto`（≡ `contain: layout style paint`）。那时
   * `position: fixed` 相对的是那个容器并且跟着内容一起滚——实测点一下
   * 「↓ 跳到最新」，遮罩的 `top` 从 33 变成 −7657，弹窗视觉上消失而 state 仍开着。
   * 所以这条用例刻意把 Modal 放进一个“滚动容器”里渲染，断言它的父节点仍是 body。
   * 反向对照：去掉 `createPortal` 后父节点就是那个容器，立刻红。
   */
  it('遮罩 portal 到 body：不受宿主子树的 contain / 滚动上下文影响', () => {
    const { container } = render(
      <div className="host-scroll" style={{ overflow: 'auto', height: 200 }}>
        <Modal open title="嵌套" onClose={() => {}}>
          <p>内容</p>
        </Modal>
      </div>,
    )
    const scrim = document.querySelector('.u-modal-scrim') as HTMLElement
    expect(scrim.parentElement).toBe(document.body)
    // 宿主容器里一个弹窗节点都不该有
    expect(container.querySelector('.u-modal-scrim')).toBeNull()
  })

  it('Tab 在最后一个元素上回到第一个（焦点不跑到背后的页面）', () => {
    render(
      <Modal open title="t" onClose={() => {}} footer={<Button>取消</Button>}>
        <Button>确定</Button>
      </Modal>,
    )
    // 面板里的可聚焦项按 DOM 顺序：头部的 ✕ → 正文「确定」 → 底「取消」。
    // 首尾必须一从**实际渲染结果**取，不能写死「确定」——头部有关闭按钮之后
    // 它就不是第一个了（写死会测到「离开中间那个」而不是「离开最后一个」）。
    const dlg = screen.getByRole('dialog')
    const focusables = Array.from(
      dlg.querySelectorAll<HTMLElement>('button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'),
    )
    const first = focusables[0] as HTMLElement
    const last = focusables[focusables.length - 1] as HTMLElement
    expect(focusables.length).toBeGreaterThanOrEqual(3)
    last.focus()
    fireEvent.keyDown(document, { key: 'Tab' })
    expect(document.activeElement).toBe(first)
    fireEvent.keyDown(document, { key: 'Tab', shiftKey: true })
    expect(document.activeElement).toBe(last)
  })

  it('aria-modal + role=dialog：屏幕阅读器不会读到背后的内容', () => {
    render(
      <Modal open title="设置" onClose={() => {}}>
        <p>x</p>
      </Modal>,
    )
    const dlg = screen.getByRole('dialog')
    expect(dlg.getAttribute('aria-modal')).toBe('true')
    expect(dlg.getAttribute('aria-label')).toBe('设置')
  })

  it('祖先重渲染（内联 onClose 换身份）不抢走面板内输入框的焦点', () => {
    // 实测缺陷（2026-10-29，操作者报「这些参数无法修改，有种无形的力量阻止了」）：
    // 旧实现 effect 依赖 `[open, onClose]`，而调用方的 onClose 是内联箭头——
    // 会话轮询 / SSE / 提示条到期让祖先每几秒重渲染一次，effect 就重跑一次，
    // `(first ?? panel).focus()` 把焦点从正在输入的框抢回头部 ✕，后续按键全部落空。
    function Harness() {
      const [, setTick] = useState(0)
      return (
        <>
          <button onClick={() => setTick((t) => t + 1)}>tick</button>
          {/* 内联箭头：每次重渲染都是新身份（与 App.tsx / Models.tsx 的真实写法同形） */}
          <Modal open title="修改模型" onClose={() => setTick((t) => t + 1)}>
            <input aria-label="上下文窗口" defaultValue="" />
          </Modal>
        </>
      )
    }
    render(<Harness />)
    const input = screen.getByLabelText('上下文窗口') as HTMLInputElement
    input.focus()
    expect(document.activeElement).toBe(input)
    fireEvent.click(screen.getByRole('button', { name: 'tick' }))
    // 焦点必须留在输入框：被抢走即红（旧实现在这里焦点落到头部 ✕）
    expect(document.activeElement).toBe(input)
  })

  it('两层弹窗时 Esc 只关最顶层（外层不被连带关掉）', () => {
    // 设置弹窗里再开「修改模型」是两层 Modal，两个捕获监听同挂 document：
    // stopPropagation 拦不住同一节点上的其它监听器，旧实现下内层 Esc 会把外层一起关。
    const outerClose = vi.fn()
    const innerClose = vi.fn()
    render(
      <>
        <Modal open title="外层" onClose={outerClose}>
          <p>外</p>
        </Modal>
        <Modal open title="内层" onClose={innerClose}>
          <p>内</p>
        </Modal>
      </>,
    )
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(innerClose).toHaveBeenCalledTimes(1)
    expect(outerClose).not.toHaveBeenCalled()
  })

  it('内层关闭后外层恢复接管 Esc', () => {
    const outerClose = vi.fn()
    function Two() {
      const [inner, setInner] = useState(true)
      return (
        <>
          <Modal open title="外层" onClose={outerClose}>
            <p>外</p>
          </Modal>
          <Modal open={inner} title="内层" onClose={() => setInner(false)}>
            <p>内</p>
          </Modal>
        </>
      )
    }
    render(<Two />)
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(outerClose).not.toHaveBeenCalled()
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(outerClose).toHaveBeenCalledTimes(1)
  })
})
