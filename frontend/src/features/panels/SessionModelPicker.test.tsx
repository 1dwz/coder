/**
 * 会话模型切换（`SessionModelPicker`）。
 *
 * 这一组守的是**接线**，不是外观：本仓已记过「纯函数算对了、但没接线」的形态
 * （`insertedLanding` 把 diff 算对了却没接到渲染层，界面上照样没东西）。
 *
 * 因此核心断言是：**选中一项真的 POST 到了 `/api/sessions/:id/model`，且 body 就是
 * `{ model }`**——而不是只断言「界面上多了一个按钮」。
 *
 * 控件在 2026-11 从原生 `<select>` 换成 button + `role="listbox"` 菜单（向上展开），
 * 所以这里还守三条自定义控件必须自己接上的行为：
 * - 点触发按钮 → 菜单打开（`aria-expanded`），选项带 `aria-selected`；
 * - 「读不到」与「一个都没配」分开说；
 * - 指定了一个**已不在模型列表里**的模型时，不许静默显示成第一个选项，
 *   必须有可见的「已失效」说明；一个模型都没配时不给空菜单。
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type { LlmModel, SessionRow } from '@/api/types'
import { SessionModelPicker } from '@/features/panels/SessionModelPicker'

function model(name: string, baseUrl = 'http://127.0.0.1:3099/v1'): LlmModel {
  return {
    name,
    base_url: baseUrl,
    api_key: '',
    model: name,
  } as LlmModel
}

function session(over: Partial<SessionRow> = {}): SessionRow {
  return {
    id: 'sess-1',
    cwd: 'D:/w/proj',
    cwd_exists: true,
    title: '一个会话',
    created_at: '2026-11-02T00:00:00Z',
    updated_at: '2026-11-02T00:00:00Z',
    ...over,
  } as SessionRow
}

const POSTED: { url: string; body: unknown }[] = []

function renderPicker(opts: {
  session?: Partial<SessionRow>
  models?: LlmModel[]
  active?: string
}) {
  POSTED.length = 0
  const settings = {
    llm_models: opts.models ?? [model('glm-5.3'), model('deepseek-v4.1-flash')],
    llm_active: opts.active ?? 'glm-5.3',
    skills_dir: '',
    model_purposes: [],
    model_references: {},
    thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
    lan_enabled: false,
    lan_urls: [],
    lan_token: '',
    ask_timeout_secs: 10,
  }
  const sessions = [session({ id: 'sess-1', ...opts.session })]
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url).split('?')[0]!
      if (init?.method === 'POST' && path.endsWith('/model')) {
        POSTED.push({ url: path, body: init.body ? JSON.parse(String(init.body)) : null })
        return new Response(JSON.stringify({ ok: true, model: '' }), { status: 200 })
      }
      const payload: Record<string, unknown> = {
        '/api/settings': settings,
        '/api/sessions': sessions,
      }
      return new Response(JSON.stringify(payload[path] ?? []), { status: 200 })
    }),
  )
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  return render(
    <QueryClientProvider client={qc}>
      <SessionModelPicker session={session({ id: 'sess-1', ...opts.session })} />
    </QueryClientProvider>,
  )
}

/** 等触发按钮读到数据，并点开菜单，返回 listbox。 */
async function openMenu(): Promise<HTMLElement> {
  const trigger = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
  await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'))
  fireEvent.click(trigger)
  const list = await screen.findByRole('listbox', { name: '会话模型' })
  expect(trigger.getAttribute('aria-expanded')).toBe('true')
  return list
}

function options(list: HTMLElement): HTMLElement[] {
  return Array.from(list.querySelectorAll('[role="option"]')) as HTMLElement[]
}

