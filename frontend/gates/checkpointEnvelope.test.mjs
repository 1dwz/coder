// 门禁：**检查点持久化信封的字段集**，文档示例必须与 `checkpoint_envelope` 逐字段一致。
//
// 为什么需要（2026-11-24 实测到的真实缺陷）：
// `docs/CONFIGURATION.md` §2.2 给了一个「摘要以 role=summary 入库，content 为紧凑 JSON」
// 的示例，写着四个字段 `{summary, tokens_before, tokens_after, dropped_count}`——
// 而实现（`agent::compaction::checkpoint_envelope`）有**五个**，多出来的 `checkpoint`
// 正是历史重建**唯一读取**的那个：`agent::parse_summary_message` 只取 `content.checkpoint`，
// 取不到就返回 `None`、该行整条不进上下文；`summary` 只用于 UI 展示。
//
// 后果的形态很坏：照文档去读这段 JSON 的人（或写迁移脚本、写日志分析）会拿到 `undefined`，
// 不报错、不告警，只是「压缩成功之后模型突然不记得之前发生了什么」。
//
// 判据：`checkpoint_envelope` 的 `json!({...})` 字面量键集合 ⇄ 文档里那个 JSON 示例的键集合，
// **双向**差集。文档示例按「`**摘要持久化**` 之后第一个 ` ```json ` 块」定位，不按行号。
//
// 反向对照（2026-11-24 实测）：把文档示例里的 `"checkpoint": …` 删掉 → 红并点名
// 「文档缺 checkpoint（解析器唯一读取的字段）」；还原即绿。
// 另一方向：把实现里的 `"summary"` 改成 `"title"` → 红并点名「文档有 summary、实现没有」。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

const cases = []
const t = (name, fn) => cases.push([name, fn])

const DOC = readFileSync(join(ROOT, 'docs/CONFIGURATION.md'), 'utf8')
const RS = readFileSync(join(ROOT, 'crates/app/src/agent/compaction.rs'), 'utf8')

/** 配平花括号，取出 `from` 处 `{` 之后的内容。 */
function bracesOf(src, from) {
  let depth = 0
  for (let i = from; i < src.length; i++) {
    if (src[i] === '{') depth++
    else if (src[i] === '}') {
      depth--
      if (depth === 0) return src.slice(from + 1, i)
    }
  }
  return ''
}

/** 剥 Rust 行注释（`//`），字符串原样保留——注释里提到字段名不该算进键集。 */
function stripLines(src) {
  return src
    .split('\n')
    .map((l) => {
      const at = l.indexOf('//')
      if (at < 0) return l
      // 粗略但要够用：引号外才当注释
      const before = l.slice(0, at)
      return (before.match(/"/g) || []).length % 2 === 0 ? before : l
    })
    .join('\n')
}

/** 实现侧的键集合。 */
function implKeys() {
  const at = RS.indexOf('fn checkpoint_envelope')
  assert.ok(at > 0, 'compaction.rs 里找不到 `fn checkpoint_envelope`——改名后判据已失联')
  const jsonAt = RS.indexOf('json!({', at)
  assert.ok(jsonAt > 0, '`checkpoint_envelope` 里找不到 `json!({`——构造方式变了')
  const body = stripLines(bracesOf(RS, RS.indexOf('{', jsonAt)))
  const keys = new Set([...body.matchAll(/"([a-z_]+)"\s*:/g)].map((m) => m[1]))
  assert.ok(keys.size >= 4, `只解析到 ${keys.size} 个键（<4）—— json! 写法变了`)
  return keys
}

/** 文档侧的键集合：`**摘要持久化**` 之后第一个 ```json 块。 */
function docKeys() {
  const anchor = DOC.indexOf('**摘要持久化**')
  assert.ok(anchor > 0, 'CONFIGURATION.md 里找不到「**摘要持久化**」——标题变了，判据已失联')
  const open = DOC.indexOf('```json', anchor)
  assert.ok(open > anchor, '「**摘要持久化**」之后找不到 ```json 示例块')
  const start = open + '```json'.length
  const end = DOC.indexOf('```', start)
  assert.ok(end > start, '```json 块没有闭合')
  const block = DOC.slice(start, end)
  const keys = new Set([...block.matchAll(/"([a-z_]+)"\s*:/g)].map((m) => m[1]))
  assert.ok(keys.size >= 3, `文档示例只解析到 ${keys.size} 个键（<3）`)
  return keys
}

t('自检：两侧都解析到字段（解析失配必须 FAIL，不许空集互比全绿）', () => {
  assert.ok(implKeys().size >= 4)
  assert.ok(docKeys().size >= 3)
})

t('文档示例的字段集与 checkpoint_envelope 逐字段一致', () => {
  const impl = implKeys()
  const doc = docKeys()

  // `checkpoint` 单列出来报：它不是「又一个字段」，而是解析器唯一读取的那个。
  const onlyDoc = [...doc].filter((k) => !impl.has(k))
  const onlyImpl = [...impl].filter((k) => !doc.has(k))

  const msgs = []
  if (onlyImpl.includes('checkpoint')) {
    msgs.push('文档缺 checkpoint（`parse_summary_message` 唯一读取的字段，缺它该行整条不进上下文）')
  }
  const restImpl = onlyImpl.filter((k) => k !== 'checkpoint')
  if (onlyImpl.length && !restImpl.length && onlyImpl.includes('checkpoint')) {
    /* 已单列 */
  }
  if (restImpl.length) msgs.push(`实现有、文档没写：${restImpl.join(', ')}`)
  if (onlyDoc.length) msgs.push(`文档有、实现不认（读者会以为能读到）：${onlyDoc.join(', ')}`)

  assert.deepEqual(msgs, [], msgs.join('\n  '))
})

t('解析器读的字段 === 文档声明的那个 === 构造器产出的那个', () => {
  // 三方对齐。**只查「字段存在」是不够的**：把解析器改成读 `summary` 时它仍在信封里，
  // 门禁照样绿——但语义已经变了（`checkpoint` 是带六节结构包装的全文，`summary` 是原始
  // 摘要），历史重建拿到的文本与压缩当时写下的不一致，前缀可能对不上。实测过这个假绿。
  const mod = readFileSync(join(ROOT, 'crates/app/src/agent/mod.rs'), 'utf8')
  const at = mod.indexOf('fn parse_summary_message')
  assert.ok(at > 0, 'mod.rs 里找不到 `fn parse_summary_message`')
  const body = mod.slice(at, at + 900)
  const m = /\.get\("([a-z_]+)"\)/.exec(body)
  assert.ok(m, '`parse_summary_message` 里找不到 `.get("…")`——读取方式变了')
  const read = m[1]

  // 文档里那句「只取 `content.<名字>`」必须与解析器一致。
  const anchor = DOC.indexOf('**摘要持久化**')
  const sec = DOC.slice(anchor, anchor + 1400)
  const claimed = /只取 `content\.([a-z_]+)`/.exec(sec)
  assert.ok(
    claimed,
    '文档 §2.2 里找不到「只取 `content.<字段>`」那句话——它被删了或改写了，判据已失联',
  )

  assert.equal(
    claimed[1],
    read,
    `文档说只读 "${claimed[1]}"，解析器实际读 "${read}" —— 两者必须同一个字段`,
  )
  assert.ok(
    implKeys().has(read),
    `解析器读 "${read}"，但 checkpoint_envelope 不产出它 —— 压缩写进去的摘要读不回来`,
  )
})

await runCases(cases)
