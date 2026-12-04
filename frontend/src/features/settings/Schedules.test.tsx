import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

/**
 * 「定时」分区的**交互回归**（真渲染组件，`api` 用桩）。
 *
 * 钉的是操作者反馈的两件事——它们都不会让任何逻辑测试变红，只会让人用不下去：
 * ① **排期默认收起**（首屏只填标题 / 目录 / 指令；控件点开才出现，否则一打开就要滚动）；
 * ② **缺项在字段下标红**，不是把「创建」置灰再在旁边写一行小字（灰按钮没有反馈路径）。
 */

const { listSchedules, previewSchedule, createSchedule } = vi.hoisted(() => ({
  listSchedules: vi.fn(),
  previewSchedule: vi.fn(),
  createSchedule: vi.fn(),
}))

vi.mock('@/api/client', () => ({
  api: {
    schedules: (...a: unknown[]) => listSchedules(...a),
    previewSchedule: (...a: unknown[]) => previewSchedule(...a),
    createSchedule: (...a: unknown[]) => createSchedule(...a),
    updateSchedule: vi.fn(),
    deleteSchedule: vi.fn(),
    runScheduleNow: vi.fn(),
    pickWorkspace: vi.fn(async () => ({ cwd: null })),
  },
}))

// 组件在 `state/actions` 里经 `@/api/client` 取 api：上面的 mock 对它同样生效。
const { SchedulesSection } = await import('@/features/settings/sections/Schedules')

function renderSection() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={qc}>
      <SchedulesSection cwd={null} />
    </QueryClientProvider>,
  )
}

describe('定时分区 · 表单', () => {
  it('新建时排期是**收起**的摘要，首屏只有三个字段', async () => {
    listSchedules.mockResolvedValue({ tasks: [], limit: 100 })
    previewSchedule.mockResolvedValue({
      valid: true,
      kind: 'cron',
      spec: '0 9 * * *',
      next_runs: [Math.floor(Date.now() / 1000) + 3600],
    })
    renderSection()

    // 等列表读完（空态提示出现）
    await waitFor(() => expect(screen.getByText(/还没有定时任务/)).toBeTruthy())
    fireEvent.click(screen.getByText('新建'))

    // 三个必填字段在场
    expect(screen.getByLabelText('标题')).toBeTruthy()
    expect(screen.getByLabelText('工作目录')).toBeTruthy()
    expect(screen.getByLabelText('任务指令')).toBeTruthy()
    // 排期控件**不在 DOM 里**（收起），但摘要行说明了它是什么
    expect(screen.queryByLabelText('重复方式')).toBeNull()
    expect(screen.getByText(/每天 09:00/)).toBeTruthy()
    expect(screen.getByText('修改排期')).toBeTruthy()
    // 「创建」必须可点（不置灰）：灰按钮点不动，用户不知道差什么
    expect((screen.getByText('创建') as HTMLButtonElement).disabled).toBe(false)
  })

  it('点开「修改排期」才出现控件，重复方式有六个预设', async () => {
    listSchedules.mockResolvedValue({ tasks: [], limit: 100 })
    previewSchedule.mockResolvedValue({ valid: true, next_runs: [] })
    renderSection()
    await waitFor(() => expect(screen.getByText(/还没有定时任务/)).toBeTruthy())
    fireEvent.click(screen.getByText('新建'))
    fireEvent.click(screen.getByText('修改排期'))

    const mode = screen.getByLabelText('重复方式') as HTMLSelectElement
    expect([...mode.options].map((o) => o.textContent)).toEqual([
      '每天',
      '每个工作日（周一至周五）',
      '每周',
      '每月',
      '每隔一段时间',
      '自定义（直接写 cron / 秒数）',
    ])
    // 选「每天」时给的是时间选择器（不是 cron 输入框）
    expect(screen.getByLabelText('几点')).toBeTruthy()
    expect(screen.queryByLabelText('cron 表达式')).toBeNull()
  })

  it('空表单点「创建」：字段级标红且不发请求', async () => {
    listSchedules.mockResolvedValue({ tasks: [], limit: 100 })
    previewSchedule.mockResolvedValue({ valid: true, next_runs: [] })
    createSchedule.mockClear()
    renderSection()
    await waitFor(() => expect(screen.getByText(/还没有定时任务/)).toBeTruthy())
    fireEvent.click(screen.getByText('新建'))
    fireEvent.click(screen.getByText('创建'))

    await waitFor(() => expect(screen.getByText('标题不能为空')).toBeTruthy())
    expect(screen.getByText(/请填写工作目录/)).toBeTruthy()
    expect(screen.getByText('任务指令不能为空')).toBeTruthy()
    expect(createSchedule).not.toHaveBeenCalled()
  })

  it('填齐三项后创建：提交的是预设拼出来的 cron（不是手写表达式）', async () => {
    listSchedules.mockResolvedValue({ tasks: [], limit: 100 })
    previewSchedule.mockResolvedValue({ valid: true, next_runs: [] })
    createSchedule.mockResolvedValue({ id: 'sch-1' })
    renderSection()
    await waitFor(() => expect(screen.getByText(/还没有定时任务/)).toBeTruthy())
    fireEvent.click(screen.getByText('新建'))
    fireEvent.change(screen.getByLabelText('标题'), { target: { value: '每日巡检' } })
    fireEvent.change(screen.getByLabelText('工作目录'), { target: { value: 'D:\\work\\p' } })
    fireEvent.change(screen.getByLabelText('任务指令'), { target: { value: '看日志' } })
    fireEvent.click(screen.getByText('创建'))

    await waitFor(() => expect(createSchedule).toHaveBeenCalledTimes(1))
    expect(createSchedule.mock.calls[0]![0]).toMatchObject({
      title: '每日巡检',
      cwd: 'D:\\work\\p',
      prompt: '看日志',
      kind: 'cron',
      spec: '0 9 * * *',
      enabled: true,
    })
  })
})
