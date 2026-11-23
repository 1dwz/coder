import { useMutation, useQueryClient } from '@tanstack/react-query'

import { api } from '@/api/client'
import type { AskSubmission } from '@/api/types'
import { queryKeys } from '@/state/query'

/**
 * 回答 `ask_user_question`。
 *
 * 与其它写操作不同，这里**不失效 messages**：阻塞中的工具一被唤醒，后续
 * `tool_result` 会经 SSE 正常推下来（同一轮还在跑），此时重拉消息列表反而会
 * 与流式期渲染打架。只失效会话列表（`active_run` 可能变化）。
 */
export function useAnswerAsk(sessionId: string | null) {
  const qc = useQueryClient()
  return useMutation({
    mutationFn: (v: { runId: string; callId: string } & AskSubmission) =>
      api.answerRun(v.runId, {
        call_id: v.callId,
        cancelled: v.cancelled,
        note: v.note,
        answers: v.answers,
      }),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: queryKeys.sessions })
      // 不失效 messages：见上面的注释。
      void sessionId
    },
  })
}
