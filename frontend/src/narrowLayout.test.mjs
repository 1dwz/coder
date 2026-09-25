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

console.log(`\n全部 ${n} 个用例通过`)
