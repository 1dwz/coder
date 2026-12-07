import { useState } from 'react'

import { Badge } from '@/ui'

import { FinishCard, type FinishResult } from '@/features/thread/FinishCard'
import type { AskQuestion } from '@/api/types'
import { AskCard } from '@/features/thread/AskCard'
import { parseAsk } from '@/features/thread/askModel'
import { ToolCard } from '@/features/thread/toolview/ToolCard'
import { present } from '@/features/thread/toolview'

/**
 * 工具行（PLAN §5.2）：**一行**——`▸ 编辑  path/to.rs  +3 −1  ok 1ms`，点开展开。
 *
 * 为什么默认折叠：一次任务动辄几十个工具调用，全展开会把对话冲得看不见。
 * 折叠态**存在卡片本地 state**（I7：不跨会话/跨 run 保留；key 含 callId 由父层保证）。
 *
 * ## 展示形态由后端声明的 `view` 决定，这里只管**分派**
 *
 * `view` 是**归一化之后**的工具名（`agent::message_view::RenderIntent::view` /
 * 运行期 `block_start.data.view`），由服务端同一套容错规则产出——模型写的
 * `Read-File` / `read_file_tool` 在那里就已经是 `read_file`。本组件**不再做任何字符串
 * 归一化**：前端自己再来一遍就是同一判据的第二份实现，两份会在新增工具或改容错规则时
 * 静默分叉（症状是「同一个工具在历史里是读取卡、流式期是通用卡」）。
 *
 * 三类工具已有各自的人读卡片（结论 / 提问 / 工具），按 `view` 分派掉；其余全部交给
 * `present()` + `ToolCard`。顺序不可乱（每一条都是「选错就等于那张卡消失」）：
 * 1. `finish_task` → 结论卡；
 * 2. `ask_user_question` → 提问卡（或历史只读摘要）；
 * 3. 其它 → `ToolCard`（按 `view` 选展示器，未知工具走键值兜底，**绝不回落 JSON**）。
 */
