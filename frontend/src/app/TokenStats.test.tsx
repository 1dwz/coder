import { render } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { fmtPermille, fmtToken } from '@/text/format'

import { TokenStats } from './TokenStats'

const state = { tokens: { data: undefined as unknown, error: null as unknown } }

vi.mock('@/state/query', () => ({
  useSessionTokens: () => state.tokens,
}))

const BASE = {
  prompt_tokens: 4190,
  completion_tokens: 60,
  prompt_tokens_billed: 3000,
  cache_read_tokens: 1100,
  cache_write_tokens: 90,
  current_prompt_tokens: 800,
  context_window: 200_000,
  cache_hit_permille: 250,
  main: {
    prompt_tokens: 4190,
    completion_tokens: 60,
    prompt_tokens_billed: 3000,
    cache_read_tokens: 1100,
    cache_write_tokens: 90,
  },
}

function renderStats() {
  const { container } = render(<TokenStats sessionId="s1" />)
  const el = container.querySelector('.app__tokens') as HTMLElement | null
  return { el, text: el?.textContent ?? '', title: el?.getAttribute('title') ?? '' }
}

describe('底栏 token 统计', () => {
  beforeEach(() => {
    state.tokens = { data: BASE, error: null }
  })

  it('显示输入、输出与缓存命中率', () => {
    const { text, title } = renderStats()
    expect(text).toContain(`↑${fmtToken(4190)}`)
    expect(text).toContain(`↓${fmtToken(60)}`)
    expect(text).toContain(`缓存 ${fmtPermille(250)}`)
    expect(title).toContain('上下文占用 800 / 200000')
  })

  it('读不到数据时什么都不显示', () => {
    state.tokens = { data: undefined, error: null }
    expect(renderStats().el).toBeNull()
  })

  it('窗口为 0 不渲染上下文段、命中率为 0 不渲染缓存段', () => {
    state.tokens = {
      data: { ...BASE, context_window: 0, cache_hit_permille: 0 },
      error: null,
    }
    const { text } = renderStats()
    expect(text).not.toContain('上下文')
    expect(text).not.toContain('缓存')
  })
})
