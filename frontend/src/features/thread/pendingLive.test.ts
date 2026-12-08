import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import type { Row } from '@/features/thread/cut'
import type { Block } from '@/live/reduce'
import { indexHistory, pendingBlocks, pendingBlocksWith, pendingCallIds } from './pendingLive'

/**
 * `pendingBlocks` 的判据护栏。
 *
 * 被测缺陷（操作者两次实测报，2026-10-31 与 2026-11）：「预期应该在这个后面插入
 * 当前显示实际插入到前面了 但是我停止会话后显示正常了」/「会话中插入消息后前端位置不对」。
 *
 * 界面结构是「全量历史 + 全部 live 块」，而一次任务跑到中途时，此前各轮的 assistant
 * 正文与 tool 结果**已经落库**、同时又**仍在 live.blocks 里** → 同一内容渲染两遍，
 * 中途插入的消息（在历史末尾）被夹在第一遍与第二遍之间。停止会话后 `end()` 清空 live，
 * 显示恢复正常——这正是操作者观察到的时序。
 *
 * 判据在 2026-11 改为**服务端权威**（`block_persisted`）：本文件钉四件事
 * ① 后端声明了且那一行可见 → 摘掉；② 没声明 → 一律保留（不吞内容）；
 * ③ 声明了但行还没进快照 → 保留（不闪）；④ 顺序不变、索引可复用。
 */

function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    session_id: 's1',
    created_at: '2026-11-22T00:00:00Z',
    ...p,
    id: p.id as number,
    role: p.role,
  } as ChatMessage
}

/** 一条已落库的 assistant 行（`id` 就是 DB 的 messages.id）。 */
function assistantRow(id: number, content: string, reasoning?: string): Row {
  return {
    kind: 'assistant',
    msg: msg({ id, role: 'assistant', content, reasoning: reasoning ?? null }),
    key: `a-${id}`,
  }
}

/**
 * 一条工具行。
 *
 * `resultId` 有值 = 结果行已落库（`resultMsg` 在，历史索引里可见的 id 就是它）；
 * 不给 = 进行中的占位行（`cut()` 对「声明了调用、结果还没落库」产出的那种）。
 */
function toolRow(callId: string, resultId?: number): Row {
  return {
    kind: 'tool',
    key: `tc-${callId}`,
    callId,
    name: 'run_command',
    args: {},
    result: resultId === undefined ? undefined : 'ok',
    resultMsg: resultId === undefined ? undefined : msg({ id: resultId, role: 'tool', content: 'ok' }),
  }
}

function text(id: string, t: string): Block {
  return { id, kind: 'text', text: t, streaming: false }
}

function reasoning(id: string, t: string): Block {
  return { id, kind: 'reasoning', text: t, streaming: false }
}

function tool(id: string, callId: string, status: 'running' | 'ok' = 'ok'): Block {
  return { id, kind: 'tool', callId, tool: 'run_command', args: {}, status }
}