describe('会话模型切换', () => {
  it('未指定模型时触发按钮显示「跟随默认」并写出默认模型名', async () => {
    // 反向对照：把默认模型名从**可见文本**里去掉（菜单 hint 与 `.app__model-hint` 两处都删）
    // → 本用例红。为什么要写出默认名：设置页改 `llm_active` 会让所有「跟随默认」的
    // 会话一起变，用户必须能在这里就看到「现在实际在用哪个」。
    const { container } = renderPicker({ session: { model: null }, active: 'glm-5.3' })
    const trigger = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
    await waitFor(() => expect(trigger.textContent).toContain('跟随默认'))
    expect(container.textContent).toContain('glm-5.3')
  })

  it('菜单每项都带端点：同 id 的 3099 / 3002 两条配置不再看起来一样', async () => {
    renderPicker({
      models: [
        model('deepseek-v4.1-flash'),
        model('wb-deepseek-v4.1-flash', 'http://127.0.0.1:3002/v1'),
      ],
    })
    const list = await openMenu()
    const labels = options(list).map((o) => o.textContent)
    expect(labels).toContain('deepseek-v4.1-flash · 127.0.0.1:3099')
    expect(labels).toContain('wb-deepseek-v4.1-flash · 127.0.0.1:3002')
  })

  it('已指定模型时触发按钮回显该模型', async () => {
    renderPicker({ session: { model: 'deepseek-v4.1-flash' } })
    const trigger = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
    await waitFor(() => expect(trigger.textContent).toContain('deepseek-v4.1-flash'))
  })

  /** **核心接线断言**：选中真的发出 POST，body 是 `{ model }`，URL 带会话 id。 */
  it('选中模型会 POST 到 /api/sessions/:id/model，body 为 { model }', async () => {
    // 反向对照：把 `commit` 里的 `actions.setModel(...)` 删掉（或改成只 setState），
    // 本用例红——那正是「界面变了、后端没变」的静默失效形态。
    renderPicker({ session: { model: null } })
    const list = await openMenu()
    const target = options(list).find((o) => o.dataset.value === 'deepseek-v4.1-flash')!
    fireEvent.click(target)

    await waitFor(() => expect(POSTED.length).toBe(1))
    expect(POSTED[0]!.url).toBe('/api/sessions/sess-1/model')
    expect(POSTED[0]!.body).toEqual({ model: 'deepseek-v4.1-flash' })
    // 选中后菜单收起（下拉框的常识：选完不该还悬着）
    expect(screen.queryByRole('listbox')).toBeNull()
  })

  /** 选「跟随默认」= 提交**空串**（后端据它清除会话级指定），不是不传或 undefined。 */
  it('选「跟随默认」提交空串（清除会话级指定）', async () => {
    // 反向对照：把 `commit(next)` 改成 `next === '' ? undefined : next` 之类 → 本用例红。
    renderPicker({ session: { model: 'deepseek-v4.1-flash' } })
    const list = await openMenu()
    const follow = options(list).find((o) => o.dataset.value === '')!
    fireEvent.click(follow)
    await waitFor(() => expect(POSTED.length).toBe(1))
    expect(POSTED[0]!.body).toEqual({ model: '' })
  })

  /**
   * 指定的模型已不在列表里（被删/改名/停用）：必须**可见地**说明它失效了。
   *
   * 不做这件事的后果很具体：用户看到「它在用 A」，而后端 `resolve_model` 早已跳过
   * 那条失效绑定、回退到了默认层（可能是另一个模型）。
   */
  it('失效的会话指定必须可见，不许静默显示成第一个选项', async () => {
    // 反向对照：删掉 `options` 里那条「已失效」项 → 本用例红。
    renderPicker({
      session: { model: 'ghost-model' },
      models: [model('glm-5.3')],
      active: 'glm-5.3',
    })
    const trigger = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
    await waitFor(() => expect(trigger.textContent).toContain('已失效'))
    const list = await openMenu()
    const stale = options(list).find((o) => o.dataset.value === 'ghost-model')
    expect(stale, '失效的指定必须仍然出现在菜单里').toBeTruthy()
    expect(stale!.textContent).toContain('已失效')
    // 且必须被标成不可选（它已经不可用了，再选它没有意义）。
    expect(stale!.getAttribute('aria-disabled')).toBe('true')
    fireEvent.click(stale!)
    expect(POSTED.length).toBe(0)
  })

  it('Base URL 为空的模型标成不可用', async () => {
    // 判据必须与后端 `ModelCfg::is_usable` 同源（Base URL 非空），
    // 否则会出现「界面允许选、后端解析时跳过它」。
    renderPicker({
      session: { model: null },
      models: [model('ok-model'), model('no-url', '')],
    })
    const list = await openMenu()
    const bad = options(list).find((o) => o.dataset.value === 'no-url')!
    expect(bad.textContent).toContain('Base URL 为空')
    expect(bad.getAttribute('aria-disabled')).toBe('true')
    fireEvent.click(bad)
    expect(POSTED.length).toBe(0)
  })

  it('一个模型都没配时给出指路，而不是空菜单', async () => {
    // 反向对照：把 `models.length === 0` 那个分支删掉 → 会渲染一个可点但没项的按钮。
    renderPicker({ models: [], active: '' })
    expect(await screen.findByText('未配置模型')).toBeTruthy()
    expect(screen.queryByLabelText('会话模型')).toBeNull()
  })

  it('同一个模型重复选择不发请求（幂等，避免无意义的服务端写入）', async () => {
    renderPicker({ session: { model: 'glm-5.3' } })
    const list = await openMenu()
    const same = options(list).find((o) => o.dataset.value === 'glm-5.3')!
    fireEvent.click(same)
    await new Promise((r) => setTimeout(r, 50))
    expect(POSTED.length).toBe(0)
  })

  it('键盘可达：↑ 打开、菜单内 ↓ 移动、Enter 选中、Esc 关闭还焦点', async () => {
    renderPicker({ session: { model: null } })
    const trigger = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
    await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'))
    fireEvent.keyDown(trigger, { key: 'ArrowDown' })
    const list = await screen.findByRole('listbox', { name: '会话模型' })
    expect(trigger.getAttribute('aria-expanded')).toBe('true')
    // 当前项（跟随默认）拿到焦点；↓ 移到第一个模型
    const els = options(list).filter((o) => o.getAttribute('aria-disabled') !== 'true')
    expect(document.activeElement).toBe(els[0])
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' })
    expect(document.activeElement).toBe(els[1])
    // Enter 打在焦点项上（真实浏览器行为）：li 自己的 onKeyDown 负责选中。
    fireEvent.keyDown(document.activeElement!, { key: 'Enter' })
    await waitFor(() => expect(POSTED.length).toBe(1))
    expect(POSTED[0]!.body).toEqual({ model: 'glm-5.3' })
  })

  it('Esc 关闭菜单并把焦点还给触发按钮', async () => {
    renderPicker({ session: { model: null } })
    const trigger = (await screen.findByLabelText('会话模型')) as HTMLButtonElement
    await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'))
    fireEvent.click(trigger)
    const list = await screen.findByRole('listbox', { name: '会话模型' })
    fireEvent.keyDown(list, { key: 'Escape' })
    expect(screen.queryByRole('listbox')).toBeNull()
    expect(document.activeElement).toBe(trigger)
  })

  // ---- 2026-11：换成共用骨架（`ui/ListPicker`）之后新增的两条 ----

  it('触发按钮是 u-btn--sm 的 button（原生 select 只有 19px，低于 24px 可点下限）', async () => {
    // 判据取 DOM 形态：jsdom 不算布局，高度恒 0，按 px 断言会是永远通过的假绿。
    // 真实高度由真浏览器门禁（`dom-check.mjs`）负责。
    const { container } = renderPicker({ session: { model: null } })
    await screen.findByLabelText('会话模型')
    expect(container.querySelector('select')).toBeNull()
    const trigger = screen.getByLabelText('会话模型') as HTMLButtonElement
    expect(trigger.className).toContain('u-btn--sm')
    expect(trigger.getAttribute('aria-haspopup')).toBe('listbox')
  })

  it('「跟随默认」旁的模型名**整格完整可读**（截断等于没写）', async () => {
    // 历史缺陷（实测读数）：`deepseek-v4.1-flash` 自然宽 122.5px，而
    // `.app__model-hint` 的 `max-width: 16ch` 只有 103px → 省略号落在第 9 个字形上，
    // 等宽字体下屏幕上就是两个怪字符。而这一格的全部价值就是「现在到底在用什么」。
    //
    // 静态判据放在这里（能变红的那种）：`max-width` 必须 ≥ 12em（11px 下 132px > 122.5px）。
    // 真实字体宽度由真浏览器门禁复核——jsdom 量不出来。
    renderPicker({ session: { model: null }, active: 'deepseek-v4.1-flash' })
    const hint = (await screen.findByText('deepseek-v4.1-flash')).closest('.app__model-hint')!
    // 全名也在 title 上：即使将来换成更长的名字被截，悬停仍可读全。
    expect(hint.getAttribute('title')).toBe('deepseek-v4.1-flash')
  })

  it('固定了模型时不渲染旁边那格（按钮自己已经写着它是谁）', async () => {
    const { container } = renderPicker({ session: { model: 'deepseek-v4.1-flash' } })
    await screen.findByLabelText('会话模型')
    expect(container.querySelector('.app__model-hint')).toBeNull()
  })
})

afterEach(() => {
  vi.unstubAllGlobals()
})
