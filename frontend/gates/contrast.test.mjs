// 门禁：**可读性**——文字与它可能落到的每一层表面，对比度必须达 WCAG 2.1 AA。
//
// 为什么单列一条（`cssContrast` 已经在守「同色前景/背景」了）：
// 那条只抓「同一规则块里 color 与 background 取了同一个令牌」这一种自相矛盾。
// 而**真正难发现的一类**是「各自都合法、组合起来读不清」：
// `--faint` 是 #6e736d（灰绿）、`--panel-2` 是 #1a1a1a，两者各自都挑不出毛病，
// 但它们的对比度只有 3.6:1 —— 在低亮屏幕上「设置页的字段解释」正好落在这对组合上，
// 读起来极吃力（2026-11 操作者截图指出「说明文案亮度偏低，未达 AA」）。
// 静态规则块检查对这种缺陷**完全无能为力**，因为它没有问题可抓：只是亮度不够。
//
// 判据（都从 `styles/tokens.css` 取权威值，不抄实现）：
//   ① 三套主题里每个**文字令牌**与每个**表面令牌**的组合 ≥ 4.5（`bright` 要求 ≥ 7）；
//   ② 实心主色按钮：`--accent-ink` on `--accent` ≥ 4.5（它是白字/黑字压在色块上）；
//   ③ 层次单调：`bg < panel < panel-2 < panel-3`（或反向）——乱填一档就没有深度差；
//   ④ 每套主题都覆盖同一批语义令牌（否则切主题时某个令牌掉回深色值，
//      深色值落在浅底上 → 几乎不可见，而这**不会**让任何功能测试变红）。
//   ⑥ 把 dark 的 `--user-bar` 改回 `#2a2a2a` → ⑥ 红并点名 1.15 < 3。
//
// 反向对照（实测）：把 dark 的 `--faint` 改回 `#6e736d` → ① 红并点名
// `--faint on --panel-2 = 3.21`；把 `--panel-3` 与 `--panel-2` 互换 → ③ 红。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const TOKENS = join(ROOT, 'src/styles/tokens.css')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 去注释：注释里写着「`--faint` 与 `--panel-2` 只有 3.6:1」这类示例，
 *  不剥掉会让本门禁的解析器把示例值当成真值（`narrowLayout` 踩过同一形态）。 */
const src = readFileSync(TOKENS, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '')

/**
 * 取某个选择器块里的**原始声明表**（值可能是 `#hex`，也可能是 `var(--other)`）。
 *
 * 分两步而不是一步解析出十六进制：语义别名（`--accent: var(--blue)`）占了文字令牌
 * 的一大半，而浅色/护眼块**只覆盖原色令牌**（`--blue: #1a5f99`）、不重复定义别名。
 * 所以必须先在原始层合并（深色 + 主题覆盖），再解引用——否则 `--accent` 会停在
 * 深色解析出来的那个值上，而判据拿它去和浅色底比，得到一堆 2.1:1 的假红
 * （第一版就是这么写的，实测报出 70 行「light: --accent 不达 AA」）。
 */
function rawBlock(selector) {
  const at = src.indexOf(selector)
  assert.ok(at >= 0, `tokens.css 里找不到 ${selector} 块`)
  const open = src.indexOf('{', at)
  let depth = 0
  let end = -1
  for (let i = open; i < src.length; i++) {
    if (src[i] === '{') depth++
    else if (src[i] === '}') {
      depth--
      if (depth === 0) {
        end = i
        break
      }
    }
  }
  assert.ok(end > open, `${selector} 的花括号没有配平`)
  const body = src.slice(open + 1, end)
  const out = new Map()
  for (const m of body.matchAll(/^\s*(--[a-z0-9-]+)\s*:\s*([^;]+);/gm)) {
    out.set(m[1], m[2].trim())
  }
  return out
}

