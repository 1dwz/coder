import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { queryKeys } from '@/state/query'
import { Thread } from './Thread'
import { parseMessageImages } from './MessageImages'

/**
 * 回归：**用户气泡里的图片必须真的渲染出来**。
 *
 * 操作者报（2026-11）：「我输入是带有图片的 前端没有图片反馈啊」、
 * 「只输入图片的时候会卡住」。两次同一个根因：`messages.images` 这一列
 * 前端从来没渲染过。后果分两档，且**都不报错**：
 *
 * - 图 + 文字：正文照常显示、图不存在 → 用户以为没发出去，会再发一遍；
 * - **只有图**（后端明确允许「空正文 + 有图」）：气泡里一个字都没有，
 *   屏幕上多出一片空白 → 用户描述成「卡住」（实测线上：`.f-msg--user`
 *   的 `textContent` 为空、`img` 数为 0）。
 *
 * 判据只能靠那列：图片不进正文，`content` 里没有任何痕迹，
 * 「渲染正文」永远补不出它——所以断言必须落在**气泡里有没有 `<img>`**，
 * 而不是「正文对不对」（那个在两种实现下都通过，是假绿）。
 *
 * 反向对照（已实测）：把 `Thread.tsx` 里 user 分支的 `<MessageImages … />`
 * 删掉 → ①② 红；把 `parseMessageImages` 的坏 JSON 分支改成 `throw` → ④ 红。
 */

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    id: p.id ?? seq++,
    session_id: 's1',
    created_at: '2026-11-15T00:00:00Z',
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

describe('用户气泡里的图片', () => {
  it('① 图文消息：正文照常显示，图也渲染成缩略图（旧实现只渲染正文）', () => {
    const { container } = renderWith([
      msg({ role: 'user', content: '看这张截图', images: imgsJson({ data: PNG }) }),
      msg({ role: 'assistant', content: '看到了' }),
    ])
    const bubble = container.querySelector('.f-msg--user')!
    expect(bubble.textContent).toContain('看这张截图')
    const imgs = bubble.querySelectorAll('img')
    expect(imgs.length).toBe(1)
    // data URL 必须由 mime + base64 现拼（库里存的是不带前缀的 base64）
    expect(imgs[0]!.getAttribute('src')).toBe(`data:image/png;base64,${PNG}`)
  })

  it('② **只有图片**的消息：气泡里必须有图（否则屏幕上是一片空白 = 用户说的「卡住」）', () => {
    const { container } = renderWith([
      msg({ role: 'user', content: '', images: imgsJson({ mime: 'image/jpeg', data: 'AAAA' }) }),
    ])
    const bubble = container.querySelector('.f-msg--user')!
    expect(bubble.querySelectorAll('img').length).toBe(1)
    // 正文为空时**不**渲染空气泡 div（空 div 会额外吃一段行高）
    expect(bubble.querySelector('.f-msg__body')).toBeNull()
  })

  it('③ 多张图逐张渲染（只画第一张会让用户以为其余图丢了）', () => {
    const { container } = renderWith([
      msg({ role: 'user', content: '', images: imgsJson({ data: 'AA' }, { data: 'BB' }, { data: 'CC' }) }),
    ])
    expect(container.querySelectorAll('.f-msg--user img').length).toBe(3)
  })

  it('④ 坏 JSON 不倒掉整条消息：给一句可见说明（正文常常也是空的）', () => {
    const { container } = renderWith([msg({ role: 'user', content: '', images: '{oops' })])
    const bubble = container.querySelector('.f-msg--user')!
    expect(bubble.textContent).toContain('图片无法显示')
  })

  it('⑤ 运行中插入的纯图片消息同样带图（历史里不能只剩一个徽标）', () => {
    const { container } = renderWith([
      msg({ role: 'user', kind: 'input', content: '', images: imgsJson({ data: PNG }) }),
    ])
    const row = container.querySelector('.f-msg--inserted')!
    expect(row.querySelectorAll('img').length).toBe(1)
    expect(row.textContent).toContain('↩ 任务执行中插入')
  })
})

describe('parseMessageImages（唯一解析实现）', () => {
  it('空值 / 非数组 / 坏 JSON 一律返回空数组且不抛', () => {
    expect(parseMessageImages(null)).toEqual([])
    expect(parseMessageImages('')).toEqual([])
    expect(parseMessageImages('{}')).toEqual([])
    expect(parseMessageImages('null')).toEqual([])
    expect(parseMessageImages('not json')).toEqual([])
  })

  it('缺 mime 时按 png 兜底；缺 data 的条目丢弃（不渲染空 src）', () => {
    const out = parseMessageImages(JSON.stringify([{ data: 'AA' }, { mime: 'image/png' }, { data: '' }]))
    expect(out).toHaveLength(1)
    expect(out[0]!.url).toBe('data:image/png;base64,AA')
  })
})
