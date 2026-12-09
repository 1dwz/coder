import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { applyUiScale, readUiScale, UI_SCALES, writeUiScale } from '@/app/theme'
import { useThemeControl } from '@/app/themeControl'
import { GeneralSection } from '@/features/settings/sections/General'
import { useNotice } from '@/state/notify'
import type { Settings } from '@/api/types'

/**
 * 界面缩放（`coder.uiScale`）：写在三个位置的一致性 + 一条「不许进服务端」。
 *
 * # 守的真实缺口（2026-12 操作者：「原始也太小了吧 完全看不清」）
 *
 * 界面太小有两个独立原因，只修一个都不够：
 * ① **基准字号本身偏小**（`--fs-*` 令牌，已整条上调一档）；
 * ② **没有整体放大手段**——`--font-scale` 只乘 `body` 字号，只有继承链上的文字跟着变，
 *    写了 `font-size: var(--fs-*)` 的界面部件一动不动，所以它修不了「界面太小」。
 *
 * 本文件守的是第 ② 条落地后**容易坏的那几处**，每一处都有具体的失败形态：
 *
 * 1. **缺省值只在两个地方各写一份**：`theme.ts::readUiScale`（运行时）与
 *    `index.html` 的防闪内联脚本（首帧，import 不了模块）。两处不一致的症状是
 *    「首帧 100%、之后跳到 125%」——用户看到界面震一下，而且只在有存储值时才出现。
 * 2. **钳制只在写入侧**：`<select>` 的选项可以被 DOM 绕过（devtools、旧版本存的 2.0），
 *    读侧不钳制就会把 `zoom: 2` 写进 `<html>`，整页溢出且刷新不恢复。
 * 3. **改缩放不许发请求**：`coder.uiScale` 是本机偏好。若被顺手写进 `SettingsPatch`，
 *    后端 `deny_unknown_fields` 会返回 422——界面上表现为「改完缩放旁边跳出红色错误」。
 * 4. **`#set-zoom` 必须真的渲染在「通用 → 外观」里**：这条链路在字号上有过前科
 *    （三个函数齐备、`writeFontScale` 调用点为 0、界面上根本没有入口）。
 *
 * 反向对照（每条都实测过）：
 * - 把 `index.html` 里 `const scale = … : 1.1` 的 `1.1` 改成 `1` → ⑧ 红（缺省值对不上）；
 * - 删掉 `readUiScale` 的 `Math.min/Math.max` → ② 红（`readUiScale(9)` 得 9）；
 * - 把 `applyUiScale` 改成写 `--font-scale` → ④ 红（读不到 zoom）；
 * - 把 `General.tsx` 里 `<AppearanceSection />` 那行删掉 → ⑦ 红（找不到 `#set-zoom`）。
 */

/** 只渲染控件那一层：`AppearanceSection` 未导出，走 hook + 等价控件。 */
function ZoomProbe() {
  const { uiScale, setUiScale } = useThemeControl()
  return (
    <select
      id="set-zoom"
      aria-label="界面缩放"
      value={String(uiScale)}
      onChange={(e) => setUiScale(Number(e.target.value))}
    >
      {UI_SCALES.map((s) => (
        <option key={s} value={String(s)}>
          {Math.round(s * 100)}%
        </option>
      ))}
    </select>
  )
}

/** `<html>` 上真实生效的缩放值（`style.zoom` 与 `getPropertyValue('zoom')` 同源）。 */
const zoomOf = (): string =>
  document.documentElement.style.getPropertyValue('zoom').trim() ||
  document.documentElement.style.zoom ||
  ''

beforeEach(() => {
  localStorage.clear()
  document.documentElement.style.removeProperty('zoom')
})

afterEach(() => {
  localStorage.clear()
  document.documentElement.style.removeProperty('zoom')
  vi.unstubAllGlobals()
})

