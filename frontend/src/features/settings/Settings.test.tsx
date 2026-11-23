import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { parseRoute, routePath, SETTINGS_TABS } from '@/app/routes'
import { THEMES } from '@/app/theme'
import {
  SETTINGS_TAB_INFO,
  danglingRefs,
  diffPatch,
  digitsOnly,
  emptyModel,
  filterSettingsTabs,
  modelProblems,
  parseNum,
  parseSettingsTab,
  RANGES,
  removeModel,
  settingsTabInfo,
  upsertModel,
} from '@/features/settings/settingsModel'
import { GeneralSection } from '@/features/settings/sections/General'
// 组件与 DTO 同名（都叫 Settings）：组件加别名，类型保持原名（下面几十处都在用它）
import { Settings as SettingsModal } from '@/features/settings/Settings'
import { useNotice } from '@/state/notify'
import { useUi } from '@/state/ui'
import type { LlmModel, Settings, SettingsPatch } from '@/api/types'

const { playCue, unlockAudio, notifySettings, notifyTest } = vi.hoisted(() => ({
  playCue: vi.fn(() => true),
  unlockAudio: vi.fn(),
  notifySettings: vi.fn(),
  notifyTest: vi.fn(),
}))
// 通知开关与测试通知都住在**服务端**（发 Toast 的是 coder.exe）：这里替身它们的副作用，
// 只断言「设置页真的走服务端」与「状态文案跟着服务端读数」。
vi.mock('@/api/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/client')>()
  return {
    ...actual,
    api: { ...actual.api, notifySettings, notifyTest, focusShell: vi.fn() },
  }
})
// 只替身副作用：试听要断言「先解锁再播放」，不真的去建 Audio 元素
vi.mock('@/app/sound', () => ({
  CUE: { DONE: 'done', ASK: 'ask' },
  playCue,
  unlockAudio,
  readSoundEnabled: () => true,
  writeSoundEnabled: () => {},
}))

/**
 * 设置弹窗的纯逻辑回归。
 *
 * 覆盖的四类判据（每一类都对应一种「界面上看着正常、实际不生效」）：
 * 1. **分区注册表与搜索**：导航、标题、搜索三处同源；
 * 2. **旧深链映射**：改形态不能断书签（旧 tab key 落不到 `general`）；
 * 3. **数值钳制**：与后端 `clamp` 同口径，越界要给边界值而不是静默变 0；
 * 4. **模型库合并 / 失效引用**：整份覆盖语义下，「改一条」不能把别的抹掉。
 */
describe('设置 · 分区注册表', () => {
  it('六个分区的 key 唯一，且每个都有非空说明', () => {
    const keys = SETTINGS_TAB_INFO.map((t) => t.key)
    expect(keys).toEqual([...SETTINGS_TABS])
    expect(new Set(keys).size).toBe(keys.length)
    for (const t of SETTINGS_TAB_INFO) {
      expect(t.label.length).toBeGreaterThan(0)
      expect(t.desc.length).toBeGreaterThan(10)
      expect(t.keywords.length).toBeGreaterThan(10)
    }
  })

  it('settingsTabInfo 对未知 key 回落到第一项（不返回 undefined）', () => {
    expect(settingsTabInfo('general').label).toBe('通用')
    // 运行时可能拿到任意字符串；返回 undefined 会让调用方 `.label` 抛 TypeError → 整页白屏
    expect(settingsTabInfo('nope' as never).key).toBe('general')
  })

  it('搜索要求所有词都命中（否则「mcp 插件」会把六个分区全列出来）', () => {
    expect(filterSettingsTabs('').length).toBe(SETTINGS_TABS.length)
    const one = filterSettingsTabs('mcp').map((t) => t.key)
    expect(one).toContain('integrations')
    const both = filterSettingsTabs('mcp 插件').map((t) => t.key)
    expect(both).toEqual(['integrations'])
    expect(filterSettingsTabs('zzzz').length).toBe(0)
  })

  it('搜索认英文术语（reasoning / timeout 都能命中）', () => {
    expect(filterSettingsTabs('reasoning').map((t) => t.key)).toContain('models')
    expect(filterSettingsTabs('timeout').map((t) => t.key)).toContain('general')
  })

  it('搜索能命中「通用」里的每一项（提示音/通知/外观/跨会话…）', () => {
    for (const q of [
      '提示音',
      '通知',
      '声音',
      'sound',
      'notification',
      '外观',
      '主题',
      '深色',
      '字号',
      '字体',
      '跨会话',
      'cross',
      '唤醒',
    ]) {
      expect(filterSettingsTabs(q).map((t) => t.key), `搜索 ${q}`).toContain('general')
    }
  })
})

