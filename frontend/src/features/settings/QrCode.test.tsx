import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { Settings } from '@/api/types'
import { GeneralSection } from '@/features/settings/sections/General'
import { QrCode } from '@/features/settings/QrCode'
import { qrMatrix, qrPathData } from '@/text/qr'

/**
 * 局域网卡片里的扫码登录区。
 *
 * 四条判据，每一条都对应一种「二维码显示了但用不上」的形态：
 * 1. **渲染的路径与文案同源**：`<path>` 的 `d` 必须是 `qrMatrix(链接)` 算出来的那个矩阵，
 *    否则界面上是个二维码、内容却是别的链接（扫出来打不开，且没有任何报错）。
 * 2. **三件事缺一就不渲染**：没开局域网 / 没探到地址 / 口令没就绪，显示二维码只会制造
 *    一次失败尝试，用户会去怀疑网络。
 * 3. **多地址可切换**：手机只连得上其中一张网卡，默认取第一个。
 * 4. **图内白底与静默区**：深色主题下容器留白是深灰，靠容器留白等于没有静默区。
 *
 * 反向对照（已实测）：
 * - 把 `loginUrl(target, settings.lan_token)` 改成直接编码地址（不带口令）⇒ 用例 1 红
 *   （扫出来能打开但登不进去，而界面上完全看不出区别）；
 * - 去掉 `urls.length > 0` 这个条件 ⇒ 用例 2 红；
 * - 把 `qrPathData(qr.modules, margin)` 的 margin 改成 0 ⇒ 用例 6 红。
 */
const TOKEN = 'e963ffea02f331f100564611b7ff444e'
const BASE = 'http://192.168.1.5:7610'

function baseSettings(over: Partial<Settings> = {}): Settings {
  return {
    skills_dir: '',
    llm_models: [],
    llm_active: '',
    model_purposes: [],
    model_references: {},
    thinking: { levels: [], formats: [], effort_modes: [], degraded: [] },
    lan_enabled: true,
    lan_urls: [BASE],
    lan_token: TOKEN,
    ask_timeout_secs: 1800,
    ...over,
  } as Settings
}

function renderGeneral(settings: Settings) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchInterval: false, staleTime: Infinity } },
  })
  return render(
    <QueryClientProvider client={client}>
      <GeneralSection settings={settings} isLoading={false} error={null} refetch={() => {}} />
    </QueryClientProvider>,
  )
}

/** 从渲染出的 SVG 里读出 `<path>` 的 `d`（二维码内容就编在这里）。 */
function pathD(container: HTMLElement): string {
  const path = container.querySelector('svg.f-set__qr path')
  expect(path, '找不到二维码的 <path>').toBeTruthy()
  return path?.getAttribute('d') ?? ''
}

const expectedPath = (url: string) => qrPathData(qrMatrix(`${url}/#t=${TOKEN}`).modules, 4)

describe('局域网卡片 · 扫码登录', () => {
  it('二维码内容就是「设备地址 + #t=口令」编出来的矩阵', () => {
    const { container } = renderGeneral(baseSettings())
    expect(pathD(container)).toBe(expectedPath(BASE))
  })

  it('三件事缺一就不渲染（否则二维码指向连不上或注定失败的地址）', () => {
    const cases: [string, Settings][] = [
      ['没开局域网', baseSettings({ lan_enabled: false })],
      ['没探到地址', baseSettings({ lan_urls: [] })],
      ['口令没就绪', baseSettings({ lan_token: '' })],
    ]
    for (const [what, s] of cases) {
      const { container, unmount } = renderGeneral(s)
      expect(container.querySelector('svg.f-set__qr'), `${what} 时不该渲染二维码`).toBeNull()
      unmount()
    }
  })

  it('多地址时可切换，切换后二维码内容跟着变', () => {
    const urls = [BASE, 'http://10.0.0.7:7610']
    const { container } = renderGeneral(baseSettings({ lan_urls: urls }))
    const first = pathD(container)
    expect(first).toBe(expectedPath(BASE)) // 默认取第一个（与 pickQrUrl 同口径）

    fireEvent.click(screen.getByRole('button', { name: urls[1] as string }))
    expect(pathD(container)).not.toBe(first)
    expect(pathD(container)).toBe(expectedPath(urls[1] as string))
  })

  it('只有一个地址时不渲染切换按钮（多一个无意义的按钮就是噪音）', () => {
    renderGeneral(baseSettings())
    expect(screen.queryByRole('button', { name: new RegExp(BASE) })).toBeNull()
  })

  it('文案说清「轮换后旧码失效」（否则用户会拿旧截图反复试）', () => {
    renderGeneral(baseSettings())
    expect(screen.getByText(/旧码立即失效/)).toBeTruthy()
  })

  it('图内白底 + 静默区落在坐标系内部', () => {
    const { container } = renderGeneral(baseSettings())
    expect(
      container.querySelector('svg.f-set__qr rect.f-set__qr-paper'),
      '图内必须有白底 <rect>（深色主题下容器留白是深灰，等于没有静默区）',
    ).toBeTruthy()
    const svg = container.querySelector('svg.f-set__qr')
    const qr = qrMatrix(`${BASE}/#t=${TOKEN}`)
    expect(svg?.getAttribute('viewBox')).toBe(`0 0 ${qr.size + 8} ${qr.size + 8}`)
  })
})

describe('二维码组件本身', () => {
  it('载荷超容量时给出可执行的说明，而不是画一个扫不出来的方块', () => {
    render(<QrCode text={'a'.repeat(214)} />)
    expect(screen.getByRole('alert').textContent).toMatch(/超出二维码容量/)
    expect(document.querySelector('svg.f-set__qr')).toBeNull()
  })

  it('有可访问名（读屏要知道这是个能扫的图，不是装饰）', () => {
    render(<QrCode text="https://example.com" />)
    expect(screen.getByRole('img', { name: /扫码登录二维码/ })).toBeTruthy()
  })
})
