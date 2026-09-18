// `images.js` 的单测：图片类型判定、DataTransfer 提取、以及「+」附件入口的 accept 契约。
//
// 只覆盖**纯函数**（imageMimeOf / pickImageFiles / ACCEPT_IMAGE_ATTR）：
// fileToImage / compressImage 依赖 FileReader / canvas / Image，属浏览器环境，
// 由 e2e（真实浏览器）覆盖，不在 node 单测里造假 DOM。
//
// 运行：node src/images.test.mjs

import assert from 'node:assert/strict'
import { imageMimeOf, pickImageFiles, ACCEPT_IMAGE_ATTR, IMAGE_EXT_MIME } from './images.js'

const t = (name, fn) => {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    console.error(`  FAIL ${name}\n     ${e.message}`)
    process.exitCode = 1
  }
}

console.log('images')

// ---------------- imageMimeOf ----------------

t('标准 image/* MIME 直接接受', () => {
  assert.equal(imageMimeOf({ type: 'image/png', name: 'a.png' }), 'image/png')
  assert.equal(imageMimeOf({ type: 'image/jpeg', name: 'a.jpg' }), 'image/jpeg')
  assert.equal(imageMimeOf({ type: 'image/webp', name: 'a.webp' }), 'image/webp')
})

t('File.type 为空时按扩展名兜底（截图工具/Office 来源）', () => {
  assert.equal(imageMimeOf({ type: '', name: 'shot.PNG' }), 'image/png')
  assert.equal(imageMimeOf({ type: '', name: 'x.jpeg' }), 'image/jpeg')
})

t('非图片返回 null', () => {
  assert.equal(imageMimeOf({ type: 'text/plain', name: 'a.txt' }), null)
  assert.equal(imageMimeOf({ type: 'application/pdf', name: 'a.pdf' }), null)
  assert.equal(imageMimeOf(null), null)
  assert.equal(imageMimeOf({ type: '', name: 'noext' }), null)
})

// ---------------- ACCEPT_IMAGE_ATTR（“+”按钮的 accept 契约）----------------
//
// 关键不变量：<input accept> 允许选择的类型，必须与 imageMimeOf 实际接受的类型一致。
// 若不一致，用户能选中却在 addImageFiles 里被静默忽略（表现为「点了加号选图没反应」）。

t('ACCEPT_IMAGE_ATTR 由 IMAGE_EXT_MIME 派生，覆盖全部受支持后缀', () => {
  const expected = Object.keys(IMAGE_EXT_MIME).map((e) => `.${e}`).join(',')
  assert.equal(ACCEPT_IMAGE_ATTR, expected)
  for (const ext of Object.keys(IMAGE_EXT_MIME)) {
    assert.ok(ACCEPT_IMAGE_ATTR.includes(`.${ext}`), `accept 缺少 .${ext}`)
  }
})

t('accept 中每个后缀都能被 imageMimeOf 接受（选择器与实际判定闭环）', () => {
  for (const ext of ACCEPT_IMAGE_ATTR.split(',')) {
    const bare = ext.replace(/^\./, '')
    assert.ok(imageMimeOf({ type: '', name: `f.${bare}` }), `accept 声明了 ${ext} 但 imageMimeOf 不接受`)
    assert.ok(imageMimeOf({ type: '', name: `f.${bare.toUpperCase()}` }), `大写后缀 ${ext} 也应接受`)
  }
})

// ---------------- pickImageFiles ----------------

t('从 DataTransfer items 提取图片（kind=file）', () => {
  const dt = {
    items: [
      { kind: 'file', getAsFile: () => ({ type: 'image/png', name: 'a.png' }) },
      { kind: 'string', getAsFile: () => null },
      { kind: 'file', getAsFile: () => ({ type: 'image/jpeg', name: 'b.jpg' }) },
    ],
  }
  assert.deepEqual(pickImageFiles(dt).map((f) => f.name), ['a.png', 'b.jpg'])
})

t('items 里没有图片时回退 files 字段', () => {
  const dt = {
    items: [{ kind: 'file', getAsFile: () => ({ type: 'text/plain', name: 'a.txt' }) }],
    files: [{ type: 'image/webp', name: 'c.webp' }],
  }
  assert.deepEqual(pickImageFiles(dt).map((f) => f.name), ['c.webp'])
})

t('items 已给出图片时不再重复取 files（避免同一文件两份）', () => {
  const dt = {
    items: [{ kind: 'file', getAsFile: () => ({ type: 'image/png', name: 'a.png' }) }],
    files: [{ type: 'image/png', name: 'a.png' }],
  }
  assert.equal(pickImageFiles(dt).length, 1)
})

t('非图片全被过滤；空/undefined 返回空数组（不抛）', () => {
  assert.deepEqual(pickImageFiles({ files: [{ type: 'application/zip', name: 'z.zip' }] }), [])
  assert.deepEqual(pickImageFiles(undefined), [])
  assert.deepEqual(pickImageFiles({}), [])
})
