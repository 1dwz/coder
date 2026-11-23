import { useEffect } from 'react'
import { useQueryClient } from '@tanstack/react-query'

import { ApiError, api } from '@/api/client'
import type { ChatMessage, SessionRow } from '@/api/types'
import { sendRunEndNotification } from '@/app/notify'
import { signalRunEnd } from '@/live/runEnd'
import { queryKeys } from '@/state/query'
import { useLive } from '@/state/live'
import { useUnseen } from '@/state/unseen'
import { isForeground } from '@/state/visibility'
import { playDoneCue } from '@/live/runCue'

/**
 * 终态落库（ADR-03 的唯一例外）：把 live 的成果**一次性**合进 Query，然后清 live。
 *
 * 两条纪律（都是事故换来的）：
 * - **只用终态**。流式期写缓存 → 失败会毒化历史（I2）。这里只在 `status` 进入
 *   `done|cancelled|error` 后动作。
 * - **只清自己那一份**（owner 匹配）。后台另一个会话的 run 不能被顺手清掉。
 */
export function useFinalize(sessionId: string | null, runId: string | null) {
  const qc = useQueryClient()
  const live = useLive((s) => s.live)
  const owner = useLive((s) => s.owner)
  const end = useLive((s) => s.end)

  useEffect(() => {
    if (!sessionId || !runId || !live) return
    if (owner !== `${sessionId}:${runId}`) return
    const terminal = live.status === 'done' || live.status === 'cancelled' || live.status === 'error'
    if (!terminal) return

    // 1) 把这一回合的正文补进消息缓存（服务端终态会清掉重型事件，刷新后正文来自 messages 表；
    //    这里先补一条占位，避免「刚跑完刷新前那一瞬」气泡消失）。
    const text = lastText(live.blocks)
    if (text.trim()) {
      qc.setQueryData<{ messages: ChatMessage[]; pending_inputs: ChatMessage[] }>(
        queryKeys.messages(sessionId),
        (old) => {
          if (!old) return old
          // 占位 id 用负数：不会与任何真实消息 id 冲突（服务端 pending_inputs 也用负数）
          const placeholderId = -Math.abs(hash(live.runId))
          const withoutOld = old.messages.filter((m) => m.id !== placeholderId)
          const placeholder: ChatMessage = {
            id: placeholderId,
            session_id: sessionId,
            role: 'assistant',
            content: text,
            created_at: new Date().toISOString(),
            kind: null,
          }
          return { ...old, messages: [...withoutOld, placeholder] }
        },
      )
    }

    // 2) 失效：让服务端权威数据覆盖占位（消息、会话列表的运行态/标题、任务面板）
    void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
    void qc.invalidateQueries({ queryKey: queryKeys.sessions })
    // token 汇总：这一回合花掉的用量已经落库（`persist_usage` 是同步写），
    // 失效后底栏立刻显示新读数。不失效就要等 30s 轮询——用户会以为统计坏了。
    void qc.invalidateQueries({ queryKey: queryKeys.sessionTokens(sessionId) })
    // 目标条：收尾前 `after_run` 会补记耗时/迁移状态，必须重拉。
    void qc.invalidateQueries({ queryKey: queryKeys.goal(sessionId) })

    // 3) 收尾信号三件事共用同一个判据：提示音 / 桌面通知 / 标题未读徽标。
    //    只对**仍然是当前视图的收尾**发信号：求值期间可能已切走/新回合接手，
    //    那时信号属于上一条任务，不该挂在新回合上。
    const status = live.status
    // 目标仍会续跑：这一轮只是「目标的一轮」，不是任务完成。按 run 发提示音/通知会在
    // 每个续跑轮响一次（目标可以连跑几十轮），而真正的收尾轮（complete/paused/blocked）
    // 的 `goalStatus` 已经离开 active，照常提醒。
    const goalContinues = status === 'done' && live.goalStatus === 'active'
    const title =
      qc.getQueryData<SessionRow[]>(queryKeys.sessions)?.find((s) => s.id === sessionId)?.title ??
      null
    const foreground = isForeground()
    // 通知开关是**服务端事实**（settings 表 `notify_desktop`）：发 Toast 的是服务端，
    // 它在前台/关着/发了三种情况上自己判。前端只负责说「人在不在看」。
    const notifyOn = true
    const current = (() => {
      const s = useLive.getState()
      return s.live === null || s.live.runId === runId
    })()
    if (current && !goalContinues) {
      playDoneCue(runId)
      signalRunEnd({
        sessionId,
        runId,
        status,
        title,
        foreground,
        notifyOn,
        bump: () => useUnseen.getState().bump(sessionId),
        send: sendRunEndNotification,
      })
    }

    // 4) 清掉自己这一份 live
    end()
  }, [sessionId, runId, live, owner, qc, end])
}

function lastText(blocks: { kind: string; text?: string }[]): string {
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i]!
    if (b.kind === 'text' && b.text && b.text.trim()) return b.text
  }
  return ''
}

