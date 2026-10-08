// finish_task 结论卡：把模型输出的 HTML 收敛成一张「安全 + 与主题一致」的卡。
//
// 为什么需要本模块（而不是把 summary 直接丢给现有 Markdown 渲染）：
//
// 1. summary 现在是 **HTML**（不是 Markdown）。现有管线 `marked.parse` → `DOMPurify.sanitize`
//    会**保留**内联 `style`——实测（2026-10-08，真实 Chromium 里的 marked 18 + DOMPurify 3.4.15）
//    连 `position:fixed;inset:0;z-index:99999;background:#fff` 都原样留下，模型写错一个属性
//    就能把整页盖住、且刷新后依然如此。结论卡是**唯一由模型直接产出 HTML** 的地方，
//    因此需要一道本地收口：剥掉会脱离卡片布局的声明，其余原样保留。
//    （`<style>` / `<script>` / `<link>` / `onerror` / `javascript:` 由 DOMPurify 自己拦，
//     本模块不重复实现那部分。）
//
// 2. 类名词表要三方一致：后端 `crates/app/src/finish.rs` 的 description（模型看到的唯一说明）、
//    本模块的清单、`styles.css` 里的实际定义。任何两方漂移都会让模型写出一堆没有样式的
//    类名（界面不会报错，只是「看起来没生效」）。`finishCard.test.mjs` 用机械断言钉住三者。
//
// 纯函数与 DOM 遍历分开：`stripUnsafeStyleProps` 是纯字符串函数，可在 node 下直接单测；
// `sanitizeConclusionRoot` 只做一次 DOM 遍历，由 `markdown.jsx::MarkdownBody` 的 effect 调用。

import { parseJson } from './format.js'

/// 结论卡的**预定义类名词表**（前端侧清单）。
///
/// 与 `styles.css` 的 `.conclusion-body .fcon-*`、`finish.rs` description 里的列举三方一致。
/// 命名统一带 `fcon-` 前缀：模型偶尔会写出 `tool-row` / `kv` 这类**应用自身的类名**，
/// 加前缀能让结论卡内的词汇与界面样式互不干扰。
export const CONCLUSION_CLASS_NAMES = [
  'fcon-section',
  'fcon-h',
  'fcon-kpis',
  'fcon-kpi',
  'fcon-kpi-v',
  'fcon-kpi-k',
  'fcon-badge',
  'fcon-note',
  'fcon-list',
  'fcon-li',
  'fcon-file',
  'fcon-grid',
  'fcon-mono',
  'fcon-ok',
  'fcon-warn',
  'fcon-err',
]

/// 会脱离卡片布局（或盖住界面）的 CSS 属性——结论卡里一律剥掉。
///
/// 判据是「写错时用户会看不到别的东西 / 卡片的边界被破坏」，不是「危险」：
/// `position:fixed|absolute|sticky` 配 `inset`/`top`…/`z-index` 能把结论卡变成全屏遮罩；
/// `float`/`clear` 会破坏卡片内的文本流；`transform`/`animation`/`transition`/`filter`/
/// `mix-blend-mode` 能造成位移与视觉遮盖。它们对「把结论讲清楚」没有价值。
export const UNSAFE_STYLE_PROPS = [
  'position',
  'inset',
  'inset-block',
  'inset-inline',
  'top',
  'right',
  'bottom',
  'left',
  'z-index',
  'float',
  'clear',
  'transform',
  'translate',
  'rotate',
  'scale',
  'animation',
  'animation-name',
  'transition',
  'filter',
  'backdrop-filter',
  'mix-blend-mode',
  'clip-path',
  'contain',
  'will-change',
]

