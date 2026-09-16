// 单测：Markdown 渲染缓存与有界 LRU。
//
// 回归目标（对应实测缺陷：全树无 memo 导致每秒约 6 万次重复 marked+DOMPurify）：
// 1. 同一 text 只渲染一次（命中缓存）—— 这是消除重复解析的核心断言。
// 2. 不同 text 各自渲染，不串味。
// 3. 容量有界：超过上限必须驱逐最久未使用的一条（7x24 前端不得无界增长）。
// 4. 命中会把条目提升为「最近使用」，从而不被优先驱逐。
//
// 运行：node frontend/src/markdownCache.test.mjs

import assert from 'node:assert/strict'
import { LruCache, renderMarkdownCached, clearMarkdownCache, markdownCache, MARKDOWN_CACHE_MAX } from './markdownCache.js'

let passed = 0
let failed = 0
function test(name, fn) {
  try {
    fn()
    passed++
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.log(`FAIL  ${name}\n      ${e.message}`)
  }
}

console.log('markdownCache:')

test('同一 text 只渲染一次（命中缓存，不重复解析）', () => {
  clearMarkdownCache()
  let calls = 0
  const render = (t) => { calls++; return `<p>${t}</p>` }
  const a = renderMarkdownCached('你好', render)
  const b = renderMarkdownCached('你好', render)
  const c = renderMarkdownCached('你好', render)
  assert.equal(calls, 1, `同一文本应只渲染一次，实际 ${calls} 次`)
  assert.equal(a, '<p>你好</p>')
  assert.equal(b, a)
  assert.equal(c, a)
})

test('回归：模拟 N 个已定稿块被反复重渲染，渲染次数恒为 N 而非 N×tick', () => {
  clearMarkdownCache()
  let calls = 0
  const render = (t) => { calls++; return `<p>${t}</p>` }
  const blocks = Array.from({ length: 200 }, (_, i) => `块 ${i}`)
  // 首轮：每个块各渲染一次
  for (const t of blocks) renderMarkdownCached(t, render)
  assert.equal(calls, 200)
  // 其后 60 次「打字机 tick 引发的全树重渲染」：一次都不应再解析
  for (let tick = 0; tick < 60; tick++) {
    for (const t of blocks) renderMarkdownCached(t, render)
  }
  assert.equal(calls, 200, `60 次全树重渲染后仍应只解析 200 次，实际 ${calls}`)
})

test('不同 text 各自渲染且内容不串味', () => {
  clearMarkdownCache()
  const render = (t) => `<p>${t}</p>`
  assert.equal(renderMarkdownCached('A', render), '<p>A</p>')
  assert.equal(renderMarkdownCached('B', render), '<p>B</p>')
  assert.equal(renderMarkdownCached('A', render), '<p>A</p>')
  assert.equal(markdownCache.size, 2)
})

test('空文本返回空串且不占用缓存、不调用 render', () => {
  clearMarkdownCache()
  let calls = 0
  const render = (t) => { calls++; return 'X' }
  assert.equal(renderMarkdownCached('', render), '')
  assert.equal(renderMarkdownCached(null, render), '')
  assert.equal(renderMarkdownCached(undefined, render), '')
  assert.equal(calls, 0, '空文本不应触达渲染函数')
  assert.equal(markdownCache.size, 0)
})

test('非字符串输入被归一化为字符串作键', () => {
  clearMarkdownCache()
  const render = (t) => `<p>${t}</p>`
  assert.equal(renderMarkdownCached(42, render), '<p>42</p>')
  assert.equal(renderMarkdownCached('42', render), '<p>42</p>')
  assert.equal(markdownCache.size, 1, '数字 42 与字符串 "42" 应共享同一条缓存')
})

console.log('\nLruCache:')

test('容量非法时立刻报错（避免静默退化为无界）', () => {
  assert.throws(() => new LruCache(0), /正整数/)
  assert.throws(() => new LruCache(-1), /正整数/)
  assert.throws(() => new LruCache(1.5), /正整数/)
})

test('超出上限驱逐最久未使用的一条（内存有界）', () => {
  const c = new LruCache(3)
  c.set('a', 1)
  c.set('b', 2)
  c.set('c', 3)
  assert.equal(c.size, 3)
  c.set('d', 4)                       // 驱逐 a
  assert.equal(c.size, 3, '容量必须恒定在上限')
  assert.equal(c.get('a'), undefined, 'a 应被驱逐')
  assert.equal(c.get('b'), 2)
  assert.equal(c.get('d'), 4)
})

test('命中会提升为最近使用，从而不被优先驱逐', () => {
  const c = new LruCache(3)
  c.set('a', 1)
  c.set('b', 2)
  c.set('c', 3)
  c.get('a')                          // a 提升为最近使用
  c.set('d', 4)                       // 应驱逐 b（而非 a）
  assert.equal(c.get('a'), 1, 'a 被访问过，不应被驱逐')
  assert.equal(c.get('b'), undefined, 'b 才是最久未使用的')
})

test('重复 set 同一 key 不增长容量且更新值', () => {
  const c = new LruCache(2)
  c.set('a', 1)
  c.set('a', 9)
  assert.equal(c.size, 1)
  assert.equal(c.get('a'), 9)
})

test('取值不存在的 key 返回 undefined', () => {
  const c = new LruCache(2)
  assert.equal(c.get('nope'), undefined)
  assert.equal(c.size, 0)
})

test('真实缓存容量上限符合常量声明', () => {
  assert.equal(markdownCache.max, MARKDOWN_CACHE_MAX)
  assert.ok(MARKDOWN_CACHE_MAX > 0 && Number.isInteger(MARKDOWN_CACHE_MAX))
})

console.log(`\n${passed} passed, ${failed} failed`)
process.exit(failed === 0 ? 0 : 1)
