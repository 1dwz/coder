// 门禁：**每个接管键盘事件的位置都必须先过输入法判据**。
//
// 为什么需要它（这是本仓真实缺陷形态，不是假想的）：
//
// 本仓界面全是中文，操作者必然用输入法。而输入法**上屏候选词**的那一下仍会派发
// `keydown`——不看这条标记，处理函数里的 Enter 会当场提交／发送。后果按入口分级，
// 三种都**不可撤销**：
//
// | 入口 | 组字时 Enter 的本意 | 不看判据的后果 |
// |---|---|---|
// | `Composer` 输入框 | 上屏候选词 | 半截话被当消息**发出去** |
// | 会话标题 / 工作区别名 | 上屏候选词 | 半截名字写进库 |
// | 设置里的数字框 | 上屏候选词 | 半成品值立即 PUT（表单是即时落盘的） |
// | `Composer` 的 Esc | 取消候选 | **停掉正在跑的任务** |
// | 弹窗 / 抽屉的 Esc | 取消候选 | 弹窗关掉，正在填的表单连同光标一起没了 |
//
// 判据只在 `text/keyboard.ts::isImeComposing` 一处定义（两条：`isComposing` 与
// `keyCode === 229`，原生层与合成层都读）。
//
// # 三种接线形态都要扫（少一种就留一个洞）
//
// 1. **内联箭头**：`onKeyDown={(e) => { … }}`；
// 2. **具名处理函数**：`onKeyDown={handler}` → 回找 `const handler = (…) => { … }` /
//    `function handler(…) { … }`。**不扫这一种就等于放行所有「抽函数」的写法**；
// 3. **原生监听**：`addEventListener('keydown', handler)` → 回找定义。弹窗与抽屉
//    正是这条路径（它们要拦的是页面级 Esc，不是某个输入框）。
//
// # 「接管了键盘」怎么判
//
// 处理体里出现 `x.key === 'Enter' | 'Escape' | 'Tab'`，或调用了
// `KEY_DELEGATES` 里那个「按键语义的唯一实现」（`renameModel.ts::keyAction`）。
// 后者必须显式登记：抽函数之后体里只剩一个调用，字面量判据会静默放过——那正是
// `SessionTitleEditor` 的形态（本轮实测：不登记就会漏掉它）。
//
// # 取向：宁可漏报，不可误报
//
// - 只认块体（`=> {`），`=> expr` 与 `{ handler }` 这类无法机械判定的形态跳过；
// - 体里不含三个键判据的不要求（例如只处理 ArrowUp/Down 的步进、滚动接管）；
// - 注释统一剥掉（注释里写一句示例不该被当成真实处理）。
//
// **不可以用 `stripNoise`**：它会连字符串一起剥，`e.key === 'Enter'` 变成
// `e.key === ''`，「接管了哪个键」当场失联（本轮实测：基线自检报 0 处，实际 8 处）。
// 反向对照（2026-11-15 实测）：把 `Composer.tsx` 里一处 `isImeComposing(e)` 改成 `false`
// → 「接管 Enter/Escape/Tab 之前必须先过 isImeComposing」与自检同时变红。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')

const cases = []
const t = (name, fn) => cases.push([name, fn])

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (/\.(ts|tsx)$/.test(e.name) && !/\.test\.(ts|tsx)$/.test(e.name)) out.push(p)
  }
  return out
}

const FILES = walk(SRC)
const rel = (p) => relative(SRC, p).replace(/\\/g, '/')

/**
 * 只剥注释、保留字符串字面量。
 *
 * 字符串必须保留：判据读的就是 `'Enter'` 这个字符串。注释仍然剥掉，因为注释里
 * 写一句示例不该被当成真实处理。
 */
function stripComments(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    const c = src[i]
    const n = src[i + 1]
    if (c === '/' && n === '*') {
      const e = src.indexOf('*/', i + 2)
      i = e < 0 ? src.length : e + 2
      out += ' '
      continue
    }
    if (c === '/' && n === '/' && src[i - 1] !== ':') {
      const e = src.indexOf('\n', i)
      i = e < 0 ? src.length : e
      continue
    }
    if (c === '"' || c === "'" || c === '`') {
      let j = i + 1
      while (j < src.length) {
        if (src[j] === '\\') {
          j += 2
          continue
        }
        if (src[j] === c) {
          j++
          break
        }
        if (src[j] === '\n' && c !== '`') break // 单双引号不跨行
        j++
      }
      out += src.slice(i, j)
      i = j
      continue
    }
    out += c
    i++
  }
  return out
}

/** 从 `openIdx`（指向 `{`）配平取出函数体。 */
function bodyOf(src, openIdx) {
  let depth = 0
  for (let i = openIdx; i < src.length; i++) {
    if (src[i] === '{') depth++
    else if (src[i] === '}') {
      depth--
      if (depth === 0) return src.slice(openIdx + 1, i)
    }
  }
  return ''
}

/** 按名字找它的函数体（`const x = (…) => {` / `const x = function (…) {` / `function x(…) {`）。 */
function bodyByName(src, name) {
  const esc = name.replace(/[$]/g, '\\$')
  const patterns = [
    new RegExp(`(?:const|let|var)\\s+${esc}\\s*(?::[^=]+)?=\\s*(?:async\\s*)?\\(?[^)]*\\)?\\s*(?::[^=]+)?=>\\s*\\{`),
    new RegExp(`(?:const|let|var)\\s+${esc}\\s*(?::[^=]+)?=\\s*(?:async\\s*)?function\\s*\\([^)]*\\)\\s*(?::[^=]+)?\\{`),
    new RegExp(`function\\s+${esc}\\s*\\([^)]*\\)\\s*(?::[^=]+)?\\{`),
  ]
  for (const re of patterns) {
    const m = re.exec(src)
    if (m) {
      const open = src.indexOf('{', m.index + m[0].length - 1)
      return bodyOf(src, open)
    }
  }
  return null
}