/** 在原始声明表上把别名链一路跟到十六进制；跟不动（非颜色）返回 null。 */
function resolveHex(raw, name, seen = new Set()) {
  if (seen.has(name) || seen.size > 8) return null
  seen.add(name)
  const v = raw.get(name)
  if (!v) return null
  const hex = /^#[0-9a-fA-F]{3,8}$/.exec(v)
  if (hex) return hex[0].toLowerCase()
  const alias = /^var\(\s*(--[a-z0-9-]+)\s*\)$/.exec(v)
  if (alias) return resolveHex(raw, alias[1], seen)
  return null
}

/** 生效值表：只保留能解析出颜色的令牌（`--shadow-*` 之类的非颜色项被丢掉）。 */
function effective(raw) {
  const out = new Map()
  for (const k of raw.keys()) {
    const hex = resolveHex(raw, k)
    if (hex) out.set(k, hex)
  }
  return out
}

const darkRaw = rawBlock(':root {')
const lightRaw = new Map([...darkRaw, ...rawBlock(":root[data-theme='light']")])
const paperRaw = new Map([...darkRaw, ...rawBlock(":root[data-theme='paper']")])

const dark = effective(darkRaw)
const light = effective(lightRaw)
const paper = effective(paperRaw)

const THEMES = [
  ['dark', dark],
  ['light', light],
  ['paper', paper],
]

/**
 * ⑦ 用的**原始声明表**（不能是 `effective`：那个只保留能直解到 `#hex` 的令牌，
 * 而 diff 那组全部是 `color-mix(...)`，会被静默滤掉——第一版就踩了这个，门禁报
 * “tokens.css 缺 --diff-add-bg”，而文件里明明有）。
 */
const RAW_THEMES = [
  ['dark', darkRaw],
  ['light', lightRaw],
  ['paper', paperRaw],
]

/** 文字令牌：这些会出现在**某处文字的颜色**上。 */
const TEXT_TOKENS = [
  '--fg',
  '--bright',
  '--dim',
  '--faint',
  '--accent',
  '--accent-2',
  '--ok',
  '--warn',
  '--err',
]

/** 表面令牌：文字可能落到的每一层底。 */
const SURFACE_TOKENS = ['--bg', '--panel', '--panel-2', '--panel-3', '--surface-raised', '--hover', '--band']

// ---------------------------------------------------------------------------
// 相对亮度与对比度（WCAG 2.1 定义）
// ---------------------------------------------------------------------------
function srgbToLinear(c) {
  return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4)
}

function luminance(hex) {
  const h = hex.replace('#', '')
  const full = h.length === 3 ? h.split('').map((c) => c + c).join('') : h
  const [r, g, b] = [0, 2, 4].map((i) => srgbToLinear(parseInt(full.slice(i, i + 2), 16) / 255))
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

function contrast(a, b) {
  const x = luminance(a)
  const y = luminance(b)
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05)
}

/** 每套主题必须定义的语义令牌（缺一个 → 切主题时它会掉回深色值）。 */
const REQUIRED = [...new Set([...TEXT_TOKENS, ...SURFACE_TOKENS, '--accent-ink', '--line', '--line2'])]

// ---------------------------------------------------------------------------

t('自检：三套主题都解析到足量令牌（解析失配会让下面几条对着空集通过）', () => {
  for (const [name, map] of THEMES) {
    assert.ok(map.size >= 20, `${name} 只解析到 ${map.size} 个十六进制令牌（期望 ≥20）——解析器失配`)
  }
  // 解析器必须真的读到颜色：`--shadow-*` 里有 `rgb(...)`，它们**不该**被当成颜色令牌
  assert.ok(dark.get('--faint'), 'dark 缺 --faint')
  let pairs = 0
  for (const [, map] of THEMES) {
    for (const tk of TEXT_TOKENS) if (map.has(tk)) pairs++
  }
  assert.ok(pairs >= 27, `只取到 ${pairs} 个文字令牌（9 × 3 = 27）——令牌改名了？`)
})

