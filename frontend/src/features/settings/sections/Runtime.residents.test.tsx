import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { RuntimeSection } from '@/features/settings/sections/Runtime'

/**
 * 常驻后台任务的心跳必须能在界面上看到。
 *
 * 后端 `/api/health` 一直返回 `residents`（`health/mod.rs`：总数、省略数、
 * 每项的间隔 / 距上次成功 / panic 次数 / last_panic / stalled），并把它算进
 * `degraded_because`（`resident_stalled`）。但前端 `Health` 类型里**没有这个字段**，
 * 也没有任何一处渲染它——于是「服务活着、后台已经不干活」在界面上只剩一个判据码，
 * 回答不了「**哪个**停了、停了多久」。
 *
 * 反向对照：删掉 `Runtime.tsx` 里的 `<ResidentsSection />` → 三条全红。
 */
describe('运行分区：常驻任务心跳', () => {
  afterEach(() => vi.unstubAllGlobals())

  function renderRuntime(health: unknown) {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/health')) {
          return new Response(JSON.stringify(health), { status: 200 })
        }
        if (path.startsWith('/api/tasks')) {
          return new Response(
            JSON.stringify({ tasks: [], stats: { total: 0, running: 0 }, durable: false }),
            { status: 200 },
          )
        }
        if (path.startsWith('/api/runs')) {
          return new Response(
            JSON.stringify({ runs: [], stats: { active: 0, queued: 0, active_entries: 0 } }),
            { status: 200 },
          )
        }
        return new Response(JSON.stringify({}), { status: 200 })
      }),
    )
    return render(
      <QueryClientProvider client={client}>
        <RuntimeSection sessionId={null} />
      </QueryClientProvider>,
    )
  }

  const stalledHealth = {
    status: 'degraded',
    degraded_because: ['resident_stalled'],
    uptime_secs: 120,
    residents: {
      total: 2,
      omitted: 0,
      list: [
        {
          name: 'maintenance',
          interval_secs: 300,
          age_secs: 4000,
          panics: 0,
          stalled: true,
          last_round_ms: 50,
        },
        {
          name: 'mcp_watch',
          interval_secs: 5,
          age_secs: 2,
          panics: 3,
          last_panic: 'index out of bounds',
          stalled: false,
        },
      ],
    },
  }

  it('停摆的那一项要显示出来并标明「停摆」，不能只留一个判据码', async () => {
    renderRuntime(stalledHealth)
    await waitFor(() => expect(screen.getByText('maintenance')).toBeTruthy())
    // 名字在 ⇒ 有个地方指名道姓了，不再是一行 `resident_stalled`
    expect(screen.getByText('停摆')).toBeTruthy()
    expect(screen.getByText(/距上次成功 4000s/)).toBeTruthy()
  })

  it('panic 次数与最后一次错误要显示（自愈了也要可见）', async () => {
    renderRuntime(stalledHealth)
    await waitFor(() => expect(screen.getByText('mcp_watch')).toBeTruthy())
    expect(screen.getByText(/panic 3 次/)).toBeTruthy()
    expect(screen.getByText('index out of bounds')).toBeTruthy()
  })

  it('后端没给 residents 时显示「未提供」，不显示「全部正常」', async () => {
    renderRuntime({ status: 'ok', degraded_because: [], uptime_secs: 10 })
    await waitFor(() => expect(screen.getByText(/后端未提供这个读数/)).toBeTruthy())
    // 「0 个」会被读成「确实没有常驻任务」——那是把读不到显示成 0
    expect(screen.queryByText(/共 0 个/)).toBeNull()
  })

  /**
   * 最近一轮的耗时必须显示：`stalled` 只说「最近没成功完成」，分不出「卡死」与「这轮本来就很慢」。
   * 旧后端没有这个字段时必须显示 `—`，**不得**显示 0（0 会被读成「一眨眼就跑完了」）。
   *
   * 反向对照：删掉 `Runtime.tsx` 里 `上次一轮` 那段 → 第一条断言红；
   * 把缺字段分支改成 `?? 0` → 第二条断言红（那是把读不到显示成 0）。
   */
  it('显示最近一轮耗时；缺字段显示 — 而不是 0', async () => {
    const { container } = renderRuntime(stalledHealth)
    await waitFor(() => expect(screen.getByText('maintenance')).toBeTruthy())
    const rows = [...container.querySelectorAll('.f-set__list li')].map((n) =>
      (n.textContent ?? '').replace(/\s+/g, ' '),
    )
    expect(
      rows.some((t) => t.includes('上次一轮 50ms')),
      `有耗时的项必须显示出来: ${JSON.stringify(rows)}`,
    ).toBe(true)
    expect(
      rows.some((t) => t.includes('上次一轮 —')),
      `缺字段必须显示 —（不得显示 0）: ${JSON.stringify(rows)}`,
    ).toBe(true)
  })
})
