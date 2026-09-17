// 模糊匹配：query 是 text 的子序列即命中（如 "fs" → "find-skills"）。
//
// 从 App.jsx 抽出：纯函数 + 一个纯展示组件，供侧栏搜索与补全共用。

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

/// 按命中下标加粗渲染，用于补全候选里的模糊匹配高亮。
export function Fuzzy({ text, idx }) {
  if (!idx || !idx.length) return <>{text}</>
  const set = new Set(idx)
  return <>{[...text].map((c, i) => (set.has(i) ? <b key={i}>{c}</b> : c))}</>
}
