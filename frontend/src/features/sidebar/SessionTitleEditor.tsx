import { useEffect, useRef, useState } from 'react'

import type { SessionRow } from '@/api/types'
import { useSessionActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import {
  canSubmitTitle,
  keyAction,
  shouldEdit,
  submitPayload,
} from '@/state/renameModel'
import { useRenameStore } from '@/state/rename'
import { isImeComposing } from '@/text/keyboard'
import { Button } from '@/ui'

/**
 * 会话标题重命名的两个渲染件（顶栏与侧栏共用同一份状态与同一套语义）。
 *
 * # 为什么必须补这个入口
 *
 * `POST /api/sessions/:id/rename` 一直可用、`docs/CONFIGURATION.md` §2.11 也早写了
 * 「侧栏会话行的铅笔图标，或**聊天顶栏的标题**（同样带铅笔）」，但新前端树里
 * `renameSession` 这个 API 方法的**调用点为零**——界面上根本改不了名字，
 * 只能去改库。会话标题又是唯一的「这是哪条任务」标识（侧栏会有三个同名 `coder`）。
 *
 * # 为什么是两个组件而不是一个
 *
 * 侧栏的行是一个 `<button>`（点进去）。HTML 不允许按钮里套按钮，
 * 浏览器会把内层拆到外层之外，点击命中的是谁取决于布局——
 * 「点了改名却打开了会话」正是这么来的（`Sidebar.tsx` 里删除按钮已记过同一教训）。
 * 所以：
 * - 顶栏用 `SessionTitle`：标题 + 铅笔 + 就地输入框（顶栏那一格不是按钮）；
 * - 侧栏用 `RenameInput`：**只渲染输入框**，铅笔由行内的兄弟按钮承担。
 *
 * 两者共用 `useRenameStore`（唯一编辑态）与下面这套提交语义，语义不会漂。
 *
 * # 提交语义（三条，与设置页「改完就落盘」同一口径）
 *
 * - Enter 提交、Esc **取消**（明确的「我改错了」出口）；
 * - 失焦**提交**：这里没有保存按钮可点，失焦即取消等于「点一下别处就白敲了」；
 * - 提交失败**不关**编辑框：400（标题全空白）只要改一改就能过，
 *   关掉再让用户重新点铅笔、重新敲一遍是净损失。
 */

/** 提交动作的唯一实现（两个渲染件共用，避免两处各写一套）。 */
function useRenameSubmit(session: SessionRow) {
  const state = useRenameStore((s) => s.state)
  const end = useRenameStore((s) => s.end)
  const actions = useSessionActions()
  const notifyError = useNotice((s) => s.notifyError)
  const [busy, setBusy] = useState(false)
  /**
   * 「提交中不要被失焦再提交一次」。
   *
   * 提交是异步的：`await` 期间输入框可能失焦（用户点别处），`onBlur` 会再触发一次。
   * 同一标题的两次 `POST /rename` 本身幂等，但它会多发一次请求、
   * 让 `sessions` 被失效两次——侧栏在那段时间里会看到两次重排。
   */
  const inFlight = useRef(false)

  const submit = async () => {
    const payload = submitPayload(state, session.id, session.title)
    if (!payload || inFlight.current) {
      // 没有实际改动（或已在提交）：直接收起，不发请求。
      // 「归一后与原标题逐字相同」也不发——否则用户什么都没改却看到侧栏重排一次。
      end()
      return
    }
    inFlight.current = true
    setBusy(true)
    try {
      await actions.rename(session.id, payload.title)
      end()
    } catch (e) {
      notifyError(e, '重命名失败')
    } finally {
      inFlight.current = false
      setBusy(false)
    }
  }

  return { submit, busy, draft: state && state.sessionId === session.id ? state.draft : '' }
}

/** 输入框本体（两个渲染件共用，保证键盘与校验行为完全一致）。 */
function TitleInput({
  session,
  submit,
  busy,
  draft,
}: {
  session: SessionRow
  submit: () => Promise<void>
  busy: boolean
  draft: string
}) {
  const change = useRenameStore((s) => s.change)
  const end = useRenameStore((s) => s.end)
  return (
    <>
      {/*
        `autoFocus` + 聚焦时 `select()`：改名通常想整体替换。旧标题多半是目录名
        （`title == cwd basename` 是「还没被改过」的判据），保留它反而要手动删。
      */}
      <input
        className="u-input f-title__input"
        value={draft}
        autoFocus
        aria-label="会话标题"
        aria-invalid={!canSubmitTitle(draft) || undefined}
        disabled={busy}
        onFocus={(e) => e.currentTarget.select()}
        onChange={(e) => change(session.id, e.target.value)}
        onKeyDown={(e) => {
          // 输入法组字期间不接管：中文标题必然经过组字，Enter 的本意是「上屏候选词」。
          // 不看这条就会提交半截名字（而失去焦点的提交路径又会把它写进库）。
          if (isImeComposing(e)) return
          const act = keyAction(e.key, e.shiftKey)
          if (act === 'cancel') {
            e.preventDefault()
            end()
            return
          }
          if (act === 'submit') {
            e.preventDefault()
            void submit()
          }
        }}
        onBlur={() => void submit()}
      />
      {/*
        归一后为空时当场说明为什么提交不了：后端会 400「标题不能为空」，
        本地先说一句可执行的，省一次往返。
      */}
      {!canSubmitTitle(draft) ? <span className="f-title__err">标题不能为空</span> : null}
    </>
  )
}

/**
 * 顶栏那一格：标题 + 铅笔 + 就地输入框。
 *
 * 为什么顶栏也要能改名：侧栏可折叠、窄屏还会整列隐藏 ——
 * 「现在在哪条任务上」不该只在侧栏说得出，改名也不该只在侧栏做得到。
 */
export function SessionTitle({ session }: { session: SessionRow }) {
  const state = useRenameStore((s) => s.state)
  const begin = useRenameStore((s) => s.begin)
  const { submit, busy, draft } = useRenameSubmit(session)
  const editing = shouldEdit(state, session.id, 'head')
  const title = session.title || session.id.slice(0, 8)

  if (editing) {
    return (
      <span className="app__title app__title--editing">
        <TitleInput session={session} submit={submit} busy={busy} draft={draft} />
      </span>
    )
  }
  return (
    <span className="app__title">
      <span className="app__title-text" title={title}>
        {title}
      </span>
      {/**
       * 两个图标按钮：✎ 手改、↻ 让模型重算。
       *
       * 为什么必须有「重算」：自动生成的标题只发生一次（首轮），而且失败一次就永远停在
       * 目录名；用户唯一的手动补救是手打一个——但那正是他想让模型替他做的事。
       * 服务端端点见 `routes/sessions.rs::regenerate_title`。
       *
       * 只在**顶栏**放（侧栏那一行是 `<button>`，按钮里不得套按钮）。
       */}
      <Button
        size="sm"
        tone="ghost"
        className="app__title-edit"
        aria-label={`重命名会话 ${title}`}
        title="重命名会话"
        onClick={() => begin(session.id, 'head', session.title || '')}
      >
        ✎
      </Button>
      <RegenerateTitleButton session={session} />
    </span>
  )
}

/**
 * 「重新生成标题」按钮（顶栏）。
 *
 * 三条行为都是刻意的：
 * 1. **忙态可见**（`↻` / `生成中…` + `aria-busy`）：一次调用可能要几秒到十几秒，
 *    只禁用不说明就是「点了没反应」。
 * 2. **失败进全局提示通道**（`notifyError`），不在顶栏画一行常驻错误——顶栏那一格
 *    高度固定，多一行会把标题挤走。
 * 3. **成功后不自己写标题**：`sessions` 缓存被失效，界面用的是后端重拉回来的事实。
 */
function RegenerateTitleButton({ session }: { session: SessionRow }) {
  const actions = useSessionActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const [busy, setBusy] = useState(false)
  return (
    <Button
      size="sm"
      tone="ghost"
      className="app__title-edit"
      aria-label="重新生成会话标题"
      aria-busy={busy}
      title="用模型重新生成标题（取本会话第一句话）"
      disabled={busy}
      onClick={async () => {
        setBusy(true)
        try {
          const r = await actions.regenerateTitle(session.id)
          notifyInfo(`标题已重新生成为「${r.title}」`)
        } catch (e) {
          notifyError(e, '重新生成标题失败')
        } finally {
          setBusy(false)
        }
      }}
    >
      {busy ? '…' : '↻'}
    </Button>
  )
}

/**
 * 侧栏行进编辑态时**替换整行按钮**的那一块。
 *
 * 调用方必须在侧栏编辑态为真时渲染它、否则渲染行按钮：
 * 把输入框放进行按钮里是非法的（按钮内不得有交互内容），
 * 浏览器会把输入框拆到按钮之外，点击行为不再可预测。
 */
export function RenameInput({ session }: { session: SessionRow }) {
  const { submit, busy, draft } = useRenameSubmit(session)
  return (
    <div className="f-sidebar__rename">
      <TitleInput session={session} submit={submit} busy={busy} draft={draft} />
    </div>
  )
}

/**
 * 会话被删时强制收起编辑态。
 *
 * 会话都没了还留着一个编辑框，用户敲进去的那段永远落不了库（提交时后端 404）。
 */
export function useCloseRenameOnMissing(sessionId: string | null, exists: boolean): void {
  const end = useRenameStore((s) => s.end)
  const state = useRenameStore((s) => s.state)
  useEffect(() => {
    if (!exists && state && state.sessionId === sessionId) end()
  }, [exists, sessionId, state, end])
}
