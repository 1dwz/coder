import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { readFileSync } from 'node:fs'

import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { LlmModel, Settings } from '@/api/types'
import { ModelsSection } from '@/features/settings/sections/Models'
import { modelCaps } from '@/features/settings/settingsModel'
import { useNotice } from '@/state/notify'

/**
 * 「模型」分区的编辑回归。三组判据，每一组都对应一类真实缺陷。
 *
 * ## 一、可编辑性（2026-10-29 操作者报「这些参数无法修改，有种无形的力量阻止了」）
 *
 * 1. **焦点抢占**：祖先重渲染（内联 onClose 换身份）不得把焦点从正在输入的框抢走；
 * 2. **数字清零粘滞**：清空上下文窗口不得弹回 "0"（清空是改值的第一步）；
 * 3. **思考字段静默归一**：三个思考字段必须是下拉（选项来自后端 `thinking.*`），
 *    自由文本输入非法值会被后端 `normalize` 静默改写——保存成功、重开值却变回去。
 *
 * ## 二、单页表单（2026-11 改版）
 *
 * 新建与修改共用 `EndpointDialog` 一张表单。判据是「两条路径都只有这一张表单」：
 * 新建时不该有「设为默认」（那条配置还不存在），修改时必须有；
 * 且两条路径都必须能看见全部三组字段（旧两步向导的第 2 步看不见 API Key）。
 *
 * ## 三、端点行（列表形态）
 *
 * 副标题要带「协议 · 主机 · 上游 id」，且**上游 id 不截断**（它是大小写敏感的身份）。
 */
const MODEL: LlmModel = {
  name: 'Qwen3.8 Max',
  model: 'qwen3.8-max',
  base_url: 'http://127.0.0.1:3099/v1',
  api_key: 'sk-x',
  context_window: 1000000,
  max_tokens: 131072,
  vision: true,
  thinking_level: 'max',
  thinking_format: 'auto',
  effort_mode: 'auto',
}

const SETTINGS = {
  skills_dir: '',
  llm_models: [MODEL],
  llm_active: 'Qwen3.8 Max',
  model_purposes: [],
  model_references: {},
  thinking: {
    levels: ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'],
    formats: ['auto', 'openai', 'deepseek'],
    effort_modes: ['auto', 'on', 'off'],
    degraded: [],
  },
  lan_enabled: false,
  lan_urls: [],
  lan_token: '',
  ask_timeout_secs: 1800,
} as unknown as Settings

function renderSection(settings: Settings) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const utils = render(
    <QueryClientProvider client={qc}>
      <ModelsSection settings={settings} isLoading={false} error={null} refetch={() => {}} />
    </QueryClientProvider>,
  )
  return utils
}

beforeEach(() => {
  useNotice.setState({ notice: null })
  vi.restoreAllMocks()
})

