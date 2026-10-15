// 首轮上下文段（`kind='context'` 的 user 消息）的**解析**：把 ⟦ctx⟧ 正文拆成卡片
// 需要的展示信息。纯函数、无 DOM、无 React，便于单测。
//
// 为什么单独成模块：这段解析此前内联在 `messages.jsx::ContextCard` / `MessageView` 里，
// 而 `.mjs` 测试**不能** import `.jsx`——于是想测它只能抄一份实现，抄的副本拦不住线上回归
// （`check-imports.mjs` 把这类「抄实现」定为比没有测试更糟的假绿灯）。
// 抽出来后测试测的是真正跑的那份。

/// 上下文段的起始标记：正文以它开头（`db::insert_context_message` 的调用方在前面拼上）。
const CTX_MARK = '⟦ctx⟧'

/// 分段标题的行前缀。后端的**输出格式约定**在 `system_prompt.rs::Section::render`
/// （`format!("## {}\n{}", title, body)`），段间以 `"\n\n"` 拼接，
/// 因此标题**只可能出现在行首**；正文里出现的 `## ` 不会被误当成标题。
const SECTION_PREFIX = '## '

/**
 * 解析一条消息是否为「工作区上下文卡片」。
 *
 * @param {string|undefined|null} content 消息正文
 * @returns {{body: string}|null} 非上下文段消息返回 null
 */
export function parseContextNotice(content) {
  const c = content || ''
  if (!c.startsWith(CTX_MARK)) return null
  return { body: c.slice(CTX_MARK.length).replace(/^\n+/, '') }
}

/**
 * 取上下文正文里**实际存在**的分段标题（按出现顺序）。
 *
 * ⚠️ 不要退回「硬编码一份已知段名清单再 filter」的写法（本函数取代的就是那个实现）：
 * 清单过期时只会让摘要静默少几项，不报错也不变红。实测该清单停在 2026-10-11 之前——
 * `子代理协作` / `MCP 连接状态` / `项目规则` 三个名字此后都已不在这个位置，
 * 而正文里真实存在的 `可按需加载的 MCP 服务器` / `可用命令` / `spec-kit 参考快照`
 * 一个都不在清单里，于是摘要只列了全部内容的一小部分（实测 8307 B 里只覆盖 3238 B）。
 *
 * 改为直接读后端的格式约定（行首 `## `）后，后端增删分段时摘要自动跟上，无需同步。
 *
 * @param {string|undefined|null} body 上下文正文（`parseContextNotice` 的 `body`）
 * @returns {string[]} 标题数组（不含 `## ` 前缀）；无分段时为空数组
 */
export function contextSectionTitles(body) {
  const out = []
  for (const line of String(body ?? '').split('\n')) {
    if (!line.startsWith(SECTION_PREFIX)) continue
    const title = line.slice(SECTION_PREFIX.length).trim()
    if (title) out.push(title)
  }
  return out
}
