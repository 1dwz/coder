// composerInput.js 的单测：提交内容拼装 + 「有内容可提交」判据。
//   node frontend/src/composerInput.test.mjs
//
// 这两个判据原先内联在 App.jsx 的三个提交入口里（发送 / 运行中插入 / 排队），
// 三处必须同口径，而此前**没有任何测试**看着它们。
import assert from 'node:assert/strict'

import { composeSubmitContent, hasSubmittableInput } from './composerInput.js'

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

await runCases(cases)
