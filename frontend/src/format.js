// 展示格式化：token 数、缓存命中率、时长、JSON 解析。
//
// 从 App.jsx 抽出：这些是**纯函数**（无状态、无副作用），是「展示口径」的唯一定义点。
// 口径变动（如千分位、命中率取整规则）只应改这一处，避免顶栏与卡片各算一套。

/// Token 数紧凑格式：<1000 → "950"；<10k → "9.5k"；<10m → "150k"；≥10m → "8.1m"。
/// 与 octopus 顶栏展示口径一致，用于「输入总 / 输出总 / 当前上下文」四段。
export const fmtToken = (n) => {
  const v = Math.max(0, Number(n) || 0)
  if (v < 1000) return String(v)
  if (v < 10_000) return (v / 1000).toFixed(1).replace(/\.0$/, '') + 'k'
  if (v < 10_000_000) return (v / 1000).toFixed(v < 100_000 ? 1 : 0).replace(/\.0$/, '') + 'k'
  return (v / 1_000_000).toFixed(1).replace(/\.0$/, '') + 'm'
}

/// 缓存命中率（百分比文本）。入参为「全部输入」的构成三件套：
/// 命中(cache_read) / 实收(billed) / 新写(cache_write)。命中率 = 命中 / 三者之和。
/// 分母为 0（无任何输入）时返回 '—'，不谎报 0%。
export const cacheHitRate = (read, billed, write) => {
  const r = Math.max(0, Number(read) || 0)
  const total = r + Math.max(0, Number(billed) || 0) + Math.max(0, Number(write) || 0)
  if (total <= 0) return '—'
  const pct = (r / total) * 100
  // 整数优先（87%）；不足 1 位小数时保留 1 位（87.5%）
  return `${pct >= 10 || pct === 0 ? Math.round(pct) : pct.toFixed(1)}%`
}

/// 时长的紧凑展示（秒/分钟）。
/// **保持原有口径**：不足 1 秒也至少显示 `1s`，分钟形式为 `2m5s`。
export function fmtDuration(ms) {
  const s = Math.max(1, Math.round(ms / 1000))
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m${s % 60}s`
}

/// 宽容的 JSON 解析：失败返回 null（不抛）。
export function parseJson(s) {
  try { return JSON.parse(s) } catch { return null }
}
