import type { ChatMessage } from '@/api/types'

/**
 * 回合切分（I5/I6）：把扁平的 messages 行切成**渲染行**。
 *
 * 为什么必须是纯函数并被单测钉住：旧实现里这一段出过两次真实事故——
 * ① 多轮正文被拼成一段（回合切点算错）；
 * ② `slice(0,end)` 错位导致整段历史错乱（装饰层增删了条目）。
 * 因此本文件只做「映射」，绝不增删条目（I6），并有等长断言的单测。
 *
 * ## 只做映射，不做判断
 *
 * 「这一行是不是过程叙述」「这一行是不是结论回声」「这次调用该用哪种卡片」三个判断
 * **全部由后端声明**（`messages[].render`，见 `agent::message_view`），本文件只把它们
 * 抄进 `Row`。此前这三处都是前端从内容反推（扫 finish 往回走 / 正文全等 / 工具名归一），
 * 每一处都留下过实测缺陷，且都依赖只有服务端才完整掌握的事实。
 *
 * ## 行类型
 *
 * - `user`：用户气泡（含 pending 补入）；
 * - `assistant`：正文气泡（`processText` 表示「本轮过程叙述」，可折叠成一行）；
 * - `tool`：工具行（assistant 的 tool_calls 与 tool 结果配对后合并成一行）；
 * - `notice`：系统/上下文卡片（kind=context / background_task）。
 */

type ToolCall = {
  id: string
  name: string
  args: unknown
}

export type Row =
  | { kind: 'user'; msg: ChatMessage; key: string }
  | { kind: 'assistant'; msg: ChatMessage; key: string; processText: boolean; conclusionEcho?: boolean }
  /**
   * 运行中插入的消息（`kind='input'`）：**只在模型真的看到它之后**才存在。
   *
   * 它和普通 user 提问的区别只有一个，但这个区别对用户很重要：
   * 它出现在任务的中途、模型在下一轮看到了它。渲染上给一条不同的边与徽标，
   * 而不是让它冒充「我又提了个新问题」。
   */
  | { kind: 'inserted'; msg: ChatMessage; key: string }
  | {
      kind: 'tool'
      key: string
      callId: string
      /** 原始工具名（模型写的那个，机器事实：展开体首行原样给出）。 */
      name: string
      /**
       * 展示器键（**后端已归一化**：`read_file` / `mcp__server__tool`）。
       *
       * 缺席表示「这次调用还没有结果行」（进行中 / 被中断），此时没有可用的声明——
       * 渲染层退到通用卡片，而**不**去猜「这个名字最像哪个内置工具」。
       */
      view?: string
      args: unknown
      /** 配到的 tool 结果行（可能不存在：进行中/被中断） */
      result?: string
      /** 该结果行的消息 id（结论卡等需要） */
      resultMsg?: ChatMessage
      // 注意：**没有** `elapsedMs`。历史行取不到耗时（`messages` 表无此列），
      // 只有 live 路径的 `Block` 才有。见 `cut.ts` 里的说明。
    }
  | { kind: 'notice'; msg: ChatMessage; key: string }
  /**
   * 上下文检查点（`role='summary'`）：压缩把一段历史折成的那一条。
   *
   * 它**必须**在对话流里有一行。此前 `cut` 把它归进「system 等其它角色：不渲染」，
   * 于是用户点完「压缩上下文」只看到输入区一条 5 秒就消失的提示，
   * 而对话框里——那些消息凭空没了，也没有任何东西说明它们去哪了。
   * 后端一直是对的：那条行就落在被折叠区间的起点（`surface_seq = MIN-0.5`），
   * `load_history` 也一直把它当可见行返回（实测该会话可见流第 1/56 位）。
   */
  | { kind: 'checkpoint'; msg: ChatMessage; key: string; summary: CheckpointInfo }

/**
 * 上下文检查点的**展示形态**（从 `role='summary'` 那行的 JSON 信封里取）。
 *
 * 信封由后端 `compaction::checkpoint_envelope` 写入，字段集只在那里定义：
 * `{summary, checkpoint, tokens_before, tokens_after, dropped_count}`。
 * 旧库可能只有 `{summary}` 或干脆是纯文本，两种都要能吃——历史里那些行不会因为
 * 前端今天改了解析就消失，读不懂就等于「用户的早期对话没了」。
 */
