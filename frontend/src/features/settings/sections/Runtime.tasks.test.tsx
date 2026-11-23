import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { RuntimeSection } from '@/features/settings/sections/Runtime'

/**
 * 后台任务面板必须显示 **stderr**。
 *
 * 反向对照：把 `Runtime.tsx` 里 `stderr_tail` 那个 `<pre>` 删掉 → 本用例红。
 *
 * 为什么：最常见的一类失败是「stdout 为空、错误全在 stderr」——`cargo build
 * 2>&1 >/dev/null`、git 报错、PowerShell 的 Write-Error 都是这样。面板只渲染 stdout
 * 时，那一行就只剩一个「失败」徽标加零内容，运维读不出原因；而同一个任务的
 * `get_task_output` 明明两条流都能给。后端 `list_snapshots` 从 2026-11-05 起也返回
 * `stderr_tail`，这条用例把「前端接上它」钉住。
 */
describe('运行分区：后台任务的输出', () => {
  afterEach(() => vi.unstubAllGlobals())

  function renderRuntime(tasks: unknown[]) {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
    })
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url)
        if (path.startsWith('/api/tasks')) {
          return new Response(
            JSON.stringify({ tasks, stats: { total: tasks.length, running: 0 }, durable: false }),
            { status: 200 },
          )
        }
        if (path.startsWith('/api/health')) return new Response(JSON.stringify({ status: 'ok' }), { status: 200 })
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

  it('失败任务的 stderr 内容要显示出来（否则面板只剩一个「失败」徽标）', async () => {
    renderRuntime([
      {
        id: 't1',
        command: 'cargo build 2>&1 >/dev/null',
        status: 'failed',
        stdout_tail: '',
        stderr_tail: 'error[E0432]: unresolved import `foo`',
        stderr_bytes: 38,
        stdout_bytes: 0,
      },
    ])
    await waitFor(() => expect(screen.getByLabelText('标准错误')).toBeTruthy())
    expect(screen.getByLabelText('标准错误').textContent).toContain('unresolved import')
    // stdout 为空时不得渲染一个空的输出块（那会让人以为「有输出但内容是空的」）
    expect(screen.queryByLabelText('标准输出')).toBeNull()
  })

  it('两条流都有时分别成块，不混在一起', async () => {
    renderRuntime([
      {
        id: 't2',
        command: 'some-task',
        status: 'completed',
        stdout_tail: '构建成功',
        stderr_tail: 'warning: unused variable',
        stdout_bytes: 12,
        stderr_bytes: 23,
      },
    ])
    await waitFor(() => expect(screen.getByLabelText('标准输出')).toBeTruthy())
    expect(screen.getByLabelText('标准输出').textContent).toContain('构建成功')
    expect(screen.getByLabelText('标准输出').textContent).not.toContain('unused variable')
    expect(screen.getByLabelText('标准错误').textContent).toContain('unused variable')
  })
})
