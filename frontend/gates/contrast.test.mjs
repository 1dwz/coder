/**
 * 门禁：对比度。判据是**可计算的关系**，不锁具体色值。
 *
 * ① 每个文字令牌 × 每个表面令牌在**每套主题**下都达 AA（4.5:1），最亮的一档要 AAA（7:1）；
 * ② diff 行的底色必须与页底可分辨（≥1.18），行文对底达 AA；
 * ③ 用户气泡的底色与页底要分得开（气泡靠底色定义，不像终端靠边框）。
 *
 * 主题清单从 `tokens.css` **动态发现**（`:root` = dark，加全部 `html[data-theme='…']`）：
 * 新增主题自动进入全部校验，不需要（也不允许）把它写进白名单才跑。
 *
 * 为什么必须机器算：「各自都合法、组合起来读不清」是这类界面最常见的真实事故
 * （浅灰字压在中灰底上，各自挑不出毛病）。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const css = readFileSync(join(ROOT, 'src/styles/tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '')

const THEMES = [
  'dark',
  ...[...css.matchAll(/html\[data-theme='([a-z0-9-]+)'\](?:[^{\n]*)\{/g)].map((m) => m[1]),
]
const TEXTS = ['--text', '--text-dim', '--text-faint', '--text-strong']
const SURFACES = ['--bg', '--rail', '--surface', '--surface-2', '--surface-3', '--hover', '--bubble']

function themeBlock(name) {
  if (name === 'dark') {
    const m = /:root\s*\{([\s\S]*?)\n\}/m.exec(css)
    assert.ok(m, '找不到 :root 块')
    return m[1]
  }
  const m = new RegExp(`html\\[data-theme='${name}'\\][^{\\n]*\\{([\\s\\S]*?)\\n\\}`, 'm').exec(css)
  assert.ok(m, `找不到主题块 ${name}`)
  return m[1]
}

function vars(block) {
  const out = new Map()
  for (const m of block.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/g)) out.set(m[1], m[2].trim())
  return out
}

/** 解析 hex 或 color-mix(in srgb, A p%, B)（操作数递归解析，最多两层）。 */
function resolve(value, table, depth = 0) {
  const v = String(value).trim()
  if (depth > 4) return null
  const hex = /^#([0-9a-fA-F]{3,8})$/.exec(v)
  if (hex) {
    let h = hex[1]
    if (h.length === 3) h = h.split('').map((c) => c + c).join('')
    return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16))
  }
  const alias = /^var\(\s*(--[a-z0-9-]+)\s*\)$/.exec(v)
  if (alias) return table.has(alias[1]) ? resolve(table.get(alias[1]), table, depth + 1) : null
  const mix = /^color-mix\(\s*in srgb\s*,\s*(.+?)\s+([\d.]+)%\s*,\s*(.+?)\s*\)$/.exec(v)
  if (mix) {
    const a = resolve(mix[1], table, depth + 1)
    const b = resolve(mix[3], table, depth + 1)
    if (!a || !b) return null
    const p = Number(mix[2]) / 100
    return a.map((x, i) => Math.round(x * p + b[i] * (1 - p)))
  }
  return null
}

const lin = (c) => {
  const s = c / 255
  return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4
}
const lum = ([r, g, b]) => 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
const ratio = (a, b) => {
  const x = lum(a)
  const y = lum(b)
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05)
}
const hex = (rgb) => '#' + rgb.map((c) => c.toString(16).padStart(2, '0')).join('')

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：每套主题都解析出足量颜色令牌', () => {
  assert.ok(THEMES.length >= 5, `只发现 ${THEMES.length} 套主题（新增主题必项自动进入对比度校验）`)
  for (const name of THEMES) {
    const table = vars(themeBlock(name))
    const resolved = [...table.keys()].filter((k) => resolve(table.get(k), table))
    assert.ok(resolved.length >= 15, `${name} 只解析出 ${resolved.length} 个颜色令牌`)
  }
})