export type CheckpointInfo = {
  /** 摘要正文（Markdown）。空串 = 没解析出正文，渲染层不应假装有内容。 */
  brief: string
  /** 被折叠的消息条数（`0` = 后端没给，不显示这项读数） */
  dropped: number
  /** 折叠前的估算 token（`0` = 后端没给/硬裁剪路径） */
  before: number
  /** 折叠后的估算 token（同上） */
  after: number
}

/**
 * 解析检查点信封。
 *
 * 三种历史形态都要吃（按后端注释：`旧库里的纯文本/旧版 JSON 由 parse_summary_message 兜底解析`）：
 * 1. 新版 `{summary, checkpoint, tokens_before, tokens_after, dropped_count}`；
 * 2. 旧版 `{summary}`（只有正文）；
 * 3. 纯文本（JSON 解析失败）——整份当正文。
 *
 * **不剥 `<compacted-summary>` 外壳**：那是发给模型的定界标签，用户看到的是
 * 「压缩上下文」卡，把前导英文原样铺在界面上只会让人以为界面坏了。
 */
function parseCheckpoint(raw: string | null | undefined): CheckpointInfo {
  const empty: CheckpointInfo = { brief: '', dropped: 0, before: 0, after: 0 }
  if (!raw) return empty
  let v: unknown
  try {
    v = JSON.parse(raw)
  } catch {
    // 纯文本摘要：整份当正文（老库形态）
    return { ...empty, brief: raw.trim() }
  }
  if (!v || typeof v !== 'object' || Array.isArray(v)) return { ...empty, brief: raw.trim() }
  const o = v as Record<string, unknown>
  const num = (k: string) => {
    const n = Number(o[k])
    return Number.isFinite(n) && n > 0 ? n : 0
  }
  const brief = typeof o.summary === 'string' ? o.summary.trim() : ''
  return { brief, dropped: num('dropped_count'), before: num('tokens_before'), after: num('tokens_after') }
}

/** 解析 assistant 的 tool_calls 原始 JSON（坏 JSON 返回空数组，不抛）。 */
export function parseToolCalls(raw: string | null | undefined): ToolCall[] {
  if (!raw) return []
  try {
    const v = JSON.parse(raw) as unknown
    if (!Array.isArray(v)) return []
    return v.flatMap((x) => {
      if (!x || typeof x !== 'object') return []
      const o = x as { id?: unknown; function?: { name?: unknown; arguments?: unknown } }
      if (typeof o.id !== 'string' || !o.function || typeof o.function.name !== 'string') return []
      let args: unknown = o.function.arguments
      if (typeof args === 'string') {
        try {
          args = JSON.parse(args)
        } catch {
          // 参数不是合法 JSON：保留原文（前端按文本展示，不要假装解析成功）
        }
      }
      return [{ id: o.id, name: o.function.name, args }]
    })
  } catch {
    return []
  }
}

/**
 * 切分。**输入顺序即输出顺序**（不重排、不丢行），只有 tool 结果行会被并入它对应的
 * tool 调用行（否则同一件事会出现两行：一行「调用」一行「结果」）。
 *
 * # 历史行的耗时取不到（不是缺陷，是数据形态）
 *
 * `messages` 表没有耗时列（`ChatMessage` 类型里也没有），耗时只存在于运行期的
 * `block_start` / `block_done` 事件里。所以本函数产出的 `Row` **不带** `elapsedMs`，
 * 只有 live 路径（`Thread.tsx` 的 `block.elapsedMs`）才有。
 *
 * 此前这里有一个永远 `return undefined` 的 `elapsedOf(_msg)` 被调了两次，读起来像
 * 「历史行也有耗时，只是取不到」。恒空桩比不写更糟：后来者会去查它为什么返回空，
 * 或者以为补上解析就能拿到——而**没有列可读**。真要显历史耗时，得先给 `messages`
 * 加列并落库（属 schema 变更）。
 */
