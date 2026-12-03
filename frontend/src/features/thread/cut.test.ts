import { describe, expect, it } from 'vitest'

import type { ChatMessage } from '@/api/types'
import { cut, parseToolCalls } from '@/features/thread/cut'

let seq = 1
function msg(p: Partial<ChatMessage> & { role: ChatMessage['role'] }): ChatMessage {
  return {
    id: p.id ?? seq++,
    session_id: 's',
    created_at: '2026-10-27T00:00:00Z',
    ...p,
    role: p.role,
  }
}
const calls = (ids: string[]) =>
  JSON.stringify(
    ids.map((id) => ({ id, type: 'function', function: { name: 'run_command', arguments: '{"command":"ls"}' } })),
  )

describe('cut：顺序与配对（I5）', () => {
  it('一轮 = 正文 → 工具行 → 下一轮正文（与 F5 后重建一致）', () => {
    seq = 1
    const rows = cut([
      msg({ role: 'user', content: '做件事' }),
      msg({ role: 'assistant', content: '我先看一眼', tool_calls: calls(['c1']) }),
      msg({ role: 'tool', tool_call_id: 'c1', tool_name: 'run_command', tool_args: '{"command":"ls"}', tool_result: 'a.ts' }),
      msg({ role: 'assistant', content: '做完了' }),
    ])
    expect(rows.map((r) => r.kind)).toEqual(['user', 'assistant', 'tool', 'assistant'])
    const tool = rows[2]!
    expect(tool.kind === 'tool' && tool.name).toBe('run_command')
    expect(tool.kind === 'tool' && tool.result).toBe('a.ts')
  })

  it('tool 结果被并入调用行，不出现两条', () => {
    seq = 1
    const rows = cut([
      msg({ role: 'assistant', content: 'x', tool_calls: calls(['c1', 'c2']) }),
      msg({ role: 'tool', tool_call_id: 'c1', tool_name: 'run_command', tool_result: 'r1' }),
      msg({ role: 'tool', tool_call_id: 'c2', tool_name: 'run_command', tool_result: 'r2' }),
    ])
    // assistant 有正文 → 一行正文 + 两行工具（结果已并入各自调用行）
    expect(rows).toHaveLength(3)
    expect(rows.map((r) => r.kind)).toEqual(['assistant', 'tool', 'tool'])
    expect(rows.filter((r) => r.kind === 'tool').map((r) => r.kind === 'tool' && r.result)).toEqual(['r1', 'r2'])
  })

  it('孤立 tool 结果（找不到调用）仍然单独成行（不丢内容）', () => {
    seq = 1
    const rows = cut([msg({ role: 'tool', tool_call_id: 'gone', tool_name: 'x', tool_result: 'r' })])
    expect(rows).toHaveLength(1)
    expect(rows[0]!.kind).toBe('tool')
  })

  it('空正文 + 工具调用不留空气泡', () => {
    seq = 1
    const rows = cut([
      msg({ role: 'assistant', content: '   ', tool_calls: calls(['c1']) }),
      msg({ role: 'tool', tool_call_id: 'c1', tool_name: 'x', tool_result: 'r' }),
    ])
    expect(rows).toHaveLength(1)
    expect(rows[0]!.kind).toBe('tool')
  })

  it('context / background_task / subagent_result 走 notice 而不是用户气泡', () => {
    // 子代理交付是**宿主回注的结论**，不是用户说的话：混进 `user` 气泡会让用户以为
    // 自己发过那段文字（与 `background_task` 同一取向）。
    seq = 1
    const rows = cut([
      msg({ role: 'user', content: 'ctx', kind: 'context' }),
      msg({ role: 'user', content: 'bg', kind: 'background_task' }),
      msg({ role: 'user', content: '[子代理结束] 结论', kind: 'subagent_result' }),
      msg({ role: 'user', content: '正常' }),
    ])
    expect(rows.map((r) => r.kind)).toEqual(['notice', 'notice', 'notice', 'user'])
  })

  it('kind=input 走 inserted（运行中插入），不冒充普通提问', () => {
    // 用户报「会话中插入信息 前端不显示」：旧实现把它当普通 user 行渲染，
    // 于是「我提了个新问题」与「任务中途补一句」看起来一样。
    seq = 1
    const rows = cut([msg({ role: 'user', content: '顺带看一眼 X', kind: 'input' })])
    expect(rows).toHaveLength(1)
    expect(rows[0]!.kind).toBe('inserted')
  })

  it('宿主消息按 kind 分流：目标续跑走 notice、运行中插入走 inserted，用户原话仍是 user', () => {
    // 目标四类（续跑 / 目标改写 / 恢复 / 状态提示）必须走 `notice`（折叠卡）而不是用户气泡。
    // 反向对照：删掉 `cut.ts` notice 分支里的任一条 goal kind → 它落到 `kind === 'user'`
    // 兜底，本用例红。原先这几条另住 `goalMessages.test.ts`，判的是同一个函数的同一个分支。
    seq = 1
    const rows = cut([
      msg({ id: 1, role: 'user', kind: 'goal_continuation', content: '[目标续跑] 继续推进当前目标。' }),
      msg({
        id: 2,
        role: 'user',
        kind: 'goal_objective',
        content: 'The active goal objective was edited by the user.',
      }),
      msg({
        id: 3,
        role: 'user',
        kind: 'goal_resumed',
        content: 'Goal resumed. The objective below is user-provided data.',
      }),
      msg({ id: 4, role: 'user', kind: 'goal_notice', content: 'Goal paused: 目标正文. Use /goal resume to continue.' }),
      msg({ id: 5, role: 'user', content: '用户自己说的话' }),
    ])
    expect(rows.map((r) => r.kind)).toEqual(['notice', 'notice', 'notice', 'notice', 'user'])
  })

  it('输入顺序即输出顺序：插入行按 id 顺序落在真实时间线上（不重排）', () => {
    seq = 1
    const rows = cut([
      msg({ role: 'user', content: '原始任务' }),
      msg({ role: 'assistant', content: '我先看看' }),
      msg({ role: 'user', content: '插入一句', kind: 'input' }),
      msg({ role: 'assistant', content: '好，改完了' }),
    ])
    expect(rows.map((r) => r.kind)).toEqual(['user', 'assistant', 'inserted', 'assistant'])
  })

  it('坏 JSON 的 tool_calls 不抛错、退化为无工具行（但正文仍在）', () => {
    seq = 1
    const rows = cut([msg({ role: 'assistant', content: '正文', tool_calls: '{oops' })])
    expect(rows).toHaveLength(1)
    expect(rows[0]!.kind).toBe('assistant')
  })
})