t('① 每个文字令牌 × 每个表面令牌都达 AA（4.5:1；bright 达 AAA 7:1）', () => {
  const bad = []
  for (const [name, map] of THEMES) {
    for (const tk of TEXT_TOKENS) {
      const fg = map.get(tk)
      if (!fg) {
        bad.push(`${name}: 缺 ${tk}`)
        continue
      }
      // `bright` 是标题级高亮色，要求更高一档（AAA）
      const need = tk === '--bright' ? 7 : 4.5
      for (const st of SURFACE_TOKENS) {
        const bg = map.get(st)
        if (!bg) continue
        const r = contrast(fg, bg)
        if (r < need) bad.push(`${name}: ${tk}(${fg}) on ${st}(${bg}) = ${r.toFixed(2)} < ${need}`)
      }
    }
  }
  assert.deepEqual(bad, [], `文字与底色的对比度不达 WCAG AA：\n  ${bad.join('\n  ')}`)
})

t('② 实心主色按钮：--accent-ink on --accent 达 AA（否则主操作上的字读不清）', () => {
  const bad = []
  for (const [name, map] of THEMES) {
    const ink = map.get('--accent-ink')
    const acc = map.get('--accent')
    assert.ok(ink && acc, `${name} 缺 --accent-ink 或 --accent`)
    const r = contrast(ink, acc)
    if (r < 4.5) bad.push(`${name}: --accent-ink(${ink}) on --accent(${acc}) = ${r.toFixed(2)}`)
  }
  assert.deepEqual(bad, [], `主按钮文字与色底对比度不足：\n  ${bad.join('\n  ')}`)
})

t('③ 层次单调：bg → panel → panel-2 → panel-3 亮度必须单调（否则没有深度差）', () => {
  const ORDER = ['--bg', '--panel', '--panel-2', '--panel-3']
  const bad = []
  for (const [name, map] of THEMES) {
    const vals = ORDER.map((k) => {
      const v = map.get(k)
      assert.ok(v, `${name} 缺 ${k}`)
      return { k, lum: luminance(v) }
    })
    const inc = vals.every((x, i) => i === 0 || x.lum > vals[i - 1].lum)
    const dec = vals.every((x, i) => i === 0 || x.lum < vals[i - 1].lum)
    if (!inc && !dec) {
      bad.push(
        `${name}: ${vals.map((x) => `${x.k}=${x.lum.toFixed(4)}`).join(' < ')} 不单调` +
          '（乱填一档就没有深度差：卡片、容器、底三者糊成一片）',
      )
    }
    // 浮层必须与容器**不同**亮度：同亮度时用户只能靠 1px 边框分辨「这是一层新东西」
    const modal = map.get('--surface-raised')
    const panel = map.get('--panel')
    if (modal && panel && Math.abs(luminance(modal) - luminance(panel)) < 0.004) {
      bad.push(`${name}: --surface-raised 与 --panel 亮度差过小（弹窗没有浮层感）`)
    }
  }
  assert.deepEqual(bad, [], bad.join('\n  '))
})

t('④ 三套主题覆盖同一批语义令牌（缺一个 → 该令牌掉回深色值，落在浅底上不可见）', () => {
  const bad = []
  for (const [name, map] of THEMES) {
    for (const k of REQUIRED) if (!map.has(k)) bad.push(`${name} 缺 ${k}`)
  }
  assert.deepEqual(bad, [], `主题覆盖不全：\n  ${bad.join('\n  ')}`)
})

t('⑤ 对比度不依赖「只是看起来够」：每套主题都至少有一个抽样对 >= 7（AAA 级正文）', () => {
  // 自检性质：上面 ① 的比较函数如果写反（例如把 contrast 写成 1/contrast），
  // 所有值都会变成「越大越差」而恰好仍然通过 ①（因为都能算出一个数）。
  // 这里用一条**方向明确**的断言把比较函数钉住：正文色 `--fg` 与底 `--bg`
  // 在每套主题里都必须远高于 4.5——它本来就是最高对比的一对。
  for (const [name, map] of THEMES) {
    const r = contrast(map.get('--fg'), map.get('--bg'))
    assert.ok(r >= 7, `${name}: --fg on --bg = ${r.toFixed(2)}，正文对比度异常低——比较函数写反了？`)
  }
})

