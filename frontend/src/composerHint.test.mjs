// 输入区占位提示的按屏选词（纯函数 + 静态读 App.jsx，不启浏览器）。
//   node frontend/src/composerHint.test.mjs
//
// 为什么值得钉住：
//   1. 两种屏必须给出**不同**的文案。手机上那段长提示要占三行，会把输入区
//      （屏幕上最贵的一块地方）压掉一半；若两处写成同一个字符串，等于这件事没做。
//   2. 短文案必须保留**操作**（Enter / Ctrl+Enter / @ 这类能照着做的键名），
//      只砍解释。把操作一起砍掉，用户就再也学不会「执行中怎么排队、怎么纠偏」。
//   3. 提示必须**跟着 busy 变**：执行中按 Enter 是排队而不是发送，文案说错就是误导。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { composerHint, HINT_BUSY, HINT_IDLE, HINT_GOAL } from './composerHint.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('Goal 模式占位符优先于忙/闲与宽窄屏（且是短文案）', () => {
  assert.equal(composerHint({ goalMode: true, busy: false, narrow: false }), HINT_GOAL)
  assert.equal(composerHint({ goalMode: true, busy: true, narrow: true }), HINT_GOAL,
    'Goal 模式下即使会话忙，占位符也不变')
  assert.ok(HINT_GOAL.length <= 12, 'Goal 占位符要短（前缀已有 Goal 徽标）')
})

t('四种组合各有明确取值，且忙/闲两态文案不同', () => {
  assert.equal(composerHint({ busy: false, narrow: false }), HINT_IDLE.long)
  assert.equal(composerHint({ busy: false, narrow: true }), HINT_IDLE.short)
  assert.equal(composerHint({ busy: true, narrow: false }), HINT_BUSY.long)
  assert.equal(composerHint({ busy: true, narrow: true }), HINT_BUSY.short)
  assert.notEqual(HINT_BUSY.short, HINT_IDLE.short, '忙闲两态必须说出不同的提交方式')
  assert.equal(composerHint(), HINT_IDLE.long, '缺参按「空闲 + 宽屏」')
})

t('窄屏文案必须真的更短（否则等于没换）', () => {
  assert.ok(
    HINT_IDLE.short.length < HINT_IDLE.long.length,
    `空闲短文案没有变短：${HINT_IDLE.short.length} vs ${HINT_IDLE.long.length}`,
  )
  assert.ok(
    HINT_BUSY.short.length < HINT_BUSY.long.length,
    `执行中短文案没有变短：${HINT_BUSY.short.length} vs ${HINT_BUSY.long.length}`,
  )
  // 三行提示的来源是长度：>60 字在 360px 屏上必然换到第三行。
  assert.ok(HINT_BUSY.short.length <= 40, '执行中的短文案要能一行放下')
  assert.ok(HINT_IDLE.short.length <= 40, '空闲短文案要能一行放下')
})

t('短文案保留可执行的操作键名（只砍解释，不砍怎么用）', () => {
  assert.match(HINT_BUSY.short, /Enter 排队/, '执行中说清 Enter = 排队')
  assert.match(HINT_BUSY.short, /Ctrl\+Enter/, '执行中说清 Ctrl+Enter = 插入纠偏')
  assert.match(HINT_IDLE.short, /Enter 发送/, '空闲时说清 Enter = 发送')
  assert.match(HINT_IDLE.short, /@/, '空闲时保留 @ 引用文件这一入口')
  // 长文案里那些「为什么」的补充仍在（宽屏有地方说，别顺手删掉）
  assert.match(HINT_BUSY.long, /完成后自动开始/)
  assert.match(HINT_IDLE.long, /大段文本自动存为附件/)
})

t('输入区的占位符必须走 composerHint（不许写死长句）', () => {
  // 输入区已搬到 `composer.jsx`（自 App.jsx 抽出）：守卫必须跟着文案走，
  // 否则拆分当轮它会静默失效（实测：按 App.jsx 写死的旧断言直接变红就是靠这个）。
  const comp = readFileSync(new URL('./composer.jsx', import.meta.url), 'utf8')
  assert.match(
    comp,
    /placeholder=\{composerHint\(/,
    '输入框占位符必须按屏选词：placeholder={composerHint({ busy, narrow })}',
  )
  assert.ok(
    !/placeholder=\{busy\s*\n?\s*\?/.test(comp),
    'composer.jsx 里还有内联的「busy ? 长文案 : 长文案」，应改用 composerHint',
  )
  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  // 窄屏判据必须与移动端样式断点一致（700px），否则会出现「样式已按手机排版、
  // 文案还是长句」的错配。
  assert.match(app, /matchMedia\([`']\(max-width: 700px\)[`']\)|max-width: \$\{maxWidth\}px/, 
    '窄屏判据必须用与移动端样式相同的 700px 断点')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
