// 流式正文组件：用**增量 markdown** 消除闪屏。
//
// 为什么必须单独有一个组件（而不是在 AssistantBody 里写 if/else）：
// 流式态与定稿态曾走**两条完全不同的渲染路径**（纯文本 div vs markdown HTML 树），
// 于是终态切换时整块 DOM 被卸载重建 → 肉眼可见一次大闪烁（行高/字体/间距同时跳变）。
// 本组件让流式期间就**走 markdown 路径**，并把已经确定的前缀**冻结**：
// 冻结部分的 html 与 DOM 引用都稳定，每帧只有尾块重渲染。终态时尾块被补完，
// DOM 前缀原样复用 → 无重建、无闪屏。
//
// 与 `Markdown`（定稿态）的分工：定稿态内容不再变化，用整段缓存
// （`renderMarkdownCached`）命中率最高；流式态内容逐帧变化，整段缓存必然全部 miss，
// 因此只能按块渲染。两条路径共用同一套 `marked` 配置（同一模块副作用）与
// `MarkdownBody`（代码块/表格包装、复制按钮、锚点跳转），确保终态外观完全一致——
// 这是「切换瞬间不跳变」的前提。

import React, { useMemo } from 'react'
import { marked } from 'marked'
import DOMPurify from 'dompurify'
import { MarkdownBody } from './markdown.jsx'
import { renderStreamBlocks } from './streamMarkdown.js'

/// 冻结块：`html` 引用稳定（相同文本 → 相同字符串 → memo 跳过），因此**永不重渲染**。
/// 这是「块多了以后不再卡」的关键：长回复里前 N-1 个块只付一次解析成本。
const FrozenBlock = React.memo(function FrozenBlock({ html }) {
  return <MarkdownBody html={html} />
})

/// 尾块：内容持续增长，每帧都要重渲染；但它输出的**节点数量稳定**，
/// 浏览器只需重排变化的那几个节点，不会整段抖动。
const GrowingBlock = React.memo(function GrowingBlock({ html }) {
  return <MarkdownBody html={html} />
})

/**
 * 流式正文。
 *
 * @param {{ text: string }} props `text` 为流式期间累计的正文（调用方已剥除开头换行）。
 */
export const StreamBody = React.memo(function StreamBody({ text }) {
  // 未闭合围栏内的内容以原样纯文本呈现（`raw`）：它的形态会随围栏闭合而整体改为
  // 代码块，这段过渡期直出 `<pre>`，避免「一会儿段落一会儿代码块」的反复重建。
  const blocks = useMemo(
    () => renderStreamBlocks(text, (t) => DOMPurify.sanitize(marked.parse(t))),
    [text],
  )
  return (
    <div className="assistant-body assistant-body-streaming">
      {blocks.map((b) => (
        b.html != null
          ? (b.closed
            ? <FrozenBlock key={b.key} html={b.html} />
            : <GrowingBlock key={b.key} html={b.html} />)
          : <pre key={b.key} className="stream-raw">{b.raw}</pre>
      ))}
    </div>
  )
})