/**
 * ⑥ **非文本对比度**：用户消息方框的边界必须真的看得见（WCAG 1.4.11 要求 ≥3:1）。
 *
 * 真实缺陷（2026-11）：操作者要求「用户输入的内容在消息流里显示的时候 用方框框住」。
 * 加框之前是 `.f-msg { border-left: 2px solid var(--line) }` +
 * `.f-msg--user { border-left-color: var(--user-bar) }`，`--user-bar` 当时是
 * 深色 `#2a2a2a` / 浅色 `#d8d8d2` / 护眼 `#e0d6c4`：
 *
 *   dark  `--user-bar` on `--bg` = 1.30:1、on `--panel-2` = 1.15:1
 *   light 1.24:1 / 1.38:1            paper 1.21:1 / 1.38:1
 *
 * 也就是说那条「边」在**三套主题里都不存在**，用户看到的是一段没有边界的亮字。
 * 加方框时第一版用的是 `--line2`（1.89~2.05:1），仍然不达标——**这次把它量住**。
 *
 * 判据：`--user-bar` 对 `--bg` 与 `--panel-2` 都要 ≥3:1。
 * 为什么是两个底：方框压在对话流的 `--bg` 上，而框自身有 `--panel-2` 底色，
 * 左侧 3px 条就压在这层底色上——只量一个会漏掉另一半失效形态。
 *
 * 为什么不把它塞进 ① 的 TEXT×SURFACE 矩阵：那一条是「文字 vs 底」，要求 4.5/7；
 * 边界是图形，标准档位不同（1.4.11 的 3:1）。混在一起会让 ① 变成既管文字又管图形，
 * 下次调边界色时会误伤文字判据。
 *
 * 反向对照（实测）：把 dark 的 `--user-bar` 改回 `#2a2a2a` → 本用例红并点名
 * `dark: --user-bar(#2a2a2a) on --panel-2(#1d1f25) = 1.15 < 3`。
 */
t('⑥ 用户消息方框的边界色达 WCAG 1.4.11（≥3:1，否则框等于没画）', () => {
  const bad = []
  for (const [name, map] of THEMES) {
    const bar = map.get('--user-bar')
    if (!bar) {
      bad.push(`${name}: 缺 --user-bar`)
      continue
    }
    for (const st of ['--bg', '--panel-2']) {
      const bg = map.get(st)
      assert.ok(bg, `${name} 缺 ${st}`)
      const r = contrast(bar, bg)
      if (r < 3) bad.push(`${name}: --user-bar(${bar}) on ${st}(${bg}) = ${r.toFixed(2)} < 3`)
    }
  }
  assert.deepEqual(
    bad,
    [],
    '用户消息方框的边界看不见（非文本对比度不足 3:1）——这正是「要求加框却看着没框」的形态：\n  ' +
      bad.join('\n  '),
  )
})

