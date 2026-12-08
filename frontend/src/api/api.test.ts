import { readFileSync } from 'node:fs'
import { join } from 'node:path'

import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest'

import { ApiError, api, isAborted, request } from '@/api/client'
import { deriveConnection } from '@/state/connection'
import { parseFrame, isTerminalEvent } from '@/api/sse'

/** 仓库前端根（vitest 的 cwd）：import.meta.url 在 jsdom 下不是 file scheme。 */
const ROOT = process.cwd()

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })

describe('api/client 错误归一化（ADR-12）', () => {
  beforeEach(() => {
    vi.stubGlobal('fetch', vi.fn())
  })
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('2xx JSON 正常返回', async () => {
    vi.mocked(fetch).mockResolvedValue(json({ ok: true, value: 1 }))
    await expect(request('/api/x')).resolves.toEqual({ ok: true, value: 1 })
  })

  it('404 → http 错误、不可重试、带后端文案', async () => {
    vi.mocked(fetch).mockResolvedValue(json({ error: '会话不存在' }, 404))
    const e = (await request('/api/x').catch((x) => x)) as ApiError
    expect(e).toBeInstanceOf(ApiError)
    expect(e.kind).toBe('http')
    expect(e.status).toBe(404)
    expect(e.retryable).toBe(false)
    expect(e.message).toBe('会话不存在')
  })

  it('429/5xx 标记为可重试，408 同理', async () => {
    for (const status of [429, 500, 503, 408]) {
      vi.mocked(fetch).mockResolvedValue(json({ error: 'x' }, status))
      const e = (await request('/api/x').catch((x) => x)) as ApiError
      expect(e.retryable, `status ${status}`).toBe(true)
    }
  })

  it('网络失败 → transport、可重试', async () => {
    vi.mocked(fetch).mockRejectedValue(new TypeError('fetch failed'))
    const e = (await request('/api/x').catch((x) => x)) as ApiError
    expect(e.kind).toBe('transport')
    expect(e.retryable).toBe(true)
  })

  it('外部取消 → code=aborted 且不可重试（切会话不该弹错误）', async () => {
    vi.mocked(fetch).mockImplementation(
      (_url, init) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () =>
            reject(new DOMException('aborted', 'AbortError')),
          )
        }),
    )
    const ac = new AbortController()
    const p = request('/api/x', { signal: ac.signal }).catch((x) => x)
    ac.abort()
    const e = (await p) as ApiError
    expect(isAborted(e)).toBe(true)
    expect(e.retryable).toBe(false)
  })

  it('超时 → code=timeout、可重试', async () => {
    vi.mocked(fetch).mockImplementation(
      (_url, init) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => {
            const reason = (init.signal as AbortSignal & { reason?: unknown }).reason
            reject(reason instanceof Error ? reason : new DOMException('timeout', 'TimeoutError'))
          })
        }),
    )
    const e = (await request('/api/x', { timeoutMs: 10 }).catch((x) => x)) as ApiError
    expect(e.code).toBe('timeout')
    expect(e.retryable).toBe(true)
  })

  it('非 JSON 的成功响应 → business/bad_json（不静默返回 undefined）', async () => {
    vi.mocked(fetch).mockResolvedValue(new Response('<html>', { status: 200 }))
    const e = (await request('/api/x').catch((x) => x)) as ApiError
    expect(e.kind).toBe('business')
    expect(e.code).toBe('bad_json')
  })

  it('HTTP 200 但 {ok:false} → business 错误（POST）', async () => {
    vi.mocked(fetch).mockResolvedValue(json({ ok: false, error: '参数不合法' }))
    const e = (await request('/api/x', { method: 'POST', body: {} }).catch((x) => x)) as ApiError
    expect(e.kind).toBe('business')
    expect(e.message).toBe('参数不合法')
  })

  it('DELETE 204 允许空体', async () => {
    vi.mocked(fetch).mockResolvedValue(new Response(null, { status: 204 }))
    await expect(request('/api/x', { method: 'DELETE', allowEmpty: true })).resolves.toBeUndefined()
  })

  it('PUT 保存设置与 POST 取消 run 的 204 空体都算成功', async () => {
    // 后端这两个端点真实返回 204（settings.rs / runs.rs）。按 JSON 解析会让
    // 「保存成功」显示成失败、停止按钮抛未捕获异常（2026-10-27 真机实测）。
    vi.mocked(fetch).mockResolvedValue(new Response(null, { status: 204 }))
    await expect(api.putSettings({ ask_timeout_secs: 11 })).resolves.toBeUndefined()
    vi.mocked(fetch).mockResolvedValue(new Response(null, { status: 204 }))
    await expect(api.cancelRun('run-x')).resolves.toBeUndefined()
  })
})