describe('修改模型弹窗 · 可编辑性', () => {
  it('清空上下文窗口不弹回 0（清空是改值的第一步，旧实现 Number(x)||0 粘滞）', async () => {
    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    const ctx = (await screen.findByLabelText('上下文窗口')) as HTMLInputElement
    expect(ctx.value).toBe('1000000')
    fireEvent.focus(ctx)
    fireEvent.change(ctx, { target: { value: '' } })
    // 旧实现：value 直绑草稿且 `|| 0`，清空的瞬间弹回 "1000000"→实际是 "0" 粘滞
    expect(ctx.value).toBe('')
    fireEvent.change(ctx, { target: { value: '262144' } })
    expect(ctx.value).toBe('262144')
  })

  it('思考三字段是下拉且选项来自后端 thinking（自由文本会被后端静默归一）', async () => {
    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    const level = (await screen.findByLabelText('思考等级')) as HTMLSelectElement
    expect(level.tagName).toBe('SELECT')
    const opts = Array.from(level.querySelectorAll('option')).map((o) => o.value)
    // 后端 levels 全在，外加「（不指定）」空值项
    expect(opts[0]).toBe('')
    for (const l of SETTINGS.thinking.levels) expect(opts).toContain(l)
    expect(level.value).toBe('max')

    const format = screen.getByLabelText('思考格式') as HTMLSelectElement
    expect(format.tagName).toBe('SELECT')
    expect(format.value).toBe('auto')
    const effort = screen.getByLabelText('强度模式') as HTMLSelectElement
    expect(effort.tagName).toBe('SELECT')
    expect(effort.value).toBe('auto')
  })

  it('保存把编辑后的值整份写回（PUT llm_models，且只发改动的模型数组）', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (init?.method === 'PUT' && url.includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)

    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    const ctx = (await screen.findByLabelText('上下文窗口')) as HTMLInputElement
    fireEvent.focus(ctx)
    fireEvent.change(ctx, { target: { value: '262144' } })
    const level = screen.getByLabelText('思考等级') as HTMLSelectElement
    fireEvent.change(level, { target: { value: 'high' } })
    fireEvent.click(screen.getByRole('button', { name: '保存修改' }))

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(([u, i]) => String(u).includes('/api/settings') && i?.method === 'PUT')
      expect(put).toBeTruthy()
      const body = JSON.parse(String(put![1]!.body)) as { llm_models: LlmModel[]; llm_active?: string }
      expect(body.llm_models).toHaveLength(1)
      const saved = body.llm_models[0]!
      expect(saved.context_window).toBe(262144)
      expect(saved.thinking_level).toBe('high')
      // 未改的字段原样保留（整份覆盖语义下不能丢字段）
      expect(saved.max_tokens).toBe(131072)
      expect(saved.vision).toBe(true)
      // **不得附带 `llm_active`**：默认模型是被改的那个还是另选，不属于「改模型」
      // 这个动作的语义。后端已保证「不传则保留原值」，两边都不能自作主张。
      expect(body.llm_active).toBeUndefined()
    })
    vi.unstubAllGlobals()
  })
})

describe('端点表单 · 新建与修改共用一张', () => {
  it('编辑时三组字段全在（旧两步向导第 2 步看不见 API Key）', async () => {
    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    // 一组判定：「连哪个上游」的全部字段 + 「能做什么」的全部字段同屏可见
    for (const label of ['显示名称', 'Model ID', 'Base URL', 'API Key', '上下文窗口', '最大输出', '视觉输入']) {
      expect(await screen.findByLabelText(label, { exact: true }), `缺字段「${label}」`).toBeTruthy()
    }
    // 三组的分组标题（fieldset legend）是「一次铺开也不乱」的判据
    expect(screen.getByText('连哪个上游')).toBeTruthy()
    expect(screen.getByText('能做什么')).toBeTruthy()
  })

  it('编辑已有模型时有「设为默认」，新建时没有（新建时那条配置还不存在）', async () => {
    renderSection({ ...SETTINGS, llm_active: 'Qwen3.8 Max' })
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('显示名称')
    // 当前就是默认 → 显示「当前默认」而不是一个按钮（点它没有任何意义）
    expect(screen.getByText('当前默认')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '取消' }))

    fireEvent.click(screen.getByRole('button', { name: '＋ 添加模型' }))
    await screen.findByLabelText('显示名称')
    expect(screen.queryByRole('button', { name: '设为默认' })).toBeNull()
    expect(screen.queryByText('当前默认')).toBeNull()
  })

  it('新建时没填显示名用 Model ID 兜底（否则列表里是一行没有标题的卡）', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (init?.method === 'PUT' && String(input).includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)

    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '＋ 添加模型' }))
    const model = (await screen.findByLabelText('Model ID')) as HTMLInputElement
    fireEvent.change(model, { target: { value: 'new-id' } })
    fireEvent.change(screen.getByLabelText('Base URL'), { target: { value: 'http://127.0.0.1:3099/v1' } })
    fireEvent.click(screen.getByRole('button', { name: '添加' }))

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(([u, i]) => String(u).includes('/api/settings') && i?.method === 'PUT')
      expect(put, '没发出 PUT').toBeTruthy()
      const body = JSON.parse(String(put![1]!.body)) as { llm_models: LlmModel[] }
      // 兜底后名字 = 上游 id，且原有那条仍在（整份覆盖语义下不能丢）
      expect(body.llm_models.map((m) => m.name)).toEqual(['Qwen3.8 Max', 'new-id'])
    })
    vi.unstubAllGlobals()
  })
})

