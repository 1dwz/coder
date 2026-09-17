// 模糊匹配高亮的展示组件（纯函数逻辑见 `fuzzy.js`）。

import { fuzzyMatch } from './fuzzy.js'

export { fuzzyMatch }

/// 按命中下标加粗渲染，用于补全候选里的模糊匹配高亮。
export function Fuzzy({ text, idx }) {
  if (!idx || !idx.length) return <>{text}</>
  const set = new Set(idx)
  return <>{[...text].map((c, i) => (set.has(i) ? <b key={i}>{c}</b> : c))}</>
}