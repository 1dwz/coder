/**
 * 门禁：`usePoll` 的过期读数判据（`frontend/src/state/poll-key.ts`）与 `hooks.ts` 的接线。
 *
 * 为什么值得门禁：切会话时旧 `useState` 里的 data 会继续被当成当前事实画在新会话下，
 * 或在请求失败时永远留着——队列操作甚至可能拿新会话 id + 旧 item id 发 DELETE。
 * 判据分两层：
 * - 纯函数（`poll-key.ts`）：key 由 deps + enabled 决定；key 不匹配时 data/error 立即作废为
 *   undefined / null；相同 key（reload）保数据。
 * - 接线（`state/hooks.ts`）：`usePoll` 必须 import 并调用 `pollKey` / `freshData` / `freshError`，
 *   返回的是按当前 key 过滤后的读数——否则纯函数全绿、界面却仍用裸 `useState` 展示旧读数。
 *
 * 反向对照：
 * - 把 `freshData` / `freshError` 改成不看 key 直接返回 entry 内容 → ② / ③ 红；
 * - 把 `hooks.ts` 的 `usePoll` 改回 `data: entry?.data` 或删掉 `./poll-key` import → ④ 红。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { freshData, freshError, pollKey } from '../src/state/poll-key.ts'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 剥掉 JS 注释（保留字符串 / 模板字面量内容），避免被注释里的假代码满足断言。 */
function stripComments(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    const c = src[i]
    const next = src[i + 1]
    if (c === '/' && next === '/') {
      i += 2
      while (i < src.length && src[i] !== '\n') i++
      continue
    }
    if (c === '/' && next === '*') {
      i += 2
      while (i < src.length && !(src[i] === '*' && src[i + 1] === '/')) i++
      i += 2
      continue
    }
    if (c === "'" || c === '"' || c === '`') {
      const quote = c
      out += c
      i++
      while (i < src.length) {
        const ch = src[i]
        out += ch
        i++
        if (ch === '\\' && i < src.length) {
          out += src[i]
          i++
          continue
        }
        if (ch === quote) break
      }
      continue
    }
    out += c
    i++
  }
  return out
}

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

t('④ hooks.ts 的 usePoll 真接上 keyed 状态（import + 写入 key + 返回 freshData/freshError）', () => {
  const raw = readFileSync(new URL('../src/state/hooks.ts', import.meta.url), 'utf8')
  const src = stripComments(raw.replace(/\r\n/g, '\n'))

  const importSpec = /import\s*\{([^}]*)\}\s*from\s*['"]\.\/poll-key['"]/.exec(src)
  assert.ok(importSpec, 'hooks.ts 必须从 ./poll-key 导入 keyed 判据（删 import 即回到普通 useState）')
  const imported = importSpec[1]
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean)
  for (const name of ['pollKey', 'freshData', 'freshError']) {
    assert.ok(imported.includes(name), `hooks.ts 必须导入 ${name}，实际: ${imported.join(', ')}`)
  }

  const start = src.indexOf('export function usePoll')
  assert.ok(start >= 0, '找不到 usePoll 函数')
  const end = src.indexOf('\n}\n', start)
  assert.ok(end > start, 'usePoll 函数没有正常的顶层闭合')
  const body = src.slice(start, end)

  assert.match(body, /pollKey\(\s*enabled\s*,\s*deps\s*\)/, 'usePoll 必须用 pollKey(enabled, deps) 生成 key')
  assert.match(
    body,
    /setEntry\(\s*\{\s*key\s*,\s*data\s*:\s*v\s*\}\s*\)/,
    '写 data 时必须带上当前 key',
  )
  assert.match(
    body,
    /setErrEntry\(\s*\{\s*key\s*,\s*error\s*:\s*describeError\(e\)\s*\}\s*\)/,
    '写 error 时必须带上当前 key',
  )
  assert.match(
    body,
    /data:\s*freshData\(\s*entry\s*,\s*key\s*\)/,
    'usePoll 返回的 data 必须是 freshData(entry, key)（不能直接 entry?.data）',
  )
  assert.match(
    body,
    /error:\s*freshError\(\s*errEntry\s*,\s*key\s*\)/,
    'usePoll 返回的 error 必须是 freshError(errEntry, key)',
  )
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