export function ToolRow({
  name,
  view,
  args,
  result,
  running,
  error,
  noResult,
  elapsedMs,
  runId,
  callId,
  answeredOnly,
  sessionId,
}: {
  /** 原始工具名（机器事实；展开体首行与 `data-tool` 用它，不做美化）。 */
  name: string
  /**
   * 展示器键（后端声明，已归一化）。
   *
   * 缺席只有一种情形：这次调用**还没有结果行**（进行中 / 被中断）。此时没有可用的
   * 声明，退通用卡片即可——不要拿 `name` 去前端表里试一遍，那正是被删掉的第二份判据。
   */
  view?: string
  args: unknown
  result?: string
  running?: boolean
  error?: boolean
  /**
   * 这次调用**不可能再有结果**（调用方判：没有结果行，且它已不在任何进行中的 run 里）。
   *
   * 与 `running` 分开传而不是合成一个三态：`running` 另有两个消费者
   * （`AskCard` 的 `disabled`、只读折叠的「不确定就不折」），它们的判据是
   * 「有没有结果」，与「该不该说已中断」不是同一件事。
   */
  noResult?: boolean
  /**
   * 这次调用的耗时（事件给的）。**折叠行不显示它**（2026-11 版式：耗时任何位置
   * 都不在工具行上出现）；保留参数是因为两个调用点都传，而将来要把耗时加回到
   * 展开体的机器事实行时，这里就是唯一入口。
   */
  elapsedMs?: number
  /** 所属 run 的 id（用户提问按 run 寻址）。 */
  runId?: string
  /** 这次工具调用的 id（`tool_start` 下发；回答提问时后端**强制**要求它）。 */
  callId?: string
  /**
   * 历史路径：只显示**已作答**的只读摘要，不给可点入口。
   *
   * 用途：刷新后回看历史时，`runId` 已经拿不到（消息表里只有 call_id），
   * 而那些提问所在的 run 早已结束、后端注册表条目也随工具调用消失 ——
   * 此时给按钮只会让用户提交后拿到 409。
   * 但**不能什么都不显示**：否则用户回看时看不到「模型问了我什么、我答了什么」，
   * 历史里只剩一行裸 tool 行（本轮实测踩到）。
   */
  answeredOnly?: boolean
  /**
   * 所属会话：结论卡里 `files` 的 `path:line` 点开预览时用来定位工作区。
   * 两个渲染路径都传得出来（历史侧由 `Thread` 的 `sessionId` 一路带下来）。
   */
  sessionId?: string
}) {
  // 分派键：后端声明的 `view`；没有声明（结果还没落库）时退到原始名。
  // **退到原始名不等于「再归一化一遍」**：`present()` 只做一次精确查表，查不到就是通用卡。
  const key = view ?? name
  const finish = key === 'finish_task' ? parseFinish(result) : null

  if (finish) {
    return <FinishCard result={finish} elapsed={elapsedMs} sessionId={sessionId} />
  }

  // 用户提问卡（`ask_user_question`）：**阻塞工具**，等这张卡提交才返回。
  // 没有它，工具会永远停在 running —— 界面显示一个「怎么也跑不完」的工具行，
  // 而没有任何东西告诉用户「它在等你回答」。这曾是新树的真实功能缺口。
  if (key === 'ask_user_question') {
    const parsed = parseAsk(args)
    if (parsed) {
      // 历史路径（无 runId）：只显示已作答摘要。
      if (!runId && answeredOnly) {
        return <AskAnsweredSummary questions={parsed} result={result} />
      }
      if (runId && callId) {
        return (
          <AskCard
            runId={runId}
            callId={callId}
            args={args}
            answered={result !== undefined}
            // 工具结果原文：answered 后若本地没有提交记录（刷新 / 换设备 / 历史回看），
            // 卡片只能靠它显示后端 `ask::render_answer` 的文本，否则会误报「已回答 0 题」。
            result={result}
            disabled={running === false && result === undefined}
          />
        )
      }
    }
  }

  return (
    <ToolCard
      name={name}
      view={present(key, args, result)}
      running={running}
      error={error}
      noResult={noResult}
      callId={callId}
    />
  )
}

/**
 * 已作答提问的**只读摘要**（历史路径）。
 *
 * 数据来源是工具结果原文：后端 `ask::render_answer` 会把「问题」=「回答」逐条
 * 拼进 `tool_result`。这里**原样展示那段文本**，不去重新解析成结构化字段 ——
 * 因为答案可能来自超时 / 取消 / 无人应答三种不同来源，只有后端知道该怎么说
 * （自己解析会漏掉「用户拒绝回答」与「超时作废」的区别）。
 */
function AskAnsweredSummary({ questions, result }: { questions: AskQuestion[]; result?: string }) {
  const [open, setOpen] = useState(false)
  const text = (result ?? '').trim()
  const title = questions[0]?.question ?? ''
  const more = questions.length > 1 ? ` 等 ${questions.length} 题` : ''
  return (
    <div className="f-ask f-ask--done">
      <button type="button" className="f-ask__head" onClick={() => setOpen((v) => !v)} aria-expanded={open}>
        <span className="f-tool__caret">{open ? '▾' : '▸'}</span>
        <Badge tone="dim">询问用户</Badge>
        <span className="f-ask__done-title">
          {title.slice(0, 60)}
          {title.length > 60 ? '…' : ''}
          {more}
        </span>
      </button>
      {open ? <pre className="f-ask__result">{text || '（无结果）'}</pre> : null}
    </div>
  )
}

/** 把 finish_* 的结果字符串解析成结构化结论；解析失败返回 null（退化成普通工具行）。 */
function parseFinish(result: string | undefined): FinishResult | null {
  if (!result) return null
  try {
    const v = JSON.parse(result) as FinishResult
    if (!v || typeof v !== 'object') return null
    if (v.finished !== true && v.ok !== true) return null
    return v
  } catch {
    return null
  }
}
