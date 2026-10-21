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
import { GOAL_TOOL } from './goalCard.js'

/// **结论卡工具表**：哪些工具的成功调用会渲染成一张结论卡，以及该卡正文住在结果的哪个字段。
///
/// 为什么必须是一张表（真实缺陷，见 `messageDecorate.js` 的「结论回声」）：`finish_task` 与
/// `finish_goal` 都会在收尾时把卡正文（`summary` / `report`）**另行落库成一条 assistant 消息**
/// （后端 `agent::persist_finish_summary`），前端因此会「卡片一遍 + 正文气泡一遍」。收敛判据
/// 必须对两个工具同源——只认 `finish_task` 时，`finish_goal` 的报告会被重复渲染（实测：
/// 一次目标收尾的 7538 字报告在 DOM 里出现两遍，卡一次、气泡一次）。
///
/// 「卡片正文住在哪个字段」是工具契约的一部分（后端 `finish.rs::summary` /
/// `goal::execute_finish` 的 `report`），因此这张表就是前端侧的唯一取值处：判据、渲染、
/// 测试三处都从这里取，不得各写一份 `tool_name === 'finish_task'`。
export const CONCLUSION_TOOLS = {
  finish_task: 'summary',
  [GOAL_TOOL]: 'report',
}

/// 该工具名是否为「结论卡工具」（成功时渲染成卡片、且卡正文会被另行落库）。
export function isConclusionTool(toolName) {
  return Object.prototype.hasOwnProperty.call(CONCLUSION_TOOLS, toolName)
}

/// 取结论卡的**判等形态正文**：结果里的正文字段 → `unwrapCodeFence` 剥壳 → `trim`。
///
/// 返回空串表示「没有可承载的正文」（工具名不符 / 结果不可解析 / 结果非成功 / 字段为空），
/// 调用方据此**一条都不藏**。剥壳与渲染侧同口径：结论卡渲染的就是剥壳后那一段，不做这层
/// 会让「模型把结论包进 ```html 围栏」的常见形态判等失败、回声漏藏。
///
/// @param {string} toolName 工具名
/// @param {string|object|null|undefined} result 工具结果（JSON 文本或对象）
/// @returns {string} 剥壳并 trim 后的正文（空串 = 无）
export function conclusionBodyOf(toolName, result) {
  const field = CONCLUSION_TOOLS[toolName]
  if (!field) return ''
  const v = typeof result === 'string' ? parseJson(result) : result
  if (!v || typeof v !== 'object') return ''
  const raw = typeof v[field] === 'string' ? v[field] : ''
  return unwrapCodeFence(raw).trim()
}

/// 取结论卡结果的**真截断标记**：后端是否真的砍掉了尾部内容。
///
/// 这是「已截断」这一事实的**唯一取值处**（与 `conclusionBodyOf` 并列）：
/// 后端 `finish::execute` / `goal::execute_finish` 在结果里带 `truncated`，
/// 前端不得按长度自己猜——那需要复制 `MAX_SUMMARY_CHARS`，而复制出的第二份实现
/// 正是 2026-10-21 那个误报的来源（3.4KB 的卡片被说成「超过后端长度上限」）。
///
/// 旧记录（本字段引入之前）没有这个键：按「未截断」处理。这是安全的一侧——
/// 旧记录的正文本来就完整，且标签不闭合的情形另有「标签未闭合」提示兜底。
///
/// @param {string|object|null|undefined} result 工具结果（JSON 文本或对象）
/// @returns {boolean} true = 后端确实截断过
export function truncatedOf(result) {
  const v = typeof result === 'string' ? parseJson(result) : result
  if (!v || typeof v !== 'object') return false
  return v.truncated === true
}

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

const VOID_ELEMENTS = new Set(['br', 'img', 'hr', 'input', 'meta', 'link', 'source', 'area', 'base', 'col', 'embed', 'param', 'track', 'wbr'])

/// **未闭合时必须报出来**的元素：它们的内容是纯文本（`<` 是字面量），
/// 因此一旦漏写结束标签，后续标签会被浏览器当成内容吞掉，**渲染结果完全不可信**。
///
/// 用途只有一个：阻止 HTML 的「隐式闭合容错」把它们弹掉（见 `isTruncatedHtml` 尾部注释）。
/// ⚠️ 不要试图用「把 `<pre>` 内容整段跳过」来除尘，那不必要：正文里的字面 `<`
/// （`<pre>a < b</pre>`）只要不是末尾那个（所以需要配平），就会被闭合标签一并弹掉。
const RAW_TEXT_ELEMENTS = new Set(['pre', 'code', 'script', 'style'])