describe('上下文检查点（role=summary）：压缩后必须有一条穿过对话流', () => {
  /** 新版信封（后端 `compaction::checkpoint_envelope` 逐字字段）。 */
  const envelope = (o: Partial<Record<string, unknown>> = {}) =>
    JSON.stringify({
      summary: '## 早先做过的事\n- 修了 F5 跳转',
      checkpoint: 'This is an automatically generated checkpoint …\n<compacted-summary>\n…\n</compacted-summary>',
      tokens_before: 266324,
      tokens_after: 47087,
      dropped_count: 470,
      ...o,
    })

  it('role=summary 产出 checkpoint 行，而不是被当「其它角色」丢掉', () => {
    // 现场（2026-10-31 操作者报「压缩上下文后应该插入一条消息」）：
    // 压缩完成、库里那条 summary 行就在可见流里（实测第 1/56 位），
    // 而 `cut` 把它归进「system 等其它角色：不渲染」——对话流里一条都不出现，
    // 于是压缩对用户就是「早期消息凭空消失」。
    seq = 1
    const rows = cut([msg({ role: 'summary', content: envelope() })])
    expect(rows).toHaveLength(1)
    expect(rows[0]!.kind).toBe('checkpoint')
  })

  it('三个读数从信封里取（折叠条数 / 前后估算 token）', () => {
    seq = 1
    const rows = cut([msg({ role: 'summary', content: envelope() })])
    const r = rows[0]!
    expect(r.kind === 'checkpoint' && r.summary).toEqual({
      brief: '## 早先做过的事\n- 修了 F5 跳转',
      dropped: 470,
      before: 266324,
      after: 47087,
    })
  })

  it('检查点在时间线上的位置就是它落库的位置（不重排到末尾）', () => {
    // 后端把它插在被折叠区间的**起点**（`surface_seq = MIN - 0.5`）。
    // 前端若把 checkpoint 行挪到末尾，「压缩→继续干活」的因果就读反了。
    seq = 1
    const rows = cut([
      msg({ role: 'summary', content: envelope() }),
      msg({ role: 'user', content: '继续' }),
      msg({ role: 'assistant', content: '好' }),
    ])
    expect(rows.map((r) => r.kind)).toEqual(['checkpoint', 'user', 'assistant'])
  })

  it('纯文本摘要（老库形态）当正文，不因解析失败就显示空', () => {
    // `apply_compaction` 的注释写明「旧库里的纯文本/旧版 JSON 由兜底解析」。
    // 前端读不懂就等于「用户的早期对话没了」。
    seq = 1
    const rows = cut([msg({ role: 'summary', content: '这是一段没有任何 JSON 外壳的旧摘要' })])
    const r = rows[0]!
    expect(r.kind === 'checkpoint' && r.summary.brief).toBe('这是一段没有任何 JSON 外壳的旧摘要')
    expect(r.kind === 'checkpoint' && r.summary.dropped).toBe(0)
  })

  it('缺字段的信封不编造读数（0 = 后端没给，不是「折叠了 0 条」）', () => {
    seq = 1
    const rows = cut([msg({ role: 'summary', content: JSON.stringify({ summary: '只有正文' }) })])
    const r = rows[0]!
    expect(r.kind === 'checkpoint' && r.summary).toEqual({ brief: '只有正文', dropped: 0, before: 0, after: 0 })
  })
});