/**
 * 按键语义的**委托实现**（抽函数后体内只剩一个调用，字面量判据会静默放过）。
 *
 * 登记制而不是递归符号分析：新增一处委托就加一行，代价明确；而自动递归一旦
 * 判错方向，整个门禁会静默变成空转。
 */
const KEY_DELEGATES = ['keyAction']

/** 体里是否接管了三个会误触的键之一。 */
function handlesKeys(body) {
  if (!body) return false
  if (/\b\w+\.key\s*===\s*'(Enter|Escape|Tab)'/.test(body)) return true
  return KEY_DELEGATES.some((fn) => new RegExp(`\\b${fn}\\s*\\(`).test(body))
}

/** 收集「实际执行键盘处理」的每一处（三种接线形态归一成函数体）。 */
function handlersOf(src) {
  const out = []
  // ① 内联箭头
  for (const m of src.matchAll(/onKeyDown=\{\s*\(?\s*(\w+)\s*\)?\s*=>\s*\{/g)) {
    const open = src.indexOf('{', m.index + m[0].length - 1)
    out.push({ where: 'onKeyDown 内联', body: bodyOf(src, open) })
  }
  // ② onKeyDown={具名}
  for (const m of src.matchAll(/onKeyDown=\{([A-Za-z_$][\w$]*)\}/g)) {
    const body = bodyByName(src, m[1])
    if (body !== null) out.push({ where: `onKeyDown={${m[1]}}`, body })
  }
  // ③ addEventListener('keydown', 具名)
  for (const m of src.matchAll(/addEventListener\(\s*'keydown'\s*,\s*([A-Za-z_$][\w$]*)/g)) {
    const body = bodyByName(src, m[1])
    if (body !== null) out.push({ where: `addEventListener(${m[1]})`, body })
  }
  return out
}

t('键盘处理里接管 Enter/Escape/Tab 之前必须先过 isImeComposing', () => {
  const offenders = []
  for (const f of FILES) {
    const src = stripComments(readFileSync(f, 'utf8'))
    for (const h of handlersOf(src)) {
      if (!handlesKeys(h.body)) continue
      if (!/isImeComposing\s*\(/.test(h.body)) offenders.push(`${rel(f)}  [${h.where}]`)
    }
  }
  assert.deepEqual(
    offenders,
    [],
    '这些位置接管了 Enter/Escape/Tab 却没先过输入法判据（中文界面下，组字时上屏候选词\n' +
      '会触发它 —— Enter 会把半截话发出去，Esc 会停掉正在跑的任务）：\n  ' +
      offenders.join('\n  ') +
      '\n修法：`if (isImeComposing(e)) return` 放在处理体第一行（判据在 text/keyboard.ts）。',
  )
})

t('自检：解析器真的抓到了处理体（写法变了会让上一条对着空集假绿）', () => {
  // 基线 = 当前仓库里「接管三个键」的处理函数个数。判据是**下界**而不是精确值：
  // 新增一个受保护的处理函数不该让这条红。
  let guarded = 0
  const guardedWhere = []
  for (const f of FILES) {
    const src = stripComments(readFileSync(f, 'utf8'))
    for (const h of handlersOf(src)) {
      if (handlesKeys(h.body) && /isImeComposing\s*\(/.test(h.body)) {
        guarded++
        guardedWhere.push(`${rel(f)}  [${h.where}]`)
      }
    }
  }
  // 2026-11 实测 8 处：
  //   Composer 的 textarea（Enter 发送 / Esc 停止）
  //   QueueBar 的排队条目编辑框（Enter 保存 / Esc 取消）
  //   Settings NumField 的数字框（Enter 提交）
  //   General 的技能目录框（Enter 落盘）
  //   NewSessionDialog 的工作区目录框（Enter 创建）
  //   SessionTitleEditor 的标题框（经 keyAction 委托）
  //   Sidebar 的工作区别名框（Enter 提交）
  //   Modal 的页面级 keydown（Esc 关弹窗）
  //   App 的抽屉 keydown（Esc 关抽屉）
  assert.ok(
    guarded >= 9,
    `只解析到 ${guarded} 个已受保护的键盘处理函数（基线 9）——写法变了会让上一条门禁对着空集通过。\n` +
      `已找到的：\n  ${guardedWhere.join('\n  ')}`,
  )
  // 三种接线形态都必须真的命中过至少一次，否则某一类规则是死的
  for (const [needle, what] of [
    ['onKeyDown 内联', '内联箭头'],
    ['addEventListener', '原生监听'],
  ]) {
    assert.ok(
      guardedWhere.some((w) => w.includes(needle)),
      `解析器没有命中「${what}」这一类接线（规则对它是空的）`,
    )
  }
})

t('判据只有一处实现（不得在组件里自己写 isComposing 判断）', () => {
  // 前端唯一实现：`text/keyboard.ts`。散落的 `e.isComposing === true` 会让
  // 「两条判据都要认」这件事在某个入口上悄悄退化成一条（只认 isComposing 时，
  // 部分输入法下 100% 复现误触发）。
  const bad = []
  for (const f of FILES) {
    if (rel(f) === 'text/keyboard.ts') continue
    const src = stripComments(readFileSync(f, 'utf8'))
    if (/\bisComposing\s*===?\s*true|\.keyCode\s*===\s*229/.test(src)) bad.push(rel(f))
  }
  assert.deepEqual(
    bad,
    [],
    `这些文件自己写了一版输入法判据（应统一调 text/keyboard.ts::isImeComposing）：\n  ${bad.join('\n  ')}`,
  )
})

await runCases(cases)
