import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { useNotice } from '@/state/notify'
import { RoleSwitcher } from '@/features/composer/RoleSwitcher'

/**
 * 输入区角色切换器（`/api/models`）。
 *
 * # 判据为什么是这几条
 *
 * 这里断言的都是「两种实现都会通过的写法测不出来的东西」：
 *
 * - **没数据时不渲染**（而不是渲染一个写着「默认」的空控件）。写成
 *   `presets=[]` 就渲染，会让冷启动头几帧闪出一个错误的角色名——断言
 *   `container.innerHTML` 为空才能区分「没渲染」与「渲染了但内容一样」。
 * - **选项数量与归属**：只断言文案含某个预设名，在「下拉里同时混进了默认项和
 *   别的预设」时同样通过（假绿）。必须逐项对 `data-value`。
 * - **切换只发一次正确请求**：断言 `POST /api/models/select` 的 body 精确等于
 *   `{ id }`。请求被发成 GET、或 body 是 `{ name }`，界面看起来都正常。
 * - **失败必须留痕**：mock 掉 action 让它抛错，断言 notice 里出现 error 级提示。
 *   写成静默 catch 时用户会以为切了、下一轮仍在用旧角色。
 *
 * # 2026-11 从原生 `<select>` 换成了 `ui/ListPicker`
 *
 * 所以这里的定位从 `combobox` 改成了 `button[name=角色]` + `role=listbox`。
 * 换控件的**理由**也钉在这里，不是口味：
 * - 原生 select 实测 **19px** 高（整条工具栏唯一低于 24px 的可点目标，WCAG 2.5.8）；
 * - 它置灰后**第一次点击不生效**，用户只会觉得「点了没反应」；
 * - 「默认」在多行布局下会尾随换行成第二行。
 *
 * 反向对照（已实测）：把 `ListPicker` 的触发按钮改回原生 `<select>`
 * → 「触发按钮是可点的 24px 级控件」与「菜单里没有第二条 option 叫默认」两条即红。
 */

const PRESETS = [
  { id: '通用对话', name: '通用对话', description: '聊清楚再动手', skill_count: 0 },
  { id: '严谨施工', name: '严谨施工', description: '完整契约', skill_count: 2 },
]

const state = {
  models: {
    data: undefined as unknown,
    error: null as unknown,
  },
  skills: {
    data: undefined as unknown,
    error: null as unknown,
  },
}

vi.mock('@/state/query', () => ({
  useModels: () => state.models,
  useSkills: () => state.skills,
}))

const selectSpy = vi.fn(async (_id: string, _sessionId?: string | null) => ({}))

vi.mock('@/state/actions', () => ({
  useRoleActions: () => ({
    select: (id: string, sessionId?: string | null) => selectSpy(id, sessionId),
    body: async () => '',
  }),
}))

function setData(payload: unknown) {
  state.models = { data: payload, error: null }
}

function renderSwitcher(
  props: { disabled?: boolean; sessionId?: string | null; cwd?: string | null } = {},
) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <RoleSwitcher {...props} />
    </QueryClientProvider>,
  )
}

/** 点开菜单并返回 listbox（断言「点得动」本身就覆盖了「按钮不是 disabled」）。 */
async function openMenu(): Promise<HTMLElement> {
  const trigger = screen.getByRole('button', { name: '角色' })
  fireEvent.click(trigger)
  return screen.getByRole('listbox', { name: '角色' })
}

function optionsOf(list: HTMLElement): HTMLElement[] {
  return Array.from(list.querySelectorAll('[role="option"]')) as HTMLElement[]
}

