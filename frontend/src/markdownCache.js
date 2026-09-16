// Markdown 渲染缓存：把 `text → sanitized HTML` 的映射按内容 memo 化。
//
// 为什么需要（实测确认的缺陷）：`App.jsx::Markdown` 曾把
// `DOMPurify.sanitize(marked.parse(text))` 直接写在函数体里。而 `App` 有 50+ 个 state，
// 流式期间打字机每 16ms 打一次 `setMessages`（TYPEWRITER_INTERVAL=16），且全树
// 无 React.memo —— 于是**每个已定稿的历史 Markdown 块在每个 tick 都被重新解析一遍**。
// 实测单个会话有 1760 个已定稿块，即每秒约 6 万次重复 `marked.parse` + `DOMPurify.sanitize`，
// WebView2 内存因此涨到 1.6GB。
//
// 正确性前提：渲染结果**只**取决于 `text`（marked 配置与 DOMPurify hook 在模块初始化时
// 已固定，运行期不再变化），因此按内容缓存是安全的。

/**
 * 有界 LRU 缓存。`Map` 的插入顺序即访问顺序：命中时删除再重插即完成「提升为最近使用」。
 *
 * 为什么必须有容量上限（而非无界 Map）：本进程是 7x24 长期运行的前端，
 * 一个会话的历史块数可达数千；无界缓存会随浏览时长单调增长。
 * 上限取 [MARKDOWN_CACHE_MAX]，够覆盖「当前会话全部块 + 另一会话的余量」。
 */
export class LruCache {
  /**
   * @param {number} max 容量上限（必须为正整数）
   */
  constructor(max) {
    if (!Number.isInteger(max) || max <= 0) {
      throw new Error(`LruCache 容量必须为正整数，收到 ${max}`)
    }
    this.max = max
    this.map = new Map()
  }

  get(key) {
    if (!this.map.has(key)) return undefined
    const v = this.map.get(key)
    // 提升为最近使用：Map 保序，重插即移到末尾
    this.map.delete(key)
    this.map.set(key, v)
    return v
  }

  set(key, value) {
    if (this.map.has(key)) this.map.delete(key)
    this.map.set(key, value)
    // 超出上限：驱逐最早使用的一条
    while (this.map.size > this.max) {
      const oldest = this.map.keys().next().value
      this.map.delete(oldest)
    }
    return value
  }

  get size() {
    return this.map.size
  }
}

/// 缓存容量。取值依据：单会话实测 1760 个已定稿 Markdown 块，加上切换会话时的余量，
/// 4096 可覆盖两个长会话而不驱逐反复访问的块；单条为 HTML 字符串（已 sanitize 的片段，
/// 通常远小于原文），总驻留量可控。
export const MARKDOWN_CACHE_MAX = 4096

/// `text → 已 sanitize 的 HTML` 缓存。键为原文（字符串），值为渲染结果。
export const markdownCache = new LruCache(MARKDOWN_CACHE_MAX)

/**
 * 按内容缓存的 Markdown 渲染。
 *
 * 空文本返回空串（调用方据此跳过 DOM 写入，与旧实现 `if (!text) return null` 等价）。
 * 缓存命中时不调用 `render`，因此昂贵的 `marked.parse` + `DOMPurify.sanitize` 只付一次。
 *
 * @param {string} text Markdown 原文（null/undefined 视为空）
 * @param {(t: string) => string} render 实际渲染函数（注入以便单测与解耦）
 * @returns {string} sanitize 后的 HTML
 */
export function renderMarkdownCached(text, render) {
  if (!text) return ''
  const key = String(text)
  const hit = markdownCache.get(key)
  if (hit !== undefined) return hit
  return markdownCache.set(key, render(key))
}

/**
 * 清空缓存。仅用于测试与「渲染配置发生变化」的场景
 * （配置变化后旧缓存失效，不清理会返回按旧配置渲染的结果）。
 */
export function clearMarkdownCache() {
  markdownCache.map.clear()
}