function hash(s: string): number {
  let h = 0
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0
  return h
}

/**
 * 发一条消息：提交成功后把消息缓存**立即**失效（用户气泡要马上出现），
 * 然后由 Thread 负责订阅新 run 的事件流。
 */
export function useSend(sessionId: string | null) {
  const qc = useQueryClient()
  return async (content: string, images?: { mime: string; data: string }[]) => {
    if (!sessionId) throw new Error('没有打开的会话')
    const run = await api.chat({ session_id: sessionId, content, ...(images?.length ? { images } : {}) })
    void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
    void qc.invalidateQueries({ queryKey: queryKeys.sessions })
    // **首条消息会锁定角色**（`session_presets`：库里有 user 消息即锁）。不失效
    // `models` 的话，输入区那个下拉会一直停在旧值——`staleTime` 是 30s，而这里是
    // 唯一会让它变旧的地方。症状实测：发了消息、后端 `locked=true`，界面上仍可点选，
    // 选了才发现被 409 拒绝。
    void qc.invalidateQueries({ queryKey: ['models'] })
    return run
  }
}

/**
 * 编辑并重发：把历史回退到某条用户消息，然后用改写后的正文重新提交。
 *
 * 为什么两步而不是一个后端原子操作：回退成功后调用方通常还要让用户在输入框里
 * 确认改写内容；把「提交」也塞进端点会让「只想改一个字」变成一次不可撤销的发送。
 * 两步之间若用户取消，历史保持已回退状态——这是**可见**的（消息确实少了），
 * 比静默重发表述更可控。
 */
export function useRewindAndSend(sessionId: string | null) {
  const qc = useQueryClient()
  const send = useSend(sessionId)
  return async (messageId: number, content: string) => {
    if (!sessionId) throw new Error('没有打开的会话')
    await api.rewind(sessionId, messageId)
    // 先失效再发：发的动作自己还会失效一次，但那一次在提交成功后；
    // 若提交失败，用户需要看到「历史已经回退」这个事实，而不是旧消息还挂着。
    void qc.invalidateQueries({ queryKey: queryKeys.messages(sessionId) })
    void qc.invalidateQueries({ queryKey: queryKeys.sessions })
    return send(content)
  }
}

/** 具体的失败要给出可执行的提示，而不是一句「请求失败」。 */
export function describeError(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 409) return '该会话已有正在执行的任务：可以「排队」或先停止当前任务'
    if (e.status === 404) {
      // 404 有多个来源（会话不存在 / 排队条目已被开始执行 / run 已消失）。
      // 无条件说「会话不存在」在「撤销一条已经被出队的排队任务」时是错的——
      // 那时会话好好的，只是那条排队任务已经开始跑了。后端文案更准，优先用它。
      const msg = e.message
      if (msg && !/^HTTP\s/.test(msg)) return msg
      return '会话或条目不存在（可能在别处被删除，或排队任务已开始执行）'
    }
    if (e.status === 413) {
      // 后端的 413 有两个来源：正文过大 与 图片总大小过大（`routes/chat.rs` 的
      // `validate_input` 两条分支）。旧文案无条件说「长文本请改用粘贴落盘」，
      // 对图片超限的场景完全误导——用户照做也解决不了。这里按后端的 error 文案分流。
      const msg = e.message
      if (/图片/.test(msg)) return `图片总大小超出限制：请移除部分图片或先裁剪（后端：${msg}）`
      return `内容过大：${msg}（长文本请改用粘贴落盘或 @引用文件）`
    }
    if (e.status === 504) {
      // 504 = 网关/上游超时（`routes/polish.rs` 把「超硬时限」单列成这一档）。
      // 这与「连不上后端」是**相反**的故障：连接一直好好的，是上游模型没在预算内回话。
      // 旧实现没有这一档，于是这类失败落到 transport 分支被说成「检查服务是否在运行」，
      // 用户去重启一个完全正常的服务。
      return e.message || '上游响应超时：模型太慢，可重试或换一个更快的模型'
    }
    if (e.kind === 'transport') {
      // 超时与被取消都是 transport，但语义差得远：
      // - 超时 = 连接建立了但对面没在期限内回话（后端卡住 / 上游慢）→ 可重试；
      // - aborted = 调用方主动取消（切会话 / 卸载）→ 不是错误，调用方按 code 静默。
      // 不加区分时两者都说「连不上后端：检查服务是否在运行」，而服务往往好好跑着——
      // 这句提示会把人送去查端口，而不是去重试或换模型。
      if (e.code === 'timeout') return '请求超时：服务在期限内没有响应（它可能正忙，或上游模型太慢）'
      if (e.code === 'aborted') return '请求已取消'
      return '连不上后端：检查服务是否在运行（左下角状态）'
    }
    return e.message
  }
  return e instanceof Error ? e.message : String(e)
}
