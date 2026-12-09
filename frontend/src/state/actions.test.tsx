import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderHook, waitFor } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { queryKeys } from '@/state/query'

import { useSettingsActions } from './actions'

/**
 * 保存设置之后的缓存失效面。
 *
 * 守的失败模式：底栏「上下文 N / M」的分母 `context_window` 是**服务端按会话解析**出来的
 * （`GET /api/sessions/:id/tokens`）。用户在设置里改了模型的上下文窗口，若保存后不失效
 * `sessionTokens`，顶栏会继续显示旧分母（`staleTime` 15s + 30s 轮询兜底），用户看到的就是
 * 「改了不生效」；而执行侧下一轮就按新窗口判定压缩了——同一条事实两个答案。
 *
 * 反向对照：删掉 `save` 里 `['sessionTokens']` 那一句 → 本条红（`isInvalidated` 保持 false）。
 */

const putSpy = vi.fn(async () => ({ ok: true }))

vi.mock('@/api/client', () => ({
  api: { putSettings: (...a: unknown[]) => putSpy(...(a as [])) },
  ApiError: class extends Error {},
}))

function wrapper(qc: QueryClient) {
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  )
}

describe('useSettingsActions.save 的缓存失效面', () => {
  it('改了模型窗口之后，底栏的上下文读数必须重拉', async () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    // 前置：四份读数真的在缓存里。`invalidateQueries` 只标脏**已存在**的查询，
    // 不先塞进去的话，断言在「根本没失效」的实现上也会通过（假绿）。
    qc.setQueryData(queryKeys.sessionTokens('s1'), {
      current_prompt_tokens: 454_000,
      context_window: 400_000,
    })
    qc.setQueryData(['settings', 'default'], {})
    qc.setQueryData(['prompt'], {})
    qc.setQueryData(queryKeys.sessions, [])

    const { result } = renderHook(() => useSettingsActions(), { wrapper: wrapper(qc) })
    await result.current.save({ llm_models: [] })

    expect(putSpy).toHaveBeenCalledTimes(1)
    await waitFor(() =>
      expect(qc.getQueryState(queryKeys.sessionTokens('s1'))?.isInvalidated).toBe(true),
    )
    // 另外三份照旧失效——防止有人把失效面缩回去时这条还留个绿。
    expect(qc.getQueryState(['settings', 'default'])?.isInvalidated).toBe(true)
    expect(qc.getQueryState(['prompt'])?.isInvalidated).toBe(true)
    expect(qc.getQueryState(queryKeys.sessions)?.isInvalidated).toBe(true)
  })
})
