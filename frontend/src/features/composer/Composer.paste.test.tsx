/**
 * 长文本粘贴落盘的**接线**（`Composer` 的 `onPaste` → `POST /api/paste`）。
 *
 * `pasteModel.test.ts` 只守纯判据。这里守的是「拦不拦、发不发、发的是什么」——
 * 这三件事任何一件错了，界面上都看不出来：
 *
 * - **不拦普通粘贴**：拦了就丢浏览器原生的撤销栈与光标行为（用户感受是「粘贴变卡」）；
 * - **要拦超限粘贴**：不拦的话内容进了 textarea，用户点发送才撞 413；
 * - **落盘请求的 body 必须是 `{session_id, content}`**：字段名错了后端 422，
 *   而 422 在浏览器里只表现为控制台一行红字。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { Composer } from '@/features/composer/Composer'
import { PASTE_SPILL_CHARS } from '@/features/composer/pasteModel'
import { useUi } from '@/state/ui'

type Call = { method: string; path: string; body: unknown }
const CALLS: Call[] = []

function renderComposer() {
  CALLS.length = 0
  useUi.setState({ drafts: {}, draftsImages: {} })
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url).split('?')[0]!
      const method = init?.method ?? 'GET'
      CALLS.push({ method, path, body: init?.body ? JSON.parse(String(init.body)) : null })
      if (path === '/api/paste') {
        return new Response(
          JSON.stringify({ path: '.coder/tmp/paste123.txt', abs_path: 'D:/w/proj/.coder/tmp/paste123.txt', bytes: 999 }),
          { status: 200 },
        )
      }
      // 各读取端点给出与真实 DTO 同形的空值（返回 [] 会让 .map 抛错）
      const shape: Record<string, unknown> = {
        '/api/files': [],
        '/api/commands': { commands: [] },
        '/api/skills': { skills: [], dirs: [] },
        '/api/sessions': [],
      }
      return new Response(JSON.stringify(shape[path] ?? {}), { status: 200 })
    }),
  )
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  return render(
    <QueryClientProvider client={qc}>
      <Composer sessionId="s1" cwd="D:/w/proj" />
    </QueryClientProvider>,
  )
}

/** 造一个 `clipboardData`：只给 `getData('text/plain')`，图片侧留空。 */
function clipboard(text: string) {
  return {
    items: [] as unknown[],
    files: [] as unknown[],
    getData: (type: string) => (type === 'text/plain' ? text : ''),
  }
}

const pasteCalls = () => CALLS.filter((c) => c.method === 'POST' && c.path === '/api/paste')

describe('普通文本粘贴', () => {
  beforeEach(() => {
    CALLS.length = 0
  })

  it('不拦截、不发请求（交给浏览器原生行为）', async () => {
    // 反向对照：把 `decidePaste` 的 `inline` 分支也 `preventDefault` → 本用例红。
    // 拦掉原生粘贴会接管光标位置与撤销栈，用户感受是「粘贴变卡、改不回去」。
    renderComposer()
    const ta = screen.getByLabelText('输入消息')
    const ev = new Event('paste', { bubbles: true, cancelable: true }) as Event & {
      clipboardData: unknown
    }
    ev.clipboardData = clipboard('你好，帮我看一下这个函数')
    ta.dispatchEvent(ev)

    await new Promise((r) => setTimeout(r, 30))
    expect(pasteCalls()).toHaveLength(0)
    // 未被 preventDefault：原生粘贴仍会生效
    expect(ev.defaultPrevented).toBe(false)
  })
})

