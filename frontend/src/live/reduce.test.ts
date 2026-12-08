import { describe, expect, it } from 'vitest'

import type { ChatEvent } from '@/api/types'
import { initLive, isStale, reduce, type LiveState } from '@/live/reduce'

const ctx = (seq: number | null = null) => ({ sessionId: 's1', runId: 'r1', seq, now: 1_700_000_000_000 })
const fresh = () => initLive({ sessionId: 's1', runId: 'r1', now: 1_700_000_000_000 })

/** 依次喂一串事件，返回最终状态。 */
function feed(
  evs: Array<ChatEvent | { type: 'outcome'; outcome?: string; status?: string; message?: string }>,
  start = fresh(),
) {
  let s: LiveState = start
  for (const ev of evs) s = reduce(s, ev as ChatEvent, ctx())
  return s
}

describe('typed block 归约', () => {
  it('block_start → block_delta → block_done 得到一段完整正文', () => {
    const s = feed([
      { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'b1', data: { text: '你' } },
      { type: 'block_delta', block_id: 'b1', data: { text: '好' } },
      { type: 'block_done', block_id: 'b1', block_type: 'text', status: 'done', data: { content: '你好' } },
    ])
    expect(s.blocks).toHaveLength(1)
    const b = s.blocks[0]!
    expect(b.kind).toBe('text')
    expect(b.kind === 'text' ? b.text : '').toBe('你好')
    expect(b.kind === 'text' ? b.streaming : null).toBe(false)
  })

  it('只有 block_delta 时正文逐段追加（双发已归一：不再有 legacy `delta`）', () => {
    // 2026-10-29 简化：后端不再对每段正文双发 `delta` + `block_delta`，正文只走 typed 一条。
    // 因此不再需要「已有 typed 块则丢弃 delta」那套去重判据（它只为双发而存在）。
    const s = feed([
      { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'b1', data: { text: '你' } },
      { type: 'block_delta', block_id: 'b1', data: { text: '好' } },
    ])
    expect(s.blocks).toHaveLength(1)
    expect(s.blocks[0]!.kind === 'text' ? (s.blocks[0] as { text: string }).text : '').toBe('你好')
  })

  it('两段正文各自成块（block_done 后的新块不串到上一段）', () => {
    const s = feed([
      { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'b1', data: { text: '第一段' } },
      { type: 'block_done', block_id: 'b1', block_type: 'text', status: 'done', data: { content: '第一段' } },
      { type: 'block_start', block_id: 'b2', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'b2', data: { text: '第二段' } },
    ])
    const texts = s.blocks.filter((b) => b.kind === 'text').map((b) => (b.kind === 'text' ? b.text : ''))
    expect(texts).toEqual(['第一段', '第二段'])
  })

  it('已停用的 legacy 事件重放回来也不建块（default 分支忽略）', () => {
    // 库里的旧 `delta` / `tool_start` / `tool_result` 行由后端启动期清除
    // （`db::purge_removed_event_types`），但**即使重放回来**也不得建出任何东西：
    // `reduce` 的 `default` 分支就是这条防线。
    // 反向对照：给 `delta` 加回一个 case → 本用例红（块数不再是 0）。
    const s = feed([
      { type: 'delta', text: '甲' } as never,
      { type: 'tool_start', call_id: 'c', tool: 'x', args: {} } as never,
      { type: 'tool_result', call_id: 'c', tool: 'x', result: 'r', elapsed_ms: 1 } as never,
    ])
    expect(s.blocks).toHaveLength(0)
  })

  it('重复的 block_start 不产生两块（重连重放会重复投递）', () => {
    const s = feed([
      { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
      { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'b1', data: { text: 'x' } },
    ])
    expect(s.blocks).toHaveLength(1)
  })

  it('先收到 delta 后补 block_start：不丢内容', () => {
    const s = feed([
      { type: 'block_delta', block_id: 'b9', data: { text: '半截' } },
      { type: 'block_start', block_id: 'b9', block_type: 'text', status: 'running', data: {} },
    ])
    expect(s.blocks).toHaveLength(1)
    expect(s.blocks[0]!.kind === 'text' ? (s.blocks[0] as { text: string }).text : '').toBe('半截')
  })

  it('reasoning 块与 text 块互不干扰，done 时带 elapsed_ms', () => {
    const s = feed([
      { type: 'block_start', block_id: 'r', block_type: 'reasoning', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'r', data: { text: '想一想' } },
      { type: 'block_done', block_id: 'r', block_type: 'reasoning', status: 'done', data: { content: '想一想', elapsed_ms: 1200 } },
      { type: 'block_start', block_id: 't', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 't', data: { text: '答案' } },
    ])
    expect(s.blocks.map((b) => b.kind)).toEqual(['reasoning', 'text'])
    const r = s.blocks[0]!
    expect(r.kind === 'reasoning' ? r.elapsedMs : null).toBe(1200)
    expect(r.kind === 'reasoning' ? r.streaming : null).toBe(false)
  })

  it('未知 block_type 退化为文本而不是静默丢弃', () => {
    const s = feed([
      { type: 'block_start', block_id: 'x', block_type: 'mystery', status: 'running', data: { text: '内容' } },
    ])
    expect(s.blocks[0]!.kind).toBe('text')
    expect(s.blocks[0]!.kind === 'text' ? (s.blocks[0] as { text: string }).text : '').toBe('内容')
  })
})

describe('工具块', () => {
  it('block_start(tool) → block_done 得到一张带结果与耗时的卡', () => {
    const s = feed([
      {
        type: 'block_start',
        block_id: 'run:r1:tool:c1',
        block_type: 'tool',
        status: 'running',
        data: { call_id: 'c1', tool: 'run_command', args: { command: 'ls' } },
      },
      {
        type: 'block_done',
        block_id: 'run:r1:tool:c1',
        block_type: 'tool',
        status: 'done',
        data: { call_id: 'c1', tool: 'run_command', result: 'a\nb', elapsed_ms: 42 },
      },
    ])
    expect(s.blocks).toHaveLength(1)
    const b = s.blocks[0]!
    expect(b.kind).toBe('tool')
    if (b.kind !== 'tool') throw new Error('kind')
    expect(b.callId).toBe('c1')
    expect(b.args).toEqual({ command: 'ls' })
    expect(b.result).toBe('a\nb')
    expect(b.status).toBe('ok')
    expect(b.elapsedMs).toBe(42)
  })

  it('两个不同 call_id 的工具各一张卡（并行调用不得并成一张）', () => {
    const s = feed([
      { type: 'block_start', block_id: 'b1', block_type: 'tool', status: 'running', data: { call_id: 'c1', tool: 'a' } },
      { type: 'block_start', block_id: 'b2', block_type: 'tool', status: 'running', data: { call_id: 'c2', tool: 'b' } },
    ])
    expect(s.blocks).toHaveLength(2)
    expect(s.blocks.map((b) => (b.kind === 'tool' ? b.callId : ''))).toEqual(['c1', 'c2'])
  })

  it('同一 block_id 重复 block_start 只建一块（重连重放会重复投递）', () => {
    const s = feed([
      { type: 'block_start', block_id: 'b1', block_type: 'tool', status: 'running', data: { call_id: 'c3', tool: 'a' } },
      { type: 'block_start', block_id: 'b1', block_type: 'tool', status: 'running', data: { call_id: 'c3', tool: 'a' } },
    ])
    expect(s.blocks).toHaveLength(1)
  })

  it('block_done 的 error 状态把工具标成 error（I8：失败不能显示成成功）', () => {
    const s = feed([
      { type: 'block_start', block_id: 'tb', block_type: 'tool', status: 'running', data: { call_id: 'c4', tool: 'x' } },
      { type: 'block_done', block_id: 'tb', block_type: 'tool', status: 'error', data: {}, error: 'boom' },
    ])
    const b = s.blocks[0]!
    expect(b.kind === 'tool' ? b.status : null).toBe('error')
  })
})

describe('终态与状态机', () => {
  it('done 用权威全文覆盖流式累积值（I1）', () => {
    const s = feed([
      { type: 'block_start', block_id: 'b', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'b', data: { text: '只有一半' } },
      { type: 'done', text: '完整正文，比流式多一截' },
    ])
    expect(s.status).toBe('done')
    expect(s.blocks[0]!.kind === 'text' ? (s.blocks[0] as { text: string }).text : '').toBe('完整正文，比流式多一截')
    expect(s.blocks).toHaveLength(1)
  })

  it('done 在纯工具轮之后仍生成可见的结论文本块', () => {
    const s = feed([
      { type: 'block_start', block_id: 't1', block_type: 'tool', status: 'running', data: { call_id: 'c', tool: 't' } },
      { type: 'done', text: '结论' },
    ])
    expect(s.blocks.map((b) => b.kind)).toEqual(['tool', 'text'])
  })

  it('done 的正文为空时不清空已有的正文块', () => {
    // 反向对照：把 `if (!authoritative) return …` 挪到循环之后（旧实现），最后一个
    // 正文块会被替换成空串——而它属于**更早那一轮**（那一行还没进历史快照时，
    // 用户看到正文闪一下再回来）。删 summary 后 done.text 为空是正常形态。
    const s = feed([
      { type: 'block_start', block_id: 'b', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'b', data: { text: '已经写完的正文' } },
      { type: 'block_done', block_id: 'b', block_type: 'text', status: 'ok', data: {} },
      { type: 'done', text: '' },
    ])
    expect(s.status).toBe('done')
    expect(s.blocks).toHaveLength(1)
    expect(s.blocks[0]!.kind === 'text' ? (s.blocks[0] as { text: string }).text : '').toBe(
      '已经写完的正文',
    )
  })

  describe('block_persisted（live 块 ↔ 历史行的权威声明）', () => {
    it('记录块到消息行的映射，并触发一次消息重拉', () => {
      const s = feed([
        { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
        { type: 'block_persisted', message_id: 42, block_ids: ['b1'] },
      ])
      expect(s.persisted).toEqual({ b1: 42 })
      expect(s.refreshMessages).toBe(1)
      // 块本身**不动**：摘不摘由渲染层按「那一行有没有进历史快照」决定，
      // 在这里删块会让内容在重拉完成前凭空消失。
      expect(s.blocks.map((b) => b.id)).toEqual(['b1'])
    })

    it('同一条消息覆盖多个块（一轮的思考 + 正文同落一行）', () => {
      const s = feed([
        { type: 'block_start', block_id: 'r', block_type: 'reasoning', status: 'running', data: {} },
        { type: 'block_start', block_id: 't', block_type: 'text', status: 'running', data: {} },
        { type: 'block_persisted', message_id: 7, block_ids: ['t', 'r'] },
      ])
      expect(s.persisted).toEqual({ t: 7, r: 7 })
    })

    it('同一块被重复声明时后到的映射胜出（carry 合并：先归 assistant 行，再归结论行）', () => {
      const s = feed([
        { type: 'block_persisted', message_id: 5, block_ids: ['b1'] },
        { type: 'block_persisted', message_id: 9, block_ids: ['b1'] },
      ])
      expect(s.persisted.b1).toBe(9)
    })

    it('空 block_ids 不改状态、也不触发重拉（没有行要等）', () => {
      const s = feed([{ type: 'block_persisted', message_id: 1, block_ids: [] }])
      expect(s.persisted).toEqual({})
      expect(s.refreshMessages).toBe(0)
    })

    it('不改原状态（纯函数）：上一次的 persisted 不被改写', () => {
      const before = fresh()
      const after = reduce(before, { type: 'block_persisted', message_id: 1, block_ids: ['x'] } as ChatEvent, ctx())
      expect(before.persisted).toEqual({})
      expect(after.persisted).toEqual({ x: 1 })
    })
  })

  describe('blocks_persisted（订阅起点快照）', () => {
    it('合并映射，并把这些块记入「订阅前已是历史」集合', () => {
      const s = feed([
        { type: 'blocks_persisted', blocks: { b1: 100, b2: 101 } },
        { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
      ])
      expect(s.persisted).toEqual({ b1: 100, b2: 101 })
      expect([...s.persistedAtSubscribe].sort()).toEqual(['b1', 'b2'])
    })

    it('不自增 refreshMessages：这些行属于挂载时那次拉取，逐条重拉只会制造请求风暴', () => {
      // 独立于 `block_persisted`（那条是「刚刚落库」，必须重拉）。
      const s = feed([{ type: 'blocks_persisted', blocks: { b1: 1 } }])
      expect(s.refreshMessages).toBe(0)
    })

    it('空快照不改状态（新 run 的前几秒没有可声明的块）', () => {
      const s = feed([{ type: 'blocks_persisted', blocks: {} }])
      expect(s.persisted).toEqual({})
      expect(s.persistedAtSubscribe.size).toBe(0)
    })

    it('不改原状态（纯函数）', () => {
      const before = fresh()
      const after = reduce(before, { type: 'blocks_persisted', blocks: { b1: 3 } } as ChatEvent, ctx())
      expect(before.persisted).toEqual({})
      expect(before.persistedAtSubscribe.size).toBe(0)
      expect(after.persisted).toEqual({ b1: 3 })
    })
  })

  it('error 与 cancelled 是两个不同的终态，且都不会显示成 done', () => {
    const err = feed([{ type: 'error', message: '上游 429' }])
    expect(err.status).toBe('error')
    expect(err.error).toBe('上游 429')
    const can = feed([{ type: 'cancelled' }])
    expect(can.status).toBe('cancelled')
    expect(can.error).toBeNull()
  })

  /**
   * 服务端瞬时读失败（`retryable:true`）**不是** run 的终态。
   *
   * 旧实现把所有 `type:'error'` 都写成 `status:'error'`，`useFinalize` 随即按终态
   * 清空 live；而服务端那条错误只是「这条 SSE 读不到库」，run 可能还在跑。
   * 现在可重连错误保持 `status` 不变（由 SSE `onEnd` 走重连），只有真正的终态错误
   * （无 `retryable`）才进入 error。
   *
   * 反向对照：删掉 `reduce` 的 `retryable` 分支 → 本用例的 `status` 断言红。
   */
  it('可重连的服务端瞬时错误不把任务判成终态', () => {
    const s = feed([
      { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
      { type: 'error', retryable: true, message: '读取事件失败' } as unknown as ChatEvent,
    ])
    // 可重连错误必须保持运行态，让前端继续重连。
    expect(s.status).toBe('running')
    expect(s.error).toBeNull()
  })

  it('服务端合成的终态帧按 type 映射状态', () => {
    expect(feed([{ type: 'done', terminal: true, text: '' } as never]).status).toBe('done')
    expect(feed([{ type: 'cancelled', terminal: true } as never]).status).toBe('cancelled')
    const e = feed([{ type: 'error', terminal: true, message: '挂了' } as never])
    expect(e.status).toBe('error')
    expect(e.error).toBe('挂了')
  })

  it('retry 记录尝试次数与绝对到期时刻，终态时清空', () => {
    const s = feed([
      { type: 'retry', scope: 'llm', attempt: 2, max_attempts: 5, delay_ms: 5000, next_at: '2030-01-01T00:00:00Z', kind: 'rate_limit', message: '限流' },
    ])
    expect(s.retry?.attempt).toBe(2)
    expect(s.retry?.nextAt).toBe('2030-01-01T00:00:00Z')
    expect(feed([{ type: 'done', text: 'x' }], s).retry).toBeNull()
  })

  /**
   * 上游恢复后横幅必须自己消失。
   *
   * 真实缺陷（2026-11 操作者截图：「上游 超时，第 1/6 次重试 … 这个成功之后也不会消失」）：
   * `retry` 原先只在 `error` / `cancelled` / `done` 三个**终态**里被清空，而重试成功的
   * 路径是「上游恢复 → 继续流式输出」，**一条终态事件都没有**。于是横幅挂到任务结束，
   * 用户看到「它在重试第 1 次」定格几十分钟，而实际上它早就恢复了。
   *
   * 反向对照：把 `RETRY_CLEARING` 的清除逻辑删掉 → 本用例红。
   */
  it('上游恢复（有正文/工具/用量流出）时重试横幅立即清空', () => {
    const retried = feed([
      { type: 'retry', scope: 'llm', attempt: 1, max_attempts: 6, delay_ms: 5000, next_at: '2030-01-01T00:00:00Z', kind: 'timeout', message: '流式请求超时' },
    ])
    expect(retried.retry).not.toBeNull()

    // ① 正文流出 = 上游已恢复
    const withText = feed(
      [
        { type: 'block_start', block_id: 'b1', block_type: 'text', status: 'running', data: {} },
        { type: 'block_delta', block_id: 'b1', data: { text: '好' } },
      ],
      retried,
    )
    expect(withText.retry).toBeNull()

    // ② 只有工具块也算（纯工具轮里一个字正文都没有）
    const withTool = feed(
      [{ type: 'block_start', block_id: 't1', block_type: 'tool', status: 'running', data: { call_id: 'c', tool: 'x' } }],
      retried,
    )
    expect(withTool.retry).toBeNull()

    // ③ usage 也算（流建立成功就会有）
    const withUsage = feed(
      [{ type: 'usage', prompt_tokens: 1, completion_tokens: 1, prompt_tokens_billed: 1, cache_read_tokens: 0, cache_write_tokens: 0, current_prompt_tokens: 1 }],
      retried,
    )
    expect(withUsage.retry).toBeNull()
  })

  it('重试途中不得清空横幅（只有 retry 事件本身来来往往）', () => {
    // 同一轮的第 2 次重试：不得因为「又来了一条事件」把横幅抹掉——
    // 那会让用户在连续失败时看不到「它还在重试」。
    const s = feed([
      { type: 'retry', scope: 'llm', attempt: 1, max_attempts: 6, delay_ms: 5000, next_at: '2030-01-01T00:00:00Z', kind: 'timeout', message: 'x' },
      { type: 'retry', scope: 'llm', attempt: 2, max_attempts: 6, delay_ms: 5000, next_at: '2030-01-01T00:00:05Z', kind: 'timeout', message: 'x' },
    ])
    expect(s.retry?.attempt).toBe(2)

    /*
     * 这两类帧**不得**清空横幅，判据与 `RETRY_CLEARING` 互补：
     * - `session_title`：与上游调用完全无关的旁路事件（标题生成）；
     * - 未识别类型（`default` 分支原样返回）：后端加了新事件类型时，
     *   旧前端不该据此认为「上游恢复了」。
     *
     * 反证也在这里：终态（`done` / `error` / `cancelled` / `outcome`）**必须**清空，
     * 那条由上面两条用例覆盖——两者合起来才把「什么时候算恢复」钉死。
     */
    expect(feed([{ type: 'session_title', session_id: 's1' }], s).retry?.attempt).toBe(2)
    expect(feed([{ type: 'future_unknown_event' } as unknown as ChatEvent], s).retry?.attempt).toBe(2)
  })

  it('usage 累计到 state（顶栏读数）', () => {
    const s = feed([
      { type: 'usage', prompt_tokens: 100, completion_tokens: 20, prompt_tokens_billed: 80, cache_read_tokens: 20, cache_write_tokens: 0, current_prompt_tokens: 100 },
    ])
    expect(s.usage).toMatchObject({ promptTokens: 100, completionTokens: 20, billed: 80 })
  })

  it('压缩/注入/补入分别自增 refreshMessages，标题自增 refreshSessions', () => {
    const s = feed([
      { type: 'compacted', dropped_count: 3, tokens_before: 100, tokens_after: 20 },
      { type: 'context_injected', session_id: 's1' },
      { type: 'input_inserted', message_id: 1, input_id: 2, content: 'x', kind: 'input' },
      { type: 'session_title', session_id: 's1' },
    ])
    expect(s.refreshMessages).toBe(3)
    expect(s.refreshSessions).toBe(1)
  })
})

describe('seq 单调（I4）', () => {
  it('seq 回退的帧整条丢弃', () => {
    const base = { ...fresh(), seq: 10 }
    expect(isStale(base, 9)).toBe(true)
    expect(isStale(base, 10)).toBe(true)
    expect(isStale(base, 11)).toBe(false)
    // 合成终态没有 seq：不能判成陈旧
    expect(isStale(base, null)).toBe(false)
  })
})

describe('不变量：reduce 不改原状态（纯函数）', () => {
  it('返回新对象，旧状态的 blocks 数组不变', () => {
    const s0 = feed([{ type: 'block_start', block_id: 'b', block_type: 'text', status: 'running', data: {} }])
    const snapshot = JSON.stringify(s0)
    feed([{ type: 'block_delta', block_id: 'b', data: { text: 'x' } }], s0)
    expect(JSON.stringify(s0)).toBe(snapshot)
  })
})

describe('notice 事件（Qoder ui.addItem info 行）', () => {
  it('作为独立提示块进对话流；重放同一 seq 不重复建块', () => {
    // 反向对照：删掉 `notice` 分支 → 块数为 0，第一条断言红。
    const s = feed([{ type: 'notice', text: 'Goal paused: 目标正文. Use /goal resume to continue.' }])
    expect(s.blocks).toHaveLength(1)
    const b = s.blocks[0]!
    expect(b.kind).toBe('notice')
    expect(b.kind === 'notice' ? b.text : '').toBe(
      'Goal paused: 目标正文. Use /goal resume to continue.',
    )

    const again = reduce(s, { type: 'notice', text: 'same' } as ChatEvent, ctx(1))
    const replay = reduce(again, { type: 'notice', text: 'same' } as ChatEvent, ctx(1))
    expect(replay.blocks).toHaveLength(2)
  })
})

/**
 * 截断续写（carry）的正文**不得在 `done` 覆盖时重复一遍**（2026-12 审查 P3）。
 *
 * 后端那一轮的真实形状：被 max_tokens 截断的正文块 `r1:text` 只在 live 里（那一轮不落库），
 * 续写轮产出 `r2:text`；收尾时 `run_loop` 把 `carry + text` 拼成 "AB" 落成**一行**，
 * 并**两个块 id 一起声明**（`block_persisted: [r2:text, r1:text]`），`Done.text` 也带着 "AB"。
 *
 * 旧实现在 `done` 分支无条件把最后一个正文块覆盖成权威全文：`r2` 变 "AB"、`r1` 仍是 "A"，
 * 屏幕读作 **"AAB"**，直到那次 `/messages` 重拉落地（若落在重拉失败路径上就是 7s+）。
 *
 * 判据：有 `persisted` 声明时不再覆盖——那份正文由历史行承载，live 副本马上要被摘掉。
 *
 * 反向对照：把 `done` 分支里 `state.persisted[b.id] !== undefined` 那一条删掉 → 本条红。
 */
describe('done 覆盖（I1）不得与已落库的块重复', () => {
  it('两个正文块都被声明为同一行时，屏幕读作 AB 而不是 AAB', () => {
    const s = feed([
      { type: 'block_start', block_id: 'r1:text', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'r1:text', data: { text: 'A' } },
      { type: 'block_done', block_id: 'r1:text', block_type: 'text', status: 'done', data: { content: 'A' } },
      { type: 'block_start', block_id: 'r2:text', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'r2:text', data: { text: 'B' } },
      { type: 'block_done', block_id: 'r2:text', block_type: 'text', status: 'done', data: { content: 'B' } },
      { type: 'block_persisted', message_id: 900, block_ids: ['r2:text', 'r1:text'] },
      { type: 'done', text: 'AB' },
    ])
    const text = s.blocks.filter((b) => b.kind === 'text').map((b) => (b.kind === 'text' ? b.text : ''))
    expect(text.join('')).not.toBe('AAB')
    expect(text).toEqual(['A', 'B'])
  })

  it('没有 persisted 声明时仍要覆盖（终态正文落库失败，live 是唯一副本）', () => {
    const s = feed([
      { type: 'block_start', block_id: 'r2:text', block_type: 'text', status: 'running', data: {} },
      { type: 'block_delta', block_id: 'r2:text', data: { text: '半' } },
      { type: 'done', text: '半截被权威全文补齐' },
    ])
    const b = s.blocks.find((x) => x.kind === 'text')
    expect(b && b.kind === 'text' ? b.text : '').toBe('半截被权威全文补齐')
  })
})
