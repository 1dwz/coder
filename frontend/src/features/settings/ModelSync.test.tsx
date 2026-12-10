import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'

import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { LlmModel, Settings } from '@/api/types'
import { ModelSyncPanel } from '@/features/settings/sections/ModelSyncPanel'
import { applyUpstream, modelDrift, upsertModel } from '@/features/settings/settingsModel'
import { useNotice } from '@/state/notify'

/**
 * 「自动同步」面板与上游读数对照的回归。
 *
 * 三条判据，每一组都守一个会**静默**发生的失败：
 *
 * 1. **本地手改值不被覆盖、但上游读数必须还看得见**（2026-12 操作者的真实场景：
 *    `deepseek-v4.1-flash` 的窗口被从 1,000,000 改成 400,000）。若 `modelDrift` 不区分
 *    「上游没报」与「上游报的值不同」，界面要么把用户的 400k 说成「与上游一致」
 *    （他再也看不出上游升到 2M 了），要么把从未同步过的条目全报成「不一致」。
 * 2. **编辑弹窗保存不得擦掉上游基线**：`synced` 不在表单里，`upsertModel` 从 `{...draft}`
 *    重建整行时它就会消失——一次改名的动作擦掉一个服务端事实。
 * 3. **间隔改完就当落盘**：间隔是调度参数，只改界面状态不写回库 =「设置了但没生效」，
 *    而界面上完全看不出区别（刷新就回退）。
 */
const MODEL: LlmModel = {
  name: 'DeepSeek V4.1 Flash',
  model: 'deepseek-v4.1-flash',
  base_url: 'http://127.0.0.1:3099/v1',
  api_key: 'root',
  // 用户手改过：上游报 1,000,000，他压到 400,000
  context_window: 400_000,
  max_tokens: 384_000,
  vision: true,
  source: 'local_gateway',
  synced: { name: 'DeepSeek V4.1 Flash', context_window: 1_000_000, max_tokens: 384_000, vision: true },
}

const SETTINGS = {
  skills_dir: '',
  llm_models: [MODEL],
  llm_active: 'DeepSeek V4.1 Flash',
  llm_title_model: '',
  llm_polish_model: '',
  model_purposes: [],
  model_references: {},
  model_sync_interval_secs: 1800,
  model_sync_ignored: [],
  thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
  lan_enabled: false,
  lan_urls: [],
  lan_token: '',
  ask_timeout_secs: 1800,
} as unknown as Settings

function renderPanel(settings: Settings) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={qc}>
      <ModelSyncPanel settings={settings} onSaved={() => {}} busy={false} onBusy={() => {}} />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  useNotice.setState({ notice: null })
  vi.restoreAllMocks()
})

describe('上游读数对照（纯函数）', () => {
  it('只比较上游真的报过的字段：本地手改的窗口报差异，未同步的条目不报', () => {
    const drift = modelDrift(MODEL)
    expect(drift.length, '只有上下文窗口不一致').toBe(1)
    expect(drift[0]!.field).toBe('context_window')
    expect(drift[0]!.local).toBe(400_000)
    expect(drift[0]!.upstream).toBe(1_000_000)

    // 从未同步过的条目：synced 缺席 = 没有可比的上游读数，不得报成「不一致」
    const manual: LlmModel = { ...MODEL, synced: undefined }
    expect(modelDrift(manual)).toEqual([])

    // 上游报 0（未报）= 不比，而不是「本地 400k 对上游 0」
    const zero: LlmModel = { ...MODEL, synced: { ...MODEL.synced!, context_window: 0 } }
    expect(modelDrift(zero)).toEqual([])
  })

  it('「按上游」只动上游报过的三个字段，其余原样（尤其 key 与思考参数）', () => {
    const m: LlmModel = { ...MODEL, thinking_level: 'high', api_key: 'sk-user' }
    const up = applyUpstream(m)
    expect(up.context_window).toBe(1_000_000)
    expect(up.max_tokens).toBe(384_000)
    expect(up.api_key, 'API Key 不得被「恢复上游值」顺手改掉').toBe('sk-user')
    expect(up.thinking_level, '思考等级是用户对本网关的适配决定').toBe('high')
    expect(up.synced, '基线本身是记录，不是待清空的草稿').toEqual(m.synced)
  })

  it('编辑已有条目时上游基线跟着旧行走（它不是表单字段）', () => {
    const all = [MODEL]
    // 草稿来自弹窗：字段齐全但没有 synced（弹窗不渲染它）
    const draft: LlmModel = { ...MODEL, synced: undefined, name: '我改的名字' }
    const next = upsertModel(all, draft, MODEL.name)
    expect(next.length, '改名不得变成「新增一条 + 留下旧的」').toBe(1)
    expect(next[0]!.name).toBe('我改的名字')
    expect(
      next[0]!.synced?.context_window,
      '编辑名字不得把上游基线擦掉（它不在表单里，靠 upsertModel 从旧行搬）',
    ).toBe(1_000_000)
  })
})