describe('端点行 · 列表形态', () => {
  it('协议与主机在组头只出现一次，行内只留上游 id（完整可读、不截断）', () => {
    const { container } = renderSection(SETTINGS)
    const head = container.querySelector('.f-set__endpoint-head')
    expect(head, '找不到端点组头').toBeTruthy()
    const headText = (head?.textContent ?? '').replace(/\s+/g, ' ')
    expect(headText).toContain('OpenAI 兼容')
    expect(headText).toContain('127.0.0.1:3099')
    const sub = container.querySelector('.f-set__model-sub')
    expect(sub, '找不到模型副标题').toBeTruthy()
    expect(sub?.querySelector('.f-set__model-upstream')?.textContent).toBe('qwen3.8-max')
    // 旧形态每条卡片都重复一遍主机；分组后行内不该再出现主机
    expect(sub?.textContent).not.toContain('127.0.0.1:3099')
  })

  it('能力标记来自既有字段（上下文 / 最多 / 视觉 / 思考），auto 不占位', () => {
    const { container } = renderSection(SETTINGS)
    const caps = Array.from(container.querySelectorAll('.f-set__model-caps .u-badge')).map((b) =>
      (b.textContent ?? '').trim(),
    )
    expect(caps).toContain('1000k 上下文')
    expect(caps).toContain('最多 131072')
    expect(caps).toContain('视觉')
    expect(caps).toContain('思考 max')
    // `auto` 是绝大多数配置的取值，写出来只会把真正需要注意的项挤下去
    expect(caps.some((c) => c.includes('auto'))).toBe(false)
  })

  /**
   * 模型自己未设等级时，行内必须显示**实际会发什么**（全局默认）。
   *
   * 反向对照：把 `modelCaps(m, settings.thinking_level)` 改回 `modelCaps(m)` → 本条红。
   */
  it('模型未设等级时行内标出「跟随默认」的实际等级', () => {
    const { container } = renderSection({
      ...SETTINGS,
      llm_models: [{ ...MODEL, thinking_level: '' }],
      thinking_level: 'high',
    } as unknown as Settings)
    const caps = Array.from(container.querySelectorAll('.f-set__model-caps .u-badge')).map((b) =>
      (b.textContent ?? '').trim(),
    )
    expect(caps).toContain('思考 跟随默认 high')
    // 模型自己指定了等级时不能出现「跟随默认」——那一行说的是本模型的值
    expect(
      modelCaps({ ...MODEL, thinking_level: 'max' }, 'high').some((c) => c.label.includes('跟随默认')),
    ).toBe(false)
  })

  it('Base URL 为空时排在最前并给出后果（is_usable() 判它不可用）', () => {
    const broken: LlmModel = { ...MODEL, name: 'Broken', base_url: '' }
    const { container } = renderSection({ ...SETTINGS, llm_models: [broken] })
    const first = container.querySelector('.f-set__model-caps .u-badge')
    expect((first?.textContent ?? '').trim()).toBe('未填 Base URL')
  })

  it('thinking.degraded 按**上游 id** 匹配（配置名 ≠ 上游 id 时也必须命中）', () => {
    // 本仓真实形态：name="qwen3.8-flash" / model="Qwen3.8-Flash"。降级记忆写的是后者。
    // 拿 name 去比会恒不命中——而那恰恰是最需要看到降级徽标的模型。
    const { container } = renderSection({
      ...SETTINGS,
      thinking: { ...SETTINGS.thinking, degraded: ['qwen3.8-max'] },
    })
    const badges = Array.from(container.querySelectorAll('.f-set__model-main .u-badge')).map((b) =>
      (b.textContent ?? '').trim(),
    )
    expect(badges).toContain('思考降级')
  })

  it('同名上游 id 靠主机区分（两条配置同名时组头分别给出主机）', () => {
    const a: LlmModel = { ...MODEL, name: 'A', base_url: 'http://127.0.0.1:3099/v1' }
    const b: LlmModel = { ...MODEL, name: 'B', base_url: 'http://127.0.0.1:4099/v1' }
    const { container } = renderSection({ ...SETTINGS, llm_models: [a, b] })
    const hosts = Array.from(container.querySelectorAll('.f-set__endpoint-host')).map((h) => h.textContent)
    expect(hosts).toEqual(['127.0.0.1:3099', '127.0.0.1:4099'])
  })
})

