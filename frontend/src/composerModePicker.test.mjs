// 输入区工作模式选择器的静态回归测试（不启浏览器）。
//   node frontend/src/composerModePicker.test.mjs
//
// 工作模式是会话首条任务前唯一能设置的行为边界。该菜单若退回原生 select，深色主题会
// 再次出现系统白色弹层，也会丢失模式说明和限制信息；若锁定态仍可打开，就会造成前端
// 看似选中、后端拒绝的错觉。因此把这几个用户可见约束钉在输入区源码上。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const comp = readFileSync(new URL('./composer.jsx', import.meta.url), 'utf8')
const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')
const cases = []
const t = (name, fn) => cases.push([name, fn])

t('模式入口使用自定义深色弹层，而非原生 select', () => {
  assert.match(comp, /className="picker mode-picker"/, '模式入口必须复用 picker 容器')
  assert.match(comp, /className="picker-pop mode-pop"/, '模式入口必须渲染自定义弹层')
  assert.ok(!/mode-select|<select[\s\S]{0,200}modeCur/.test(comp), '不得退回原生 select')
  assert.match(css, /\.mode-pop\s*\{\s*min-width:\s*280px/, '模式弹层必须有独立宽度')
})

t('每个模式必须在选择前展示说明与限制标签', () => {
  assert.match(comp, /m\.description\s*\|\|\s*'未填写说明'/, '缺少模式说明')
  assert.match(comp, /m\.read_only\s*\?\s*'只读'/, '缺少只读标签')
  assert.match(comp, /m\.external\s*===\s*false\s*\?\s*'不加载外部'/, '缺少外部扩展标签')
  assert.match(comp, /m\.source\s*===\s*'workspace'\s*\?\s*'项目级'/, '缺少项目层级标签')
})

t('会话锁定时不能再打开或改动模式', () => {
  assert.match(comp, /disabled=\{!modeState\.selectable\}/, '锁定态必须禁用入口')
  assert.match(comp, /if \(!modeState\.selectable\) setModePickerOpen\(false\)/, '锁定后必须收起已开的菜单')
  assert.match(comp, /m\.name === 'default' \? '' : m\.name/, '默认模式仍必须映射为空选择值')
})

t('菜单支持外部点击与 Escape 收起', () => {
  assert.match(comp, /document\.addEventListener\('mousedown', closeOnOutside\)/, '缺少外部点击收起')
  assert.match(comp, /if \(e\.key === 'Escape'\) setModePickerOpen\(false\)/, '缺少 Escape 收起')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
