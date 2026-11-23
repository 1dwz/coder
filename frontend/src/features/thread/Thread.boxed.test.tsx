import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'

/**
 * 回归：**用户输入在消息流里必须是「一个方框」，图片在框里**。
 *
 * 操作者要求（2026-11）：「用户输入的内容在消息流里显示的时候 用方框框住 并且有图片的话
 * 把图片显示出来」，随后两次纠正范围：「我指的不是输入框 而是消息显示」、「包括任务执行中插入」。
 *
 * ## 为什么必须在这里钉，而不是只靠 `layoutContract` 的 CSS 判据
 *
 * CSS 判据只能证明「样式表里写了 border / border-radius / width: fit-content」，
 * 它证明不了**这条消息真的用上了那个 class**。真实失效形态有两条，都让 CSS 判据全绿：
 *
 * - 把 `.f-msg--user` 换成 `.f-msg` 或别的类名 → 方框消失，样式表一个字没变；
 * - 把 `MessageImages` 挪到框外（变成兄弟节点）→ 图片还在页面上，只是不在框里，
 *   「框住的内容」与图分家。
 *
 * 所以这里断言的是 **DOM 结构**：框元素存在、图与正文都住在框**里面**。
 *
 * ## 三条不受主题/尺寸影响的判据（可机械核对）
 *
 * 1. `.f-msg--user` / `.f-msg--inserted` 元素本身存在，且它**就是**带框的那个节点
 *    （不是外面再套一层壳，那会让「框」落在一个不含内容的空 div 上）；
 * 2. 图的最近祖先 `.f-msg__images` 在框内部：`box.contains(imagesEl)`；
 * 3. 纯图片消息不出空气泡：`.f-msg__body` 为 `null`，但框**仍然存在**
 *    （否则只剩图、没有框，又回到「一片没有边界的内容」）。
 *
 * 反向对照（实测）：把 `Thread.tsx` user 分支的 className 改成 `f-msg`（去掉
 * `f-msg--user`）→ ① ② 红；把 `<MessageImages>` 挪出框成兄弟节点 → ② 红；
 * 把纯图片分支的 `{text ? … : null}` 改成无条件渲染 → ③ 红。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    id: p.id ?? seq++,
    session_id: 's1',
    created_at: '2026-11-16T00:00:00Z',
    ...p,
  } as ChatMessage
}

const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='
const imgsJson = (...items: { mime?: string; data: string }[]) => JSON.stringify(items)

function renderWith(messages: ChatMessage[]) {
  seq = 1
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  qc.setQueryData(queryKeys.messages('s1'), { messages, pending_inputs: [] })
  return render(
    <QueryClientProvider client={qc}>
      <Thread sessionId="s1" />
    </QueryClientProvider>,
  )
}

describe('用户消息方框', () => {
  it('① 普通提问：正文与框是**同一个**元素，不套多余外壳', () => {
    const { container } = renderWith([msg({ role: 'user', content: '把这段改成方框' })])
    const box = container.querySelector('.f-msg--user')
    expect(box).toBeTruthy()
    // 带框的节点必须同时承载 `.f-msg`（宽度上限、min-width:0 都在那里）
    expect(box!.classList.contains('f-msg')).toBe(true)
    // 正文必须在框里，而不是框的兄弟节点
    const body = box!.querySelector('.f-msg__body')
    expect(body).toBeTruthy()
    expect(body!.textContent).toBe('把这段改成方框')
  })

  it('② 图文消息：图片在框**内部**（`box.contains` 而不是「页面上有没有图」）', () => {
    const { container } = renderWith([
      msg({ role: 'user', content: '看这张', images: imgsJson({ data: PNG }) }),
    ])
    const box = container.querySelector('.f-msg--user')!
    const images = box.querySelector('.f-msg__images')
    expect(images).toBeTruthy()
    // 结构判据：图的容器必须是框的后代
    expect(box.contains(images)).toBe(true)
    expect(images!.querySelectorAll('img').length).toBe(1)
  })

  it('③ 纯图片消息：没有空气泡，但**框还在**（否则只剩一张裸图）', () => {
    const { container } = renderWith([
      msg({ role: 'user', content: '', images: imgsJson({ mime: 'image/jpeg', data: 'AAAA' }) }),
    ])
    const box = container.querySelector('.f-msg--user')!
    expect(box).toBeTruthy()
    expect(box.querySelector('.f-msg__body')).toBeNull()
    expect(box.querySelectorAll('img').length).toBe(1)
  })

  it('④ 运行中插入：同样是方框，且图、正文、角标三者都在框里', () => {
    const { container } = renderWith([
      msg({ role: 'user', kind: 'input', id: 42, content: '中途补一句', images: imgsJson({ data: PNG }) }),
    ])
    const box = container.querySelector('.f-msg--inserted')!
    expect(box).toBeTruthy()
    expect(box.classList.contains('f-msg')).toBe(true)
    expect(box.querySelector('.f-msg__body')!.textContent).toBe('中途补一句')
    expect(box.contains(box.querySelector('.f-msg__images'))).toBe(true)
    expect(box.querySelectorAll('img').length).toBe(1)
    expect(box.textContent).toContain('↩ 任务执行中插入')
    // 「定位」按钮靠这个 id 滚过去，方框化不能把它弄丢
    expect(box.id).toBe('ins-42')
  })

  it('⑤ 多行正文的换行由 CSS 的 pre-wrap 承担（框不得把它压成一行）', () => {
    // 这条守的是「方框化时顺手改了 white-space」：`white-space: pre-wrap` 一旦丢掉，
    // 用户敲的两行会折成一行，而 `textContent` 仍然对——看不见的功能回落。
    const { container } = renderWith([msg({ role: 'user', content: '第一行\n第二行' })])
    const body = container.querySelector('.f-msg--user .f-msg__body')!
    // happy-dom 不做 layout，能核的只有「换行字符没有被 JS 处理掉」这一半；
    // 另一半（CSS `pre-wrap` 仍在）由 `layoutContract` 的 ⑧ 从样式表核。
    expect(body.textContent).toBe('第一行\n第二行')
  })
})
