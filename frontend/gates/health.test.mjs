/**
 * 门禁：`/api/health` 的 503 是读数不是失败（`frontend/src/api/client.ts` 的 `okStatuses`）。
 *
 * 为什么值得门禁：后端降级时返回 `503 + 完整快照`（`status:'degraded'` + `degraded_because`
 * + `failed_detail`），只给外部 watchdog 辨认「活着但不可用」。前端若按普通非 2xx 抛掉，
 * 恰好会在最需要读数的时候把它丢掉：设置页永远 Spinner、右栏显示「读不到运行时读数」。
 * 但放行必须**只**给 health 的 503——504/500 与非 health 端点的 503 仍必须抛错，否则会把
 * 真正的失败吞成成功读数。
 *
 * 直接 import 真实 `client.ts`，用 `globalThis.fetch` 桩驱动。反向对照：
 * - 删掉 `api.health` 的 `okStatuses: [503]` → ① 红；
 * - 把 `okStatuses` 判断去掉/全局放宽 → ② 或 ③ 红。
 */
import assert from 'node:assert/strict'

import { ApiError, api } from '../src/api/client.ts'

const SNAPSHOT = {
  status: 'degraded',
  degraded_because: ['db_probe_failed'],
  version: '1.0.0',
  frontend_build: 'abc1234',
  uptime_secs: 42,
  rss_bytes: null,
  db: {
    ok: false,
    integrity_ok: false,
    main_bytes: 1,
    schema_version: 3,
  },
  mcp: {
    connected: 0,
    total: 1,
    idle: 0,
    failed: 1,
    failed_detail: [{ name: 'srv', error: '连接失败', kind: 'transient' }],
  },
  plugins: { connected: 0, total: 0, idle: 0, failed: 0, failed_detail: [] },
  runs: { active_entries: 0, queued_total: 0 },
  tasks: { running: 0, total: 0 },
  messages: { total: 1, images_bytes: 0 },
  residents: { total: 0, omitted: 0, list: [] },
}

const realFetch = globalThis.fetch
const json = (body, status) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('① api.health() 对 503 + 完整快照返回解析后的读数', async () => {
  const calls = []
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), method: init?.method })
    return json(SNAPSHOT, 503)
  }
  try {
    const h = await api.health()
    assert.equal(calls.length, 1)
    assert.equal(calls[0].url, '/api/health')
    assert.equal(calls[0].method, 'GET')
    assert.equal(h.status, 'degraded')
    assert.deepEqual(h.degraded_because, ['db_probe_failed'])
    assert.deepEqual(h.mcp.failed_detail, SNAPSHOT.mcp.failed_detail)
  } finally {
    globalThis.fetch = realFetch
  }
})

t('② health 的 504 / 500 仍抛 ApiError（只放行 503）', async () => {
  for (const status of [504, 500]) {
    globalThis.fetch = async () => json({ error: `boom ${status}` }, status)
    try {
      await assert.rejects(
        api.health(),
        (e) => e instanceof ApiError && e.status === status && e.message === `boom ${status}`,
      )
    } finally {
      globalThis.fetch = realFetch
    }
  }
})

t('③ 非 health 端点收到 503 仍抛错（okStatuses 不是全局放宽）', async () => {
  globalThis.fetch = async () => json({ error: '维护中' }, 503)
  try {
    await assert.rejects(
      api.sessions(),
      (e) => e instanceof ApiError && e.status === 503 && e.message === '维护中',
    )
  } finally {
    globalThis.fetch = realFetch
  }
})

t('④ health 的 200 正常读数仍解析', async () => {
  globalThis.fetch = async () => json({ ...SNAPSHOT, status: 'ok', degraded_because: [] }, 200)
  try {
    const h = await api.health()
    assert.equal(h.status, 'ok')
    assert.deepEqual(h.degraded_because, [])
  } finally {
    globalThis.fetch = realFetch
  }
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`health: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`health: 全部 ${cases.length} 个用例通过`)
