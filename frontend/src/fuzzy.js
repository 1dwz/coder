// 模糊匹配（纯函数）：query 是 text 的子序列即命中（如 "fs" → "find-skills"）。
//
// 与展示组件 `Fuzzy` 分开成 .js / .jsx 两个文件：纯函数必须可在 Node 里直接 import
// 做单测（Node 无法加载 .jsx），而组件不是。

/// query 是 text 的子序列即命中。
/// 返回 { score, idx }（score 越大越靠前，idx 为命中字符下标供高亮），不命中返回 null。
export function fuzzyMatch(query, text) {
  if (!query) return { score: 0, idx: [] }
  const t = text.toLowerCase()
  let ti = 0, score = 0, prev = -2
  const idx = []
  for (const qc of query.toLowerCase()) {
    const found = t.indexOf(qc, ti)
    if (found < 0) return null
    idx.push(found)
    score += 10
    if (found === prev + 1) score += 6                       // 连续命中
    if (found === 0 || /[\s\-_./]/.test(t[found - 1] || '')) score += 4 // 词首命中
    prev = found
    ti = found + 1
  }
  score -= (t.length - query.length) * 0.05                  // 同分时越短越靠前
  return { score, idx }
}