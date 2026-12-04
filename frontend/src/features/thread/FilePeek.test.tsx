import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { FilePreview } from '@/api/types'
import { useNotice } from '@/state/notify'
import { FilePeek } from './FilePeek'

/**
 * 预览窗口的三件事，都是「界面不报错但用户拿不到东西」那一类：
 * ① 打开即把目标行滚到中间（落点数学见 `peekScroll.test.ts`，这里守接线）；
 * ② 工具栏读数与复制动作真的接上了；
 * ③ 读不到时给的是**可执行的出口**（重试真的重新发请求），不是一句干巴巴的失败。
 */

const preview = vi.fn(async (): Promise<FilePreview> => payload)

vi.mock('@/api/client', async () => {
  // 必须 `importActual`：`state/notify` 也从这个模块取 `isAborted`，
  // 只造一个 `{api, ApiError}` 会让 `notifyError` 在真跑时报「没有这个导出」
  // （报错只是被 Promise 吐成 unhandled rejection，用例表面上还“绿”）。
  const actual = await vi.importActual<typeof import('@/api/client')>('@/api/client')
  return {
    ...actual,
    api: { ...actual.api, filePreview: (...a: unknown[]) => preview(...(a as [])) },
  }
})

const payload: FilePreview = {
  ok: true,
  path: 'crates/app/src/routes/files.rs',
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
const savedClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard')

beforeEach(() => {
  preview.mockClear()
  // 容器顶边 100 / 高 400 / 内容 4000、目标行顶边 1500 / 高 20 → 1210（与 peekScroll 同一组数）
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 400 })
  Object.defineProperty(HTMLElement.prototype, 'scrollHeight', { configurable: true, get: () => 4000 })
  Element.prototype.getBoundingClientRect = function (this: Element) {
    const cls = this instanceof HTMLElement ? String(this.className) : ''
    if (cls.includes('f-peek__code')) return rect(100, 400)
    if (cls.includes('f-peek__line--target')) return rect(1500, 20)
    return rect(0, 0)
  } as typeof Element.prototype.getBoundingClientRect
})

afterEach(() => {
  useNotice.getState().clear()
  if (savedClipboard) Object.defineProperty(navigator, 'clipboard', savedClipboard)
})

afterAll(() => {
  Element.prototype.getBoundingClientRect = savedRect
  if (savedClient) Object.defineProperty(HTMLElement.prototype, 'clientHeight', savedClient)
  if (savedScroll) Object.defineProperty(HTMLElement.prototype, 'scrollHeight', savedScroll)
})

function renderPeek(line = 41) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={qc}>
      <FilePeek
        target={{ sessionId: 's1', path: 'crates/app/src/routes/files.rs', line }}
        onClose={() => {}}
      />
    </QueryClientProvider>,
  )
}

describe('FilePeek：打开即把目标行滚到中间', () => {
  it('数据到达后容器滚到居中位置（1210），且 line 原样带给后端', async () => {
    renderPeek()
    const box = await waitFor(() => {
      const el = document.querySelector<HTMLElement>('.f-peek__code')
      if (!el) throw new Error('预览容器还没渲染')
      return el
    })
    await waitFor(() => expect(box.scrollTop).toBe(1210))
    const arg = (preview.mock.calls[0] as unknown as [{ line?: number }])[0]
    expect(arg.line).toBe(41)
  })
})

describe('FilePeek：工具栏', () => {
  it('读数来自后端（窗口范围 / 总行数 / 编码），不自己算', async () => {
    renderPeek()
    await screen.findByText(/第 1–160 行/)
    expect(screen.getByText(/共 200 行/)).toBeTruthy()
    expect(screen.getByText('utf-8')).toBeTruthy()
  })

  it('标题先给文件名、目录在另一段（长路径不得挤掉文件名）', async () => {
    renderPeek()
    // 两段分属不同元素：断言「各在各自的节点里」，不是一条拼接字符串
    expect(screen.getByText('files.rs').tagName).toBe('SPAN')
    expect(screen.getByText('crates/app/src/routes/').tagName).toBe('SPAN')
  })

  it('「复制路径」走唯一实现写剪贴板并给出提示；失败要如实报错', async () => {
    const writeText = vi.fn(async () => {})
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })

    renderPeek()
    fireEvent.click(await screen.findByRole('button', { name: '复制路径' }))
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith('crates/app/src/routes/files.rs'),
    )
    await waitFor(() => expect(useNotice.getState().notice?.text).toContain('已复制路径'))

    // 剪贴板被拒 → 必须报错（静默失败会让人粘出一份旧内容）
    Object.defineProperty(navigator, 'clipboard', {
      value: {
        writeText: async () => {
          throw new Error('权限被拒')
        },
      },
      configurable: true,
    })
    Object.defineProperty(document, 'execCommand', { value: () => false, configurable: true })
    fireEvent.click(screen.getByRole('button', { name: '复制路径' }))
    await waitFor(() => expect(useNotice.getState().notice?.kind).toBe('error'))
  })
})

describe('FilePeek：读不到时给出口', () => {
  it('报错显示原因与「重试」，点重试真的重新发一次请求', async () => {
    preview.mockRejectedValueOnce(new Error('只能预览工作区、数据目录或本会话改过的文件'))
    renderPeek()
    await screen.findByText(/只能预览工作区/)
    const before = preview.mock.calls.length
    fireEvent.click(screen.getByRole('button', { name: '重试' }))
    await waitFor(() => expect(preview.mock.calls.length).toBeGreaterThan(before))
    // 重试成功后回到正常形态
    await screen.findByText(/第 1–160 行/)
  })
})