describe('超长文本粘贴落盘', () => {
  beforeEach(() => {
    CALLS.length = 0
  })

  it('超过阈值时拦下并 POST /api/paste，body 是 {session_id, content}', async () => {
    // 反向对照：把 onPaste 的 spill 分支删掉（只留图片分支）→ 本用例红。
    // 那正是「改前」的状态：超过 1 MiB 的粘贴只能等点发送后撞 413。
    renderComposer()
    const ta = screen.getByLabelText('输入消息')
    const big = 'x'.repeat(PASTE_SPILL_CHARS + 10)
    const ev = new Event('paste', { bubbles: true, cancelable: true }) as Event & {
      clipboardData: unknown
    }
    ev.clipboardData = clipboard(big)
    ta.dispatchEvent(ev)

    await waitFor(() => expect(pasteCalls()).toHaveLength(1))
    const body = pasteCalls()[0]!.body as { session_id: string; content: string }
    expect(body.session_id).toBe('s1')
    expect(body.content).toHaveLength(big.length)
    // 拦下了（否则内容会同时进 textarea 与文件，出现两份）
    expect(ev.defaultPrevented).toBe(true)
  })

  it('落盘成功后输入框里出现 `@相对路径 `（带尾随空格）', async () => {
    renderComposer()
    const ta = screen.getByLabelText('输入消息')
    const ev = new Event('paste', { bubbles: true, cancelable: true }) as Event & {
      clipboardData: unknown
    }
    ev.clipboardData = clipboard('y'.repeat(PASTE_SPILL_CHARS + 5))
    ta.dispatchEvent(ev)

    await waitFor(() => expect(pasteCalls()).toHaveLength(1))
    await waitFor(() => {
      expect(useUi.getState().drafts['s1']).toBe('@.coder/tmp/paste123.txt ')
    })
  })

  it('落盘成功后给出可读提示（说明模型是靠读文件拿到的）', async () => {
    renderComposer()
    const ta = screen.getByLabelText('输入消息')
    const ev = new Event('paste', { bubbles: true, cancelable: true }) as Event & {
      clipboardData: unknown
    }
    ev.clipboardData = clipboard('z'.repeat(PASTE_SPILL_CHARS + 5))
    ta.dispatchEvent(ev)

    await waitFor(() => expect(pasteCalls()).toHaveLength(1))
    // 提示走全局通道（NoticeHost 渲染），这里只验证状态层收到了
    const { useNotice } = await import('@/state/notify')
    await waitFor(() => {
      const n = useNotice.getState().notice
      expect(n?.text).toContain('模型会读这个文件')
    })
  })

  /**
   * 落盘回填**不抢焦点**：这期间用户可能已经点到别处。
   *
   * 反向对照：删掉 `requestAnimationFrame` 里那句「焦点不在本输入框就直接 return」
   * → 本用例红（`document.activeElement` 变成 textarea）。
   */
  it('落盘回填不抢焦点（用户已经点到别处时）', async () => {
    renderComposer()
    const ta = screen.getByLabelText('输入消息')
    // 用户去点了页面上的另一处输入（落盘还在飞）
    const other = document.createElement('input')
    document.body.appendChild(other)
    other.focus()

    const ev = new Event('paste', { bubbles: true, cancelable: true }) as Event & {
      clipboardData: unknown
    }
    ev.clipboardData = clipboard('w'.repeat(PASTE_SPILL_CHARS + 5))
    ta.dispatchEvent(ev)

    await waitFor(() => expect(useUi.getState().drafts['s1']).toBe('@.coder/tmp/paste123.txt '))
    // 等一帧：回填的焦点动作就在 rAF 里
    await new Promise((r) => requestAnimationFrame(() => r(null)))
    expect(document.activeElement, '回填不得把焦点从用户当前所在处抢走').toBe(other)
    other.remove()
  })

  it('超出 /api/paste 上限时当场拒绝，**一个请求都不发**', async () => {
    // 反向对照：把 `decidePaste` 的 reject 分支删掉（都走 spill）→ 本用例红。
    // 白写一次盘再撞 413，比直接说清原因差得多。
    renderComposer()
    const ta = screen.getByLabelText('输入消息')
    const ev = new Event('paste', { bubbles: true, cancelable: true }) as Event & {
      clipboardData: unknown
    }
    // 5 MiB 上限 / 3 字节每汉字 ≈ 1.75M 字
    ev.clipboardData = clipboard('字'.repeat(1_800_000))
    ta.dispatchEvent(ev)

    await new Promise((r) => setTimeout(r, 50))
    expect(pasteCalls()).toHaveLength(0)
    expect(ev.defaultPrevented).toBe(true)
    // 就地报错（横幅跟着输入框走，见 settingsContract 的通道表）
    expect(screen.getByText(/粘贴内容过大/)).toBeTruthy()
  })
})
