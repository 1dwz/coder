import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { NumField } from './ui'

/**
 * 数字框在**保存失败**时的读数。
 *
 * 判据是「框里那个数字在库里真的存在」：提交即显示是本分（用户不能对着自己刚敲的数字
 * 还被显示成旧值），但保存一失败就必须退回去——否则界面上留着一个库里不存在的数，
 * 而分组页头正写着「改动即时生效，无需保存」。
 *
 * 反向对照：把 `commitValue` 里那个 `.then((ok) => { if (ok === false) setText(...) })`
 * 删掉（回到旧的 `if (next !== value) onCommit(next)`）→ 第一条红。
 * 第二条守反向：本地草稿型 `onCommit`（返回 `void`）**不得**被当成失败退回。
 */
describe('数字框 · 保存成败与读数', () => {
  const RANGE = { min: 10, max: 120, step: 10, fallback: 20 }

  it('保存失败时退回服务端读数', async () => {
    const onCommit = vi.fn(async () => false)
    render(<NumField id="n1" label="超时" value={30} range={RANGE} onCommit={onCommit} />)
    const box = screen.getByLabelText('超时') as HTMLInputElement
    fireEvent.focus(box)
    fireEvent.change(box, { target: { value: '70' } })
    // 提交当即显示新值（不许等重渲染）
    expect(box.value).toBe('70')
    fireEvent.blur(box)

    expect(onCommit).toHaveBeenCalledWith(70)
    await waitFor(() => expect(box.value).toBe('30'))
  })

  it('本地草稿型 onCommit（不落盘）不会被当成失败退回', async () => {
    const onCommit = vi.fn()
    render(<NumField id="n2" label="草稿" value={30} range={RANGE} onCommit={onCommit} />)
    const box = screen.getByLabelText('草稿') as HTMLInputElement
    fireEvent.focus(box)
    fireEvent.change(box, { target: { value: '50' } })
    fireEvent.blur(box)

    expect(onCommit).toHaveBeenCalledWith(50)
    await new Promise((r) => setTimeout(r, 20))
    expect(box.value).toBe('50')
  })
})
