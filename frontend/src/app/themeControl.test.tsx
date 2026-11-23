import { act, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'

import { useThemeControl } from '@/app/themeControl'

/**
 * 主题/字号的**共享状态**语义（2026-11 并发审查后重写）。
 *
 * 旧实现每个调用点各自 `useState`，于是顶栏与设置页是两份互不相干的副本：
 * 在设置里改成浅色，顶栏下拉仍写「跟随系统」。这里用两个同时挂载的消费者把
 * 那条缺陷钉死——两处必须读同一份值。
 */
function Probe({ tag }: { tag: string }) {
  const { theme, resolved, fontScale, setTheme, setFontScale } = useThemeControl()
  return (
    <div>
      <span data-testid={`${tag}-theme`}>{theme}</span>
      <span data-testid={`${tag}-resolved`}>{resolved}</span>
      <span data-testid={`${tag}-scale`}>{fontScale}</span>
      <button data-testid={`${tag}-light`} onClick={() => setTheme('light')} />
      <button data-testid={`${tag}-bigger`} onClick={() => setFontScale(1.2)} />
    </div>
  )
}

beforeEach(() => {
  localStorage.clear()
  document.documentElement.dataset.theme = ''
  document.documentElement.style.removeProperty('--font-scale')
})

afterEach(() => {
  localStorage.clear()
})

describe('useThemeControl 的共享状态', () => {
  it('两个调用点读同一份值：一处改，另一处立刻跟上', () => {
    render(
      <>
        <Probe tag="a" />
        <Probe tag="b" />
      </>,
    )
    // 写入前两处一致
    expect(screen.getByTestId('a-theme').textContent).toBe(screen.getByTestId('b-theme').textContent)

    act(() => {
      screen.getByTestId('a-light').click()
    })

    // 关键断言：改的是 a，b 必须同步变（旧实现这里 b 仍是旧值）
    expect(screen.getByTestId('b-theme').textContent).toBe('light')
    expect(screen.getByTestId('b-resolved').textContent).toBe('light')
    // DOM 也只由模块层写一次
    expect(document.documentElement.dataset.theme).toBe('light')
  })

  it('字号同样共享，且落到 CSS 变量与存储', () => {
    render(
      <>
        <Probe tag="a" />
        <Probe tag="b" />
      </>,
    )
    act(() => {
      screen.getByTestId('a-bigger').click()
    })
    expect(screen.getByTestId('b-scale').textContent).toBe('1.2')
    expect(localStorage.getItem('coder.fontSize')).toBe('1.2')
  })

  it('系统深浅变化不覆盖用户的显式选择', () => {
    render(<Probe tag="a" />)
    act(() => {
      screen.getByTestId('a-light').click()
    })
    expect(screen.getByTestId('a-resolved').textContent).toBe('light')

    // 模拟系统转深色：媒体查询变化
    act(() => {
      window.matchMedia = ((q: string) => ({
        matches: true, // 系统现在是深色
        media: q,
        onchange: null,
        addEventListener: (_: string, cb: () => void) => cb(),
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
      })) as never
      window.dispatchEvent(new Event('change'))
    })

    // 用户选了 light，系统转深色不得把生效主题改回 dark
    expect(screen.getByTestId('a-theme').textContent).toBe('light')
    expect(screen.getByTestId('a-resolved').textContent).toBe('light')
  })
})