/**
 * 回归：`api.messages` 必须**显式**传 `include_superseded=false`。
 *
 * 真实缺陷（2026-10-31 操作者报「运行了压缩上下文失败了？没有变化 没有反应」）：
 * 后端 `MessagesQuery.include_superseded` 的缺省值是 **true**
 * （`#[serde(default = "default_true")]`），而 `api.messages` 的旧实现在
 * `includeSuperseded` 为假时直接 `undefined`（不传参数）——**等价于全量拉取**。
 * 于是压缩把历史标了 `superseded_by` 之后，前端又把它们全拉回来，
 * 界面上就只多一张检查点卡、老消息一条不少，看起来就是「点了没反应」。
 *
 * 实测该会话：库内可见 **89** 行，全量 **2101** 行；DOM 渲染出 1719 行。
 *
 * 旧树 `api.js::getMessages` 已修过同一个坑（显式写出两端），新树重建时退回了旧写法。
 * 反向对照：把 `query` 改回 `opts.includeSuperseded ? {…: true} : undefined` → 本组变红。
 */
describe('api.messages 的 include_superseded 两端都显式写出', () => {
  let calls: string[] = []
  beforeEach(() => {
    calls = []
    vi.stubGlobal(
      'fetch',
      vi.fn((url: string) => {
        calls.push(String(url))
        return Promise.resolve(json({ messages: [], pending_inputs: [] }))
      }),
    )
  })
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('默认传 false（只看可见上下文）', async () => {
    await api.messages('s1')
    expect(calls[0]).toContain('include_superseded=false')
  })

  it('显式 true 时才要全量（审计/排查用）', async () => {
    await api.messages('s1', { includeSuperseded: true })
    expect(calls[0]).toContain('include_superseded=true')
  })

  it('显式 false 与缺省一致（不因写法差异而改行为）', async () => {
    await api.messages('s1', { includeSuperseded: false })
    expect(calls[0]).toContain('include_superseded=false')
  })
})

describe('api/sse 帧解析', () => {
  it('解析 type 字段；坏 JSON 返回 null', () => {
    expect(parseFrame('{"type":"block_delta","block_id":"b","data":{}}')).toEqual({
      type: 'block_delta',
      block_id: 'b',
      data: {},
    })
    expect(parseFrame('{oops')).toBeNull()
    expect(parseFrame('null')).toBeNull()
  })

  it('终态判定：done / cancelled / outcome / terminal=true 是终态，retry 不是', () => {
    expect(isTerminalEvent({ type: 'done', text: '' })).toBe(true)
    expect(isTerminalEvent({ type: 'cancelled' })).toBe(true)
    // 服务端合成的终态帧带 `terminal:true`（type 仍是 done/cancelled/error）
    expect(isTerminalEvent({ type: 'error', terminal: true })).toBe(true)
    // 服务端的三条自终止错误帧用 `{type:'error', terminal:true}` 表达终态。
    // 不认它 → 前端把服务端正常关闭当成可重连断线，界面一直「执行中」。
    expect(
      isTerminalEvent({ type: 'error', terminal: true, status: 'error', message: '任务不存在' }),
    ).toBe(true)
    expect(isTerminalEvent({ type: 'error', message: '上游瞬时错误' })).toBe(false)
    // 服务端瞬时读失败带 retryable 且不带 terminal：必须可重连，不得当终态。
    expect(
      isTerminalEvent({ type: 'error', retryable: true, status: 'error', message: '读取事件失败' }),
    ).toBe(false)
    expect(
      isTerminalEvent({
        type: 'retry', scope: 'llm', attempt: 1, max_attempts: 3, delay_ms: 100,
        next_at: 'x', kind: 'rate_limit', message: 'm',
      }),
    ).toBe(false)
  })
})

/**
 * `/api/health` 的 **503 是读数，不是失败**。
 *
 * 为什么（2026-11-24 实测）：后端对降级（DB 探针失败 / MCP 连不上 / 常驻任务停摆）
 * 返回 **503 + 完整快照**（`status:"degraded"` + `degraded_because`），借 503 让外部
 * watchdog 能区分「进程活着但不可用」。而 `request` 对非 2xx 一律抛 `ApiError` 并丢弃
 * 解析结果，于是：
 *   · `useHealth().data` 恒为 undefined → `deriveConnection` 判成 **offline**，
 *     用户看到「连不上后端」，真相是服务好好的但库有问题；
 *   · `Runtime.tsx` 里 `data.status !== 'ok'` 那段降级展示**永远执行不到**（死代码）。
 *
 * 反向对照：把 `api.health` 的 `okStatuses: [503]` 删掉 → 本组红。
 */