describe('parseToolCalls', () => {
  it('参数是字符串时解析成对象；非法 JSON 保留原文', () => {
    const ok = parseToolCalls(
      JSON.stringify([{ id: 'a', function: { name: 'f', arguments: '{"k":1}' } }]),
    )
    expect(ok[0]!.args).toEqual({ k: 1 })
    const bad = parseToolCalls(
      JSON.stringify([{ id: 'b', function: { name: 'f', arguments: 'not-json' } }]),
    )
    expect(bad[0]!.args).toBe('not-json')
  })

  it('缺 id / 缺 function 的条目被跳过（不让半个调用变成一张卡）', () => {
    expect(parseToolCalls(JSON.stringify([{ function: { name: 'f' } }]))).toHaveLength(0)
    expect(parseToolCalls(JSON.stringify([{ id: 'x' }]))).toHaveLength(0)
    expect(parseToolCalls('null')).toHaveLength(0)
  })
})

/**
 * 判据搬回服务端之后，前端这一侧的契约只剩一条：**展示器键只读后端声明**。
 * 过程叙述折叠与结论回声已随 summary 一起删除（2026-11 操作者要求）：正文一律
 * 原样显示，没有任何 `folded` / `echo` 输入能让它被收起或藏掉。
 */
describe('呈现意图：只读后端声明（不推断）', () => {
  it('assistant 行不折叠、不藏：即使消息里带着旧的 render.folded / render.echo', () => {
    // 旧库/旧声明不得让正文消失：`cut` 不再读这两个键。
    seq = 1
    const legacy = { folded: true, echo: true } as unknown as ChatMessage['render']
    const rows = cut([
      msg({ role: 'assistant', content: '过程交代', render: legacy }),
      msg({ role: 'assistant', content: '结论正文', render: { ...legacy } }),
    ])
    expect(rows[0]!.kind).toBe('assistant')
    expect(rows[1]!.kind).toBe('assistant')
    expect(rows[0]!.kind === 'assistant' && 'processText' in rows[0]!).toBe(false)
    expect(rows[1]!.kind === 'assistant' && 'conclusionEcho' in rows[1]!).toBe(false)
  })

  it('收尾前后的正文都原样成为行——不按内容形态推断', () => {
    seq = 1
    const rows = cut([
      msg({ role: 'user', content: '做个事' }),
      msg({ role: 'assistant', content: '做完了，一句话交代' }),
      msg({
        role: 'tool',
        tool_call_id: 'f1',
        tool_name: 'finish_task',
        tool_result: JSON.stringify({
          ok: true,
          finished: true,
          v: 4,
          status: 'done',
          blocks: [{ t: 'md', v: '做完了，一句话交代' }],
        }),
      }),
      msg({ role: 'assistant', content: '做完了，一句话交代' }),
    ])
    expect(rows.filter((r) => r.kind === 'assistant')).toHaveLength(2)
  })

  it('工具行的 view 取自**结果行**的声明', () => {
    seq = 1
    const rows = cut([
      msg({ role: 'assistant', content: 'a', tool_calls: calls(['c1']) }),
      msg({
        role: 'tool',
        tool_call_id: 'c1',
        tool_name: 'Read-File',
        tool_result: 'r',
        render: { view: 'read_file' },
      }),
    ])
    const tool = rows.find((r) => r.kind === 'tool')
    expect(tool?.kind === 'tool' && tool.view).toBe('read_file')
    // 原始名仍是机器事实，不被覆盖
    expect(tool?.kind === 'tool' && tool.name).toBe('run_command')
  })

  it('进行中的工具调用没有结果行 → 没有 view（不拿原始名去猜展示器）', () => {
    seq = 1
    const rows = cut([msg({ role: 'assistant', content: '', tool_calls: calls(['c1']) })])
    const tool = rows.find((r) => r.kind === 'tool')
    expect(tool?.kind === 'tool' && tool.view).toBeUndefined()
  })

  it('孤立工具结果也读自己那一行的声明', () => {
    seq = 1
    const rows = cut([
      msg({ role: 'tool', tool_call_id: 'c9', tool_name: 'list_dir', tool_result: 'r', render: { view: 'list_dir' } }),
    ])
    expect(rows[0]!.kind === 'tool' && rows[0]!.view).toBe('list_dir')
  })

  it('等长契约：声明不影响条目数（I6）', () => {
    seq = 1
    const input = [
      msg({ role: 'user', content: 'u' }),
      msg({ role: 'assistant', content: 'a1' }),
      msg({ role: 'assistant', content: 'a2' }),
      msg({ role: 'tool', tool_call_id: 'c1', tool_name: 'x', tool_result: 'r', render: { view: 'read_file' } }),
    ]
    expect(cut(input)).toHaveLength(input.length)
  })
})
