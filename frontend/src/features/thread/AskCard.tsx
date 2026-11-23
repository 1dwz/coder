import { useMemo, useState } from 'react'

import {
  CUSTOM_LABEL,
  buildDecline,
  buildSubmission,
  createDraft,
  hasAnswer,
  parseAsk,
  setCustom,
  setNote,
  summarizeAnswers,
  toggleOption,
} from '@/features/thread/askModel'
import { Badge, Button, Row } from '@/ui'
import { useAnswerAsk } from '@/state/ask'

/**
 * 用户提问卡（`ask_user_question`）。
 *
 * ## 为什么这张卡必须存在（2026-10-28）
 *
 * `ask_user_question` 是**阻塞工具**：它挂起在提问注册表上，等
 * `POST /api/runs/:id/answer` 投递，然后才返回、本轮才继续。新树里这张卡
 * 从来没被实现过（旧树有 `toolCards.jsx::AskCard`），于是工具一被调用就
 * 永远停在 `running` —— 界面上是一个「怎么也跑不完」的工具行，
 * 而没有任何东西告诉用户「它在等你回答」。
 *
 * 所以：找不到卡片就无法让任务继续。这是新树的功能缺口，不是样式问题。
 *
 * ## 判据
 *
 * - `call_id` **必须**来自 `tool_start` 下发的值，随回答一起回传：
 *   后端第一件事就是判空并 400。它无法由会话/任务 id 反查。
 * - 单选=替换（再点取消）；多选=切换。
 * - 「自行输入」是**宿主追加的保留行**，不来自模型 options。
 * - 空草稿时禁用提交（空提交语义是「拒绝」，走独立的「暂不回答」按钮）。
 */