describe('pendingBlocks：按后端声明摘掉已落库的块', () => {
  it('声明为已落库且那一行可见 → 不再重复渲染（操作者报的插入错位根因）', () => {
    const rows: Row[] = [assistantRow(100, '上一轮正文'), toolRow('call-A', 101)]
    const blocks: Block[] = [text('b1', '上一轮正文'), tool('b-tool', 'call-A'), text('b2', '下一轮正文（流式中）')]
    const persisted = { b1: 100, 'b-tool': 101 }

    const left = pendingBlocks(rows, blocks, persisted)
    expect(left.map((b) => b.id)).toEqual(['b2'])
  })

  it('未声明的块一律保留——**哪怕历史里有内容完全相同的行**', () => {
    // 这是 2026-11 的核心回归点：旧判据按「正文全等」抵消，于是 DB 与 live 内容一旦
    // 不同源（截断续写拼接 / `finish_task` 存 headline / 压缩取代）就会认错块。
    // 新判据只认后端声明：没声明就是这个块还没落库，内容必须继续由 live 承载。
    // 反向对照：把判据改回「与历史正文全等即抵消」→ 本用例红（b1 被吞）。
    const rows: Row[] = [assistantRow(100, '同一句话')]
    const blocks: Block[] = [text('b1', '同一句话')]
    expect(pendingBlocks(rows, blocks, {})).toEqual(blocks)
  })

  it('声明了但那一行还没进快照 → 保留（先摘会让内容闪一下再回来）', () => {
    // 落库事件先到、消息列表重拉后到。此刻摘掉 live 块，界面会出现「内容消失 → 又出现」。
    // 反向对照：去掉 `index.visible.has(...)` 判定（只看声明是否到达）→ 本用例红。
    const rows: Row[] = [assistantRow(100, '上一轮')]
    const blocks: Block[] = [text('b1', '刚落库的一句')]
    expect(pendingBlocks(rows, blocks, { b1: 101 })).toEqual(blocks)
  })

  it('声明了、行不在快照里但快照里已有更晚的行 → 摘掉（被压缩取代的那一行）', () => {
    // 上下文压缩会把被折叠的行标 superseded，它们从 `rows` 里消失，内容由检查点卡代表。
    // `rows` 是同一时刻的一致快照：更晚的行在，说明这一行不是「还在路上」而是已被取代。
    const rows: Row[] = [assistantRow(300, '压缩之后的行')]
    const blocks: Block[] = [text('b1', '已被折叠的正文')]
    expect(pendingBlocks(rows, blocks, { b1: 200 })).toEqual([])
  })

  it('工具块的可见判据取**结果行**的 id（占位行没有 id，不算可见）', () => {
    const inProgress = toolRow('call-ask') // 没有 resultMsg
    const done = toolRow('call-run', 101)
    const blocks: Block[] = [tool('b-ask', 'call-ask', 'running'), tool('b-run', 'call-run')]
    const persisted = { 'b-ask': 102, 'b-run': 101 }

    // 提问卡：后端已声明（102），但结果行还没落库 → 保留 live 卡（作答入口只能从 live 拿到）。
    // 工具卡：结果行 101 可见 → 摘掉。
    expect(pendingBlocks([inProgress, done], blocks, persisted)).toEqual([blocks[0]])
  })

  it('剩余块保持原有相对顺序', () => {
    const rows: Row[] = [assistantRow(100, '落库A')]
    const blocks: Block[] = [
      text('b1', '落库A'),
      tool('b-tool-X', 'call-X'),
      text('b2', '流式B'),
      tool('b-tool-Y', 'call-Y'),
    ]
    expect(pendingBlocks(rows, blocks, { b1: 100 }).map((b) => b.id)).toEqual([
      'b-tool-X',
      'b2',
      'b-tool-Y',
    ])
  })

  it('同一块被声明多次（carry 合并、重放）是幂等的', () => {
    const rows: Row[] = [assistantRow(100, '合并后的正文')]
    const blocks: Block[] = [text('b1', '半截'), text('b2', '续写')]
    const persisted = { b1: 100, b2: 100 }
    expect(pendingBlocks(rows, blocks, persisted)).toEqual([])
    expect(pendingBlocks(rows, blocks, persisted)).toEqual([])
  })

  it('思考块按自己的声明摘（与正文分开，不互相推断）', () => {
    // 后端把 reasoning 与正文写进同一条 assistant 行，两条声明各带一个块 id。
    // 只声明正文而没声明思考（或反之）时不能顺手摘另一个：
    // 那正是旧实现「看紧邻下一个块是否被抵消」的失败面。
    const rows: Row[] = [assistantRow(100, '正文', '思考')]
    const blocks: Block[] = [reasoning('r1', '思考'), text('t1', '正文')]
    expect(pendingBlocks(rows, blocks, { r1: 100 })).toEqual([blocks[1]])
    expect(pendingBlocks(rows, blocks, { t1: 100 })).toEqual([blocks[0]])
    expect(pendingBlocks(rows, blocks, { r1: 100, t1: 100 })).toEqual([])
  })

  it('空块清单返回空数组', () => {
    expect(pendingBlocks([], [], {})).toEqual([])
  })

  it('索引可复用：同一份索引调用两次结果必须相同', () => {
    // `Thread` 对索引做 `useMemo(…, [rows])` 并复用于每次增量。
    // 反向对照：让 `pendingBlocksWith` 消费（改写）索引 → 第二次调用答案不同。
    const idx = indexHistory([assistantRow(100, '同一句')])
    const blocks: Block[] = [text('b1', '同一句'), text('b2', '同一句')]
    const persisted = { b1: 100 }
    const first = pendingBlocksWith(idx, blocks, persisted).map((b) => b.id)
    const second = pendingBlocksWith(idx, blocks, persisted).map((b) => b.id)
    expect(first).toEqual(['b2'])
    expect(second).toEqual(first)
  })
})

