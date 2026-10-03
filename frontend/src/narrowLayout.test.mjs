// 撤销条在窄屏上的布局不变量（静态读 styles.css，不启浏览器）。
//
// 为什么值得钉住：这三条声明是**互相依赖**的，单独看每一条都像是无害的偏好。
//   1. 清单两段文字（文件名 / 目录）都设了 nowrap —— 不换行才能用省略号截断；
//   2. 不换行的文字把元素的 min-content 抬成了一整条路径的宽度；
//   3. `.undo-bar` 用 `margin: 0 auto` 居中。交叉轴上「两边 auto」会**顶掉**
//      flex 子项默认的 stretch，于是条子改成按内容定宽，跟着第 2 条一起变宽。
// 结果实测过：390px 屏上条子 726px，被 .main 的 overflow-x:hidden 裁掉一半 ——
// 撤销警告看不见就等于没有警告。给 `.undo-bar` 一个确定的 width 才能同时保住
// 「窄屏铺满」和「宽屏 900px 限宽」。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const css = readFileSync(fileURLToPath(new URL('./styles.css', import.meta.url)), 'utf8')

function block(selector) {
  const re = new RegExp(selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\s*\\{([^}]*)\\}')
  const m = re.exec(css)
  assert.ok(m, `styles.css 里找不到规则 ${selector} { … }`)
  return m[1]
}

const bar = block('.undo-bar')
const name = block('.undo-bar .ub-files .uf-name')
const dir = block('.undo-bar .ub-files .uf-dir')

const nowrap = (b) => /white-space:\s*nowrap/.test(b)
const hasWidth = (b) => /(^|[;{\s])width:\s*(?!auto)\S/.test(b)
const shrinks = (b) => /min-width:\s*0/.test(b)

let n = 0
const t = (msg, fn) => {
  fn()
  n++
  console.log(`  ok  ${msg}`)
}

t('清单里只要有 nowrap，条子就必须有确定的 width（auto margin 会顶掉 stretch）', () => {
  if (nowrap(name) || nowrap(dir)) {
    assert.ok(
      hasWidth(bar),
      '.uf-name/.uf-dir 是 nowrap，min-content 变成整条路径的宽度；' +
        '而 .undo-bar 的 margin:0 auto 让它按内容定宽 → 窄屏溢出被裁。' +
        '必须在 .undo-bar 上写死 width。',
    )
  }
})

t('nowrap 的那两段必须各自允许收缩（min-width:0 或 flex:none+max-width），否则省略号不生效', () => {
  for (const [sel, b] of [
    ['.undo-bar .ub-files .uf-name', name],
    ['.undo-bar .ub-files .uf-dir', dir],
  ]) {
    if (!nowrap(b)) continue
    const ok = shrinks(b) || (/flex:\s*none/.test(b) && /max-width:/.test(b))
    assert.ok(ok, `${sel} 既 nowrap 又不可收缩，会把整行顶宽`)
  }
})

t('条子仍受 max-width 限制（宽屏不许拉成一整行）', () => {
  assert.match(bar, /max-width:/)
})

/** @media 块：条件 + 花括号配平后的正文（本文件里只嵌套一层）。 */
function mediaBlocks() {
  const out = []
  const re = /@media[^{]*\{/g
  let m
  while ((m = re.exec(css))) {
    let i = m.index + m[0].length
    const end = i - 1
    let depth = 1
    while (i < css.length && depth > 0) {
      if (css[i] === '{') depth++
      else if (css[i] === '}') depth--
      i++
    }
    out.push({ cond: m[0].slice(0, end).trim(), body: css.slice(end + 1, i - 1) })
    re.lastIndex = m.index + 1
  }
  return out
}

/** 断点 ≤ 600px 的窄屏规则。 */
const narrow = () =>
  mediaBlocks().filter((b) => {
    const m = /max-width:\s*(\d+)px/.exec(b.cond)
    return m && Number(m[1]) <= 600
  })

t('三列读数表必须有窄屏堆叠规则（表格自动布局会被判读句撑破）', () => {
  // 触发条件：这张表确实是「标签 + 读数 + 一句判读」的三列表。
  assert.ok(/\.storage-card \.sc-hint/.test(css), '判读列不见了 —— 守卫与被守的样式脱钩，先确认组件是否还在')
  const hit = narrow().some((b) =>
    /\.storage-card \.sc-table tr\s*\{[^}]*display:\s*(grid|flex|block)/.test(b.body),
  )
  assert.ok(
    hit,
    '.sc-table 是 <table>，宽度取各列 min-content 之和；标签列 nowrap + 判读长句 = 表格比卡片宽，' +
      '多出来的列被 .settings-panel 直接裁掉（实测 390px 屏上整列判读消失在屏幕外）。' +
      '必须在窄屏把行改成堆叠布局。',
  )
})

/** 断点 ≤ 700px 的窄屏规则（移动端优化段，比上面 600px 那一档宽一档）。 */
const narrow700 = () =>
    mediaBlocks().filter((b) => {
      const m = /max-width:\s*(\d+)px/.exec(b.cond)
      return m && Number(m[1]) <= 700
    })

t('待执行队列条必须有确定的 width（否则右端的 ✎/✕ 被裁到屏幕外，点不到）', () => {
  // 与 .undo-bar 完全同因：正文段用省略号（nowrap）→ min-content 抬成一整行文字的宽度；
  // 而 `.queue-bar` 用 `margin: 0 auto` 居中，交叉轴上 auto margin 会顶掉 flex 子项默认的
  // stretch → 条子改成按内容定宽 → 360px 屏上撑出屏幕，被 .main 的 overflow-x:hidden 裁掉。
  // 被裁的正是右端：用户报的「待执行点不到 ✕」就是这个。
  assert.ok(nowrap(block('.qb-text')), '前提变了：.qb-text 不再 nowrap（省略号）时这条守卫要重新评估')
  assert.ok(
    hasWidth(block('.queue-bar')),
    '.queue-bar 必须写死 width（与 .undo-bar 同一处事故）：不写就按内容定宽，' +
      '窄屏溢出被 .main 裁掉，右端的编辑/撤销按钮落在屏外点不到。',
  )
})

t('窄屏下待执行条与发送区的按钮必须够大、且整组不越出屏幕', () => {
  const wide = narrow700().filter((b) =>
    /\.qb-act\s*\{[^}]*width:\s*(3[0-9]|4[0-9])px/.test(b.body),
  )
  assert.ok(
    wide.length > 0,
    '窄屏缺少 .qb-act 的放大规则：12px 字号 + 2px padding（约 20×16px）手指点不中，' +
      '而这正是用户报的「点不到 ✕」。',
  )
  assert.ok(
    narrow700().some((b) => /\.composer-bar\s*\{[^}]*flex-wrap:\s*wrap/.test(b.body)),
    '.composer-bar 在窄屏必须允许换行：一行放不下「附件 + 只读 + 模型 + 插入 + 排队 + 停止」时，' +
      '末位按钮（停止/发送）会被挤出屏幕 —— 看得见样式、点不到按钮。',
  )
  assert.ok(
    narrow700().some((b) => /\.cb-actions\s*\{[^}]*margin-left:\s*auto/.test(b.body)),
    '换行后的按钮组必须靠右独占一行（margin-left:auto），否则它会贴着左边、与内容混在一起。',
  )
})

console.log(`\n全部 ${n} 个用例通过`)