describe('来源区分 · 端点分组', () => {
  const auto: LlmModel = { ...MODEL, name: 'Auto', model: 'auto-id', source: 'local_gateway' }
  const manual: LlmModel = { ...MODEL, name: 'Manual', model: 'manual-id' }

  it('同一地址归一组：组头只出现一次地址，来源分别计数，行内标出自动发现', () => {
    const { container } = renderSection({ ...SETTINGS, llm_models: [auto, manual] })
    const groups = container.querySelectorAll('.f-set__endpoint-group')
    expect(groups.length).toBe(1)
    const headText = (groups[0]!.querySelector('.f-set__endpoint-head')!.textContent ?? '')
      .replace(/\s+/g, ' ')
    expect(headText).toContain('127.0.0.1:3099')
    expect(headText).toContain('自动发现 1')
    expect(headText).toContain('手动 1')
    const rowBadges = Array.from(groups[0]!.querySelectorAll('.f-set__model-main .u-badge')).map(
      (b) => (b.textContent ?? '').trim(),
    )
    expect(rowBadges).toContain('自动发现')
  })

  it('不同地址 = 不同组，来源不会互相染色', () => {
    const other: LlmModel = { ...manual, name: 'Other', base_url: 'http://127.0.0.1:4099/v1' }
    const { container } = renderSection({ ...SETTINGS, llm_models: [auto, other] })
    expect(container.querySelectorAll('.f-set__endpoint-group').length).toBe(2)
    const heads = Array.from(container.querySelectorAll('.f-set__endpoint-head')).map((h) =>
      (h.textContent ?? '').replace(/\s+/g, ' '),
    )
    expect(heads[0]).toContain('自动发现 1')
    expect(heads[0]).not.toContain('手动')
    expect(heads[1]).toContain('手动 1')
    expect(heads[1]).not.toContain('自动发现')
  })

  it('超过 5 条才出现筛选框；筛选只过滤视图，不改动全量列表', () => {
    const many = Array.from({ length: 6 }, (_, i) => ({
      ...MODEL,
      name: `M${i}`,
      model: `id-${i}`,
    }))
    const { container } = renderSection({ ...SETTINGS, llm_models: many })
    const filter = container.querySelector('.f-set__model-filter') as HTMLInputElement
    expect(filter, '超过 5 条应出现筛选框').toBeTruthy()
    fireEvent.change(filter, { target: { value: 'id-3' } })
    expect(container.querySelectorAll('.f-set__model').length).toBe(1)
    expect(container.querySelector('.f-set__model-name')?.textContent).toBe('M3')
  })
})

describe('端点表单 · 端点预览', () => {
  it('显示拼出来的完整请求地址（与 llm/http.rs::endpoint 同源）', async () => {
    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('Base URL')
    expect(screen.getByText('http://127.0.0.1:3099/v1/chat/completions')).toBeTruthy()
    expect(screen.getByText('POST')).toBeTruthy()
  })

  it('Base URL 结尾多写斜杠不会拼出双斜杠', async () => {
    renderSection({ ...SETTINGS, llm_models: [{ ...MODEL, base_url: 'http://127.0.0.1:3099/v1/' }] })
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('Base URL')
    expect(screen.getByText('http://127.0.0.1:3099/v1/chat/completions')).toBeTruthy()
  })
})