export function cut(messages: ChatMessage[]): Row[] {
  const byCallId = new Map<string, ChatMessage>()
  for (const m of messages) {
    if (m.role === 'tool' && m.tool_call_id) byCallId.set(m.tool_call_id, m)
  }
  const consumed = new Set<string>()
  const rows: Row[] = []

  for (const m of messages) {
    if (m.role === 'tool') {
      // 已被某个 assistant 的 tool_calls 认领 → 不单独出行；否则（孤立结果）单独出行
      if (m.tool_call_id && consumed.has(m.tool_call_id)) continue
      rows.push({
        kind: 'tool',
        key: `t-${m.id}`,
        callId: m.tool_call_id ?? `orphan-${m.id}`,
        name: m.tool_name ?? 'tool',
        // 孤立结果同样读后端声明；没有声明是缺陷（结果行总该有工具名），
        // 渲染层退通用卡片即可，不要在前端猜一个。
        view: m.render?.view,
        args: safeJson(m.tool_args),
        result: m.tool_result ?? undefined,
        resultMsg: m,
      })
      continue
    }

    if (m.role === 'user') {
      // 四类 user 行，四种身份（判据是 `kind`，不是正文嗅探）：
      // - `context` / `background_task`：
      //   不是对话内容 → notice 卡
      // - `input`：**运行中插入**，模型已在某一轮看到它 → inserted（带插入徽标）
      // - 其余：普通提问
      //
      // `input` 必须与普通提问分开：它出现在任务中途，渲染成「我又提了个新问题」
      // 会让人误以为上一条任务已经结束。
      // `goal_continuation` 是**宿主的自动续跑提示**（「继续推进当前目标」）；
      // `goal_objective` 是用户运行中改目标时注入的 steering 指令（宿主文本）。
      // 两者都不是用户说的话；漏掉会渲染成右侧大气泡，用户会以为自己发过这句。
      if (
        m.kind === 'context' ||
        m.kind === 'background_task' ||
        m.kind === 'goal_continuation' ||
        m.kind === 'goal_objective' ||
        m.kind === 'goal_resumed' ||
        m.kind === 'goal_notice'
      ) {
        rows.push({ kind: 'notice', msg: m, key: `n-${m.id}` })
        continue
      }
      if (m.kind === 'input') {
        rows.push({ kind: 'inserted', msg: m, key: `i-${m.id}` })
        continue
      }
      rows.push({ kind: 'user', msg: m, key: `u-${m.id}` })
      continue
    }

    if (m.role === 'assistant') {
      const text = (m.content ?? '').trim()
      const calls = parseToolCalls(m.tool_calls)
      const hasReasoning = !!(m.reasoning ?? '').trim()
      // 空正文 + 有工具调用：只有工具行（不渲染空气泡）。旧实现会留一个空 div，
      // 视觉上是「消息之间多一道缝」，而且让 F5 前后行数不一致。
      //
      // **但「只有思考、没有正文」那一轮必须留行**：思考本身就是用户看得见的内容。
      // 旧判据只看 `text`，于是推理模型把预算花在思考上、正文为空的那一轮，
      // 刷新后整条消息连思考一起消失——这正是「思考过程刷新后丢失」最严重、
      // 也最容易被误判成「后端没存」的情形（后端其实存了，是这里渲染前裁掉了）。
      if (text || hasReasoning) {
        rows.push({
          kind: 'assistant',
          msg: m,
          key: `a-${m.id}`,
          // 三个判断全部只读后端声明（见文件头「只做映射，不做判断」）。
          processText: m.render?.folded === true,
          conclusionEcho: m.render?.echo === true,
        })
      }
      for (const c of calls) {
        const res = byCallId.get(c.id)
        if (res) consumed.add(c.id)
        rows.push({
          kind: 'tool',
          key: `tc-${c.id}`,
          callId: c.id,
          name: c.name,
          // 展示器键来自**结果行**的声明：`view` 是「这次调用的结果怎么显示」，
          // 只有结果行才知道（工具名归一化在落库时完成）。运行中还没有结果 → 无声明。
          view: res?.render?.view,
          args: c.args,
          result: res?.tool_result ?? undefined,
          resultMsg: res,
        })
      }
      continue
    }

    // system 等其它角色：不渲染（它们进模型上下文，但不是对话内容）。
    //
    // **`summary` 是例外，且必须例外**：那一行是压缩产生的检查点，是用户在对话流里
    // 唯一能看到「早期消息去哪了」的地方。把它一起丢掉，压缩就变成「消息凭空消失」。
    if (m.role === 'summary') {
      rows.push({ kind: 'checkpoint', msg: m, key: `ck-${m.id}`, summary: parseCheckpoint(m.content) })
      continue
    }
  }
  return rows
}

function safeJson(raw: string | null | undefined): unknown {
  if (!raw) return null
  try {
    return JSON.parse(raw)
  } catch {
    return raw
  }
}
