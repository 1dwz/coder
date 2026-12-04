import { afterEach, describe, expect, it, vi } from 'vitest'

import { copyText } from './clipboard'

/**
 * 剪贴板写入的三条路。
 *
 * 守的缺陷形态是**静默**：`navigator.clipboard` 在非安全上下文里根本不存在，
 * 直接 `await navigator.clipboard.writeText()` 会抛，而组件若把异常吞掉，
 * 用户看到「点了没反应」或者「提示复制成功、粘出来是旧内容」。
 */

const saved = {
  clipboard: Object.getOwnPropertyDescriptor(navigator, 'clipboard'),
  exec: Object.getOwnPropertyDescriptor(document, 'execCommand'),
}

function stubClipboard(writeText: (t: string) => Promise<void>) {
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
}

/**
 * 抹掉 `navigator.clipboard`（非安全上下文的真实形态）。
 *
 * **不能**用 `Reflect.deleteProperty`：happy-dom 的 `clipboard` 不在 navigator 自己的
 * 属性上，删了不生效——用例会变成「其实走的是现代路径」的假绿（第一版就这么写过，
 * 「两条路都失败」那条报了 true 才发现）。显式定义成 `undefined` 才是真正的「不存在」。
 */
function noClipboard() {
  Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true })
}

function stubExec(fn: () => boolean) {
  Object.defineProperty(document, 'execCommand', { value: fn, configurable: true })
}

afterEach(() => {
  if (saved.clipboard) Object.defineProperty(navigator, 'clipboard', saved.clipboard)
  else Reflect.deleteProperty(navigator, 'clipboard')
  if (saved.exec) Object.defineProperty(document, 'execCommand', saved.exec)
  else Reflect.deleteProperty(document, 'execCommand')
})

describe('copyText', () => {
  it('现代路径：走 navigator.clipboard.writeText，原文一字不差', async () => {
    const writeText = vi.fn(async () => {})
    stubClipboard(writeText)
    stubExec(() => false) // 不该走到兜底
    await expect(copyText('crates/app/src/routes/files.rs')).resolves.toBe(true)
    expect(writeText).toHaveBeenCalledWith('crates/app/src/routes/files.rs')
    expect(document.querySelectorAll('textarea')).toHaveLength(0)
  })

  it('writeText 被拒 → 退回 execCommand 兜底，且不留临时 textarea', async () => {
    stubClipboard(async () => {
      throw new Error('权限被拒')
    })
    stubExec(() => true)
    await expect(copyText('x')).resolves.toBe(true)
    expect(document.querySelectorAll('textarea')).toHaveLength(0)
  })

  it('剪贴板 API 整个不存在（非安全上下文）→ 兜底仍能复制', async () => {
    noClipboard()
    stubExec(() => true)
    await expect(copyText('x')).resolves.toBe(true)
  })

  it('两条路都失败时返回 false（不许假装成功）', async () => {
    noClipboard()
    stubExec(() => {
      throw new Error('execCommand 不支持')
    })
    await expect(copyText('x')).resolves.toBe(false)
    expect(document.querySelectorAll('textarea')).toHaveLength(0)
  })
})