describe('输入区角色切换器', () => {
  beforeEach(() => {
    selectSpy.mockClear()
    state.models = { data: undefined, error: null }
    state.skills = { data: undefined, error: null }
    useNotice.setState({ notice: null })
  })

  afterEach(() => {
    useNotice.setState({ notice: null })
  })

  it('数据没到时不渲染任何东西（不闪一个「默认」）', () => {
    const { container } = renderSwitcher()
    expect(container.innerHTML).toBe('')
  })

  it('一个预设都没有时不渲染（只剩「默认」的控件点了没反应，像坏了）', () => {
    setData({ root: 'C:/x/Models', selected: null, presets: [] })
    const { container } = renderSwitcher()
    expect(container.innerHTML).toBe('')
  })

  it('响应缺 presets 字段时不炸（形状防御，不得拖垮整个输入区）', () => {
    setData({ root: 'C:/x/Models', selected: null })
    const { container } = renderSwitcher()
    expect(container.innerHTML).toBe('')
  })

  it('选项 = 默认项 + 每个预设，按 value 逐项对齐（而不是只看文案含某个词）', async () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS })
    renderSwitcher()
    const list = await openMenu()
    expect(optionsOf(list).map((o) => o.dataset.value)).toEqual(['', '通用对话', '严谨施工'])
    // 当前选中项必须是后端说的那条，不能是「第一条」。
    expect(optionsOf(list).find((o) => o.getAttribute('aria-selected') === 'true')?.dataset.value).toBe(
      '通用对话',
    )
  })

  it('切换发出一次带 id 的 select 调用（body 契约精确）', async () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS })
    renderSwitcher()
    const list = await openMenu()
    fireEvent.click(optionsOf(list).find((o) => o.dataset.value === '严谨施工')!)
    await waitFor(() => expect(selectSpy).toHaveBeenCalledTimes(1))
    expect(selectSpy).toHaveBeenCalledWith('严谨施工', undefined)
  })

  it('切回默认发空串（后端契约：空串 = 回到内置角色）', async () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS })
    renderSwitcher()
    const list = await openMenu()
    fireEvent.click(optionsOf(list).find((o) => o.dataset.value === '')!)
    await waitFor(() => expect(selectSpy).toHaveBeenCalledWith('', undefined))
  })

  it('切换失败留下 error 回执，文案带原文（不抹成泛化错误）', async () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS })
    selectSpy.mockRejectedValueOnce(new Error('模型目录不存在'))
    renderSwitcher()
    const list = await openMenu()
    fireEvent.click(optionsOf(list).find((o) => o.dataset.value === '严谨施工')!)
    await waitFor(() => {
      const notice = useNotice.getState().notice
      expect(notice).not.toBeNull()
      expect(notice!.kind).toBe('error')
      expect(notice!.text).toContain('模型目录不存在')
    })
  })

  it('读失败时说出来（静默消失会被当成「没这功能」）', () => {
    state.models = { data: undefined, error: new Error('500') }
    renderSwitcher()
    expect(screen.getByText('角色读取失败')).toBeTruthy()
  })

  it('disabled 时触发按钮不可点（任务运行中不许临阵换角色）', () => {
    setData({ root: 'C:/x/Models', selected: null, presets: PRESETS })
    renderSwitcher({ disabled: true })
    expect((screen.getByRole('button', { name: '角色' }) as HTMLButtonElement).disabled).toBe(true)
  })

  // ---- 锁定：会话一旦开始就不许换角色 ----
  //
  // 反向对照（已实测）：把 `const locked = data.locked === true` 改成 `false`，
  // 「已锁定时置灰」与「已锁定时带 --locked 类」两条即红；把 commit 里的
  // `roleActions.select(next, sessionId)` 的第二个参数去掉，`携带会话 id` 那条即红。

  it('已锁定时触发按钮置灰并写明「换角色请新建会话」', () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS, locked: true })
    const { container } = renderSwitcher({ sessionId: 's1' })
    const trigger = screen.getByRole('button', { name: '角色' }) as HTMLButtonElement
    expect(trigger.disabled).toBe(true)
    // 悬停提示挂在包裹的 `.app__model` 上（有些浏览器不给 disabled 按钮显示 title）。
    const wrap = container.querySelector('[data-picker="role"]') as HTMLElement
    expect(wrap.getAttribute('title') ?? '').toContain('新建会话')
  })

  it('锁定态挂在 --locked 类上（置灰样式靠它生效，而不是靠额外文字）', () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS, locked: true })
    const { container } = renderSwitcher({ sessionId: 's1' })
    expect(container.querySelector('.app__model--locked')).toBeTruthy()
  })

  it('锁定时不渲染任何额外文字（工具栏紧凑，三个字会挤掉相邻元素）', () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS, locked: true })
    const { container } = renderSwitcher({ sessionId: 's1' })
    expect(screen.queryByText('已锁定')).toBeNull()
    // 除控件自身文案外，容器里不该多出文本节点。
    const wrap = container.querySelector('[data-picker="role"]') as HTMLElement
    const strayText = [...wrap.childNodes]
      .filter((n) => n.nodeType === Node.TEXT_NODE)
      .map((n) => (n.textContent ?? '').trim())
      .filter(Boolean)
    expect(strayText).toEqual([])
  })

  it('未锁定时不置灰、也没有 --locked 类', () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS, locked: false })
    const { container } = renderSwitcher({ sessionId: 's1' })
    expect((screen.getByRole('button', { name: '角色' }) as HTMLButtonElement).disabled).toBe(false)
    expect(container.querySelector('.app__model--locked')).toBeNull()
  })

  it('locked 字段缺失时不当成锁定（没带会话 / 读库失败，真实拦截在后端 409）', () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS })
    const { container } = renderSwitcher({ sessionId: 's1' })
    expect((screen.getByRole('button', { name: '角色' }) as HTMLButtonElement).disabled).toBe(false)
    expect(container.querySelector('.app__model--locked')).toBeNull()
  })

  it('切换时携带会话 id（不带它后端改的是全局默认，不是本会话）', async () => {
    setData({ root: 'C:/x/Models', selected: '通用对话', presets: PRESETS, locked: false })
    renderSwitcher({ sessionId: 'sess-42' })
    const list = await openMenu()
    fireEvent.click(optionsOf(list).find((o) => o.dataset.value === '严谨施工')!)
    await waitFor(() => expect(selectSpy).toHaveBeenCalledTimes(1))
    expect(selectSpy).toHaveBeenCalledWith('严谨施工', 'sess-42')
  })

  // ---- 2026-11 新增：控件形态与技能可见 ----

  it('触发按钮不是原生 select（19px 那条历史缺陷的根因就在形态上）', () => {
    // 判据取 DOM 形态而不是高度：jsdom 不算布局，高度恒 0，按 px 断言会是**永远通过**的假绿。
    // 真实高度由真浏览器门禁（`dom-check.mjs` 的「可点控件 ≥24px」）负责。
    setData({ root: 'C:/x/Models', selected: null, presets: PRESETS })
    const { container } = renderSwitcher()
    expect(container.querySelector('select')).toBeNull()
    const trigger = screen.getByRole('button', { name: '角色' })
    expect(trigger.className).toContain('u-btn--sm')
    expect(trigger.getAttribute('aria-haspopup')).toBe('listbox')
  })

  it('落盘的「默认」副本与内置默认必须区分开（否则菜单里两个一模一样的「默认」）', async () => {
    // 反向对照：把 `label: p.id === SEEDED_DEFAULT_ID ? … : p.name` 改回 `p.name` → 本用例红。
    setData({
      root: 'C:/x/Models',
      selected: null,
      presets: [...PRESETS, { id: '默认', name: '默认', description: '', skill_count: 0 }],
    })
    renderSwitcher()
    const list = await openMenu()
    const labels = optionsOf(list).map((o) => o.querySelector('.app__model-menu-label')?.textContent)
    expect(labels.filter((l) => l === '默认')).toHaveLength(1)
    expect(labels).toContain('默认（可编辑副本）')
  })

  it('预设自带的技能数直接写在选项上（技能是叠加层，选之前要能看出带了什么）', async () => {
    setData({ root: 'C:/x/Models', selected: null, presets: PRESETS })
    renderSwitcher()
    const list = await openMenu()
    const strict = optionsOf(list).find((o) => o.dataset.value === '严谨施工')!
    expect(strict.textContent).toContain('2 个技能')
    // 0 个技能时不写「0 个技能」，退回 description。
    const chat = optionsOf(list).find((o) => o.dataset.value === '通用对话')!
    expect(chat.textContent).not.toContain('0 个技能')
    expect(chat.textContent).toContain('聊清楚再动手')
  })

  it('底部摘要分别报角色 / 项目 / 全局三层的技能数（不合成一个会撒谎的合计）', async () => {
    setData({ root: 'C:/x/Models', selected: '严谨施工', presets: PRESETS })
    state.skills = {
      data: {
        skills: [
          { name: 'a', layer: 'workspace' },
          { name: 'b', layer: 'pi' },
          { name: 'c', layer: 'global' },
          { name: 'd', layer: 'global' },
        ],
      },
      error: null,
    }
    renderSwitcher({ cwd: 'D:/w/proj' })
    const list = await openMenu()
    const note = list.querySelector('.app__model-menu-note') as HTMLElement
    expect(note.textContent).toBe('角色带 2 个 · 项目 2 个 · 全局 2 个')
    // 摘要**不是 option**：不可选、不进 ↑/↓ 的循环。
    expect(note.getAttribute('role')).toBe('presentation')
    expect(note.tagName).toBe('LI')
  })
})
