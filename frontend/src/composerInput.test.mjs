// composerInput.js 的单测：提交内容拼装 + 「有内容可提交」判据。
//   node frontend/src/composerInput.test.mjs
//
// 这两个判据原先内联在 App.jsx 的三个提交入口里（发送 / 运行中插入 / 排队），
// 三处必须同口径，而此前**没有任何测试**看着它们。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { composeSubmitContent, hasSubmittableInput, stripGoalTrigger } from './composerInput.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

t('只有正文：原样 trim，不附加任何东西', () => {
  const r = composeSubmitContent({ input: '  帮我看下这个 bug  ', pastes: [], images: [] })
  assert.equal(r.contentWithRefs, '帮我看下这个 bug')
  assert.deepEqual(r.images, [])
})

t('大文本附件以 `@路径` 另起一行附加，正文不被撑大', () => {
  const r = composeSubmitContent({
    input: '总结这两份日志',
    pastes: [{ path: '.tmp/a.log', bytes: 90000 }, { path: '.tmp/b.log', bytes: 120000 }],
    images: [],
  })
  // 正文 + 换行 + 两条 @引用（空格分隔）
  assert.equal(r.contentWithRefs, '总结这两份日志\n@.tmp/a.log @.tmp/b.log')
  // 关键：附件**内容**不在这里（几万字的粘贴不该一次顶满上下文）
  assert.ok(!r.contentWithRefs.includes('90000'))
})

t('只贴了附件、没打字：正文回落「请阅读以下附件」而不是空串', () => {
  const r = composeSubmitContent({ input: '   ', pastes: [{ path: '.tmp/a.log' }], images: [] })
  assert.equal(r.contentWithRefs, '请阅读以下附件\n@.tmp/a.log')
  assert.notEqual(r.contentWithRefs.trim(), '', '空正文会被后端当空消息拒掉')
})

t('图片只保留 mime/data，本地预览字段不进请求体', () => {
  const r = composeSubmitContent({
    input: '看图',
    pastes: [],
    images: [{ mime: 'image/png', data: 'AAA', url: 'blob:http://x/1', w: 800 }],
  })
  assert.deepEqual(r.images, [{ mime: 'image/png', data: 'AAA' }])
  assert.deepEqual(Object.keys(r.images[0]).sort(), ['data', 'mime'])
})

t('空输入：三者都空时正文为空串、图片空数组（不抛）', () => {
  const r = composeSubmitContent({ input: '', pastes: [], images: [] })
  assert.equal(r.contentWithRefs, '')
  assert.deepEqual(r.images, [])
})

t('入参缺失（undefined / null）不抛', () => {
  for (const bad of [{}, { input: null, pastes: null, images: null }]) {
    const r = composeSubmitContent(bad)
    assert.equal(typeof r.contentWithRefs, 'string')
    assert.deepEqual(r.images, [])
  }
})

t('hasSubmittableInput：三者任一非空即可提交', () => {
  // 全空 → 不可提交
  assert.equal(hasSubmittableInput({ input: '', images: [], pastes: [] }), false)
  assert.equal(hasSubmittableInput({ input: '   ', images: [], pastes: [] }), false, '纯空白不算')
  // 只有正文
  assert.equal(hasSubmittableInput({ input: 'x', images: [], pastes: [] }), true)
  // 只有图片（只贴图不打字是常见用法，判据漏了它发送键会变灰）
  assert.equal(hasSubmittableInput({ input: '', images: [{ mime: 'image/png', data: 'A' }], pastes: [] }), true)
  // 只有大文本附件
  assert.equal(hasSubmittableInput({ input: '', images: [], pastes: [{ path: '.tmp/a.log' }] }), true)
})

t('hasSubmittableInput：入参缺失不抛，按「空」处理', () => {
  assert.equal(hasSubmittableInput({}), false)
  assert.equal(hasSubmittableInput({ input: null, images: null, pastes: null }), false)
})

t('stripGoalTrigger：只摘 /goal 命令词，其余文本原样保留', () => {
  // 2026-10-18 用户报的缺陷：切到 Goal 模式时输入框里的已有文本被整段吞掉。
  // 修法是「只删触发词」，因此这里逐个情形钉住「其它字符一个都不能少」。
  assert.equal(stripGoalTrigger('/goal'), '')
  assert.equal(stripGoalTrigger('/goal '), '')
  assert.equal(stripGoalTrigger('/goal 把登录修好'), '把登录修好')
  assert.equal(stripGoalTrigger('  /goal   把登录修好'), '把登录修好')
  assert.equal(stripGoalTrigger('/goal\n把登录修好'), '把登录修好')
  // 大写也认（用户可能手打 /GOAL）
  assert.equal(stripGoalTrigger('/GOAL 做事'), '做事')
  // 已写了一半的正文里带 @引用：必须逐字保留
  assert.equal(stripGoalTrigger('/goal 把 @src/a.rs 里的 X 改成 Y'), '把 @src/a.rs 里的 X 改成 Y')
  // 没有命令词时**一个字都不动**（这是本函数最容易写错的地方：
  // 用 split 或全局 replace 会把正文里出现的 "/goal" 也删掉）
  assert.equal(stripGoalTrigger('把 @src/a.rs 改成 Y'), '把 @src/a.rs 改成 Y')
  assert.equal(stripGoalTrigger('看看 /goal 是怎么实现的'), '看看 /goal 是怎么实现的')
  // 命令词必须整词匹配：`/goals` / `/goalx` 不是 /goal 命令
  assert.equal(stripGoalTrigger('/goals 做事'), '/goals 做事')
  assert.equal(stripGoalTrigger('/goalx'), '/goalx')
  // 空值与缺参
  assert.equal(stripGoalTrigger(''), '')
  assert.equal(stripGoalTrigger(null), '')
  assert.equal(stripGoalTrigger(undefined), '')
})

// 接线：超长粘贴落盘失败时不得丢内容。
//
// 缺陷（2026-10-18）：`composer.jsx` 的 onPaste 在**同步阶段**无条件 `preventDefault()`
// （浏览器默认粘贴只能在同步阶段拦下），却不看 `saveLargePaste` 的返回值。后端重启窗口 /
// 网络失败时落盘失败：那段长文本既没进附件、也没进输入框 → 直接丢失（只留一条错误横幅）。
// 反向对照：删掉 `.then((ok) => …)` 那半段（退回只调 `saveLargePaste(text)`）→ 本条红。
t('接线：超长粘贴必须消费落盘结果，失败时把文本放回输入框', () => {
  const comp = readFileSync(new URL('./composer.jsx', import.meta.url), 'utf8')
  assert.match(comp, /Promise\.resolve\(saveLargePaste\(text\)\)\.then\(/, '必须等待落盘结果')
  assert.match(comp, /setInput\(\(prev\) => \(prev \?/, '失败回退：必须把文本并回输入框')
})

await runCases(cases)