export function AskCard({
  runId,
  callId,
  args,
  answered,
  result,
  disabled,
}: {
  runId: string
  callId: string
  /** 工具参数（`tool_start` 下发的原始 args） */
  args: unknown
  /** 是否已经提交过（工具已有结果）→ 收起为只读摘要 */
  answered?: boolean
  /**
   * 工具结果原文（`tool_result`，后端 `ask::render_answer` 把问题与回答逐条写进这段文本）。
   *
   * 为什么需要它：卡片可能以 `answered` **全新挂载**而本地草稿为空——运行中切走再切回时
   * live.ts 从 `since=0` 全量重放会重建卡片，回答也可能来自另一个标签页/设备。
   * 此时真实答案只在这段文本里，不传进来就只能靠猜（曾因此显示「已回答 0 题」）。
   */
  result?: string
  /** 任务已不在运行（排队/已结束）时禁止作答 */
  disabled?: boolean
}) {
  const questions = useMemo(() => parseAsk(args), [args])
  const answer = useAnswerAsk(null)
  const [draft, setDraft] = useState(() => createDraft(questions ?? []))
  const [submitted, setSubmitted] = useState<null | { kind: 'answer' | 'decline' }>(null)
  const [err, setErr] = useState<string | null>(null)

  // 参数不合法 → 不渲染半张卡，交给上层退回通用工具行（至少能看到原始 args）。
  if (!questions) return null

  const done = answered || submitted !== null

  const send = async (body: ReturnType<typeof buildSubmission>, kind: 'answer' | 'decline') => {
    setErr(null)
    try {
      await answer.mutateAsync({ runId, callId, ...body })
      setSubmitted({ kind })
    } catch (e) {
      // 后端的 409 文案是准确的（「该提问已结束（可能已被回答、已超时，或服务重启过）」），
      // 直接透出，自己编一句只会把原因盖掉。
      setErr(e instanceof Error ? e.message : String(e))
    }
  }

  // 已作答（或有结果）：收起成一行摘要，不再占整屏。
  if (done) {
    // 本地提交记录是「这些答案确实是我提交的」的唯一凭据；只有它存在时草稿才可信
    // （`summarizeAnswers` 的用途就是提交后、`tool_result` 到达前的乐观展示）。
    const local = submitted !== null ? summarizeAnswers(draft, questions) : []
    // 没有本地提交记录时，真实结果只在 tool_result 里 —— 卡片可能是以 `answered`
    // **全新挂载**的（运行中切走再切回时 live.ts 从 since=0 全量重放会重建卡片，
    // 回答也可能来自另一个标签页/设备）。后端 `ask::render_answer` 已把回答/拒绝/超时
    // 三种口径写成人读文本，原样展示，不自己重新解析（解析会漏掉三者的区别）。
    const remote = submitted === null ? (result ?? '').trim() : ''
    return (
      <div className="f-ask f-ask--done">
        <Row>
          <Badge tone="dim">询问用户</Badge>
          <span className="f-ask__done-title">
            {submitted?.kind === 'decline'
              ? '已选择暂不回答'
              : local.length > 0
                ? `已回答 ${local.length} 题`
                : // 没有本地答案时不能数题：空草稿会算出「已回答 0 题」，与事实相反
                  // （后端结果里可能是真实回答/拒绝/超时）。只陈述「结果已到」。
                  '提问已结束'}
          </span>
        </Row>
        {remote ? (
          <pre className="f-ask__result">{remote}</pre>
        ) : local.length > 0 ? (
          <ul className="f-ask__summary">
            {local.map((l) => (
              <li key={l.question}>
                <span className="f-ask__summary-q">{l.question}</span>
                <span className="f-ask__summary-a">{l.answer}</span>
              </li>
            ))}
          </ul>
        ) : null}
      </div>
    )
  }

  return (
    <div className="f-ask">
      <Row>
        <Badge tone="warn">等待回答</Badge>
        <span className="f-ask__hint">模型已暂停，回答后继续</span>
      </Row>

      {questions.map((q, qi) => (
        <div className="f-ask__q" key={`${qi}-${q.question}`}>
          <div className="f-ask__head">
            {q.header ? <span className="f-ask__header">{q.header}</span> : null}
            <span className="f-ask__text">{q.question}</span>
          </div>
          <div className="f-ask__opts" role={q.multiSelect ? 'group' : 'radiogroup'}>
            {q.options.map((o) => {
              const on = draft.answers[qi]?.selected.includes(o.label) ?? false
              return (
                <button
                  key={o.label}
                  type="button"
                  className={`f-ask__opt${on ? ' f-ask__opt--on' : ''}`}
                  aria-pressed={on}
                  disabled={disabled || answer.isPending}
                  onClick={() => setDraft((d) => toggleOption(d, qi, o.label, q.multiSelect))}
                >
                  <span className="f-ask__opt-label">{o.label}</span>
                  {o.description ? <span className="f-ask__opt-desc">{o.description}</span> : null}
                </button>
              )
            })}
            {/* 保留行：宿主自己追加，不来自模型 options。
                它等价于一个「自己写」的输入入口，所以不用按钮而用输入框。 */}
            <label className="f-ask__custom">
              <span className="f-ask__opt-label">{CUSTOM_LABEL}</span>
              <input
                type="text"
                className="f-ask__input"
                value={draft.answers[qi]?.custom ?? ''}
                placeholder="输入你的答案（填写后优先于上面的选项）"
                disabled={disabled || answer.isPending}
                onChange={(e) => setDraft((d) => setCustom(d, qi, e.target.value))}
              />
            </label>
          </div>
          {q.multiSelect ? <div className="f-ask__multi">可多选</div> : null}
        </div>
      ))}

      <label className="f-ask__note">
        <span>补充说明（可选）</span>
        <textarea
          rows={2}
          value={draft.note}
          placeholder="对模型说的话，会随回答一起提交"
          disabled={disabled || answer.isPending}
          onChange={(e) => setDraft((d) => setNote(d, e.target.value))}
        />
      </label>

      <Row>
        <Button
          size="sm"
          tone="primary"
          disabled={disabled || answer.isPending || !hasAnswer(draft)}
          onClick={() => void send(buildSubmission(draft), 'answer')}
        >
          提交回答
        </Button>
        <Button
          size="sm"
          tone="ghost"
          disabled={disabled || answer.isPending}
          // 「暂不回答」走同一条通道（cancelled=true）：补充说明照样带上，
          // 「你先别动，因为…」对模型比空拒绝有用得多。
          onClick={() => void send(buildDecline(draft), 'decline')}
        >
          暂不回答
        </Button>
        <span className="f-ask__grow" />
        {submitted ? <span className="f-ask__ok">已提交</span> : null}
      </Row>

      {err ? <div className="f-ask__err">{err}</div> : null}
    </div>
  )
}
