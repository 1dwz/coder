import type { ChatEvent, TerminalEvent } from '@/api/types'

/**
 * SSE 订阅（ADR-20：不改协议，前端负责游标）。
 *
 * 为什么手写而不用 `EventSource`：
 * 1. 需要带 `since` 与 `Last-Event-ID` 两种游标，并在重连时用**最后收到的 seq**（I4）；
 * 2. 需要在流结束后区分「正常收尾（收到终态）」与「断了（要重连）」——
 *    EventSource 会把两者都表现为 `onerror` + 自动重连，前端拿不到终态；
 * 3. 需要 `AbortController` 取消（切会话必须真的断流，否则后台会一直重连旧 run）。
 *
 * 服务端格式（`routes/runs.rs`）：`id: <seq>` + `data: <json>`；没有 `event:` 名，
 * JSON 里的 `type` 字段就是事件类型。终态还会合成一条 `{type:'outcome',...}`。
 */

type SseHandlers = {
  /** 解析成功的一条事件（含合成的终态 outcome） */
  onEvent: (ev: ChatEvent | TerminalEvent, seq: number | null) => void
  /** 流结束。`reason='terminal'` 表示收到了终态事件；`'eof'` 是服务端正常关闭；`'error'` 是连接失败 */
  onEnd?: (reason: 'terminal' | 'eof' | 'error', detail?: string) => void
  /** 可以重连的失败（网络/5xx）。调用方决定退避与是否放弃 */
  onRetryable?: (detail: string) => void
}

type SubscribeOpts = SseHandlers & {
  runId: string
  /** 从哪个 seq 之后开始（0 = 从头重放） */
  since?: number
  signal: AbortSignal
  /** 解析失败的帧数上限：超过即判定「协议变了」，不要无限重连 */
  maxParseErrors?: number
}

/** 把一条 SSE 帧的 data 解析成事件；坏 JSON 返回 null（由调用方计数）。 */
export function parseFrame(data: string): ChatEvent | TerminalEvent | null {
  try {
    const v = JSON.parse(data) as unknown
    if (!v || typeof v !== 'object') return null
    return v as ChatEvent | TerminalEvent
  } catch {
    return null
  }
}

/**
 * 该事件是否是终态（收到它就不该再重连）。
 *
 * **必须认 `terminal: true`**：服务端的三条自终止错误帧（run 不存在 / 查询失败 /
 * 重放失败）用 `{type:'error', terminal:true}` 表达终态（见 `event.rs::stream_error_payload`）。
 * 只认 `done/cancelled/outcome` 时，前端会把服务端正常关闭当成可重连断线而反复重订阅，
 * 输入框一直显示「执行中」——与后端注释写明的契约不一致（2026-11-27 对账发现）。
 */
export function isTerminalEvent(ev: ChatEvent | TerminalEvent): boolean {
  const t = (ev as { type?: string }).type
  if (t === 'done' || t === 'cancelled' || t === 'outcome') return true
  return (ev as { terminal?: boolean }).terminal === true
}

/**
 * 订阅一个 run 的事件流。返回一个「停止」函数（幂等）。
 *
 * 注意：**不在这里做重连**。重连需要知道「当前 seq」与「是否终态」，那是 RunStream
 * 的职责；本函数只负责「连一次、逐帧回调、如实报告结束原因」。
 */
export function subscribeRun(opts: SubscribeOpts): () => void {
  const { runId, since = 0, signal, onEvent, onEnd, onRetryable } = opts
  const maxParseErrors = opts.maxParseErrors ?? 20
  const abort = new AbortController()
  const onOuterAbort = () => abort.abort()
  signal.addEventListener('abort', onOuterAbort, { once: true })

  void (async () => {
    let parseErrors = 0
    try {
      const resp = await fetch(`/api/runs/${encodeURIComponent(runId)}/events?since=${since}`, {
        signal: abort.signal,
        headers: { Accept: 'text/event-stream' },
        credentials: 'same-origin',
      })
      if (!resp.ok || !resp.body) {
        // 404 = run 不存在；5xx = 服务端问题。两者都可重连（404 也不会自己好，
        // 由 RunStream 的重试上限兜住）。
        onRetryable?.(`SSE 连接失败：HTTP ${resp.status}`)
        onEnd?.('error', `HTTP ${resp.status}`)
        return
      }
      const reader = resp.body.getReader()
      const decoder = new TextDecoder()
      let buffer = ''
      let lastSeq: number | null = null
      let sawTerminal = false

      for (;;) {
        const { value, done } = await reader.read()
        if (done) break
        buffer += decoder.decode(value, { stream: true })
        // SSE 以空行分帧；\r\n 与 \n 都要认（Windows 端的服务端可能用 \r\n）
        const frames = buffer.split(/\r?\n\r?\n/)
        buffer = frames.pop() ?? ''
        for (const frame of frames) {
          let seq: number | null = null
          const dataLines: string[] = []
          for (const line of frame.split(/\r?\n/)) {
            if (line.startsWith('id:')) {
              const n = Number(line.slice(3).trim())
              if (Number.isFinite(n)) seq = n
            } else if (line.startsWith('data:')) {
              dataLines.push(line.slice(5).replace(/^ /, ''))
            }
            // `event:` / `retry:` / 注释行（`:` 开头）按协议忽略
          }
          if (dataLines.length === 0) continue
          const ev = parseFrame(dataLines.join('\n'))
          if (!ev) {
            parseErrors += 1
            if (parseErrors > maxParseErrors) {
              onEnd?.('error', 'SSE 帧解析连续失败（协议可能变了）')
              abort.abort()
              return
            }
            continue
          }
          if (seq !== null) lastSeq = seq
          onEvent(ev, seq)
          if (isTerminalEvent(ev)) sawTerminal = true
        }
      }

      // 流自然结束：收到过终态就是正常收尾；否则是服务端在任务未终态时关闭（要重连）。
      if (sawTerminal) onEnd?.('terminal')
      else onEnd?.('eof', lastSeq === null ? '无事件' : `停在 seq=${lastSeq}`)
    } catch (e) {
      if (abort.signal.aborted) return // 主动取消：不报告、不重连
      const msg = e instanceof Error ? e.message : String(e)
      onRetryable?.(msg)
      onEnd?.('error', msg)
    } finally {
      signal.removeEventListener('abort', onOuterAbort)
    }
  })()

  return () => {
    abort.abort()
    signal.removeEventListener('abort', onOuterAbort)
  }
}