/// 判断某个闭合标签应不应该被「跨过未闭合 raw-text 元素」这条保护拦下。
///
/// 为什么需要单独一个函数（2026-10-08 浏览器实测踩到的假阳性）：正文里**提及**这些标签名
/// 是高频写法——`<p>不要写 <style> / <script></p>`。`<style>` / `<script>` 会被当成开标签压栈，
/// 然后 `</p>` 的 `lastIndexOf('p')` 之后恰好坐着这两项，保护就把 `</p>` 也拦了 → 接着 `</div>`
/// 也拦 → 栈永远清不掉 → 一张**完全配平**的卡片被判「已截断」。
///
/// 区别在于被保护元素是否**真的开了块级内容**：
/// - `pre` / `code` 在正文里出现就是真的代码块（`<pre>x</pre>`），必须保护；
/// - `script` / `style` 若**没有**对应的闭合标签、且后面都是本行内的普通文字（只是被提及），
///   不保护。一句「不要写 `<style>` / `<script>`」里两个标签都在同一行文本中，没有跨行内容。
/// 判据取「本行内是否还有它自己的闭合标签」：有则说明是真元素（甚至可能就在本行
/// `<style>a{b:c}</style>`）；没有则只是被提及。
///
/// @param {string} src 待扫描的 HTML
/// @param {number} from 从哪个下标之后开始找（即被拦闭合标签同名项的后一位）
/// @param {string} name 被拦的那个 raw-text 元素名
/// @returns {boolean} true = 确实开了内容，应当拦下这个闭合标签
function rawTextBlocksClose(src, from, name) {
  if (name === 'pre' || name === 'code') return true
  // 看 `from` 起、本行结束之前有没有它自己的闭合标签；有则它是真元素（或真块级）
  const lineEnd = src.indexOf('\n', from)
  const seg = src.slice(from, lineEnd < 0 ? src.length : lineEnd)
  return new RegExp(`<\\/\\s*${name}\\s*>`, 'i').test(seg)
}

