import { useEffect } from 'react'
import { useQueryClient } from '@tanstack/react-query'

import { ApiError, api } from '@/api/client'
import type { LiveState } from '@/live/reduce'
import { signalRunEnd } from '@/live/runEnd'
import { queryKeys } from '@/state/query'
import { useLive } from '@/state/live'
import { useUnseen } from '@/state/unseen'
import { isForeground } from '@/state/visibility'
import { playDoneCue } from '@/live/runCue'
import type { SessionRow } from '@/api/types'

/**
 * 这条会话是不是**子代理**。
 *
 * 判据只认服务端字段 `parent_session_id`（与侧桏 / 运行块同一口径）：前端猜不出来，
 * 也不应该猜。
 *
 * 为何收尾路径必须问这一句（2026-12-08 用户实测反馈「子代理完成一次响一次」）：
 * 子代理是为**别的会话**干活的，它们跑完的结果由父会话自己消化，用户不需要过来。
 * 一次任务派 3 个子代理就响 3 次，听起来像「自己的活已经干完了三次」。
 * 桌面通知同理（同一个判据）：它也是叫人过来的。
 *
 * 未找到该会话（刚创建、列表还没回来）→ 按**顶层**处理（宁可多响一次，
 * 不能因为一个缓存缺失就让用户错过真正的完成）。
 */
export function isSubagentSession(list: SessionRow[] | undefined, sessionId: string): boolean {
  const row = list?.find((s) => s.id === sessionId)
  return Boolean(row?.parent_session_id)
}

/**
 * 这一回合的正文**真的进了库**吗。
 *
 * 判据只认后端声明（`block_persisted` → `persisted[blockId]`），不猜正文：终态正文落库失败时
 * `run_loop` 只记一条 `warn!` 且**不发**这个声明，而 `Done{text}` 仍带着全文——这一刻 live 里
 * 那份是**唯一副本**。旧实现只判「重拉没有 error」，于是落库失败时照样摘掉 live：用户正在读的
 * 答案当场消失，F5 也拿不回来（库里本来就没有）。
 *
 * 没有正文块（纯工具轮 / 空回答）时返回 true——那种回合本来就没有需要保留的内容。
 */
export function answerLanded(live: LiveState): boolean {
  const texts = live.blocks.filter((b) => b.kind === 'text')
  const last = texts[texts.length - 1]
  if (!last || !last.text) return true
  return live.persisted[last.id] !== undefined
}

/**
 * 终态收尾：**只失效、不造假**，等权威重拉完成后再清 live。
 *
 * 三条纪律（都是事故换来的）：
 * - **只用终态**。流式期写缓存 → 失败会毒化历史（I2）。这里只在 `status` 进入
 *   `done|cancelled|error` 后动作。
 * - **只清自己那一份**（owner 匹配）。后台另一个会话的 run 不能被顺手清掉。
 * - **不往消息缓存里写任何本地构造的行**（2026-11-25 改）。此前这里会造一条负数 id 的
 *   assistant 占位行、用 `new Date()` 编一个 `created_at`，只为盖住「终态到重拉之间」
 *   那一瞬。问题是它让前端成了服务端事实的第二个作者：这条行没有 DB 里的 `render` 声明、
 *   没有真实 id 与时间，一旦那次重拉失败（离线、服务重启、请求被 abort），它就会一直
 *   留在缓存里冒充历史——刷新后又消失，用户看到的是「刚说的话不见了」。
 *   现在改为**等重拉落地再清 live**：中间那一瞬由 live 自己继续显示正文，它是本回合的
 *   真实流式来源，不需要伪造一条历史。
 */
