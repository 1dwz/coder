import { describe, expect, it, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import { ErrorBoundary } from '@/ui'

/** 一个必定抛错的子组件（模拟「数据形状不对 → .map of undefined」）。 */
function Boom(): never {
  throw new TypeError("Cannot read properties of undefined (reading 'map')")
}

describe('ErrorBoundary', () => {
  it('子组件抛错时只降级这一块，并显示原始错误文本', () => {
    const spy = vi.spyOn(console, 'error').mockImplementation(() => {})
    render(
      <div>
        <span>导航仍在</span>
        <ErrorBoundary label="插件">
          <Boom />
        </ErrorBoundary>
      </div>,
    )
    expect(screen.getByText('导航仍在')).toBeTruthy()
    const alert = screen.getByRole('alert')
    expect(alert.textContent).toContain('插件 渲染失败')
    expect(alert.textContent).toContain('map') // 原始错误必须可见，方便贴给开发者
    spy.mockRestore()
  })

  it('「重试」会重新挂载子树（错误消失后渲染正常内容）', async () => {
    const spy = vi.spyOn(console, 'error').mockImplementation(() => {})
    let fail = true
    function Flaky() {
      if (fail) throw new Error('boom')
      return <span>恢复了</span>
    }
    render(
      <ErrorBoundary label="分区">
        <Flaky />
      </ErrorBoundary>,
    )
    fail = false
    screen.getByRole('button', { name: '重试' }).click()
    expect(await screen.findByText('恢复了')).toBeTruthy()
    spy.mockRestore()
  })
})