describe('设置 · 分区别名', () => {
  it('六个分区自身的 key 原样解析（URL 唯一真相）', () => {
    for (const k of SETTINGS_TABS) expect(parseSettingsTab(k)).toBe(k)
  })

  it('「角色」的三种自然说法落到 role；未知 key 落 general 而不是白屏', () => {
    expect(parseSettingsTab('preset')).toBe('role')
    expect(parseSettingsTab('presets')).toBe('role')
    expect(parseSettingsTab('persona')).toBe('role')
    expect(parseSettingsTab('nope')).toBe('general')
    expect(parseSettingsTab('')).toBe('general')
  })
})

describe('设置 · 路由', () => {
  it('设置路由仍是 URL 唯一真相，且与弹窗共用同一套 tab', () => {
    expect(parseRoute('/settings')).toEqual({ view: 'settings', tab: 'general' })
    expect(parseRoute('/settings/models')).toEqual({ view: 'settings', tab: 'models' })
    // 未知 key 不白屏，落 general
    expect(parseRoute('/settings/nope')).toEqual({ view: 'settings', tab: 'general' })
  })

  it('每个路由状态都能还原成 URL 再解析回来', () => {
    const routes = [
      { view: 'thread' as const, sessionId: null },
      { view: 'thread' as const, sessionId: 'x-1' },
      ...SETTINGS_TABS.map((tab) => ({ view: 'settings' as const, tab })),
    ]
    for (const r of routes) expect(parseRoute(routePath(r))).toEqual(r)
  })

  it('general 的 URL 不带 tab 段', () => {
    expect(routePath({ view: 'settings', tab: 'general' })).toBe('/settings')
    expect(routePath({ view: 'settings', tab: 'runtime' })).toBe('/settings/runtime')
  })
})

describe('设置 · 数值输入', () => {
  it('空串不提交（清空输入框不该把 0 写进库）', () => {
    expect(parseNum('', RANGES.askTimeout)).toBeUndefined()
    expect(parseNum('   ', RANGES.askTimeout)).toBeUndefined()
  })

  it('非数字不提交', () => {
    expect(parseNum('abc', RANGES.askTimeout)).toBeUndefined()
    expect(parseNum('1.5x', RANGES.askTimeout)).toBeUndefined()
  })

  it('超范围钳到边界（与后端 clamp 同口径，而不是回 0）', () => {
    expect(parseNum('999999', RANGES.askTimeout)).toBe(RANGES.askTimeout.max)
    expect(parseNum('0', RANGES.askTimeout)).toBe(RANGES.askTimeout.min)
  })

  it('digitsOnly 剥掉非数字（粘贴进来的单位与空格）', () => {
    expect(digitsOnly('12 秒')).toBe('12')
    expect(digitsOnly('1e3')).toBe('13')
    expect(digitsOnly('-5')).toBe('5')
  })
})

describe('设置 · 模型库', () => {
  const m = (name: string, model = `${name}-id`): LlmModel => ({ ...emptyModel(), name, model, base_url: 'http://x' })

  it('新建走追加，改名走原位替换（不能变成「新增一条 + 留一条旧的」）', () => {
    const all = [m('A'), m('B')]
    expect(upsertModel(all, m('C')).map((x) => x.name)).toEqual(['A', 'B', 'C'])
    const renamed = { ...m('B2'), model: 'B-id' }
    const next = upsertModel(all, renamed, 'B')
    expect(next.map((x) => x.name)).toEqual(['A', 'B2'])
    // 原件未被修改（纯函数）
    expect(all.map((x) => x.name)).toEqual(['A', 'B'])
  })

  it('删除按名字，且不影响其它条目', () => {
    const all = [m('A'), m('B'), m('C')]
    expect(removeModel(all, 'B').map((x) => x.name)).toEqual(['A', 'C'])
    expect(all.length).toBe(3)
  })

  it('校验：空名 / 重名 / 缺 Model ID / 缺 Base URL 都要拦下', () => {
    const all = [m('A')]
    expect(modelProblems(emptyModel(), all).length).toBeGreaterThan(0)
    expect(modelProblems({ ...m('A') }, all).some((p) => p.includes('已被占用'))).toBe(true)
    // 改名自己不算重名
    expect(modelProblems({ ...m('A') }, all, 'A').some((p) => p.includes('已被占用'))).toBe(false)
    expect(modelProblems({ ...m('B'), model: '' }, all).some((p) => p.includes('Model ID'))).toBe(true)
    expect(modelProblems({ ...m('B'), base_url: '' }, all).some((p) => p.includes('Base URL'))).toBe(true)
    expect(modelProblems({ ...m('B') }, all)).toEqual([])
  })
})

