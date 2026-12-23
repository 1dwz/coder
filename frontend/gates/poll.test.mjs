/**
 * 门禁：`usePoll` 的过期读数判据（`frontend/src/state/poll-key.ts`）。
 *
 * 为什么值得门禁：切会话时旧 `useState` 里的 data 会继续被当成当前事实画在新会话下，
 * 或在请求失败时永远留着——队列操作甚至可能拿新会话 id + 旧 item id 发 DELETE。
 * 判据是纯函数：key 由 deps + enabled 决定；key 不匹配时 data/error 立即作废为
 * undefined / null；相同 key（reload）保数据。
 *
 * 反向对照：把 `freshData` 改成不看 key 直接返回 entry.data（或删掉 key 比较）→ ① 红。
 */
import assert from 'node:assert/strict'

import { freshData, freshError, pollKey } from '../src/state/poll-key.ts'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('① key 随会话 id 变化；同 deps 稳定；enabled 也参与 key', () => {
  const a = pollKey(true, ['s1'])
  const b = pollKey(true, ['s2'])
  assert.notEqual(a, b)
  assert.equal(a, pollKey(true, ['s1']), '同一组 deps 必须得到同一个 key')
  assert.notEqual(a, pollKey(false, ['s1']), '未启用与启用的缓存不能混用')
})

t('② key 不匹配时旧 data 立即作废（不会把 A 会话的消息/队列画在 B 会话下）', () => {
  const keyA = pollKey(true, ['sA'])
  const keyB = pollKey(true, ['sB'])
  const entry = { key: keyA, data: { messages: ['来自 A 的消息'], queue: [{ id: 99 }] } }
  assert.deepEqual(freshData(entry, keyA), entry.data, '当前会话自己的读数照常返回')
  assert.equal(freshData(entry, keyB), undefined, '切到 B 后 A 的读数必须立即不可见')
  assert.equal(freshData(null, keyA), undefined)
})

t('③ key 不匹配时旧 error 也不显示；reload 同 key 保留读数', () => {
  const keyA = pollKey(true, ['sA'])
  const keyB = pollKey(true, ['sB'])
  const errA = { key: keyA, error: 'A 会话读取失败' }
  assert.equal(freshError(errA, keyA), 'A 会话读取失败')
  assert.equal(freshError(errA, keyB), null, 'B 会话不能显示 A 会话的报错')
  assert.equal(freshError(null, keyA), null)

  // reload 只递增 tick 不改 deps：key 不变，旧 data 仍可用于同会话刷新展示。
  const entry = { key: keyA, data: ['same-session'] }
  assert.deepEqual(freshData(entry, pollKey(true, ['sA'])), ['same-session'])
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`poll: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`poll: 全部 ${cases.length} 个用例通过`)