t('① 文字 × 表面在每套主题下都达 AA', () => {
  const bad = []
  for (const name of THEMES) {
    const table = vars(themeBlock(name))
    for (const tk of TEXTS) {
      const fg = resolve(table.get(tk), table)
      if (!fg) {
        bad.push(`${name}: ${tk} 解析不出颜色`)
        continue
      }
      for (const sk of SURFACES) {
        const bgc = resolve(table.get(sk), table)
        if (!bgc) continue
        const r = ratio(fg, bgc)
        const need = tk === '--text-strong' ? 7 : 4.5
        if (r < need) bad.push(`${name}: ${tk} ${hex(fg)} on ${sk} ${hex(bgc)} = ${r.toFixed(2)} < ${need}`)
      }
    }
  }
  assert.deepEqual(bad, [], `文字与底色的对比度不达 WCAG：\n  ${bad.join('\n  ')}`)
})

t('② diff 行的底色可辨、行文达 AA', () => {
  const bad = []
  for (const name of THEMES) {
    const table = vars(themeBlock(name))
    const bg = resolve(table.get('--bg'), table)
    assert.ok(bg, `${name}: --bg 解析不出颜色`)
    for (const side of ['add', 'del']) {
      const line = resolve(table.get(`--diff-${side}-bg`), table)
      const ink = resolve(table.get(`--diff-${side}-ink`), table)
      assert.ok(line && ink, `${name}: --diff-${side}-bg/ink 解析不出颜色`)
      const rb = ratio(line, bg)
      const ri = ratio(ink, line)
      if (rb < 1.18) bad.push(`${name}: diff-${side} 底/页底 = ${rb.toFixed(2)}（看不出这一行有底色）`)
      if (ri < 4.5) bad.push(`${name}: diff-${side} 行文/底 = ${ri.toFixed(2)} < 4.5`)
    }
  }
  assert.deepEqual(bad, [], `diff 配色不达标：\n  ${bad.join('\n  ')}`)
})

t('③ 用户气泡与页底分得开（气泡靠底色而不是边框）', () => {
  const bad = []
  for (const name of THEMES) {
    const table = vars(themeBlock(name))
    const bg = resolve(table.get('--bg'), table)
    const bubble = resolve(table.get('--bubble'), table)
    assert.ok(bg && bubble, `${name}: --bg/--bubble 解析不出颜色`)
    const r = ratio(bubble, bg)
    if (r < 1.08) bad.push(`${name}: 气泡/页底 = ${r.toFixed(2)}`)
  }
  assert.deepEqual(bad, [], `气泡与页底几乎同色（看起来像没有气泡）：\n  ${bad.join('\n  ')}`)
})

t('④ 语法高亮每个颜色在每套主题下对代码底达 AA（≥4.5）', () => {
  const SYN = ['--syn-kw', '--syn-str', '--syn-com', '--syn-var', '--syn-num', '--syn-op']
  const bad = []
  for (const name of THEMES) {
    const table = vars(themeBlock(name))
    const codeBg = resolve(table.get('--code-bg'), table)
    assert.ok(codeBg, `${name}: --code-bg 解析不出颜色`)
    for (const key of SYN) {
      const ink = resolve(table.get(key), table)
      if (!ink) {
        bad.push(`${name}: ${key} 在 tokens.css 里缺定义（会掉回默认色）`)
        continue
      }
      const r = ratio(ink, codeBg)
      if (r < 4.5) bad.push(`${name}: ${key} ${hex(ink)} on --code-bg ${hex(codeBg)} = ${r.toFixed(2)} < 4.5`)
    }
  }
  assert.deepEqual(bad, [], `语法高亮对比度不达 WCAG AA：\n  ${bad.join('\n  ')}`)
})