describe('界面缩放：读写与应用', () => {
  it('缺省 110%——空存储不是 100%（100% 正是操作者嫌小的那一档）', () => {
    expect(readUiScale()).toBe(1.1)
  })

  it('读侧钳制 1.0–1.5：存了 9 或 0.5 都落在边界上，而不是原样应用', () => {
    // 反向对照：删掉 readUiScale 里的 Math.min/Math.max → 本条的 9 / 0.5 原样返回。
    localStorage.setItem('coder.uiScale', '9')
    expect(readUiScale()).toBe(1.5)
    localStorage.setItem('coder.uiScale', '0.5')
    expect(readUiScale()).toBe(1)
  })

  it('非法值与空串回落到缺省 110%（不信任外部存储的内容）', () => {
    for (const bad of ['', 'abc', 'null', 'NaN']) {
      localStorage.setItem('coder.uiScale', bad)
      expect(readUiScale(), `存入 ${JSON.stringify(bad)} 后应回落到 1.1`).toBe(1.1)
    }
    localStorage.removeItem('coder.uiScale')
    expect(readUiScale()).toBe(1.1)
  })

  it('写入侧钳制并取两位小数（唯一实现，调用方不许自己再乘一遍）', () => {
    writeUiScale(1.234)
    expect(localStorage.getItem('coder.uiScale')).toBe('1.23')
    writeUiScale(5)
    expect(localStorage.getItem('coder.uiScale')).toBe('1.5')
    writeUiScale(0.2)
    expect(localStorage.getItem('coder.uiScale')).toBe('1')
  })

  it('applyUiScale 写在 <html> 的 zoom 上（不是 --font-scale、不是 transform），并成对写 --ui-scale', () => {
    // 反向对照：把 applyUiScale 改成 `root.style.setProperty('--font-scale', …)` → 本条红。
    // 写在 html 而不是 #root：只有根元素缩放才能让 100vh 与 position: fixed 一起收。
    applyUiScale(1.25)
    expect(zoomOf()).toBe('1.25')
    // `vh` 不随 zoom 折算（150% 档实测弹窗 1161px > 视口 900）——弹窗高度靠这个变量除回来，
    // 所以两个写入点必须成对：只写 zoom 不写变量 = 弹窗溢出视口。
    expect(document.documentElement.style.getPropertyValue('--ui-scale').trim()).toBe('1.25')
  })

  it('hook 写入路径三件事都做：写 DOM、落存储、发布快照', () => {
    render(<ZoomProbe />)
    act(() => {
      fireEvent.change(screen.getByLabelText('界面缩放'), { target: { value: '1.5' } })
    })
    expect(zoomOf()).toBe('1.5')
    expect(localStorage.getItem('coder.uiScale')).toBe('1.5')
    expect((screen.getByLabelText('界面缩放') as HTMLSelectElement).value).toBe('1.5')
  })

  it('正面对照：已存 1.25 时首帧就是 125%（不是每次打开都被重置成缺省）', () => {
    localStorage.setItem('coder.uiScale', '1.25')
    render(<ZoomProbe />)
    // 订阅建立时 `resyncFromStorage` 会把存储值应用并发布——这条同时守着
    // 「resync 漏了 applyUiScale」这种坏法（那时 DOM 仍是空、下拉却显示 125%）。
    expect(zoomOf()).toBe('1.25')
    expect((screen.getByLabelText('界面缩放') as HTMLSelectElement).value).toBe('1.25')
  })
})

describe('界面缩放的入口与边界', () => {
  it('「通用 → 外观」里真的渲染出 #set-zoom，四档齐全，缺省 110%', () => {
    renderGeneral()
    const zoom = screen.getByLabelText('界面缩放') as HTMLSelectElement
    // 必须真的挂在外观分区里：挂在别处（或压根没挂）就等于「功能存在、入口不存在」，
    // 这正是字号那条链路当年的坏法。
    const section = zoom.closest('.f-set__section')
    expect(section, '#set-zoom 必须落在一个分区卡片里').toBeTruthy()
    expect(section?.querySelector('.f-set__sec-title h3')?.textContent).toContain('外观')
    const opts = Array.from(zoom.options).map((o) => o.value)
    expect(opts).toEqual(UI_SCALES.map((s) => String(s)))
    expect(zoom.value).toBe('1.1')
    expect(zoom.closest('.u-field')?.querySelector('.u-field__label')?.textContent).toBe('界面缩放')
  })

  it('改缩放不发 PUT /api/settings（本机偏好，写进去就是 422）', async () => {
    const { put } = renderGeneral()
    const zoom = screen.getByLabelText('界面缩放')
    await act(async () => {
      fireEvent.change(zoom, { target: { value: '1.5' } })
    })
    expect(put).toEqual([])
    expect(zoomOf()).toBe('1.5')
    expect(localStorage.getItem('coder.uiScale')).toBe('1.5')
  })

  it('存储里是四档以外的值（1.15）时下拉不显示空白，而是补一条真实档位', () => {
    /*
     * 失败形态：`<select value="1.15">` 匹配不到任何 `<option>`，浏览器把选中项显示成
     * **空白**——界面看起来「没设过缩放」，而 `<html>` 已经被缩到 115%。两处说法不一致，
     * 用户无从判断哪个是真的。补一条 115% 比静默回退到 110% 诚实：改的是眼界，不是事实。
     */
    localStorage.setItem('coder.uiScale', '1.15')
    renderGeneral()
    const zoom = screen.getByLabelText('界面缩放') as HTMLSelectElement
    expect(zoom.value).toBe('1.15')
    expect(Array.from(zoom.options).map((o) => o.textContent)).toContain('115%')
    // 补进去的那条按数值排序，不能挂在末尾（1/1.1/1.25/1.5/1.15 读起来像坏数据）
    const values = Array.from(zoom.options).map((o) => Number(o.value))
    expect([...values].sort((a, b) => a - b)).toEqual(values)
  })
})

