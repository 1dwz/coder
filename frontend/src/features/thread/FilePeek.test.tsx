import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, waitFor } from '@testing-library/react'
import { afterAll, beforeEach, describe, expect, it, vi } from 'vitest'

import type { FilePreview } from '@/api/types'
import { FilePeek } from './FilePeek'

/**
 * 预览窗口「打开就把目标行滚到中间」的**接线**用例。
 *
 * 落点数学由 `peekScroll.test.ts` 单测（纯函数）；这里守的是另外三件只有真渲染才
 * 会坏的事：
 * ① `ref` 真的挂到了 `.f-peek__code` 上（忘了加 ref → 恒 0，界面表现为「点了没反应」）；
 * ② effect 的依赖真的在数据到达后重跑（只依赖 `targetLine` 时首屏 data 还没来 →
 *    永远不落位，而这是最容易写成的那一版）；
 * ③ 选择器真的匹配到高亮行（类名改一个字就静默失效）。
 *
 * 几何数字与 `peekScroll.test.ts` 同一组（容器顶边 100 / 高 400 / 内容 4000、目标行顶边
 * 1500 / 高 20 → 1210），所以「两处判据一致」也能互相印证。
 */

const preview = vi.fn(async () => payload)

vi.mock('@/api/client', () => ({
  api: { filePreview: (...a: unknown[]) => preview(...(a as [])) },
  ApiError: class extends Error {},
}))

const payload: FilePreview = {
  ok: true,
  path: 'src/a.ts',
  line: 41,
  first: 1,
  last: 160,
  total_lines: 200,
  lines: [
    { n: 40, t: '// 目标行上一行' },
    { n: 41, t: 'const x = 1 // 目标行' },
    { n: 42, t: '// 目标行下一行' },
  ],
  truncated: false,
  encoding: 'utf-8',
}

function rect(top: number, height: number) {
  return {
    top,
    height,
    bottom: top + height,
    left: 0,
    right: 0,
    width: 0,
    x: 0,
    y: top,
    toJSON: () => ({}),
  } as DOMRect
}

const savedRect = Element.prototype.getBoundingClientRect
const savedClient = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
const savedScroll = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollHeight')

beforeEach(() => {
  preview.mockClear()
  // 容器高 400、内容 4000（`scrollTop` 上限 3600）
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 400 })
  Object.defineProperty(HTMLElement.prototype, 'scrollHeight', { configurable: true, get: () => 4000 })
  Element.prototype.getBoundingClientRect = function (this: Element) {
    const cls = this instanceof HTMLElement ? String(this.className) : ''
    if (cls.includes('f-peek__code')) return rect(100, 400)
    if (cls.includes('f-peek__line--target')) return rect(1500, 20)
    return rect(0, 0)
  } as typeof Element.prototype.getBoundingClientRect
})

afterAll(() => {
  Element.prototype.getBoundingClientRect = savedRect
  if (savedClient) Object.defineProperty(HTMLElement.prototype, 'clientHeight', savedClient)
  if (savedScroll) Object.defineProperty(HTMLElement.prototype, 'scrollHeight', savedScroll)
})

function renderPeek() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={qc}>
      <FilePeek target={{ sessionId: 's1', path: 'src/a.ts', line: 41 }} onClose={() => {}} />
    </QueryClientProvider>,
  )
}

describe('FilePeek：打开即把目标行滚到中间', () => {
  it('数据到达后容器滚到居中位置（1210）', async () => {
    renderPeek()
    const box = await waitFor(() => {
      const el = document.querySelector<HTMLElement>('.f-peek__code')
      if (!el) throw new Error('预览容器还没渲染')
      return el
    })
    await waitFor(() => expect(box.scrollTop).toBe(1210))
    // 请求参数也得对：line 要原样带给后端，否则后端给的窗口会以别的行为中心
    expect(preview).toHaveBeenCalled()
    const arg = (preview.mock.calls[0] as unknown as [{ line?: number }])[0]
    expect(arg.line).toBe(41)
  })
})
