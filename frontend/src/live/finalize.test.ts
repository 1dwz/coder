import { describe, expect, it } from 'vitest'

import { ApiError } from '@/api/client'
import { answerLanded, describeError, isSubagentSession } from '@/live/finalize'
import { initLive } from '@/live/reduce'
import type { LiveState } from '@/live/reduce'

/**
 * `answerLanded`：这一回合的正文**真的进了库**吗。
 *
 * 为什么必须有：终态正文落库失败时，`run_loop` 只记一条 `warn!` 且**不发** `block_persisted`，
 * 而 `Done{text}` 仍带着全文——这一刻 live 里那份是**唯一副本**。`useFinalize` 旧判据只查
 * 「重拉没有 error」，于是落库失败时照样摘掉 live：用户正在读的答案当场消失，F5 也拿不回来
 * （库里本来就没有）。判据只认后端声明，不猜正文。
 *
 * 反向对照：把 `answerLanded` 改成 `return true` → 第一条断言红。
 */
describe('answerLanded：正文是否已进库', () => {
  const make = (text: string, persisted: Record<string, number> = {}): LiveState => {
    const base = initLive({ sessionId: 's1', runId: 'r1', now: 1 })
    return {
      ...base,
      status: 'done',
      blocks: [{ id: 'b1', kind: 'text', text, streaming: false }],
      persisted,
    }
  }

  it('收到落库声明才算落地', () => {
    expect(answerLanded(make('答案', { b1: 999 }))).toBe(true)
  })

  it('正文非空但没有声明 → 未落地（必须保留 live，否则唯一副本被销毁）', () => {
    expect(answerLanded(make('答案'))).toBe(false)
  })

  it('空正文无需声明（纯工具轮 / 空回答没有需要保留的内容）', () => {
    expect(answerLanded(make(''))).toBe(true)
  })

  it('判据只看最后一个正文块（前面几轮已落库不影响本回合末块）', () => {
    const base = initLive({ sessionId: 's1', runId: 'r1', now: 1 })
    const live: LiveState = {
      ...base,
      status: 'done',
      blocks: [
        { id: 'b1', kind: 'text', text: '上一轮', streaming: false },
        { id: 'b2', kind: 'text', text: '这一轮', streaming: false },
      ],
      persisted: { b1: 10 },
    }
    expect(answerLanded(live)).toBe(false)
  })
})

/**
 * 409 的文案必须来自后端（同一状态码有多种含义）。
 *
 * 409 起码有三个来源：提交新任务时会话已有活跃轮次、往 run 里补入时那一轮已收尾、
 * 回退历史时有任务在跑。旧实现一律说「该会话已有正在执行的任务」，在后两种场景里
 * 正好说反——用户会去停一个根本不存在的任务（与 404 / 413 同一取向：后端文案更准）。
 *
 * 反向对照：把 `describeError` 的 409 分支改回硬编码那句话 → 第 1 条红（拿到的是默认句）。
 */
describe('describeError：409 用后端报文', () => {
  it('带具体原因时透出后端原文', () => {
    const e = new ApiError('http', '任务当前不在运行，无法插入消息；请改用普通消息提交', {
      status: 409,
    })
    expect(describeError(e)).toBe('任务当前不在运行，无法插入消息；请改用普通消息提交')
  })

  it('报文是 HTTP 409 空壳时才退回默认文案', () => {
    const e = new ApiError('http', 'HTTP 409', { status: 409 })
    expect(describeError(e)).toBe('该会话已有正在执行的任务：可以「排队」或先停止当前任务')
  })
})

/**
 * 子代理会话完成时不惊动用户（2026-12-08 用户实测反馈「子代理完成一次响一次」）。
 *
 * 守的失败模式：子代理是为**别的会话**干活的，它们跑完的结果由父会话自己消化。
 * 一次任务派 3 个子代理就响 3 次、弹 3 次通知，听起来像「自己的活干完了三次」。
 *
 * 判据只认服务端字段 `parent_session_id`（与侧栏、运行块同一口径），前端不猜。
 * 未找到该会话（刚创建、列表还没回来）按顶层处理——宁可多响一次，也不能因为缓存缺失
 * 让用户错过真正的完成。
 *
 * 反向对照：把 `isSubagentSession` 改成 `return false` → 第 2 条断言红。
 */
describe('isSubagentSession：子代理不响提示音', () => {
  const rows = [
    { id: 'main', parent_session_id: null },
    { id: 'sub', parent_session_id: 'main' },
  ] as unknown as Parameters<typeof isSubagentSession>[0]

  it('顶层会话不是子代理', () => {
    expect(isSubagentSession(rows, 'main')).toBe(false)
  })

  it('派发者非空的会话是子代理', () => {
    expect(isSubagentSession(rows, 'sub')).toBe(true)
  })

  it('列表里没有这一条 → 按顶层处理（宁可多响一次）', () => {
    expect(isSubagentSession(rows, 'unknown')).toBe(false)
    expect(isSubagentSession(undefined, 'main')).toBe(false)
  })
})
