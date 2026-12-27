/** 实时计时：从服务端下发的起点（Unix 毫秒）起跳，给进行中的卡片显示已进行时间。 */
import { useEffect, useState } from 'react'
import { fmtDuration } from '../../text/fmt'

/** 读数写法：1 分钟内一位小数（与卡片完成后的 `3.2s` 同一写法），更长交给 `fmtDuration`。 */
export function formatElapsed(ms: number): string {
  const v = Number.isFinite(ms) && ms > 0 ? ms : 0
  return v < 60_000 ? `${(v / 1000).toFixed(1)}s` : fmtDuration(v)
}

/**
 * `sinceMs` 必须来自服务端（`block_start.data.started_at_ms` / 工具结果里的 `duration_ms`）：
 * 起点缺省时调用方不渲染本组件——拿「组件挂载时刻」冒充起点，F5 后会显示成刚开始。
 */
export function Elapsed({ sinceMs }: { sinceMs: number }) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 100)
    return () => window.clearInterval(t)
  }, [])
  // 跨机时钟偏差可能让差值短暂为负：截到 0，不显示 `-0.3s`。
  const ms = Math.max(0, now - sinceMs)
  return (
    <span className="elapsed" title="已进行时间">
      {formatElapsed(ms)}
    </span>
  )
}