describe('设置 · 失效引用', () => {
  const settingsOf = (over: Partial<Settings> = {}): Settings =>
    ({
      skills_dir: '',
      llm_models: [{ ...emptyModel(), name: 'A', model: 'a', base_url: 'http://a' }],
      llm_active: 'A',
      model_purposes: [],
      model_references: {},
      thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
      lan_enabled: false,
      lan_urls: [],
      lan_token: '',
      ask_timeout_secs: 1800,
      ...over,
    }) as Settings

  it('绑了但库里没有 = 失效引用，且带出「谁在用它」', () => {
    const s = settingsOf({ llm_active: 'GONE' })
    const d = danglingRefs(s)
    expect(d.map((x) => x.name)).toEqual(['GONE'])
    expect(d.find((x) => x.name === 'GONE')?.who).toContain('默认模型')
  })

  it('全部绑到存在的模型时没有失效项', () => {
    expect(danglingRefs(settingsOf())).toEqual([])
  })
})

describe('设置 · 数值字段的停靠与易用性（2026-11 操作者要求）', () => {
  /**
   * 三条判据，都对应「界面上看着对、实际不能用」的形态：
   * 1. **单位住在输入框里**（`suffix`），不进标签——否则标签长度随单位变化，
   *    同一栅格里几个输入框的左缘看起来对不齐；
   * 2. **步进按钮 + ↑/↓ 键都能改值并立即落盘**：`轮数 1 → 50` 靠手输既慢又容易敲错位，
   *    而这是即时写回的表单，改错一位就会写进库；
   * 3. **越界仍然给提示**：步进/按键/手输走**同一条提交路径**，钳制语义不能分叉。
   */
  function seed(settings: Partial<Settings> = {}) {
    const base = {
      skills_dir: '',
      llm_models: [],
      llm_active: '',
      model_purposes: [],
      model_references: {},
      thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
      lan_enabled: false,
      lan_urls: [],
      lan_token: '',
      ask_timeout_secs: 1800,
      ...settings,
    } as unknown as Settings
    return base
  }

  function renderGeneral(settings: Settings) {
    useNotice.setState({ notice: null })
    const put: SettingsPatch[] = []
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = String(url)
        if (init?.method === 'PUT' && path.includes('/api/settings')) {
          put.push(JSON.parse(String(init.body)) as SettingsPatch)
          return new Response(null, { status: 204 })
        }
        return new Response(JSON.stringify([]), { status: 200 })
      }),
    )
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
    const utils = render(
      <QueryClientProvider client={qc}>
        <GeneralSection settings={settings} isLoading={false} error={null} refetch={() => {}} />
      </QueryClientProvider>,
    )
    return { ...utils, put }
  }

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('单位渲染在输入框内部（不是拼在标签文字后面）', () => {
    const { container } = renderGeneral(seed())
    // 用「提问超时」这个字段：它的标签里**不含**单位字（「普通对话：提问超时」/ 秒），
    // 于是「标签里不得再出现单位」才能成为一条有意义的判据。
    // （「目标：轮数上限」的标签本身就含「轮」，拿它对断言会假红——实测踩到。）
    const field = container.querySelector('#set-ask-timeout')?.closest('.u-field')
    expect(field, '找不到「提问超时」的字段容器').toBeTruthy()
    // 单位在控件行内部、与 input 同级
    expect(field?.querySelector('.u-field__control .u-field__unit')?.textContent).toBe('秒')
    expect(field?.querySelector('.u-field__label')?.textContent).toBe('普通对话：提问超时')
    // 有单位时输入框要有右侧留位，否则长数字会被单位盖住
    expect(field?.querySelector('input')?.className).toContain('u-input--suffix')
    expect(field?.querySelector('input')?.getAttribute('aria-describedby')).toBe('set-ask-timeout-hint')
  })

  it('提示音开启时有「试听」：点击先解锁全部 cue 再播放完成音', () => {
    playCue.mockClear()
    unlockAudio.mockClear()
    const { container } = renderGeneral(seed())
    const btn = container.querySelector('#set-sound-test') as HTMLButtonElement | null
    expect(btn, '提示音默认开启，应出现试听按钮').toBeTruthy()
    fireEvent.click(btn!)
    expect(unlockAudio).toHaveBeenCalledTimes(1)
    expect(playCue).toHaveBeenCalledWith('done', { enabled: true })
  })

  it('通知开关的权威值在服务端：设置页读到 true 才显示开启', async () => {
    // 开关住在 settings 表（发 Toast 的是服务端）。旧的 localStorage 键已不再决定行为。
    notifySettings.mockResolvedValue({
      supported: true,
      enabled: true,
      sent_ok: 2,
      sent_fail: 0,
      last_error: null,
      last_at: null,
      last_foreground: false,
    })
    const { container } = renderGeneral(seed())
    await act(async () => {})
    const toggle = container.querySelector('#set-notify-desktop') as HTMLElement | null
    // Toggle 是 `role="switch"` 的按钮，状态在 `aria-checked`（不是 checkbox.checked）
    expect(toggle?.getAttribute('aria-checked'), '服务端 enabled=true 时必须显示为开启').toBe('true')
    expect(toggle?.hasAttribute('disabled'), '读到服务端读数后不再禁用').toBe(false)
  })

  it('开关开着且平台支持时才出现「发送测试通知」，点击走服务端原生 Toast', async () => {
    notifySettings.mockResolvedValue({
      supported: true,
      enabled: true,
      sent_ok: 0,
      sent_fail: 0,
      last_error: null,
      last_at: null,
      last_foreground: false,
    })
    notifyTest.mockResolvedValue({ ok: true })
    const { container } = renderGeneral(seed())
    await act(async () => {})
    const btn = container.querySelector('#set-notify-test') as HTMLButtonElement | null
    expect(btn, '开关开着 + 平台支持时应显示测试按钮').toBeTruthy()
    await act(async () => {
      fireEvent.click(btn!)
    })
    // 真弹的是服务端的 Windows 原生通知（不再是网页 new Notification）
    expect(notifyTest).toHaveBeenCalledTimes(1)
    expect(btn!.textContent).toContain('已发送')
  })

  it('权限被拒绝时没有测试按钮（摆出来也必然失败）', () => {
    vi.stubGlobal('Notification', { permission: 'denied', requestPermission: vi.fn() })
    localStorage.removeItem('coder:notifyDesktop')
    const { container } = renderGeneral(seed())
    expect(container.querySelector('#set-notify-test')).toBeNull()
  })

  it('步进按钮把值加减一档并立即写回', async () => {
    const { put, rerender } = renderGeneral(seed({ ask_timeout_secs: 1800 }))
    const withValue = (v: number) => {
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
      rerender(
        <QueryClientProvider client={qc}>
          <GeneralSection
            settings={seed({ ask_timeout_secs: v })}
            isLoading={false}
            error={null}
            refetch={() => {}}
          />
        </QueryClientProvider>,
      )
    }
    fireEvent.click(screen.getByRole('button', { name: '增加普通对话：提问超时' }))
    await waitFor(() => expect(put).toEqual([{ ask_timeout_secs: 1801 }]))
    // 模拟真实数据流：保存后 GET 重读把 1801 送回来，再点减号才是「1801 → 1800」。
    // 不 rerender 的话组件内部的基准还是 1800，减一档会算回 1800 而被 `parsed !== value`
    // 挡掉（那是**正确**的防抖，不是缺陷）——这正是本条用例必须走真实回流的原因。
    withValue(1801)
    fireEvent.click(screen.getByRole('button', { name: '减少普通对话：提问超时' }))
    await waitFor(() => expect(put).toEqual([{ ask_timeout_secs: 1801 }, { ask_timeout_secs: 1800 }]))
  })

  it('步进不抢 Tab 序（长表单的键盘遍历成本不能翻倍）', () => {
    renderGeneral(seed())
    const inc = screen.getByRole('button', { name: '增加普通对话：提问超时' })
    expect(inc.getAttribute('tabindex')).toBe('-1')
  })

  it('↑ / ↓ 键改一档并立即落盘（键盘用户不必去点按钮）', async () => {
    const { put, rerender } = renderGeneral(seed({ ask_timeout_secs: 1800 }))
    const withValue = (v: number) => {
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
      rerender(
        <QueryClientProvider client={qc}>
          <GeneralSection
            settings={seed({ ask_timeout_secs: v })}
            isLoading={false}
            error={null}
            refetch={() => {}}
          />
        </QueryClientProvider>,
      )
    }
    fireEvent.keyDown(screen.getByLabelText('普通对话：提问超时'), { key: 'ArrowUp' })
    await waitFor(() => expect(put).toEqual([{ ask_timeout_secs: 1801 }]))
    withValue(1801)
    fireEvent.keyDown(screen.getByLabelText('普通对话：提问超时'), { key: 'ArrowDown' })
    await waitFor(() => expect(put).toEqual([{ ask_timeout_secs: 1801 }, { ask_timeout_secs: 1800 }]))
    // 输入框显示值同步（否则「库改了、框里还是旧值」）
    expect((screen.getByLabelText('普通对话：提问超时') as HTMLInputElement).value).toBe('1800')
  })

  it('步进到边界就停住，且不发出无意义的写入', async () => {
    const { put } = renderGeneral(seed({ ask_timeout_secs: RANGES.askTimeout.max }))
    fireEvent.click(screen.getByRole('button', { name: '增加普通对话：提问超时' }))
    // 已经在 max：值不变 → 不该发 PUT（`parsed !== value` 是唯一的写入门槛）
    expect(put).toEqual([])
    const input = screen.getByLabelText('普通对话：提问超时') as HTMLInputElement
    expect(input.value).toBe(String(RANGES.askTimeout.max))
  })

  it('说明收进 ⓘ（鼠标悬停有 title、点开是完整正文、读屏仍能拿到）', () => {
    const { container } = renderGeneral(seed())
    const field = container.querySelector('#set-ask-timeout')?.closest('.u-field')
    const info = field?.querySelector('summary.f-field__info, summary.u-field__info') as HTMLElement | null
    expect(info, '说明应当收进 ⓘ').toBeTruthy()
    // 悬停预览
    expect(info?.getAttribute('title')).toContain('无人作答')
    // 完整正文仍在 DOM 里（ARIA 允许描述来自隐藏元素），并被 aria-describedby 指向
    const hint = field?.querySelector('p.u-field__hint')
    expect(hint?.textContent).toContain('超时即作废本次提问')
    expect(field?.querySelector('input')?.getAttribute('aria-describedby')).toBe('set-ask-timeout-hint')
  })

  /**
   * 字号滑块必须**真的在设置弹窗里**。
   *
   * 真实缺口（2026-11 实测）：`theme.ts` 的三个纯函数、`main.tsx` 的启动应用、
   * `index.html` 的防闪内联脚本、真浏览器验收的「字号滑块」用例
   * 全都早就存在，而 `writeFontScale` 全仓调用点为 **0** —— 没有任何控件能改字号。
   * 于是那条验收永远找不到 `#set-font`，「字号可调」在界面上从未成立。
   *
   * `fontScale.test.tsx` 守的是 hook 的写入路径（三件事都做了）；**本条守的是接线**：
   * hook 对不等于设置页真的把它渲染出来了（本仓反复踩的「逻辑对但没接上」）。
   *
   * 反向对照（已实测）：把 `General.tsx` 里 `<AppearanceSection />` 那行删掉 → 本条红。
   */
  it('字号滑块渲染在「通用」分区里，且 id 与 e2e 定位一致（#set-font）', () => {
    const { container } = renderGeneral(seed())
    const slider = container.querySelector('#set-font') as HTMLInputElement | null
    expect(slider, '设置页里必须有字号滑块（否则 writeFontScale 又变成零调用）').toBeTruthy()
    expect(slider!.type).toBe('range')
    // 范围与 `theme.ts::writeFontScale` 的钳制区间同源
    expect(slider!.min).toBe('0.9')
    expect(slider!.max).toBe('1.3')
    // 默认值取自已存偏好（无值 = 1）
    expect(Number(slider!.value)).toBeGreaterThanOrEqual(0.9)
    expect(Number(slider!.value)).toBeLessThanOrEqual(1.3)
  })

  /**
   * 主题的唯一入口也在设置页（与字号同一分区）。
   *
   * 背景（2026-11 操作者要求）：顶栏那个 `<select aria-label="主题">` 已被删掉，
   * 于是**这一条就是「主题还能不能改」的全部保证**——若哪天 `AppearanceSection`
   * 不再渲染 `#set-theme`，主题偏好在界面上就再也无法修改，而不会有任何功能用例变红
   * （`theme.ts` 的纯函数与 `main.tsx` 的启动应用都照样正确）。
   *
   * 四条断言：控件在、选项值与 `THEMES` 同源（少一个 = 某个主题在界面上不可达）、
   * 默认跟随系统（`theme.ts::readTheme` 的回落值）、四个中文标签都在
   * （值对但标签缺了，用户看到的是一串英文 key）。
   *
   * 反向对照（已实测）：把 `General.tsx` 里 `<AppearanceSection />` 那行删掉
   * → 本条与上面那条字号用例同时变红。
   */
  it('主题下拉渲染在同一分区里（#set-theme，四个选项与 THEMES 同源）', () => {
    const { container } = renderGeneral(seed())
    const el = container.querySelector('#set-theme') as HTMLSelectElement | null
    expect(el, '设置页里必须有主题下拉（否则主题偏好没有任何修改入口）').toBeTruthy()
    const opts = Array.from(el!.options)
    expect(opts.map((o) => o.value)).toEqual([...THEMES])
    expect(el!.value).toBe('system')
    for (const label of ['跟随系统', '深色', '浅色', '护眼']) {
      expect(opts.map((o) => o.textContent)).toContain(label)
    }
  })
})

