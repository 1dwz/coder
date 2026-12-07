import { describe, expect, it } from 'vitest'

import { INFO_NOTICE_MS, NOTICE_KIND, makeNotice, nextNotice, noticeRole } from './notice'

/**
 * 提示/错误条的**两级语义**：`error` 常驻到人点 ✕，`info` 到点自动消失。
 *
 * 为什么单独立一组用例（2026-12 审查 P2）：`nextNotice` 原先对「新的 info 覆盖旧的 error」
 * 一路放行，于是错误正在显示时来一句「已保存」，5 秒后连错误一起消失——用户再也看不到
 * 刚才那件事失败了。它不是崩溃、不是报错，只是**信息被悄悄抹掉**，只能靠断言守。
 *
 * 反向对照：把 `nextNotice` 里那句
 * `if (prev && prev.kind === NOTICE_KIND.ERROR && next.kind === NOTICE_KIND.INFO) return prev`
 * 删掉 → 本文件第二条用例红。
 */
describe('提示条：两级不得互相顶掉', () => {
  it('同一句重复写入保留原对象（否则失联轮询会把提示无限续期）', () => {
    const first = makeNotice('长连接已断开', NOTICE_KIND.INFO, 1000)
    expect(first).not.toBeNull()
    const again = nextNotice(first, '长连接已断开', NOTICE_KIND.INFO, 9999)
    expect(again).toBe(first)
    expect(again?.at).toBe(1000)
  })

  it('info 不得顶掉仍在常驻的 error（错误必须留到人点 ✕）', () => {
    const err = makeNotice('保存失败：磁盘满', NOTICE_KIND.ERROR, 1000)
    const after = nextNotice(err, '已保存', NOTICE_KIND.INFO, 2000)
    expect(after).toBe(err)
    expect(after?.kind).toBe(NOTICE_KIND.ERROR)
  })

  it('新的 error 顶掉旧的 info（后来的失败更重要）', () => {
    const info = makeNotice('已保存', NOTICE_KIND.INFO, 1000)
    const after = nextNotice(info, '保存失败：磁盘满', NOTICE_KIND.ERROR, 2000)
    expect(after?.kind).toBe(NOTICE_KIND.ERROR)
    expect(after?.text).toBe('保存失败：磁盘满')
  })

  it('新的 error 顶掉旧的 error（后一次失败替换前一次）', () => {
    const a = makeNotice('失败 A', NOTICE_KIND.ERROR, 1000)
    const b = nextNotice(a, '失败 B', NOTICE_KIND.ERROR, 2000)
    expect(b?.text).toBe('失败 B')
  })

  it('空文案等于清除（不造空条子）', () => {
    expect(makeNotice('   ', NOTICE_KIND.ERROR, 1)).toBeNull()
    expect(nextNotice(null, '', NOTICE_KIND.INFO, 1)).toBeNull()
  })

  it('无障碍语义：错误打断读出、提示和缓播报', () => {
    expect(noticeRole(NOTICE_KIND.ERROR)).toBe('alert')
    expect(noticeRole(NOTICE_KIND.INFO)).toBe('status')
  })

  it('info 的存活时长是有限值（不得挂成常驻）', () => {
    expect(INFO_NOTICE_MS).toBeGreaterThan(0)
    expect(INFO_NOTICE_MS).toBeLessThan(60_000)
  })
})