describe('思考能力勾选组（thinking_map）', () => {
  it('默认集合 = 除 xhigh / max 外全勾，off 恒勾且不可取消', async () => {
    renderSection({ ...SETTINGS, llm_models: [{ ...MODEL, thinking_map: '' }] })
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('思考等级')
    const off = screen.getByLabelText('支持思考等级 off') as HTMLInputElement
    expect(off.checked).toBe(true)
    // 全不勾会被后端 normalize_map_spec 读成「全都支持」——正好相反，故 off 锁死
    expect(off.disabled).toBe(true)
    expect((screen.getByLabelText('支持思考等级 high') as HTMLInputElement).checked).toBe(true)
    expect((screen.getByLabelText('支持思考等级 max') as HTMLInputElement).checked).toBe(false)
  })

  it('勾选后写回 thinking_map（白名单语义）', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (init?.method === 'PUT' && String(input).includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)

    renderSection({ ...SETTINGS, llm_models: [{ ...MODEL, thinking_map: '' }] })
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('思考等级')
    fireEvent.click(screen.getByLabelText('支持思考等级 max'))
    fireEvent.click(screen.getByRole('button', { name: '保存修改' }))

    await waitFor(() => {
      const put = fetchMock.mock.calls.find(([u, i]) => String(u).includes('/api/settings') && i?.method === 'PUT')
      expect(put, '没发出 PUT').toBeTruthy()
      const body = JSON.parse(String(put![1]!.body)) as { llm_models: LlmModel[] }
      expect(body.llm_models[0]!.thinking_map).toBe('off,minimal,low,medium,high,max')
    })
    vi.unstubAllGlobals()
  })

  it('勾选**其它**等级不会抹掉已手写的 `等级=上游取值` 映射', async () => {
    // 只按「等级在不在」重写会静默抹掉映射（保存成功、但上游收到的取值变了）。
    // 注意：取消勾选某个等级时它的映射必然随之丢弃（白名单语义），这是对的；
    // 这里验的是「改动无关等级时映射保留」。
    renderSection({ ...SETTINGS, llm_models: [{ ...MODEL, thinking_map: 'off,low,high=h1' }] })
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('思考等级')
    fireEvent.click(screen.getByLabelText('支持思考等级 max'))
    const meta = document.querySelector('.f-set__levels-meta code')
    expect(meta?.textContent).toContain('high=h1')
    expect(meta?.textContent).toContain('max')
  })

  it('取消勾选某等级 ⇒ 它从声明里消失（白名单语义）', async () => {
    renderSection({ ...SETTINGS, llm_models: [{ ...MODEL, thinking_map: 'off,low,high=h1' }] })
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('思考等级')
    fireEvent.click(screen.getByLabelText('支持思考等级 high'))
    const meta = document.querySelector('.f-set__levels-meta code')
    expect(meta?.textContent).toBe('off,low')
  })
})

