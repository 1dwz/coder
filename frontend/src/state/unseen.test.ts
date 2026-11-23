import { beforeEach, describe, expect, it } from 'vitest'

import { useUnseen } from './unseen'

/**
 * 两个读数生命周期不同（`count` 回前台清零；`bySession` 打开会话才清）。
 * 合并它们会退化成「一回来圆点全没」或「点了会话标题还挂着」。
 */
beforeEach(() => {
  useUnseen.setState({ count: 0, bySession: {} })
})

describe('useUnseen：标题计数与每会话圆点', () => {
  it('按会话累加：count 是总数，bySession 各记各的', () => {
    const { bump } = useUnseen.getState()
    bump('a')
    bump('a')
    bump('b')
    expect(useUnseen.getState().count).toBe(3)
    expect(useUnseen.getState().bySession).toEqual({ a: 2, b: 1 })
  })

  it('回到前台：只清标题计数，保留圆点（否则人一回来就不知道是哪条）', () => {
    const { bump, clear } = useUnseen.getState()
    bump('a')
    bump('b')
    clear()
    expect(useUnseen.getState().count).toBe(0)
    expect(useUnseen.getState().bySession).toEqual({ a: 1, b: 1 })
  })

  it('打开某条会话：清它的圆点，并从标题计数里减掉它贡献的部分', () => {
    const { bump, clearSession } = useUnseen.getState()
    bump('a')
    bump('a')
    bump('b')
    clearSession('a')
    expect(useUnseen.getState().bySession).toEqual({ b: 1 })
    expect(useUnseen.getState().count).toBe(1)
  })

  it('圆点清空后计数不会变负；清不存在的会话是无操作', () => {
    const { bump, clearSession } = useUnseen.getState()
    bump('a')
    clearSession('a')
    clearSession('a')
    clearSession('nope')
    expect(useUnseen.getState().count).toBe(0)
    expect(useUnseen.getState().bySession).toEqual({})
  })
})
