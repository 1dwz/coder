/**
 * 长文本粘贴落盘的分流判据（`features/composer/pasteModel.ts`）。
 *
 * # 这一组守的是什么
 *
 * 后端有两个**差 5 倍**的正文上限：单条消息 1 MiB、`/api/paste` 5 MiB。
 * 分流判据写错的两种方向都很难看：
 * - **判太松**（阈值大于真实上限）：用户点发送后撞 413，而那条错误文案又指向
 *   「大文本粘贴」——一个界面上不存在的功能。本组用例专门钉住「字符数判据必须
 *   比字节上限更保守」这条；
 * - **判太紧**（比如超过 4000 字就落盘）：正常的长提示词被无谓地变成附件，
 *   模型为读它多一次工具往返，用户还得记住临时文件在哪。
 */
import { describe, expect, it } from 'vitest'

import {
  MAX_CHAT_CONTENT_BYTES,
  MAX_PASTE_BYTES,
  PASTE_SPILL_CHARS,
  contentTooLargeHint,
  decidePaste,
  fmtBytes,
  spillInsertText,
  spillNotice,
  utf8MaxBytes,
} from '@/features/composer/pasteModel'

describe('判据阈值与后端常量对齐', () => {
  it('落盘阈值按**字符数**取，且保证「不超阈值 ⇒ 字节数不超上限」', () => {
    // 反向对照：把 `PASTE_SPILL_CHARS` 改成 `MAX_CHAT_CONTENT_BYTES`（即按字节数当字符数）
    // → 下面那条「中文 1/3 上限」的断言红。
    expect(PASTE_SPILL_CHARS).toBe(Math.floor(MAX_CHAT_CONTENT_BYTES / 4))
    // 最坏情况：全是 3 字节的 BMP 汉字 + 4 字节的代理对。
    // 取 `PASTE_SPILL_CHARS` 个 4 字节字符（代理对占 2 个码元），字节数必须 ≤ 上限。
    const n = Math.floor(PASTE_SPILL_CHARS / 2)
    const emoji = '😀'.repeat(n) // 每个 2 个码元、4 字节
    expect(emoji.length).toBeLessThanOrEqual(PASTE_SPILL_CHARS)
    expect(utf8MaxBytes(emoji)).toBeLessThanOrEqual(MAX_CHAT_CONTENT_BYTES)
  })

  it('UTF-8 上界：ASCII 1 字节、汉字 3 字节、代理对 4 字节', () => {
    expect(utf8MaxBytes('abc')).toBe(3)
    expect(utf8MaxBytes('汉字')).toBe(6)
    expect(utf8MaxBytes('😀')).toBe(4)
    expect(utf8MaxBytes('')).toBe(0)
  })
})

describe('分流', () => {
  it('普通长度照常贴进输入框（不拦原生粘贴）', () => {
    expect(decidePaste('你好，帮我看一下这个函数')).toEqual({ kind: 'inline' })
    expect(decidePaste('a'.repeat(PASTE_SPILL_CHARS))).toEqual({ kind: 'inline' })
  })

  it('超过落盘阈值 → 落盘', () => {
    expect(decidePaste('a'.repeat(PASTE_SPILL_CHARS + 1))).toEqual({ kind: 'spill' })
    // 中文：字符数刚过阈值也落盘（字符数判据，不是字节数）
    expect(decidePaste('字'.repeat(PASTE_SPILL_CHARS + 1))).toEqual({ kind: 'spill' })
  })

  it('超过 /api/paste 的 5 MiB → 当场拒绝（落盘也发不出去，不白写一次盘）', () => {
    // 5 MiB / 3 字节 ≈ 1.75M 个汉字。造一个刚好越界的字符串。
    const tooBig = '字'.repeat(Math.floor(MAX_PASTE_BYTES / 3) + 1)
    const d = decidePaste(tooBig)
    expect(d.kind).toBe('reject')
    if (d.kind === 'reject') {
      expect(d.error).toContain('过大')
      expect(d.error).toContain('@ 引用')
    }
  })

  it('**恰好等于** 5 MiB 仍可落盘（边界不许提前 reject）', () => {
    const exact = 'a'.repeat(MAX_PASTE_BYTES)
    expect(decidePaste(exact).kind).toBe('spill')
  })
})

describe('插入文本与提示文案', () => {
  it('插 `@相对路径` 且**带尾随空格**（不带会让用户第一句话粘在路径上）', () => {
    // 反向对照：去掉尾随空格 → 本用例红。这也会让 `@` 补全的判据（(^|\s)@）失效。
    expect(spillInsertText('.coder/tmp/paste123.txt')).toBe('@.coder/tmp/paste123.txt ')
  })

  it('提示说清三件事：变成了文件、路径、**模型是靠读文件拿到的**', () => {
    const t = spillNotice('.coder/tmp/paste1.txt', 2048)
    expect(t).toContain('.coder/tmp/paste1.txt')
    expect(t).toContain('2.0 KB')
    expect(t).toContain('模型会读这个文件')
  })
})

describe('字节数格式化', () => {
  it('KB / MB 两档，且不留 0 字节的怪值', () => {
    expect(fmtBytes(0)).toBe('0 B')
    expect(fmtBytes(512)).toBe('512 B')
    expect(fmtBytes(2048)).toBe('2.0 KB')
    expect(fmtBytes(3 * 1024 * 1024)).toBe('3.0 MB')
    expect(fmtBytes(Number.NaN)).toBe('?')
    expect(fmtBytes(-1)).toBe('?')
  })
})

describe('413 的可执行对策', () => {
  it('正文超限给的是「存成文件后用 @ 引用」（即粘贴落盘已试过，不再指向它）', () => {
    const t = contentTooLargeHint('消息内容过大（2000000 字节，上限 1048576 字节）')
    expect(t).toContain('上限 1.0 MB')
    expect(t).toContain('@ 引用')
    // 不再写「改用大文本粘贴」——这条路径上它已经试过了，照做也解决不了
    expect(t).not.toContain('大文本粘贴')
  })
})
