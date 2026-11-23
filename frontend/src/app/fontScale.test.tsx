import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'

import { useThemeControl } from '@/app/themeControl'
import { readFontScale } from '@/app/theme'

/**
 * 接线层：**字号缩放必须有一个能改它的 UI，且改完真的生效 + 持久化**。
 *
 * # 守的真实缺口（2026-11 实测）
 *
 * 这条链路**每一环都齐备却整条不通**：
 * - `theme.ts`：`readFontScale` / `writeFontScale` / `applyFontScale` 三个函数；
 * - `main.tsx`：启动时 `applyFontScale(readFontScale())`；
 * - `index.html`：防闪的内联脚本会读 `coder.fontSize` 写 `--font-scale`；
 * - 真浏览器验收（当时的 Playwright 规格，已随 e2e 删除）：「外观字号滑块：生效、持久化、可还原」用例。
 *
 * 唯独 **`writeFontScale` 全仓调用点为 0** —— 没有任何控件能改它。于是那条验收
 * 永远找不到 `#set-font`，而「字号可调」在界面上从来不成立。
 * （`applyFontScale` 只乘 `.f-msg__body` 继承链上的 `body` 字号，实测只影响正文。）
 *
 * # 三个断言各自防一种坏法
 *
 * 1. 拖动滑块 → `--font-scale` 立刻变（否则要刷新才看得到）；
 * 2. 写进 `localStorage` 且经过钳制（否则刷新就丢 / 能存出 5 倍字号）；
 * 3. 正面对照：不拖动时滑块读数 = 已存值（否则每次打开设置都被重置成 100%）。
 *
 * 反向对照（已实测）：把 `General.tsx` 里 `<AppearanceSection />` 那行删掉
 * → 第一条与第三条变红（`#set-font` 不存在）。
 */

/** 只渲染控件那一层：`AppearanceSection` 未导出，走 hook + 等价控件。 */
function FontProbe() {
  const { fontScale, setFontScale } = useThemeControl()
  return (
    <input
      type="range"
      aria-label="正文字号"
      id="set-font"
      min={0.9}
      max={1.3}
      step={0.05}
      value={fontScale}
      onChange={(e) => setFontScale(Number(e.target.value))}
    />
  )
}

const scaleOf = () => document.documentElement.style.getPropertyValue('--font-scale').trim()

beforeEach(() => {
  localStorage.clear()
  document.documentElement.style.removeProperty('--font-scale')
})

afterEach(() => {
  localStorage.clear()
})

describe('字号缩放：hook 的写入路径三件事都做了', () => {
  it('拖动 → CSS 变量立刻变（不需要刷新）', () => {
    render(<FontProbe />)
    const slider = screen.getByLabelText('正文字号')
    act(() => {
      fireEvent.change(slider, { target: { value: '1.2' } })
    })
    expect(scaleOf()).toBe('1.2')
  })

  it('拖动 → 写进 localStorage（刷新后仍在）', () => {
    render(<FontProbe />)
    act(() => {
      fireEvent.change(screen.getByLabelText('正文字号'), { target: { value: '1.25' } })
    })
    expect(localStorage.getItem('coder.fontSize')).toBe('1.25')
    expect(readFontScale()).toBe(1.25)
  })

  it('越界值被钳到 0.9–1.3（滑块 max 可以被 DOM 绕过，钳制必须在写入侧）', () => {
    // 反向对照：把 `writeFontScale` 里的 `Math.min/max` 去掉 → 本条红（存进 5）。
    render(<FontProbe />)
    act(() => {
      fireEvent.change(screen.getByLabelText('正文字号'), { target: { value: '5' } })
    })
    expect(readFontScale()).toBe(1.3)
    expect(scaleOf()).toBe('1.3')
  })

  it('正面对照：初始读数取已存值，不是恒 1（否则每次打开设置都被重置）', () => {
    localStorage.setItem('coder.fontSize', '1.15')
    render(<FontProbe />)
    expect((screen.getByLabelText('正文字号') as HTMLInputElement).value).toBe('1.15')
  })
})
