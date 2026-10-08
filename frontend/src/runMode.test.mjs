// startChat / queueChat 的请求体断言（无框架，node 直接跑）：
//   node frontend/src/runMode.test.mjs
//
// 为什么值得单独测：只读模式的**唯一**前端责任就是把 `mode` 原样送到后端。
// 送错有两种后果，且都不会报错——
//   1) 漏送 → 用户勾了「只读」，任务却以全能力执行（静默扩权）；
//   2) 空值序列化成 `"default"` 之外的脏值 → 后端按 400 拒收，任务提交不出去。
// 这两条都在 HTTP 边界上，看 JSX 是看不出来的。
import assert from 'node:assert/strict'
import { startChat, queueChat, getPresets } from './api.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 替身 fetch：记录 (path, options) 并回一个空 JSON 响应。
function capture() {
  const seen = []
  globalThis.fetch = async (path, opts) => {
    seen.push({ path, opts })
    return { ok: true, status: 200, json: async () => ({ id: 'r1' }) }
  }
  return seen
}
const bodyOf = (seen, i = 0) => JSON.parse(seen[i].opts.body)

t('startChat：未指定模式时请求体不含 mode 键（后端按默认全能力解释）', async () => {
  const seen = capture()
  await startChat('s1', 'hi', [])
  const b = bodyOf(seen)
  assert.equal(b.session_id, 's1')
  assert.ok(!('mode' in b), `不该出现 mode：${JSON.stringify(b)}`)
})

t('startChat：预设名（minimal）同样原样送出，前端不硬编码模式清单', async () => {
  const seen = capture()
  await startChat('s1', 'hi', [], 'minimal')
  assert.equal(bodyOf(seen).mode, 'minimal')
})

t('startChat：内部回退模式（plan）也原样送——能不能用由后端判，前端不替它过滤', async () => {
  // 前端**故意不**维护「哪些模式名合法」的副本：那份副本一定会与后端 `GET /api/modes` 漂移，
  // 而漂移的症状是「前端放行一个后端会 400 的值」或反过来（静默改掉用户的意图）。
  const seen = capture()
  await startChat('s1', 'hi', [], 'plan')
  assert.equal(bodyOf(seen).mode, 'plan')
})

t('startChat：预设名（minimal）同样原样送出，前端不硬编码模式清单', async () => {
  const seen = capture()
  await startChat('s1', 'hi', [], 'minimal')
  assert.equal(bodyOf(seen).mode, 'minimal')
})

t('queueChat：预设名同样透传（漏送等于静默扩权）', async () => {
  const seen = capture()
  await queueChat('s1', 'hi', [], 'minimal')
  assert.equal(bodyOf(seen).mode, 'minimal')
})

t('getPresets：命中 /api/presets（模式清单由后端下发，不写死在前端）', async () => {
  const seen = capture()
  await getPresets()
  assert.equal(seen[0].path, '/api/presets')
})

t('queueChat：排队任务同样带 mode（出队时落成 run，漏送等于静默扩权）', async () => {
  const seen = capture()
  await queueChat('s1', 'hi', [], 'minimal')
  const b = bodyOf(seen)
  assert.equal(b.mode, 'minimal')
  assert.equal(seen[0].path, '/api/sessions/s1/queue')
})

t('queueChat：未指定模式时同样不带 mode 键', async () => {
  const seen = capture()
  await queueChat('s1', 'hi', undefined)
  const b = bodyOf(seen)
  assert.ok(!('mode' in b), `不该出现 mode：${JSON.stringify(b)}`)
  assert.deepEqual(b.images, [], 'images 缺省要补空数组（后端按必填解析）')
})

t('images 缺省与 mode 同时缺省时仍能提交（老调用点不炸）', async () => {
  const seen = capture()
  await startChat('s1', 'hi')
  const b = bodyOf(seen)
  assert.deepEqual(b.images, [])
  assert.ok(!('mode' in b))
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