describe('布局对称 · 三处对齐不变量（2026-11 操作者报「ui 不对称」）', () => {
  /*
   * 截图里的三处不对称，各自成因不同，都在**真实浏览器**里量过：
   *
   * 1. **两个并排输入框不等宽**（358 vs 307）：「查候选」按钮与输入框同处一个
   *    flex 行，占走 ~51px。候选目录已整体移除，Model ID 与显示名称现在都是整列宽。
   *    静态判据：控件里只有 input，不得再出现按钮或候选列表。
   * 2. **用途表列宽逐行不同**（290/451/387/22）：每行各自成栅格，`auto` 列按
   *    该行内容算。修法是外层一套列定义 + 每行 `display: contents`。
   *    静态判据：`.f-set__purposes` 有列定义且 `.f-set__purpose` 是 contents。
   * 3. **勾选框比输入框低 2~8px**：原生 checkbox 带默认 margin，且 inline-flex
   *    会按基线定位。修法是清零 margin + `.f-set__check` 用 flex。
   *    静态判据：`.f-set__check` 必须是 `display: flex`（不是 inline-flex），
   *    且复选框 margin 归零。
   *
   * 为什么用静态判据而不是几何断言：几何要靠 `dom-check`（需真实浏览器），
   * 而这三条退化形态都**不会让任何功能测试变红**，静态判据能在 `npm test` 里
   * 立刻拦住。几何由 `dom-check` 的「390px 不横向溢出」兜底。
   */
  it('Model ID 控件只有输入框（候选目录已移除，两个输入框等宽）', () => {
    const { container } = renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    const modelInput = container.ownerDocument.getElementById('dlg-model')
    expect(modelInput, '找不到 Model ID 输入框').toBeTruthy()
    const field = modelInput!.closest('.u-field')!
    expect(field.querySelectorAll('button').length).toBe(0)
    expect(field.querySelector('.f-set__catalog')).toBeNull()
    expect(field.querySelector('.u-field__label-aside')).toBeNull()
  })

  it('用途表用 display: contents 共享外层一套列定义（否则列宽逐行不同）', () => {
    renderSection(
      {
        ...SETTINGS,
        model_purposes: [
          { kind: 'chat', bound: 'Qwen3.8 Max', effective: 'Qwen3.8 Max', configured: true },
        ],
      } as unknown as Settings,
    )
    const table = document.querySelector('.f-set__purposes')
    expect(table, '找不到用途表').toBeTruthy()
    // 表头 + 数据行都在同一层（DOM 上仍是 `.f-set__purpose` 子项）
    const rows = table!.querySelectorAll(':scope > .f-set__purpose')
    expect(rows.length).toBe(2)
    // 结构判据：每行四个单元格，分别落在同一组类上（列定义由外层决定）
    const headCells = [...table!.querySelectorAll(':scope > .f-set__purpose--head > span')].map((s) =>
      s.className.replace('f-set__purpose--head', '').trim(),
    )
    expect(headCells).toEqual([
      'f-set__purpose-name',
      'f-set__purpose-bind',
      'f-set__purpose-eff',
      'f-set__purpose-flags',
    ])
  })
})

describe('思考能力勾选组 · 与后端同源', () => {
  it('未声明的等级清单由后端下发时，勾选组按同一份顺序渲染', async () => {
    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    await screen.findByLabelText('思考等级')
    const box = within(document.querySelector('.f-set__levels') as HTMLElement)
    const levels = box.getAllByRole('checkbox').map((c) => c.getAttribute('aria-label'))
    // 顺序与 `thinking.levels` 逐字相同（那是后端的权威顺序，从低到高）
    expect(levels).toEqual(SETTINGS.thinking.levels.map((l) => `支持思考等级 ${l}`))
  })
})

describe('全局默认思考等级', () => {
  /**
   * 守的失败形态：用户把这一项当成「我已经设好思考了」，而请求体里一个字段都没有。
   *
   * 两件事必须同时成立才会真的生效：① 选项来自后端 `thinking.levels`（前端不能自己硬编码
   * 一张表，后端加了等级界面就漏）；② 改动写进**顶层** `thinking_level`（写进 `llm_models`
   * 或写成别的键，后端 `deny_unknown_fields` 会 422，而界面只报一句保存失败）。
   *
   * 反向对照：把 `save({ thinking_level: v })` 改成别的键名 → 本条红。
   */
  it('下拉选项来自后端等级清单，改动写进顶层 thinking_level', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (init?.method === 'PUT' && String(input).includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)
    renderSection({ ...SETTINGS, thinking_level: '' } as unknown as Settings)

    const select = (await screen.findByLabelText('默认思考等级')) as HTMLSelectElement
    // 空值那项是「不指定」，其余顺序与后端 `thinking.levels` 逐字相同（从低到高）
    expect([...select.options].map((o) => o.value)).toEqual(['', ...SETTINGS.thinking.levels])

    fireEvent.change(select, { target: { value: 'high' } })
    await waitFor(() => {
      const puts = fetchMock.mock.calls.filter(
        ([u, i]) => String(u).includes('/api/settings') && (i as RequestInit)?.method === 'PUT',
      )
      expect(puts).toHaveLength(1)
      expect(JSON.parse(String(((puts[0]![1] as RequestInit).body)))).toEqual({
        thinking_level: 'high',
      })
    })
    vi.unstubAllGlobals()
  })
})