describe('设置 · 底栏的回执与出口（2026-11 操作者要求）', () => {
  it('保存后底栏出现「已自动保存」，且底栏有显式的「完成」出口', async () => {
    // 判据两条都要：回执是「改了到底落盘了吗」的唯一答案（全局提示条在弹窗背后），
    // 「完成」是读完最后一项后视线的落点上那个能按的结尾。
    useUi.setState({ settingsSavedAt: 0 } as never)
    const onClose = vi.fn()
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify([]), { status: 200 })),
    )
    render(
      <QueryClientProvider client={qc}>
        <SettingsModal tab="general" cwd="D:\ws" sessionId="s1" onClose={onClose} />
      </QueryClientProvider>,
    )
    // 初始：回执空
    const saved = document.querySelector('.f-set__saved')
    expect(saved?.textContent).toBe('')

    // 模拟一次保存（走真实的 state 通道，不直接改组件内部状态）
    act(() => {
      useUi.getState().markSettingsSaved()
    })
    await waitFor(() => expect(document.querySelector('.f-set__saved')?.textContent).toContain('已自动保存'))

    fireEvent.click(screen.getByRole('button', { name: '完成' }))
    expect(onClose).toHaveBeenCalledTimes(1)
    vi.unstubAllGlobals()
    useUi.setState({ settingsSavedAt: 0 } as never)
  })
})

describe('设置 · 补丁只发变化的项', () => {
  const base = {
    ask_timeout_secs: 1800,
    lan_enabled: false,
  } as unknown as Settings

  it('相同值不进补丁（避免无意义的 204 与缓存失效）', () => {
    expect(diffPatch(base, { ask_timeout_secs: 1800 })).toEqual({})
  })

  it('不同值进补丁', () => {
    expect(diffPatch(base, { ask_timeout_secs: 60 })).toEqual({ ask_timeout_secs: 60 })
  })

  it('undefined 不进补丁（省略 = 不动这一项）', () => {
    expect(diffPatch(base, { ask_timeout_secs: undefined })).toEqual({})
  })
})