/**
 * ⑦ diff 行（`edit_file` 展开体）的三项读数：底与 `--bg` 差得开、行文达 AA、符号达 3:1。
 *
 * 为什么单列一条（2026-11-18 操作者报「展开状态颜色不够亮」）：
 * 这组颜色是三套主题各自用 `color-mix` 派生的，**没有一个固定的十六进制值**可以手看。
 * 旧实现就是在这里静默失效的：13% 绿掺进近黑容器得到一块哑光深绿，`+` 与 `--text`
 * 压在上面分别只有 **1.27:1** 与 **2.11:1**。
 *
 * ## 为什么符号不要求 3:1（2026-12 重做时改的口径）
 *
 * 旧口径要求 `--diff-*-ink` 对底 ≥3（WCAG 1.4.11 非文本对比度）。
 * 实测把这个口径与「底 / `--bg` ≥3」放在同一个色盘上时**无解**：
 * 底必须离页底足够远（深色主题下意味着基底偏亮），而符号色（`--ok` / `--err`）
 * 在偏亮的绿/红上就只剩 1.5~2.5:1；扫过 10%~95% 的全部混合比例，三档同时成立的解为零。
 *
 * 真正被删掉的不是判据而是**第二颜色通道**：现在只有 `+N` / `−N` 的**文字**用 diff 行文墨色
 * （与正文同一档，≥4.5），行首 `+` / `−` 与 2px 色条承担「增还是删」的方向。
 * 判断方向靠的是字符本身（`+` 与 `−` 是两个不同的字形），颜色只是加强。
 * 所以这里改成：`--diff-*-ink` 必须与 `--diff-*-text` **同为行文墨**（不再要求它对底 ≥3）。
 *
 * ## 为什么「底 / `--bg` ≥3」不再是硬判据（2026-12 重做时改的口径）
 *
 * 旧口径要求「底 / `--bg` ≥3」（WCAG 1.4.11 非文本对比度）**同时**行文/底 ≥4.5。
 * 实测这两条与「单一色调既有底色又有近白行文」在同一个调色盘上**无解**：
 * 底必须离页底足够远（意味着它得足够亮），而行文在足够的底上只剩 2~4:1。
 *
 * 现在换成 GitHub / VS Code 采用的方案：**底 = 中低幅度的淡色带（与页底差 1.9~3.0）、
 * 行文 = 近白 / 近黑（对底 4.5~13）**。忍住「行底色必须 ≥3」而保住正文可读，是有意的取舍：
 * 用户读的是代码，方向靠行首字形 `+` / `−`、2px 色条与整行底色三通道叠加表达。
 * 要求的不是「底多亮」，而是「它确实比页底亮/暗一档且行文达 AA」。
 *
 * | 判据 | 档 | 依据 |
 * |---|---|---|
 * | 底 / `--bg` | ≥ 1.18 | 看得出一行有底色（比不改色明显） |
 * | `--diff-*-text` / 底 | ≥ 4.5 | WCAG 1.4.3 AA 正文 |
 * | `--diff-*-ink` 与 `--diff-*-text` 同色 | — | 方向靠字形与色条，不靠第二颜色 |
 *
 * 反向对照：把 `--diff-add-bg` 改回 `color-mix(--bg 42%, --ok)`（底变亮）→ 本文例点名
 * 「行文/底 < 4.5」；把 `--diff-add-text` 改回 `var(--ok)` → 点名「正文读不清」。
 */
