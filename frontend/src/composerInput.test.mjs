// composerInput.js 的单测：提交内容拼装 + 「有内容可提交」判据。
//   node frontend/src/composerInput.test.mjs
//
// 这两个判据原先内联在 App.jsx 的三个提交入口里（发送 / 运行中插入 / 排队），
// 三处必须同口径，而此前**没有任何测试**看着它们。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { composeSubmitContent, hasSubmittableInput, spliceMentionTrigger, stripGoalTrigger } from './composerInput.js'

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

t('spliceMentionTrigger：把触发段换成插入文本；空插入 = 只删触发段', () => {
  // 2026-10-21 实测缺陷：从候选里选 `/goal` 时，输入框里往往只有 `/` / `/go`（没打全），
  // 而旧实现把「删触发词」交给 `enterGoalMode → stripGoalTrigger`（只认字符串开头的
  // 字面 `/goal`）→ 那截前缀留在框里，与之后写的目标拼成 `/把登录修好`。
  // 判据：删触发段必须按**它实际所在的位置**（start..pos）做。
  assert.equal(spliceMentionTrigger('/', 0, 1, ''), '', '打 `/` 选 goal：触发段整段删掉')
  assert.equal(spliceMentionTrigger('/go', 0, 3, ''), '', '打 `/go` 选 goal：同理')
  assert.equal(spliceMentionTrigger('/goa', 0, 4, ''), '')
  // 前面已有正文：只删触发段，正文逐字保留（不得 trim、不得动标点）
  assert.equal(spliceMentionTrigger('修复bug /go', 6, 9, ''), '修复bug ', '正文原样，触发段删掉')
  assert.equal(spliceMentionTrigger('修复bug\n/g', 6, 8, ''), '修复bug\n')
  // 普通候选（技能/流程命令）走同一条实现：把触发段换成 `/name `
  assert.equal(spliceMentionTrigger('/spec', 0, 5, '/specify '), '/specify ')
  assert.equal(spliceMentionTrigger('看 /spe', 2, 6, '/specify '), '看 /specify ')
  // `@` 同理
  assert.equal(spliceMentionTrigger('@src', 0, 4, '@src/a.js '), '@src/a.js ')
  // 光标之后还有内容：不得被吞
  assert.equal(spliceMentionTrigger('/g 后面的字', 0, 2, ''), ' 后面的字')
})

t('spliceMentionTrigger：越界/缺参一律夹到安全范围（不抛、不吞字）', () => {
  // 索引来自 DOM 的 selectionStart，与受控值之间可能差一拍
  assert.equal(spliceMentionTrigger('/go', 0, 99, ''), '', 'pos 超出长度 → 夹到末尾')
  assert.equal(spliceMentionTrigger('/go', -5, 3, ''), '')
  assert.equal(spliceMentionTrigger('/go', 3, 1, ''), '/go', 'start>pos → 视为空区间，原样返回')
  assert.equal(spliceMentionTrigger('', 0, 0, ''), '')
  assert.equal(spliceMentionTrigger(null, 0, 0, ''), '')
  assert.equal(spliceMentionTrigger(undefined, 0, 0, 'x'), 'x')
  assert.equal(spliceMentionTrigger('/go', 0, 3, undefined), '')
})

// 接线：超长粘贴落盘失败时不得丢内容。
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