describe('index.html 的防闪内联脚本与 theme.ts 必须同一套口径', () => {  /**
   * 这段脚本跑在模块加载**之前**（防「先看到 100% 再跳大」的那一帧），所以它 import
   * 不了 `theme.ts`，只能把钳制与缺省值再写一份。两份一旦漂移，症状极隐蔽：
   * 只有「存储里已有非缺省值」的用户会看到闪一下，而单测默认跑在干净存储上。
   *
   * 判据不是「提到了 coder.uiScale」，而是**把两处的常量真读出来比**。
   */
  const html = readFileSync(join(process.cwd(), 'index.html'), 'utf8')

  it('内联脚本读同一个键并写 zoom', () => {
    expect(html).toContain("localStorage.getItem('coder.uiScale')")
    expect(html).toContain('document.documentElement.style.zoom')
  })

  it('内联脚本的钳制上下界与缺省值 = theme.ts 的（改一处漏一处必红）', () => {
    const clamp = /Math\.min\(([\d.]+),\s*Math\.max\(([\d.]+),\s*Math\.round\(v \* 100\) \/ 100\)\)/.exec(html)
    expect(clamp, 'index.html 里找不到内联的钳制表达式 `Math.min(1.5, Math.max(1, Math.round(v * 100) / 100))`').toBeTruthy()
    const fallback = /\? clampScale\(n\) : ([\d.]+)/.exec(html)
    expect(fallback, 'index.html 里找不到内联的缺省值 `? clampScale(n) : 1.1`').toBeTruthy()
    const [max, min] = [Number(clamp![1]), Number(clamp![2])]
    const def = Number(fallback![1])
    // 与运行时函数对照：把存储写成越界值，readUiScale 会落到边界上——两个数字必须相等
    localStorage.setItem('coder.uiScale', '99')
    expect(max).toBe(readUiScale())
    localStorage.setItem('coder.uiScale', '0')
    expect(min).toBe(readUiScale())
    localStorage.removeItem('coder.uiScale')
    expect(def).toBe(readUiScale())
  })
})

describe('视口单位的缩放折算（vh 不随 zoom 走，弹窗必须除 --ui-scale）', () => {
  /**
   * 实测出来的真实缺陷（2026-12，本机 1440×900 / 1920×1080 各四档）：
   *
   * `.u-modal--xl` 写 `height: 86vh` 时，`zoom` 只缩布局宽度不折算 `vh`，于是
   *   100% → 弹窗 774px（视口 900）
   *   125% → 968px、150% → 1161px（视口仍是 900，上下各切掉一大截）
   * 除法加上之后四档都恒为 86% 视口高。
   *
   * 这条是**静态**兜底：真正的判据是 CDP 实测（`.tmp/zoom-probe.mjs`，不在门禁里），
   * 而静态这条能在「谁把除法删了」的当天变红，不用等到有人开 150%。
   */
  const css = readFileSync(join(process.cwd(), 'src/ui/ui.css'), 'utf8')
  const blockOf = (sel: string): string => {
    const i = css.indexOf(sel + ' {')
    if (i < 0) throw new Error(`找不到规则 ${sel}`)
    const j = css.indexOf('}', i)
    return css.slice(i, j + 1)
  }

  it('.u-modal 与 .u-modal--xl 的高度都除以 --ui-scale', () => {
    for (const sel of ['.u-modal', '.u-modal--xl']) {
      const body = blockOf(sel)
      expect(body, `${sel} 必须用 calc(<n>vh / var(--ui-scale, 1))`).toMatch(
        /calc\(\s*\d+(?:\.\d+)?vh\s*\/\s*var\(--ui-scale/,
      )
      // 裸 vh 是坏法：它在这个盒子上等于「视口尺度的盒子」，不除就会在 125%/150% 溢出
      expect(
        /(?:^|[\s;])max-height\s*:\s*\d+(?:\.\d+)?vh/.test(body),
        `${sel} 不许再出现裸 vh 的 max-height`,
      ).toBe(false)
    }
  })

  it('--ui-scale 在 tokens.css 里有缺省值（否则 var() 全部静默失效）', () => {
    const tokens = readFileSync(join(process.cwd(), 'src/styles/tokens.css'), 'utf8')
    expect(tokens).toMatch(/--ui-scale:\s*1;/)
  })
})

/**
 * 真实组件（`GeneralSection`）的渲染夹具。
 *
 * 与 `Settings.test.tsx` 的 `renderGeneral` 同形：`GeneralSection` 里 `LanSection` 会
 * 打 `/api/lan`，所以 fetch 必须被替身掉，并把 `PUT /api/settings` 的请求体收集起来
 * ——「改缩放不许发请求」这条判据需要它。
 */
function renderGeneral(over: Partial<Settings> = {}) {
  useNotice.setState({ notice: null })
  const put: unknown[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = String(url)
      if (init?.method === 'PUT' && path.includes('/api/settings')) {
        put.push(JSON.parse(String(init.body)))
        return new Response(null, { status: 204 })
      }
      return new Response(JSON.stringify([]), { status: 200 })
    }),
  )
  const settings = {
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
    ...over,
  } as unknown as Settings
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  render(
    <QueryClientProvider client={qc}>
      <GeneralSection settings={settings} isLoading={false} error={null} refetch={() => {}} />
    </QueryClientProvider>,
  )
  return { put }
}