describe('「自动同步」面板', () => {
  it('列出与上游不一致的条目（本地 / 上游两个值都写出来）', () => {
    renderPanel(SETTINGS)
    expect(screen.getByText(/上下文窗口 本地 400,000 \/ 上游 1,000,000/)).toBeTruthy()
    expect(screen.getByRole('button', { name: '全部按上游（1）' })).toBeTruthy()
  })

  it('全部一致时不给「全部按上游」按钮，并说明「已同步 N 条一致」', () => {
    renderPanel({
      ...SETTINGS,
      llm_models: [{ ...MODEL, context_window: 1_000_000 }],
    })
    expect(screen.queryByText(/上下文窗口 本地/)).toBeNull()
    const btn = screen.getByRole('button', { name: /全部按上游/ }) as HTMLButtonElement
    expect(btn.disabled, '没有差异时按钮必须是禁用的（否则点了什么都不会发生）').toBe(true)
    expect(screen.getByText(/已同步的 1 条与上游读数一致/)).toBeTruthy()
  })

  it('一条都没同步过时说清楚（不是「都很一致」）', () => {
    renderPanel({
      ...SETTINGS,
      llm_models: [{ ...MODEL, synced: undefined }],
    })
    expect(screen.getByText(/还没有任何条目带上游读数/)).toBeTruthy()
    expect(screen.queryByText(/与上游读数一致/)).toBeNull()
  })

  it('改间隔即时写回（PUT model_sync_interval_secs，不写 llm_models）', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'PUT' && url.includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)
    renderPanel(SETTINGS)
    const sel = screen.getByLabelText('同步间隔') as HTMLSelectElement
    expect(sel.value).toBe('1800')
    fireEvent.change(sel, { target: { value: '300' } })
    await waitFor(() => expect(fetchMock).toHaveBeenCalled())
    const call = fetchMock.mock.calls.find(
      ([u, i]) => String(u).includes('/api/settings') && (i as RequestInit)?.method === 'PUT',
    )
    expect(call, '改间隔必须真的发一次 PUT').toBeTruthy()
    const body = JSON.parse(String((call![1] as RequestInit).body))
    expect(body.model_sync_interval_secs).toBe(300)
    expect(
      body.llm_models,
      '只改间隔不得把整份模型列表一起发：那会把并发改动的模型写回旧值'
    ).toBeUndefined()
  })

  it('已忽略 > 0 时给出「全部恢复」，点了先发空清单再立刻同步一次', async () => {
    const ignored = [
      { base_url: 'http://127.0.0.1:3099/v1', model: 'm1' },
      { base_url: 'http://127.0.0.1:3099/v1', model: 'm2' },
    ]
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'PUT' && url.includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      if (init?.method === 'POST' && url.includes('/api/models/discover-local')) {
        return new Response(
          JSON.stringify({ ok: true, endpoint: 'x', total: 0, usable: 0, added: 2, skipped: [], models: [], active: '' }),
          { status: 200 },
        )
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)
    const saved: string[] = []
    render(
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ModelSyncPanel settings={{ ...SETTINGS, model_sync_ignored: ignored }} onSaved={(m) => saved.push(m)} busy={false} onBusy={() => {}} />
      </QueryClientProvider>,
    )
    expect(screen.getByText(/已忽略 2/)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '全部恢复' }))
    await waitFor(() => expect(fetchMock.mock.calls.some(([u, i]) => String(u).includes('/api/models/discover-local') && (i as RequestInit)?.method === 'POST')).toBe(true))
    const call = fetchMock.mock.calls.find(
      ([u, i]) => String(u).includes('/api/settings') && (i as RequestInit)?.method === 'PUT',
    )
    const body = JSON.parse(String((call![1] as RequestInit).body))
    expect(body.model_sync_ignored).toEqual([])
    expect(
      saved.some((m) => m.includes('同步回 2 个模型')),
      '恢复后必须立刻同步：只清清单的话下次同步前界面上一个都不会回来',
    ).toBe(true)
  })
})