t('⑤ 代码块与卡片/页底分得开（代码底 + 边框都能辨）', () => {
  const bad = []
  for (const name of THEMES) {
    const table = vars(themeBlock(name))
    const surface = resolve(table.get('--surface'), table)
    const codeBg = resolve(table.get('--code-bg'), table)
    const border = resolve(table.get('--code-border'), table)
    assert.ok(surface && codeBg && border, `${name}: --surface/--code-bg/--code-border 解析不出颜色`)
    const bgR = ratio(codeBg, surface)
    const borderR = ratio(border, surface)
    if (bgR < 1.1) bad.push(`${name}: --code-bg / --surface = ${bgR.toFixed(2)}`)
    if (borderR < 1.3) bad.push(`${name}: --code-border / --surface = ${borderR.toFixed(2)}（边框看不出来）`)
  }
  assert.deepEqual(bad, [], `代码块与卡片分不开：\n  ${bad.join('\n  ')}`)
})

t('⑥ 表面阶梯方向正确（卡片靠亮度差定义，不靠边框）', () => {
  // 真实踩过的坑（2026-12-28 操作者截图）：新加的四套主题把浅色主题的卡片调得比页底暗、
  // 深色主题的浮起层调得比卡片暗——整套界面糊成一片平面，「差点意思」。
  // 设计语言：深色 = 页底最暗、逐层提亮；浅色 = 页底带灰、卡片白、浮起层压暗。
  // 相邻层亮度差 ≥0.0015（近黑区 sRGB 差 3~5/255 即此量级，再小肉眼分不出）。
  const bad = []
  const MIN = 0.0015
  for (const name of THEMES) {
    const table = vars(themeBlock(name))
    const L = (k) => {
      const c = resolve(table.get(k), table)
      assert.ok(c, `${name}: ${k} 解析不出颜色`)
      return lum(c)
    }
    const bg = L('--bg')
    const rail = L('--rail')
    const surface = L('--surface')
    const s2 = L('--surface-2')
    const s3 = L('--surface-3')
    const hover = L('--hover')
    const dark = bg < 0.2
    const gap = (a, b, label) => {
      if (Math.abs(b - a) < MIN) bad.push(`${name}: ${label} 几乎同色（Δlum ${Math.abs(b - a).toFixed(4)} < ${MIN}）`)
    }
    gap(bg, rail, 'bg/rail')
    gap(rail, surface, 'rail/surface')
    gap(surface, s2, 'surface/surface-2')
    gap(s2, s3, 'surface-2/surface-3')
    gap(s3, hover, 'surface-3/hover')
    if (dark) {
      if (!(rail > bg && surface > rail && s2 > surface && s3 > s2 && hover > s3)) {
        bad.push(`${name}: 深色必须逐层提亮 bg<rail<surface<surface-2<surface-3<hover`)
      }
      // 卡片是主阅读面，必须明显浮在侧栏之上（原始缺陷：vscode-dark/darcula 卡片与侧栏几乎同亮）。
      if (surface - rail < 0.004) bad.push(`${name}: 深色卡片必须比侧栏亮 ≥0.004（实际 Δ${(surface - rail).toFixed(4)}）`)
    } else {
      // 浅色：页底带灰（不是白），卡片提亮到近白，浮起层逐层压暗。
      if (bg > 0.95) bad.push(`${name}: 浅色页底太接近白（lum ${bg.toFixed(3)}），卡片浮不起来`)
      if (surface < 0.97) bad.push(`${name}: 浅色卡片必须近白（lum ${surface.toFixed(3)} < 0.97），否则与页底糊成一片`)
      if (!(surface > bg && surface > rail)) bad.push(`${name}: 浅色卡片必须比页底/侧栏亮`)
      if (!(s2 < surface && s3 < s2 && hover < s3)) bad.push(`${name}: 浅色浮起层必须逐层压暗 surface>surface-2>surface-3>hover`)
    }
    if (Math.abs(L('--bubble') - bg) < 0.01) bad.push(`${name}: 气泡与页底亮度差 <0.01`)
  }
  assert.deepEqual(bad, [], `表面阶梯不成立（界面会糊成一片平面）：\n  ${bad.join('\n  ')}`)
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`contrast: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`contrast: 全部 ${cases.length} 个用例通过`)