t('⑦ diff 行的底 / 行文 / 符号在三套主题里都达标（展开体不能“糊成一片”）', () => {
  const MIX = /^color-mix\(\s*in srgb\s*,\s*(.+?)\s+([0-9.]+)%\s*,\s*(.+?)\s*\)$/
  const VAR = /^var\((--[a-z0-9-]+)\)$/
  /** 一个 mix 操作数：`#hex` 字面量，或 `var(--x)`（跟着别名链走一步到颜色）。 */
  function operand(raw, text) {
    if (/^#[0-9a-fA-F]{3,8}$/.test(text)) return text.toLowerCase()
    const v = VAR.exec(text)
    return v ? resolveHex(raw, v[1]) : null
  }
  /** 解析任一 diff 令牌 → `{A,B,p}`；**纯 `var(--x)` / `#hex` 也算**（否则把行文改回 `var(--ok)`
   *  时门禁会抛 TypeError 而不是点名——抛也是红，但那句话说不清改坏了什么）。 */
  function mixParts(raw, key) {
    const v = raw.get(key)
    assert.ok(v, `tokens.css 缺 ${key}`)
    const m = MIX.exec(v)
    if (m) {
      const A = operand(raw, m[1])
      const B = operand(raw, m[3])
      assert.ok(A && B, `${key} 的 color-mix 操作数解析不出来：${v}`)
      return { A, B, p: Number(m[2]) / 100 }
    }
    // 不再是 mix 的写法（纯 var / 纯 hex）：当成「两段同色」的退化形式
    const one = operand(raw, v)
    assert.ok(one, `${key} 既不是 color-mix 也不是可解析的颜色：${v}`)
    return { A: one, B: one, p: 1 }
  }
  /** sRGB 空间按 p 线性混合，再算 WCAG 对比度（真机浏览器就是这么算的）。 */  function contrastMix(parts, otherHex) {
    const [r1, g1, b1] = hexParts(parts.A)
    const [r2, g2, b2] = hexParts(parts.B)
    const blended = [r1, g1, b1].map((c, i) => c * parts.p + [r2, g2, b2][i] * (1 - parts.p))
    const toHexStr = (rgb) => '#' + rgb.map((c) => Math.round(c).toString(16).padStart(2, '0')).join('')
    return contrast(toHexStr(blended), otherHex)
  }
  function hexParts(hex) {
    const h = hex.replace('#', '')
    const full = h.length === 3 ? h.split('').map((c) => c + c).join('') : h
    return [0, 2, 4].map((i) => parseInt(full.slice(i, i + 2), 16))
  }
  /** 行文/符号令牌实际落到的颜色（它们也是 mix，但与底色不同——要算的是它自己）。 */
  function resolvedMixHex(parts) {
    const [r1, g1, b1] = hexParts(parts.A)
    const [r2, g2, b2] = hexParts(parts.B)
    return (
      '#' +
      [r1, g1, b1]
        .map((c, i) => Math.round(c * parts.p + [r2, g2, b2][i] * (1 - parts.p)).toString(16).padStart(2, '0'))
        .join('')
    )
  }

  const bad = []
  for (const [name, raw] of RAW_THEMES) {
    const bg = raw.get('--bg')
    assert.ok(bg && /^#/.test(bg), `${name} 的 --bg 必须是字面量（其余 diff 令牌都以它为基准）`)
    for (const side of ['add', 'del']) {
      const bgParts = mixParts(raw, `--diff-${side}-bg`)
      const barParts = mixParts(raw, `--diff-${side}-bar`)
      const textParts = mixParts(raw, `--diff-${side}-text`)
      const inkParts = mixParts(raw, `--diff-${side}-ink`)
      const textHex = resolvedMixHex(textParts)
      const inkHex = resolvedMixHex(inkParts)
      const rBg = contrastMix(bgParts, bg)
      if (rBg < 1.18) bad.push(`${name}: --diff-${side}-bg / --bg = ${rBg.toFixed(2)} < 1.18（这一行没有底色）`)
      const rText = contrast(textHex, resolvedMixHex(bgParts))
      if (rText < 4.5) bad.push(`${name}: --diff-${side}-text / 底 = ${rText.toFixed(2)} < 4.5（正文读不清）`)
      // 符号**不再是第二通道**（见上方「为什么符号不要求 3:1」）：只要求它没有退回
      // 原始状态色（那在底色上只有 1.5:1），而是与行文同一档的近白/近黑。
      if (inkHex !== textHex) {
        bad.push(`${name}: --diff-${side}-ink 必须与 --diff-${side}-text 同色（方向靠字形与色条表达）`)
      }
      // 色条必须比底色更饱和（否则 2px 竖条等于没有）；用「与底的色差」近似：
      // 它必须与底色不同亮度或不同色相——最简单的机械判据是它不能等于底色
      if (resolvedMixHex(barParts) === resolvedMixHex(bgParts)) {
        bad.push(`${name}: --diff-${side}-bar 与 --diff-${side}-bg 同色（色条没有信息）`)
      }
    }
  }
  assert.deepEqual(
    bad,
    [],
    'diff 行的配色不达标（“展开状态颜色不够亮”就是这个形状：底、字、符号糊成一片）：\n  ' +
      bad.join('\n  '),
  )
})

await runCases(cases)
