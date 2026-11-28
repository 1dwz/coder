import { fmtContextPercent, fmtContextUsage, fmtPermille, fmtToken } from '@/text/format'
import { useSessionTokens } from '@/state/query'

/**
 * 底栏 token 统计（输入 / 输出 / 缓存命中率 / 上下文占用）。
 *
 * 三条口径：
 * 1. 顶层 `prompt_tokens` / `completion_tokens` 就是本会话合计，直接使用；
 * 2. `cache_hit_permille` 是千分比整数，必须经 `fmtPermille`；
 * 3. 读不到数据时什么都不显示——「读不到」不是 0。
 */
export function TokenStats({ sessionId }: { sessionId: string }) {
  const { data } = useSessionTokens(sessionId)
  if (!data) return null
  const ctxUsage = fmtContextUsage(data.current_prompt_tokens, data.context_window)
  const ctxPct = fmtContextPercent(data.current_prompt_tokens, data.context_window)
  return (
    <span
      className="app__mono app__tokens"
      title={
        `输入 ${data.prompt_tokens} / 输出 ${data.completion_tokens}\n` +
        `缓存命中率 ${fmtPermille(data.cache_hit_permille)}（命中 ${data.cache_read_tokens}，` +
        `实收 ${data.prompt_tokens_billed}，新写 ${data.cache_write_tokens}）\n` +
        (ctxUsage
          ? `上下文占用 ${data.current_prompt_tokens} / ${data.context_window}（${ctxPct}）`
          : '上下文占用：当前模型未配置窗口大小')
      }
    >
      ↑{fmtToken(data.prompt_tokens)} ↓{fmtToken(data.completion_tokens)}
      {ctxUsage ? ` · 上下文 ${ctxUsage} (${ctxPct})` : ''}
      {data.cache_hit_permille > 0 ? ` · 缓存 ${fmtPermille(data.cache_hit_permille)}` : ''}
    </span>
  )
}