/// 判定一段 HTML 是否**被截断**（标签不闭合）。
///
/// 为什么需要（2026-10-08 实测）：后端的 `finish.rs::MAX_SUMMARY_CHARS` 按**字符**截断，
/// 截断后 HTML 的末尾标签全都不闭合。浏览器解析不闭合的 HTML 时会**吞掉**尾部整块
/// （未闭合的 `<div>` 会把它后面的所有内容都变成自己的子节点，而后面的内容本来就没了），
/// 用户看到的就是「结论卡只渲染了一半」，界面上没有任何报错。
///
/// 判据刻意保守：只数**标签栈**能否配平，不做完整 HTML 解析。
/// - 忽略自闭合（`<br/>`）与 void 元素（`<br> <img> <hr> <input> <meta> <link>`）；
/// - 忽略注释与 DOCTYPE；
/// - 忽略 `<pre>`/`<code>` 里的尖括号内容（那里的 `<` 只是文本）。
/// 任何一处不配平即判定为「被截断」，组件据此显示显式提示而不是静默少一块。
///
/// @param {string} html 待检查的 HTML 片段
/// @returns {boolean} true = 标签未配平（截断或模型写坏了）
export function isTruncatedHtml(html) {
  const raw = String(html ?? '')
  if (!raw.trim()) return false
  // 去掉注释与 doctype，避免其中的标签干扰计数
  const src = raw.replace(/<!--[\s\S]*?-->/g, '').replace(/<![^>]*>/g, '')
  const VOID = new Set(['br', 'img', 'hr', 'input', 'meta', 'link', 'source', 'area', 'base', 'col', 'embed', 'param', 'track', 'wbr'])
  const stack = []
  const re = /<(\/?)([a-zA-Z][\w:-]*)((?:"[^"]*"|'[^']*'|[^>"'])*)>/g
  let m
  while ((m = re.exec(src)) !== null) {
    const closing = m[1] === '/'
    const name = m[2].toLowerCase()
    if (VOID.has(name)) continue
    if (m[3] && /\/\s*$/.test(m[3])) continue          // 自闭合 `<div />`
    if (!closing) { stack.push(name); continue }
    // 闭合标签：应当与栈顶同名；不同名说明结构错乱，也按「不完整」处理
    if (stack.length === 0 || stack[stack.length - 1] !== name) return true
    stack.pop()
  }
  return stack.length > 0
}

/// 剥掉「整段被一个代码围栏包住」的外壳。
///
/// 为什么需要：实测模型常把该写成 HTML 的结论包进 ```html … ```（那是 Markdown 心智习惯），
/// 而围栏在 Markdown 管线里会渲染成**代码块**——用户看到一整块不能被浏览器解析的源码，
/// 恰好与「观感更好」相反。只在一个围栏包住全部内容时剥离，避免误伤正文里本就有的代码块。
///
/// @param {string} text 原始 summary
/// @returns {string} 剥壳后的文本（未命中时原样返回）
export function unwrapCodeFence(text) {
  const raw = String(text ?? '')
  const m = /^\s*```[a-zA-Z]*[ \t]*\r?\n([\s\S]*?)\r?\n?```\s*$/.exec(raw)
  return m ? m[1] : raw
}

/// 判定一次 `finish_task` 调用是否**成功结束**（工具结果 `ok:true` 且 `finished:true`）。
///
/// 判据必须与后端一致（`crates/app/src/agent/mod.rs::last_finish_summary`）：那里同样要求
/// 两个字段同时为真才认作「显式结束」。前端若只认 `ok`，参数校验失败（`ok:false`）时
/// 会渲染一张空结论卡，把一次**没有收尾**的调用装成结论。
///
/// 结果文本由 `persist_tool_results` 做 `to_string_pretty`，解析必须吃得下带换行的 JSON；
/// 解析不出来（旧记录/被截断）一律按「非成功」处理，回落普通工具行。
///
/// @param {string|object|null|undefined} result 工具结果（JSON 文本或对象）
/// @returns {boolean}
export function isSuccessfulFinish(result) {
  const v = typeof result === 'string' ? parseJson(result) : result
  if (!v || typeof v !== 'object') return false
  return v.ok === true && v.finished === true
}

/**
 * 在**流式期**的 UI blocks 里找出「应折叠为过程叙述」的正文块下标集合。
 *
 * 为什么流式路径也要这一份：本轮的实时渲染走 `blocks`（`App.jsx` 在 `busy` 时切到它），
 * 而刷新/终态后走 `messages`。两条路径若只折叠一条，就会出现本仓最忌讳的
 * 「实时看到的与刷新后不一致」——用户会以为折叠是刷新才生效的随机行为。
 *
 * 判据必须与 `messageDecorate.js::findProcessTextIndexes` **逐条对齐**（同一套边界）：
 * 从每个成功的 `finish_task` 往回走，收下有正文的文本块，途中标记 `crossedTool`；
 * 跨过工具块之后遇到的正文属于更早的过程，停。
 *
 * @param {Array} blocks 本轮全量 UI blocks
 * @returns {Set<number>} 需要折叠的文本块下标集合（空集合 = 无）
 */
export function findCollapsibleLiveTextIndexes(blocks) {
  const out = new Set()
  if (!Array.isArray(blocks)) return out
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i]
    if (b?.type !== 'tool' || b.data?.tool !== 'finish_task') continue
    // 结果可能是字符串（`persist_tool_results` 已序列化）或对象（子代理进度块）——两种都吃。
    if (!isSuccessfulFinish(b.data?.result)) continue
    // `crossedTool` 与 DB 路径同义：途中跨过工具块后，再往前的文本属于更早的过程。
    let crossedTool = false
    for (let j = i - 1; j >= 0; j--) {
      const p = blocks[j]
      if (p?.type === 'tool' || p?.type === 'subagent') { crossedTool = true; continue }
      if (p?.type !== 'text') break                                // 其它形态：边界，停
      if (crossedTool) break                                       // 隔着工具块 → 更早的过程
      if (!(p.data?.content || '').trim()) continue                // 空正文块：继续往前
      out.add(j)
    }
  }
  return out
}

