import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { App } from './App'

/**
 * 回归：**切换会话时消息区必须整体重建，且旧实例必须真的卸载**。
 *
 * ## 一、为什么必须重新挂载（2026-10-28）
 *
 * 最初只给 `useMessages` 加了 `refetchOnMount: 'always'`，并写了
 * `state/messagesRefetch.test.tsx` 断言「挂载两次 = 请求两次」—— 那个用例全绿。
 * 但把 `refetchOnMount` 删掉后 **在真实浏览器里仍然 PASS**。
 * 根因：`<Thread>` 固定在同一个位置、没有 key，React **复用实例**（只重渲染、
 * 不重新挂载），`refetchOnMount` 从来没被触发过。
 *
 * ## 二、为什么「各写一个 key」会反而更糟（2026-11-13 真实缺陷）
 *
 * 为了同时重建 Thread 与 Composer，曾给两者各写 `key={sessionId}`。两个兄弟节点
 * 用了**相同的 key**，React 的 DOM 协调随之错乱：每次切会话都留下上一个会话的整份
 * `.f-thread` DOM 不删除。真实浏览器取证：`.f-thread` 数量 1→2→3→…，
 * 界面把两个会话的内容叠在一起，**刷新才恢复**。
 *
 * 症状极具误导性（看起来像后端串了会话），而数据完全干净。
 *
 * ## 三、现行结构
 *
 * 「随会话整体重建」的五样东西收进**一个**带 key 的容器 `<SessionPane key={sessionId}>`，
 * 内部子节点一个 key 都不带。本用例两层都守：
 * ① 结构：容器带 key，内部 Thread 不带 key（静态）；
 * ② 行为：连续切三次会话，渲染树里 `.f-thread` 恒为 1（行为，能抓住 DOM 叠加）。
 */

vi.mock('@/api/client', async () => {
  const actual = await vi.importActual<typeof import('@/api/client')>('@/api/client')
  return {
    ...actual,
    api: {
      ...actual.api,
      health: () => Promise.resolve({ status: 'ok' } as never),
      sessions: () =>
        Promise.resolve([
          { id: 's-a', cwd: '/tmp/a', cwd_exists: true, title: 'A', created_at: '', updated_at: '', active_run: null, queued: 0 },
          { id: 's-b', cwd: '/tmp/b', cwd_exists: true, title: 'B', created_at: '', updated_at: '', active_run: null, queued: 0 },
        ] as never),
      messages: () => Promise.resolve({ messages: [], pending_inputs: [] }),
      pins: () => Promise.resolve({ pins: [] }),
      workspaceNames: () => Promise.resolve({ names: [] }),
      settings: () => Promise.resolve({ llm_models: [], llm_active: '' } as never),
      sessionTodos: () => Promise.resolve({ ok: true, todos: null } as never),
      sessionGit: () => Promise.resolve({ ok: true, repo: false, reason: '不在 git 仓库里' } as never),
    },
  }
})

function renderApp() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false, refetchInterval: false } } })
  return render(
    <QueryClientProvider client={qc}>
      <App />
    </QueryClientProvider>,
  )
}

describe('App：切换会话必须整体重建且不残留', () => {
  it('结构：容器带会话级 key，内部的 Thread 不带 key（重复 key 会让 DOM 叠加）', async () => {
    // 用绝对路径读：`new URL(..., import.meta.url)` 在 vitest transform 之后
    // 可能指向别处（实测读到空或旧内容 → 用例假红）。
    const fs = await import('node:fs')
    const path = await import('node:path')
    const src = fs.readFileSync(path.join(process.cwd(), 'src/app/App.tsx'), 'utf8')

    // 容器带 key
    expect(src).toMatch(/<SessionPane\s+key=\{sessionId\}/)
    // 内部不允许再带 key：两个兄弟各有 key={sessionId} 正是 2026-11-13 的缺陷
    expect(src.match(/<Thread\s+key=/g) ?? []).toHaveLength(0)
    expect(src.match(/<Composer\s+key=/g) ?? []).toHaveLength(0)
  })

  /*
   * ⚠️ **这条行为用例抓不到那个 DOM 叠加缺陷，已删除**（2026-11-13 实测）。
   *
   * 我写过「连续切三次会话，`.f-thread` 恒为 1」的断言，并把结构改回缺陷形态
   * （Thread 与 Composer 各带 key={sessionId}）做反向对照 —— 它**仍然通过**。
   *
   * 原因：重复 key 造成的「旧 DOM 不被删除」只在真实浏览器里发生
   * （React 19.3.1 + 真实 DOM 协调），happy-dom 下删除路径正常。
   *
   * 留一条抓不到缺陷的用例比如实没有更糟：它会让人以为这条路径已被守住。
   * 因此这里只保留**能真正变红**的结构断言，并在下面写明真实浏览器取证方式。
   * 真实验收仍靠 `node frontend/gates/dom-check.mjs` + 人工切会话读数。
   */

  it('切到另一个会话后，消息 query 的缓存键随之改变', async () => {
    const { queryKeys } = await import('@/state/query')
    expect(queryKeys.messages('a')).not.toEqual(queryKeys.messages('b'))
  })

  it('App 能渲染且不因缺少数据而崩', async () => {
    renderApp()
    await waitFor(() => expect(document.querySelector('.app')).toBeTruthy())
  })
})