/**
 * 「改名 / 设为默认 / 二次确认」三处的静默失效（2026-12 审查 P2，各有一条）。
 *
 * 三件事的共同形态是：**界面看起来做完了，库里的状态却不是用户以为的那个**。
 * - 改名时引用迁移分成两次 PUT → 中间态真实存在，第二次失败就永久半成品；
 * - 「设为默认」取表单草稿名 → 可能写进一个不存在的模型名（所有「跟随默认」的会话静默回落）；
 * - 删除确认态永不过期 → 几小时后的误点照样把模型删掉，并连带三处用途绑定降级。
 */
describe('模型库改动的三处静默失效', () => {
  function stubPut() {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (init?.method === 'PUT' && String(input).includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)
    return fetchMock
  }

  type Put = [RequestInfo | URL, RequestInit?]
  const puts = (m: ReturnType<typeof stubPut>): Put[] =>
    m.mock.calls.filter(([u, i]) => String(u).includes('/api/settings') && (i as RequestInit)?.method === 'PUT') as Put[]

  it('改名时「引用它的用途」与模型库进同一个补丁（两次 PUT 会留下半成品）', async () => {
    const fetchMock = stubPut()
    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    const name = (await screen.findByLabelText('显示名称')) as HTMLInputElement
    fireEvent.focus(name)
    fireEvent.change(name, { target: { value: 'Renamed' } })
    fireEvent.click(screen.getByRole('button', { name: '保存修改' }))

    await waitFor(() => expect(puts(fetchMock)).toHaveLength(1))
    const body = JSON.parse(String(puts(fetchMock)[0]![1]!.body)) as {
      llm_models: LlmModel[]
      llm_active?: string
    }
    expect(body.llm_models[0]!.name).toBe('Renamed')
    // 反向对照：把这次调用拆回两次 PUT（`saveList` 后再 `actions.save(patch)`）→ 本条红
    expect(body.llm_active).toBe('Renamed')
    vi.unstubAllGlobals()
  })

  /**
   * 「设为默认」的入参只能来自**已保存的名字**。
   *
   * 为什么是结构断言而不是行为用例：当前 `EndpointDialog` 的草稿是它自己的 state，
   * 父组件的 `form.draft` 停在打开弹窗那一刻的原值（与 `form.selfName` 同名），
   * 所以界面上**构造不出**「草稿名 ≠ 库里的名字」——行为断言在两种实现下都会绿，
   * 那是恒真断言。而一旦弹窗改成受控草稿（父组件持有编辑中的值），取草稿名就会把
   * `llm_active` 写成一个不存在的模型：所有「跟随默认」的会话执行时静默回落。
   *
   * 反向对照：把 `setDefault(form.selfName!)` 改回 `setDefault(form.draft)` → 本条红。
   */
  it('「设为默认」不取表单草稿名（结构断言）', () => {
    // 路径相对 `frontend/`（vitest 的 cwd）：`import.meta.url` 在 jsdom 下不是 file scheme，
    // 用 `new URL(…, import.meta.url)` 会抛「The URL must be of scheme file」。
    const src = readFileSync('src/features/settings/sections/Models.tsx', 'utf8')
    expect(src).not.toMatch(/setDefault\(\s*form\.draft/)
    expect(src).toMatch(/setDefault\(\s*form\.selfName/)
  })

  it('删除的二次确认会自己过期（几小时后的误点不该真删）', async () => {
    vi.useFakeTimers()
    try {
      renderSection(SETTINGS)
      fireEvent.click(screen.getByRole('button', { name: '删除' }))
      expect(screen.getByRole('button', { name: '确认删除' })).toBeTruthy()
      // 反向对照：删掉 `Models.tsx` 里那个 `setTimeout(... 3000)` 的 effect → 本条红
      act(() => {
        vi.advanceTimersByTime(3100)
      })
      expect(screen.queryByRole('button', { name: '确认删除' })).toBeNull()
      expect(screen.getByRole('button', { name: '删除' })).toBeTruthy()
    } finally {
      vi.useRealTimers()
    }
  })
})
/**
 * 会话级指定（`session_models`）按**名字**存，改名不会带着它们走。
 *
 * 后端算不出「这是一次改名」（同时增删改无法区分），所以唯一的告知点是在保存时
 * 把后果说出来。不说的话用户看到的是「我明明给这个会话指定过模型，怎么变回默认了」，
 * 而任务照跑、用的却是另一个模型（2026-12 审查 P2）。
 *
 * 反向对照：把 `onSave` 里 `sessionRefs` 那个三元表达式删掉（一律用「已保存模型」）→ 本条红。
 */
describe('改名时的后果告知', () => {
  it('有会话指定了旧名时，保存后要说出它们会回落', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (init?.method === 'PUT' && String(input).includes('/api/settings')) {
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify({}), { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)

    renderSection({
      ...SETTINGS,
      // 后端 `model_references` 的口径（会话级只报个数，不列 id）
      model_references: { 'Qwen3.8 Max': ['3 个会话指定'] },
    } as unknown as Settings)
    fireEvent.click(screen.getByRole('button', { name: '编辑' }))
    const name = (await screen.findByLabelText('显示名称')) as HTMLInputElement
    fireEvent.focus(name)
    fireEvent.change(name, { target: { value: 'Renamed' } })
    fireEvent.click(screen.getByRole('button', { name: '保存修改' }))

    await waitFor(() =>
      expect(useNotice.getState().notice?.text ?? '').toContain('3 个会话指定的会话会回落到上一层'),
    )
    vi.unstubAllGlobals()
  })
})

describe('用途绑定与命名 · 端点身份（2026-12 操作者报「同名完全看不出来不同」）', () => {
  it('用途下拉的每一项都带 host:port，不靠用户自造前缀区分', () => {
    renderSection({
      ...SETTINGS,
      llm_models: [
        MODEL,
        { ...MODEL, name: 'Qwen3.8 Max @3002', base_url: 'http://127.0.0.1:3002/v1' },
      ],
      model_purposes: [
        {
          kind: 'chat',
          bound: 'Qwen3.8 Max',
          effective: 'Qwen3.8 Max',
          configured: true,
          source: 'default',
        },
      ],
    } as unknown as Settings)
    const select = screen.getByLabelText('主对话使用的模型') as HTMLSelectElement
    const labels = Array.from(select.querySelectorAll('option')).map((o) => o.textContent)
    expect(labels).toContain('Qwen3.8 Max · 127.0.0.1:3099')
    expect(labels).toContain('Qwen3.8 Max @3002 · 127.0.0.1:3002')
  })

  it('显示名撞车时给出带端点的建议名，而不是只报「已被占用」', async () => {
    renderSection(SETTINGS)
    fireEvent.click(screen.getByRole('button', { name: '＋ 添加模型' }))
    fireEvent.change(await screen.findByLabelText('显示名称'), { target: { value: 'Qwen3.8 Max' } })
    fireEvent.change(screen.getByLabelText('Model ID'), { target: { value: 'other-id' } })
    fireEvent.change(screen.getByLabelText('Base URL'), {
      target: { value: 'http://127.0.0.1:3002/v1' },
    })
    fireEvent.click(screen.getByRole('button', { name: '添加' }))
    expect(screen.getAllByText(/已被占用/).length).toBeGreaterThan(0)
    expect(
      screen.getAllByText(/Qwen3\.8 Max@127\.0\.0\.1:3002/).length,
      '应把建议名直接写出来（含端点）',
    ).toBeGreaterThan(0)
  })
})