/// 逐条过滤内联样式：保留允许的声明、丢掉会脱离布局的声明，并去掉 `!important`
/// （模型加它只会跟卡片自身的样式打架，且内联样式本来就优先于样式表）。
///
/// 刻意**不做 CSS 值层面的解析**：值原样保留，只按属性名丢弃整条声明。这样既不需要
/// 完整 CSS 语法（那要引入解析器），也不存在「把某个值改写成更危险的东西」的可能。
/// 声明切分按首个 `:`——`background:url(http://…)` 这类含 `:` 的值因此不会被切坏。
///
/// @param {string} styleText 原始 `style` 属性值
/// @returns {string} 过滤后的 `style` 值（可能为空串，调用方据此移除属性）
export function stripUnsafeStyleProps(styleText) {
  const raw = String(styleText ?? '')
  if (!raw) return ''
  const banned = new Set(UNSAFE_STYLE_PROPS)
  const kept = []
  for (const decl of raw.split(';')) {
    const text = decl.trim()
    if (!text) continue
    const at = text.indexOf(':')
    if (at <= 0) continue                       // 不是 `属性:值` 形态 → 丢掉
    const prop = text.slice(0, at).trim().toLowerCase()
    const value = text.slice(at + 1).replace(/!\s*important\s*$/i, '').trim()
    if (!prop || !value) continue
    if (banned.has(prop)) continue
    kept.push(`${prop}: ${value}`)
  }
  return kept.join('; ')
}

/// 就地收口一棵结论卡 DOM 子树：过滤所有 `[style]` 元素的非法声明。
///
/// 只读+改写属性，不增删节点，因此不会破坏 React 的 DOM 复用（`MarkdownBody` 只写
/// `dangerouslySetInnerHTML`，其子树不参与 React diff）。
///
/// @param {ParentNode} root 结论卡正文的容器元素
/// @returns {number} 被改写的元素个数（0 表示模型的 HTML 本就合规）
export function sanitizeConclusionRoot(root) {
  if (!root || typeof root.querySelectorAll !== 'function') return 0
  let changed = 0
  for (const el of root.querySelectorAll('[style]')) {
    const before = el.getAttribute('style') || ''
    const after = stripUnsafeStyleProps(before)
    if (after === before) continue
    if (after) el.setAttribute('style', after)
    else el.removeAttribute('style')
    changed++
  }
  return changed
}
