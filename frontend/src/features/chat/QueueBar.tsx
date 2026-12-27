/** 待执行队列条（输入区上方）：逐条编辑 / 立刻插入当前任务 / 撤销。 */
import { useState } from 'react'

import { api } from '../../api/client'
import { describeError } from '../../state/hooks'
import type { QueueItem } from '../../api/types'
import { Button } from '../../components/kit'

export function QueueBar({
  sessionId,
  items,
  error,
  activeRunId,
  onSessions,
  onQueue,
}: {
  sessionId: string
  items: QueueItem[]
  error: string | null
  activeRunId: string | null
  onSessions: () => void
  onQueue: () => void
}) {
  const [editing, setEditing] = useState<{ id: number; text: string } | null>(null)
  const [busy, setBusy] = useState<number | null>(null)
  const [err, setErr] = useState<string | null>(null)

  if (items.length === 0 && !error) return null

  const saveEdit = async () => {
    if (!editing) return
    const text = editing.text.trim()
    if (!text) {
      setErr('排队内容不能为空')
      return
    }
    setBusy(editing.id)
    setErr(null)
    try {
      await api.editQueue(sessionId, editing.id, text)
      setEditing(null)
      onQueue()
      onSessions()
    } catch (e) {
      setErr(`保存排队内容失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  const remove = async (id: number) => {
    setBusy(id)
    setErr(null)
    try {
      await api.dequeue(sessionId, id)
      onSessions()
      onQueue()
    } catch (e) {
      setErr(`撤销排队失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  const insertNow = async (item: QueueItem) => {
    if (!activeRunId) {
      setErr('当前没有正在执行的任务：这条只能等队列轮到它')
      return
    }
    setBusy(item.id)
    setErr(null)
    try {
      // 先插后撤：反过来插入失败会让内容从队列消失却没进当前轮。
      await api.inputToRun(activeRunId, item.content)
      await api.dequeue(sessionId, item.id)
      onSessions()
      onQueue()
    } catch (e) {
      setErr(`插入当前任务失败：${describeError(e)}`)
    } finally {
      setBusy(null)
    }
  }

  return (
    <div className="queue">
      <div className="queue__row" style={{ color: 'var(--warn)' }}>
        排队 {items.length} 条 · 当前任务结束后依次执行
      </div>
      {error ? (
        <p className="notice notice--err">
          读取排队失败：{error}{' '}
          <Button size="sm" tone="ghost" onClick={onQueue}>
            重新读取
          </Button>
        </p>
      ) : null}
      {err ? <p className="notice notice--err">{err}</p> : null}
      {items.map((q, i) => (
        <div className="queue__row" key={q.id}>
          <span>{i + 1}</span>
          {editing?.id === q.id ? (
            <input
              className="queue__input"
              autoFocus
              aria-label={`编辑第 ${i + 1} 条排队内容`}
              value={editing.text}
              disabled={busy === q.id}
              onChange={(e) => setEditing({ id: q.id, text: e.target.value })}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault()
                  void saveEdit()
                } else if (e.key === 'Escape') {
                  e.preventDefault()
                  setEditing(null)
                }
              }}
              onBlur={() => void saveEdit()}
            />
          ) : (
            <span className="queue__text" title={q.content}>
              {q.content}
            </span>
          )}
          {editing?.id === q.id ? null : (
            <>
              <button
                type="button"
                className="iconbtn"
                title={activeRunId ? '立刻插入到当前正在执行的任务' : '当前没有执行中的任务'}
                aria-label={`立刻插入第 ${i + 1} 条到当前任务`}
                disabled={busy === q.id || !activeRunId}
                onClick={() => void insertNow(q)}
              >
                ↑
              </button>
              <button
                type="button"
                className="iconbtn"
                title="编辑（只改正文，图片由服务端保留）"
                aria-label={`编辑第 ${i + 1} 条排队内容`}
                disabled={busy === q.id}
                onClick={() => {
                  setErr(null)
                  setEditing({ id: q.id, text: q.content })
                }}
              >
                ✎
              </button>
              <button
                type="button"
                className="iconbtn"
                title="撤销这条排队"
                aria-label={`撤销第 ${i + 1} 条排队任务`}
                disabled={busy === q.id}
                onClick={() => void remove(q.id)}
              >
                ✕
              </button>
            </>
          )}
        </div>
      ))}
    </div>
  )
}