describe('api.health 把 503 当读数返回（不是 HTTP 失败）', () => {
  beforeEach(() => {
    vi.unstubAllGlobals()
  })

  it('503 + degraded 快照 → 正常 resolve 出 status 与判据码', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () =>
        new Response(
          JSON.stringify({ status: 'degraded', degraded_because: ['db_probe_failed'], version: '1.0.0' }),
          { status: 503 },
        ),
      ),
    )
    const h = await api.health()
    expect(h.status).toBe('degraded')
    expect(h.degraded_because).toEqual(['db_probe_failed'])
  })

  it('200 + ok 快照仍照常返回（没把 503 的处理写成「接受一切」）', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify({ status: 'ok', degraded_because: [] }), { status: 200 })),
    )
    const h = await api.health()
    expect(h.status).toBe('ok')
  })

  it('504 仍按失败抛错（只有 503 是读数）', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{"error":"timeout"}', { status: 504 })))
    await expect(api.health()).rejects.toBeInstanceOf(ApiError)
  })
})

describe('连接状态机（ADR-13）', () => {
  it('health 失败 → offline（与业务错误无关）', () => {
    expect(deriveConnection({ ok: false }).connection).toBe('offline')
  })

  it('health ok 且 status=ok → online', () => {
    expect(deriveConnection({ ok: true, status: 'ok' }).connection).toBe('online')
  })

  it('degraded 带判据码 → degraded + reasons', () => {
    const d = deriveConnection({ ok: true, status: 'degraded', reasons: ['db_probe_failed'] })
    expect(d.connection).toBe('degraded')
    expect(d.reasons).toEqual(['db_probe_failed'])
  })
})

/**
 * 读响应体必须仍在「超时 + 取消」的覆盖范围内。
 *
 * `fetch` 返回只代表**响应头**到了；body 是之后 `resp.text()` 才读的。旧实现把
 * `clearTimeout` / `removeEventListener('abort')` 放在「fetch 返回就执行」的 finally
 * 里，于是三条后果（2026-12 审查 P2）：
 * ① 读 body 完全没有超时——服务端写完头、body 卡住时 `request()` 永不返回也永不报错，
 *    调用点一直 `isLoading`（用户看到永久转圈且无重试入口）；
 * ② `opts.signal`（切会话 / 卸载）在头到达后不再能中止，几 MB 的
 *    `include_superseded=true` 会在切走后继续下载；
 * ③ `resp.text()` 抛错（body 传输中连接 reset）不在 try 内，逃出去的是原生
 *    `TypeError` / `DOMException`，`isAborted()` 判不出来。
 *
 * 为何是结构断言：在 jsdom 里 stub 掉 `fetch` 之后，返回的 `Response` 不再受 signal
 * 影响（abort 不会让 `text()` 拒绝），行为用例无论如何都测不到这一条。
 * 判据落在源码顺序上：`await resp.text()` 必须出现在 `clearTimeout(timer)` **之前**
 * （后者仍留在 finally 里，只由整个生命周期结束时触发）。
 *
 * 反向对照：把 `const text = await resp.text()` 移回 finally 之后 → 本条红。
 */
describe('api/client 的超时覆盖范围', () => {
  it('读 body 在清理之前（仍受超时与取消约束）', () => {
    const src = readFileSync(join(ROOT, 'src/api/client.ts'), 'utf8')
    const bodyAt = src.indexOf('text = await resp.text()')
    const clearAt = src.indexOf('clearTimeout(timer)')
    expect(bodyAt, '必须仍读 body').toBeGreaterThan(0)
    expect(clearAt, '清理仍在 finally 里').toBeGreaterThan(0)
    expect(bodyAt, '读 body 必须在清理之前').toBeLessThan(clearAt)
    // text 读取必须与 fetch 在同一个 try 内（否则抛错不走 ApiError 归一）
    const tryAt = src.indexOf('resp = await fetch(')
    expect(tryAt).toBeGreaterThan(0)
    expect(bodyAt - tryAt, 'body 与 fetch 必须同处一个 try').toBeLessThan(
      src.indexOf('} catch (e) {') - tryAt,
    )
  })
})
