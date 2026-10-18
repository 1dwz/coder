// 后台任务回注消息（`messages.kind === 'background_task'`）的解析（纯函数，可单测）。
//
// ## 为什么单独成模块
//
// 与 `contextNotice.js` 同一理由：这段是「文本 → 结构」的判据，内联在 `.jsx` 里
// 就只能靠静态扫源码守（挡不住「字段取错行」这类错误），抽出来才能被 node 单测直接 import。
//
// ## 正文形态是**契约**，唯一权威在 Rust 侧
//
// `crates/app/src/background_inject.rs::render_finish_text` 生成：
//
//   [后台任务结束] t1792…-0185
//   命令: cd D:/x; python verify.py
//   状态: completed（退出码 0）
//   耗时: 38.0s（超时上限 600s）
//   输出尾部（末 40 行）:
//   …
//   错误尾部（末 40 行）:
//   …
//   [输出超过缓冲上限，仅保留尾部；完整输出可用 get_task_output 查看]
//
// 各段的**存在性不同**（状态行两种写法、输出/错误尾部可能都没有、截断提示可有可无），
// 因此解析必须容忍缺段——缺段时如实留空，**不得**编造默认值（界面陈述的事实要准确）。
//
// 判据是「宽松解析 + 如实兜底」：认得出就结构化，认不出就返回 `null`，
// 由渲染侧退化成不带字段的卡片壳（**不得**因为解析失败而丢内容）。

/// 后台任务回注的 `messages.kind`——本模块的**唯一**名字来源，
/// 其余消费方（`messages.jsx` / `streamFinalize.js` / `turnCut.js`）都从这里取，
/// 不得各写一份字面量（两份必然漂移，而 kind 写错的后果是「卡片永不出现」这种静默失效）。
/// 后端权威值在 `crates/app/src/db/mod.rs::BACKGROUND_TASK_MESSAGE_KIND`，
/// 由 `backgroundTaskText.test.mjs` 跨语言比对。
export const BACKGROUND_TASK_KIND = 'background_task'

/** 状态行的两种写法：`状态: completed（退出码 0）` / `状态: timeout（无退出码）`。 */
const STATUS_RE = /^状态:\s*(.*?)（(?:退出码\s*(-?\d+)|无退出码)）\s*$/
/** 耗时行：`耗时: 38.0s（超时上限 600s）`。 */
const DURATION_RE = /^耗时:\s*(.*?)（超时上限\s*(\d+)\s*s）\s*$/
/** 截断提示（`render_finish_text` 末尾那行）——它不是尾部正文的一部分。 */
const TRUNCATED_RE = /^\[输出超过缓冲上限/

/**
 * 解析后台任务回注正文。
 *
 * @param {string} content 消息正文
 * @returns {{id: string, command: string, status: string, exitCode: number|null,
 *            duration: string, timeout: string|null, outTail: string, errTail: string,
 *            truncated: boolean, empty: boolean} | null}
 *         认不出形态时返回 `null`（渲染侧退化为纯气泡，不丢内容）
 */
export function parseBackgroundTask(content) {
  const text = typeof content === 'string' ? content : ''
  // id 与 `]` 之间**必须**有空格：Rust 侧是 `format!("[后台任务结束] {}\n", id)`。
  // 放宽到 `\s*` 会把「[后台任务结束]xx」这种手写文字也当成注入消息。
  const m = /^\[后台任务结束\]\s+(\S+)\s*\n/.exec(text)
  if (!m) return null
  const out = {
    id: m[1],
    command: '',
    status: '',
    exitCode: null,
    duration: '',
    timeout: null,
    outTail: '',
    errTail: '',
    truncated: false,
    empty: false,
  }
  const lines = text.split('\n')
  let i = 1 // 跳过标题行
  const heads = []
  for (; i < lines.length; i++) {
    const l = lines[i]
    if (/^命令:\s?/.test(l)) { out.command = l.replace(/^命令:\s?/, '').trim(); continue }
    const st = STATUS_RE.exec(l)
    if (st) {
      out.status = st[1]
      out.exitCode = st[2] != null ? Number(st[2]) : null
      continue
    }
    const du = DURATION_RE.exec(l)
    if (du) { out.duration = du[1].trim(); out.timeout = du[2]; continue }
    if (/^输出尾部（末 \d+ 行）:\s*$/.test(l)) { heads.push({ key: 'outTail', at: i }); continue }
    if (/^错误尾部（末 \d+ 行）:\s*$/.test(l)) { heads.push({ key: 'errTail', at: i }); continue }
    if (/^输出:\s*（无输出）\s*$/.test(l)) { out.empty = true; continue }
    if (TRUNCATED_RE.test(l)) { out.truncated = true; heads.push({ key: null, at: i }); continue }
  }
  // 尾部正文 = 从各段标题之后到**下一个段标题或截断提示行**为止。
  // 注意边界要认**所有** head（含 `key: null` 的截断提示）：只认有 key 的会把末尾那行
  // 截断提示吃进尾部正文（実测：outTail 尾部多出一行「[输出超过缓冲上限…]」）。
  const boundAfter = (at) => {
    const idx = heads.findIndex((h) => h.at === at)
    const next = heads.slice(idx + 1)[0]
    return next ? next.at : lines.length
  }
  for (const h of heads) {
    if (h.key == null) continue   // 截断提示：只标记，不当段
    const end = boundAfter(h.at)
    out[h.key] = lines.slice(h.at + 1, end).join('\n').replace(/\s+$/, '')
  }
  return out
}