describe('persistedAtSubscribe：订阅起点快照让历史块从第一帧起就不渲染', () => {
  it('历史快照还没加载（rows 为空）也必须摘掉——否则重放会整屏闪出「运行中」', () => {
    // 2026-12-08 操作者报：「瞬间渲染出一大堆等待的命令 又瞬间消失」。
    // since=0 重放按日志顺序先发 block_start、后发 block_persisted；这些块在订阅前
    // 就已落库，本端从未把它们当成「正在流的内容」渲染过。
    const blocks: Block[] = [text('b1', '旧正文'), tool('b-tool', 'call-A', 'running')]
    const persisted = { b1: 100, 'b-tool': 101 }
    const atSubscribe = new Set(['b1', 'b-tool'])

    expect(pendingBlocks([], blocks, persisted, atSubscribe)).toEqual([])
    // 对照：同一输入不走快照时必须保留（旧规则：行还没进快照，先摘会闪）。
    // 反向对照：删掉 `pendingBlocksWith` 里 `persistedAtSubscribe.has(b.id)` → 上面那条红。
    expect(pendingBlocks([], blocks, persisted).map((b) => b.id)).toEqual(['b1', 'b-tool'])
  })

  it('快照之外的实时落库仍走「等历史快照确认」的旧规则', () => {
    // 订阅之后才流过的内容不能被这条新判据误摘：它只有 live 这一份（行还没进快照）。
    const blocks: Block[] = [text('b-live', '刚落库'), text('b-flight', '流式中')]
    const persisted = { 'b-live': 200 }
    const atSubscribe = new Set<string>()
    expect(pendingBlocks([], blocks, persisted, atSubscribe).map((b) => b.id)).toEqual([
      'b-live',
      'b-flight',
    ])
  })
})

describe('indexHistory：历史快照的读数', () => {
  it('assistant 行取自己的 id，工具行取结果行的 id，占位行不入索引', () => {
    const idx = indexHistory([
      assistantRow(100, '正文'),
      toolRow('call-A', 101),
      toolRow('call-ask'), // 进行中的占位行：没有结果行
    ])
    expect([...idx.visible].sort((a, b) => a - b)).toEqual([100, 101])
    expect(idx.max).toBe(101)
  })

  it('空历史：max 为 -Infinity（任何声明都算「行还没到」）', () => {
    const idx = indexHistory([])
    expect(idx.max).toBe(-Infinity)
    expect(pendingBlocksWith(idx, [text('b1', 'x')], { b1: 100 })).toHaveLength(1)
  })
})

describe('pendingCallIds：live 里出现过的调用（入参是全部 live 块）', () => {
  it('只列工具块；调用是否已落库不影响——占位行要藏是另一件事', () => {
    const blocks: Block[] = [
      text('b1', '正文'),
      tool('b-tool', 'call-A', 'running'),
      { id: 'n1', kind: 'notice', tone: 'info', text: '提示' },
    ]
    expect([...pendingCallIds(blocks)]).toEqual(['call-A'])
    expect(pendingCallIds([])).toEqual(new Set())
  })
})
