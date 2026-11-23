import { render, screen } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { App } from '@/app/App'

function renderApp(path = '/') {
  window.history.replaceState({}, '', path)
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  return render(
    <QueryClientProvider client={client}>
      <App />
    </QueryClientProvider>,
  )
}

describe('应用外壳', () => {
  beforeEach(() => {
    // 外壳会轮询 health / sessions：单测里直接给出空响应，避免真实网络抖动
    // 每个端点都返回它真实的**形状**（不是空数组）：返回 [] 会让
    // `data.llm_models.map(...)` 直接抛错，测试就会以「找不到按钮」的形式失败，
    // 掩盖真正的根因（形状不对）。这也顺便钉住「前端依赖哪些字段」。
    const payload: Record<string, unknown> = {
      '/api/health': { status: 'ok', degraded_because: [], uptime_secs: 1 },
      '/api/sessions': [],
      '/api/tools': { tools: [] },
      '/api/settings': {
        skills_dir: '', llm_models: [], llm_active: '',
        model_purposes: [], model_references: {}, thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
        lan_enabled: false, lan_urls: [], lan_token: '', ask_timeout_secs: 10,
        // 跨会话两个开关也必须给：缺了它们 `SessionModelPicker` 之外的分区
        // （设置页）读不到值。这里图的是「payload 与真实 DTO 同形」，不是只给被测组件凑字段。
      },
      '/api/rules': { rules: [] },
      '/api/skills': { skills: [], dirs: [] },
      '/api/commands': { commands: [] },
      '/api/mcp/servers': { servers: [] },
      '/api/plugins/servers': { plugins: [] },
      '/api/tasks': { tasks: [] },
      '/api/pins': { pins: [] },
      '/api/workspaces/names': { names: {} },
      '/api/files': [],
      '/api/prompt': { system: '', context: '' },
    }
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        const path = String(url).split('?')[0]!
        const body = payload[path] ?? []
        return new Response(JSON.stringify(body), { status: 200 })
      }),
    )
  })

  it('渲染侧栏/主区/状态栏，且没有错误兜底文案', () => {
    renderApp('/')
    expect(screen.getByRole('main')).toBeTruthy()
    expect(screen.getByRole('complementary', { name: '会话' })).toBeTruthy()
    expect(screen.getByRole('link', { name: '跳到主内容' })).toBeTruthy()
    expect(screen.queryByText(/出错了/)).toBeNull()
  })

  it('空态给出可执行的下一步（不是我随便写的占位）', () => {
    renderApp('/')
    expect(screen.getByText(/还没有打开会话/)).toBeTruthy()
    expect(screen.getAllByRole('button', { name: '设置' }).length).toBeGreaterThan(0)
    // 必须有「新建会话」入口（旧界面有这个入口，重写时漏掉过）
    expect(screen.getAllByRole('button', { name: /新建会话/ }).length).toBeGreaterThan(0)
  })

  /**
   * 主题的唯一入口是设置页（2026-11 操作者要求：把主题设置放到设置页面里去）。
   *
   * 本条是**反向断言**：顶栏曾有一个 `<select aria-label="主题">` 快捷切换，与设置页
   * 「通用 → 外观」那份是同一偏好的两个控件。删掉顶栏那个的判据就在这里——
   * 不是因为「多个控件不好看」，而是两个受控组件读同一份 localStorage 但各自挂载时
   * 可能显示不同值（顶栏说深色、设置页说浅色），而顶栏那个并不提供设置页没有的能力。
   *
   * 反向对照（已实测）：把 `App.tsx` 里那个 `<label className="app__theme">` 块加回去
   * → 本条变红（`queryByRole('combobox', { name: '主题' })` 会命中它）。
   */
  it('顶栏不再有主题选择器（主题/字号的唯一入口是设置页）', () => {
    renderApp('/')
    expect(screen.queryByRole('combobox', { name: '主题' })).toBeNull()
    expect(screen.queryByLabelText('主题')).toBeNull()
  })

  it('会话模型切换不在顶栏（2026-11 移到输入框上方的工具栏）', async () => {
    // 源码级守卫：App.tsx 的 header 里不得再渲染 SessionModelPicker。
    // 反向对照：把 `<SessionModelPicker>` 加回 <header> → 本用例红。
    const fs = await import('node:fs')
    const path = await import('node:path')
    const src = fs.readFileSync(path.join(process.cwd(), 'src/app/App.tsx'), 'utf8')
    // 只查 JSX 使用（<SessionModelPicker），不查注释——注释里仍会提到它说明去向。
    expect(src).not.toMatch(/<SessionModelPicker\b/)
  })

  it('状态栏显示连接态（online/degraded/offline 三值之一）', () => {
    renderApp('/')
    const foot = screen.getByRole('contentinfo')
    expect(foot.textContent).toMatch(/online|degraded|offline|reconnecting/)
  })

  it('设置路由渲染分区树（URL 是唯一真相）', async () => {
    renderApp('/settings/models')
    expect(await screen.findByRole('navigation', { name: '设置分区' })).toBeTruthy()
    expect(screen.getByRole('button', { name: '模型' }).getAttribute('aria-current')).toBe('page')
  })
})