/// 判定一段 HTML 是否**被截断**（存在未闭合的开标签）。
///
/// 为什么需要（2026-10-08 实测）：后端的 `finish.rs::MAX_SUMMARY_CHARS` 按**字符**截断，
/// 截断后 HTML 的末尾标签不闭合。浏览器解析不闭合的 HTML 时会**吞掉**尾部整块，
/// 用户看到的就是「结论卡只渲染了一半」，界面上没有任何报错。
///
/// 判据：数**标签栈**，看还剩下哪些未闭合的开标签。
/// - 忽略自闭合（`<br/>`）与 void 元素（`<br> <img> <hr> <input> <meta> <link>`）；
/// - 忽略注释与 DOCTYPE；
/// - 闭合标签按 `lastIndexOf` 隐式闭合（`<li>`/`<p>`/`<td>` 省略结束标签是合法高频写法）；
/// - **不同名、又找不到同名项时忽略它**，不把「闭合标签对不上栈顶」当截断证据：
///   那张是**结构错乱**，与「被字符切一刀」是两回事，混为一谈会误报（旧实现这样做过）。
///
/// ⚠️ 正文里的字面尖括号（`Vec<String>`、`<pre>a < b</pre>`）**不需要特殊处理**：
/// 它们会被当成开标签压栈，随后被末尾那个合法闭合标签 `</p>` / `</pre>` 用
/// `lastIndexOf` 连同内层一并弹掉，净效应为零。2026-10-08 实测：专门为此写的
/// 「泛型过滤」与「raw-text 内容跳过」两条机制删掉后本函数全部用例行为不变，
/// 属于堆在堆上的无效复杂度，已删（反向对照做法：删掉机制 → 跑
/// `node frontend/src/finishCard.test.mjs`，当时仍全绿）。
///
/// @param {string} html 待检查的 HTML 片段
/// @returns {boolean} true = 存在未闭合的开标签
export function isTruncatedHtml(html) {
  const raw = String(html ?? '')
  if (!raw.trim()) return false
  // 去掉注释与 doctype，避免其中的标签干扰计数
  const src = raw.replace(/<!--[\s\S]*?-->/g, '').replace(/<![^>]*>/g, '')
  const stack = []
  // 用**非 sticky** 的 g 正则：`exec` 会从 `lastIndex` 向后搜索下一个标签，
  // 因此它返回 null 就确实是「后面没有标签了」。
  // ⚠️ 不能用 `y`（sticky）：sticky 要求匹配**恰好从 lastIndex 开始**，
  // 正文里夹着一个汉字/空格时（`用 </p>`）`exec` 直接返回 null，
  // 旧循环把这当成「扫描结束」并停在栈里 → 完整配平的卡片被判「已截断」。
  // 这是 2026-10-08 实测到的假阳性根因，已由 finishCard.test.mjs 的单测钉住。
  const re = /<(\/?)([a-zA-Z][\w:-]*)((?:"[^"]*"|'[^']*'|[^>"'])*)>/g
  let i = 0
  while (i < src.length) {
    re.lastIndex = i
    const m = re.exec(src)
    if (!m) {
      // 从 i 起再没有完整标签：末尾可能是半截标签（`<div class="x`）→ 有未闭合开标签
      const tail = src.slice(i)
      return stack.length > 0 || /<\/?[a-zA-Z]/.test(tail)
    }
    i = re.lastIndex
    const closing = m[1] === '/'
    const name = m[2].toLowerCase()
    if (VOID_ELEMENTS.has(name)) continue
    if (m[3] && /\/\s*$/.test(m[3])) continue          // 自闭合 `<div />`
    if (!closing) { stack.push(name); continue }
    // 闭合标签：按 `lastIndexOf` 弹出同名项及其之后的内层元素（HTML 的隐式闭合容错）——
    // `<li>` / `<p>` / `<td>` 省略结束标签是合法且高频的写法，严格按栈顶配对会把这类正常卡片误报。
    //
    // 但** raw-text 元素不得被隐式闭合吃掉**：`<div><pre>a < b</div>`（`</pre>` 漏写）里，
    // `[div, pre]` 用 `lastIndexOf('div') = 0` 会把 `pre` 一并弹掉 → 误判为正常。
    // 遇到这种“跨过未闭合 raw-text 元素”的闭合标签，**忽略它**（不配平、也不当截断证据），
    // pre 留在栈上 → 报不完整，正是期望结果。
    const at = stack.lastIndexOf(name)
    if (at < 0) continue
    if (
      stack
        .slice(at + 1)
        .some((n) => RAW_TEXT_ELEMENTS.has(n) && rawTextBlocksClose(src, i, n))
    ) {
      continue
    }
    stack.length = at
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

/// 判定一次**结论卡调用**（`finish_task` / `finish_goal`）是否**成功结束**
/// （工具结果 `ok:true` 且 `finished:true`）。
///
/// 判据必须与后端一致（`crates/app/src/agent/mod.rs::last_finish_summary`）：那里同样要求
/// 两个字段同时为真才认作「显式结束」。前端若只认 `ok`，参数校验失败（`ok:false`）时
/// 会渲染一张空结论卡，把一次**没有收尾**的调用装成结论。
///
/// 两个工具的结果形状相同（`ok` / `finished`），`goal:true` 只是标记而非判据
/// （后端 `goal::execute_finish` 与 `finish.rs` 共用同一形状），故本判据对两者通用。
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
 * 从每个成功的**结论卡调用**（`finish_task` / `finish_goal`，判据取 `isConclusionTool`）往回走，
 * 收下有正文的文本块，途中标记 `crossedTool`；跨过工具块之后遇到的正文属于更早的过程，停。
 *
 * 「本轮终点」为何是两个工具：`finish_task` 结束本轮 run，`finish_goal` 结束整个目标；
 * 从「同轮正文是否已被卡片承载」的角度看，两者完全同构（都渲染结论卡 + 都落库一条回声），
 * 因此必须同判据处理——只认 `finish_task` 时，goal 收尾轮的过场正文不会被折叠。
 *
 * @param {Array} blocks 本轮全量 UI blocks
 * @returns {Set<number>} 需要折叠的文本块下标集合（空集合 = 无）
 */
export function findCollapsibleLiveTextIndexes(blocks) {
  const out = new Set()
  if (!Array.isArray(blocks)) return out
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i]
    if (b?.type !== 'tool' || !isConclusionTool(b.data?.tool)) continue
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