export function useFinalize(sessionId: string | null, runId: string | null) {  const qc = useQueryClient()
  const live = useLive((s) => s.live)
  const owner = useLive((s) => s.owner)
  const end = useLive((s) => s.end)

  useEffect(() => {
    if (!sessionId || !runId || !live) return
    if (owner !== `${sessionId}:${runId}`) return
    const terminal = live.status === 'done' || live.status === 'cancelled' || live.status === 'error'
    if (!terminal) return
    /**
     * 1) 让服务端权威数据重拉，**成功落地之后**才清 live。
     *
     * 为什么必须等：终态之后服务端把重型事件裁成一条 outcome 摘要，界面上这一回合的正文
     * 此后只可能来自 `messages` 表。旧实现先 `end()` 再重拉，那一次请求还没回来时 live
     * 已经清空、正文凭空消失一瞬——它为此伪造了一条负数 id 的占位行盖住这一瞬，
     * 而那正是「客户端替服务端作证」的入口。现在顺序改成
     * 「权威数据到位 → 才摘流式副本」，中间不需要任何本地历史。
     *
     * 失败时**保留 live**：一次重拉失败（离线 / 服务重启 / 请求被 abort）不该把用户刚看到
     * 的正文抹成空白。live 里是本回合真实的流式内容，留着只是多显示一会儿；
     * `state/resync.ts` 在回到前台时会再拉一次，那时会自然接上。
     */
    void (async () => {
      let landed = false
      try {
        await qc.refetchQueries({ queryKey: queryKeys.messages(sessionId) })
        // `refetchQueries` 默认不抛错：失败只体现在 query 的 error 状态上，必须自己看。
        // 不查这一下会在「重拉失败」时照样清 live —— 那正是本函数要避免的空白。
        landed =
          qc.getQueryState(queryKeys.messages(sessionId))?.error == null &&
          answerLanded(live)
      } catch {
        landed = false
      }
      if (!landed) return
      const cur = useLive.getState()
      if (cur.owner === `${sessionId}:${runId}`) end()
    })()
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
    // 子代理完成不惊动用户（音效与桌面通知共用这一条判据）。
    const subagent = isSubagentSession(
      qc.getQueryData<SessionRow[]>(queryKeys.sessions),
      sessionId,
    )
    const foreground = isForeground()
    // 通知的终态与标题都是**服务端事实**：这里只交出 `runId`，由服务端自己从库里读
    // 「这条 run 到底成了什么」「会话叫什么」。前端缓存里的标题随时可能过期（多标签页
    // 刚改过名、轮询还没回来），照抄它等于替服务端作证。
    const current = (() => {
      const s = useLive.getState()
      return s.live === null || s.live.runId === runId
    })()
    if (current && !goalContinues && !subagent) {
      playDoneCue(runId)
      signalRunEnd({
        sessionId,
        runId,
        foreground,
        bump: () => useUnseen.getState().bump(sessionId),
      })
    }
    // live 的清理由上面那次重拉的 `.then` 负责（顺序：权威数据到位 → 摘流式副本）。
  }, [sessionId, runId, live, owner, qc, end])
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
    // **目标与待办必须跟着失效**：回退事务会把 `session_goals` / `session_todos` 一并删掉
    // （`Db::truncate_from_message`：回退后那些轮次已不在历史里）。只失效消息时，目标条
    // 会继续显示一个服务端已经删掉的目标——`useGoal` 只在 `status === 'active'` 时轮询，
    // 非 active 的目标**不会自愈**，用户点「恢复」才撞上「No paused goal」。
    // 目标条是服务端事实的读视图，副本必须能被重拉覆盖（`.coder/rules/服务器权威.md`）。
    void qc.invalidateQueries({ queryKey: queryKeys.goal(sessionId) })
    void qc.invalidateQueries({ queryKey: queryKeys.todos(sessionId) })
    return send(content)
  }
}

/** 具体的失败要给出可执行的提示，而不是一句「请求失败」。 */
export function describeError(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 409) {
      // 409 起码有三个来源：提交新任务时会话已有活跃轮次、往 run 里补入时该 run 已经收尾、
      // 回退历史时有任务在跑。旧实现一律说「该会话已有正在执行的任务」，在后两种场景里
      // 正好说反——用户会去停一个不存在的任务（2026-12：队友插话遇到刚收尾时看到的便是这句）。
      // 后端每一处 409 都带了具体原因，与 404 / 413 同一取向：优先用它。
      const msg = e.message
      if (msg && !/^HTTP\s/.test(msg)) return msg
      return '该会话已有正在执行的任务：可以「排队」或先停止当前任务'
    }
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
