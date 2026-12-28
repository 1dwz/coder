/** 提问卡：把 ask_user_question 的参数渲染成可选可填的作答界面。 */
import { useState } from 'react'

import { Button } from '../../components/kit'

export function AskCard({
  data,
  onSubmit,
}: {
  data: { callId: string; questions: AskQuestion[]; note?: string }
  onSubmit: (body: unknown) => void
}) {
  const [sel, setSel] = useState<Record<number, string[]>>({})
  const [custom, setCustom] = useState<Record<number, string>>({})
  const [note, setNote] = useState('')

  const toggle = (qi: number, label: string, multi: boolean) => {
    setSel((prev) => {
      const cur = prev[qi] ?? []
      const next = multi ? (cur.includes(label) ? cur.filter((l) => l !== label) : [...cur, label]) : [label]
      return { ...prev, [qi]: next }
    })
  }

  return (
    <div className="ask">
      {data.questions.map((q, qi) => (
        <div className="ask__q" key={qi}>
          <div className="ask__header">
            {q.header || `问题 ${qi + 1}`}
            {q.multiSelect ? ' · 可多选' : ''}
          </div>
          <div>{q.question}</div>
          <div className="ask__opts">
            {q.options.map((o) => (
              <button
                type="button"
                key={o.label}
                className={`ask__opt${(sel[qi] ?? []).includes(o.label) ? ' ask__opt--on' : ''}`}
                onClick={() => toggle(qi, o.label, Boolean(q.multiSelect))}
              >
                <b>{o.label}</b>
                {o.description ? <span>{o.description}</span> : null}
              </button>
            ))}
          </div>
          <input
            className="field__control"
            style={{ padding: '8px 12px', borderRadius: 10, border: '1px solid var(--line)', background: 'var(--bg)' }}
            placeholder="自行输入（可选）"
            value={custom[qi] ?? ''}
            onChange={(e) => setCustom((p) => ({ ...p, [qi]: e.target.value }))}
          />
        </div>
      ))}
      <input
        style={{ padding: '8px 12px', borderRadius: 10, border: '1px solid var(--line)', background: 'var(--bg)' }}
        placeholder="补充说明（可选）"
        value={note}
        onChange={(e) => setNote(e.target.value)}
      />
      <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
        <Button size="sm" tone="ghost" onClick={() => onSubmit({ call_id: data.callId, cancelled: true, note: '', answers: [] })}>
          跳过回答
        </Button>
        <Button
          size="sm"
          tone="primary"
          onClick={() =>
            onSubmit({
              call_id: data.callId,
              cancelled: false,
              note,
              answers: data.questions.map((_, qi) => ({
                question_index: qi,
                selected: sel[qi] ?? [],
                custom: custom[qi] ?? '',
              })),
            })
          }
        >
          提交回答
        </Button>
      </div>
    </div>
  )
}

export type AskQuestion = {
  question: string
  header: string
  options: { label: string; description?: string }[]
  multiSelect?: boolean
  multi_select?: boolean
}

export function askOf(block: {
  args?: unknown
  callId?: string
  tool?: string
}): { callId: string; questions: AskQuestion[] } | null {
  const a = (block.args ?? {}) as Record<string, unknown>
  if (!Array.isArray(a.questions)) {
    // `propose_goal` 的确认卡：它的参数是 `{ objective }`，没有 `questions`。后端 `proposal_ask_args`
    // 把同一份确认内容注册进提问注册表（标签「批准」/「拒绝」），这里按同一形状拼出来渲染；
    // 提交校验只比标签与下标，所以两处标签必须一致。
    if (block.tool === 'propose_goal' && typeof a.objective === 'string') {
      return {
        callId: block.callId ?? '',
        questions: [
          {
            question: '把这个设为会话 Goal？',
            header: '设置目标',
            options: [
              { label: '批准', description: `目标：${a.objective}` },
              { label: '拒绝', description: '不设置这个 Goal，本次提案作废。' },
            ],
          },
        ],
      }
    }
    return null
  }
  const questions: AskQuestion[] = []
  for (const raw of a.questions) {
    const q = (raw ?? {}) as Record<string, unknown>
    const opts = Array.isArray(q.options) ? q.options : []
    questions.push({
      question: String(q.question ?? ''),
      header: String(q.header ?? ''),
      multiSelect: Boolean(q.multiSelect ?? q.multi_select),
      options: opts.map((o) => {
        const r = (o ?? {}) as Record<string, unknown>
        return { label: String(r.label ?? ''), description: String(r.description ?? '') }
      }),
    })
  }
  return questions.length > 0 ? { callId: block.callId ?? '', questions } : null
}

