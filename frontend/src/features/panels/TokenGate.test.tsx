import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { TokenGate } from '@/features/panels/TokenGate'

/**
 * 口令门：局域网模式下**唯一**能让人手动补救的入口。
 *
 * 五条判据，每一条都对应一种「用户卡在这里出不去」的形态：
 * 1. 空口令不提交（32 位十六进制，点一次空表单只是白跑一趟）；
 * 2. 提交期间显示忙态并禁用（连点三次会发三个请求，而它们都是必失败的）；
 * 3. 失败原因**留在表单上**（全局提示条渲染在这道门**背后**，写进去等于没写）；
 * 4. 从二维码失败进来时额外给「重扫」那段（那时「口令不正确」会让人反复试）；
 * 5. 成功才 `onPass`（失败也过门等于把人放进一个全 401 的界面）。
 *
 * 反向对照（已实测）：把 `if (!t || busy) return` 去掉 ⇒ 用例 1 红；
 * 把 `setErr(...)` 改成不写 ⇒ 用例 3 红。
 */
const TOKEN = 'e963ffea02f331f100564611b7ff444e'

describe('局域网口令门', () => {
  it('空口令不提交（也不显示忙态）', async () => {
    const submit = vi.fn(async () => {})
    render(<TokenGate submit={submit} onPass={() => {}} />)
    const btn = screen.getByRole('button', { name: '进入' }) as HTMLButtonElement
    expect(btn.disabled).toBe(true)
    fireEvent.click(btn)
    expect(submit).not.toHaveBeenCalled()

    // 只有空白同样不提交（trim 之后为空）
    fireEvent.change(screen.getByLabelText('访问口令'), { target: { value: '   ' } })
    expect(btn.disabled).toBe(true)
    fireEvent.click(btn)
    expect(submit).not.toHaveBeenCalled()
  })

  it('提交期间显示忙态并禁用（连点会发一串必失败的请求）', async () => {
    let release: () => void = () => {}
    const submit = vi.fn(
      () =>
        new Promise<void>((res) => {
          release = res
        }),
    )
    render(<TokenGate submit={submit} onPass={() => {}} />)
    fireEvent.change(screen.getByLabelText('访问口令'), { target: { value: TOKEN } })
    fireEvent.click(screen.getByRole('button', { name: '进入' }))

    const busy = (await screen.findByRole('button', { name: '校验中…' })) as HTMLButtonElement
    expect(busy.disabled).toBe(true)
    fireEvent.click(busy)
    expect(submit).toHaveBeenCalledTimes(1)

    release()
    await waitFor(() => expect(screen.queryByRole('button', { name: '校验中…' })).toBeNull())
  })

  it('失败原因留在表单上，且不过门（全局提示条在这道门背后，写进去等于没写）', async () => {
    const onPass = vi.fn()
    const submit = vi.fn(async () => {
      throw new Error('口令不正确')
    })
    render(<TokenGate submit={submit} onPass={onPass} />)
    fireEvent.change(screen.getByLabelText('访问口令'), { target: { value: 'wrong' } })
    fireEvent.click(screen.getByRole('button', { name: '进入' }))

    expect((await screen.findByRole('alert')).textContent).toMatch(/口令不正确/)
    expect(onPass).not.toHaveBeenCalled()
  })

  it('成功才过门（onPass 由调用方接整页重载）', async () => {
    const onPass = vi.fn()
    const submit = vi.fn(async () => {})
    render(<TokenGate submit={submit} onPass={onPass} />)
    fireEvent.change(screen.getByLabelText('访问口令'), { target: { value: TOKEN } })
    fireEvent.click(screen.getByRole('button', { name: '进入' }))

    await waitFor(() => expect(onPass).toHaveBeenCalledTimes(1))
    // 口令两端空白被 trim 掉再提交
    expect(submit).toHaveBeenCalledWith(TOKEN)
  })

  it('从二维码失败进来时额外给「重新扫码」那段（那时只写口令不正确会让人反复试）', () => {
    render(<TokenGate submit={async () => {}} onPass={() => {}} initialError="口令不正确" />)
    expect(screen.getByText(/口令已失效/)).toBeTruthy()
    expect(screen.getByText(/重新扫一次码/)).toBeTruthy()
    // 扫码失败的原因本身也要显示（否则用户不知道发生了什么）
    expect(screen.getAllByRole('alert').map((n) => n.textContent).join(' ')).toMatch(/口令不正确/)
  })

  it('不是从扫码进来的就不显示那一段（避免误导：手输场景没有「重扫」这回事）', () => {
    render(<TokenGate submit={async () => {}} onPass={() => {}} />)
    expect(screen.queryByText(/口令已失效/)).toBeNull()
  })
})
