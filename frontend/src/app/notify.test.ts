import { readFileSync } from 'node:fs'
import { join } from 'node:path'

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const { focusShell, notifyEvent, notifyTest } = vi.hoisted(() => ({
  focusShell: vi.fn(),
  notifyEvent: vi.fn(),
  notifyTest: vi.fn(),
}))
// 通知已改由**服务端**发（Windows 原生 Toast）：前端只剩「上报信号」与「叫回桌面壳」两个调用。
vi.mock('@/api/client', () => ({ api: { focusShell, notifyEvent, notifyTest } }))

import {
  baseTitle,
  notificationBody,
  notifyEnabled,
  runEndSignals,
  shellFocusMessage,
  shouldCountUnseen,
  titleWithBadge,
} from './notify'

// vitest 以 `frontend/` 为根运行（package.json 的测试脚本在 frontend 下）
const ROOT = process.cwd()

class FakeNotification {
  static permission: NotificationPermission = 'default'
  static requestPermission = vi.fn(async (): Promise<NotificationPermission> => 'default')
  static instances: FakeNotification[] = []
  title: string
  options: NotificationOptions
  onclick: (() => void) | null = null
  close = vi.fn()
  constructor(title: string, options: NotificationOptions = {}) {
    this.title = title
    this.options = options
    FakeNotification.instances.push(this)
  }
}

function stubNotify(): void {
  FakeNotification.permission = 'default'
  FakeNotification.requestPermission = vi.fn(async () => 'default')
  FakeNotification.instances = []
  vi.stubGlobal('Notification', FakeNotification)
}

/** 把本轮的微任务跑完（`focusShell` 先把调用推入微任务队列，不阻塞点击回调）。 */
async function flushMicrotasks(): Promise<void> {
  await Promise.resolve()
  await Promise.resolve()
}

beforeEach(() => {
  localStorage.clear()
  stubNotify()
  focusShell.mockReset()
  notifyEvent.mockReset()
  notifyEvent.mockResolvedValue({ ok: true, sent: true })
  notifyTest.mockReset()
  focusShell.mockResolvedValue({ ok: true, outcome: 'focused' })
  vi.resetModules()
})

afterEach(() => {
  vi.unstubAllGlobals()
})

/** 重新加载模块：`memoryEnabled` 是模块内长期状态，会跨用例携带。 */
async function fresh() {
  return await import('./notify')
}

describe('开关取值解析（**开关本身已搬到服务端**）', () => {
  // 只留纯解析：真正的开关住在 settings 表（服务端发 Toast，它必须自己读得到），
  // 前端这份解析只用于兼容旧值与单测固定语义。
  it('缺省/脏数据都算关闭，只有显式 1 算开启', () => {
    expect(notifyEnabled(null)).toBe(false)
    expect(notifyEnabled(undefined)).toBe(false)
    expect(notifyEnabled('')).toBe(false)
    expect(notifyEnabled('0')).toBe(false)
    expect(notifyEnabled('true')).toBe(false)
    expect(notifyEnabled('1')).toBe(true)
  })
})


describe('「没在看」判据', () => {
  it('前台不计数；后台（含同屏切窗口）计数', () => {
    expect(shouldCountUnseen({ foreground: true, ended: true })).toBe(false)
    expect(shouldCountUnseen({ foreground: false, ended: true })).toBe(true)
    // 判据缺失时按「没在看」处理：宁可多提醒一次，也别把后台跑完的事吞掉
    expect(shouldCountUnseen({ ended: true })).toBe(true)
  })

  it('未结束不计数', () => {
    expect(shouldCountUnseen({ foreground: false, ended: false })).toBe(false)
    expect(shouldCountUnseen({ foreground: false })).toBe(false)
  })

  it('徽标与通知互相独立：关掉通知不影响徽标', () => {
    // 开关关掉：只计徽标，不发通知（徽标不需要任何授权，也不应被通知偏好牵连）
    expect(runEndSignals({ notifyOn: false, foreground: false })).toEqual({
      countUnseen: true,
      notify: false,
    })
    // 开关开着且人没在看：两个都做
    expect(runEndSignals({ notifyOn: true, foreground: false })).toEqual({
      countUnseen: true,
      notify: true,
    })
    // 人在前台：两个都不做（再看屏幕还弹通知只是噪声）
    expect(runEndSignals({ notifyOn: true, foreground: true })).toEqual({
      countUnseen: false,
      notify: false,
    })
  })
})

describe('通知正文', () => {
  it('五种终态各有中文标签，未知状态回落到「已结束」', () => {
    for (const [status, label] of [
      ['done', '任务完成'],
      ['error', '任务失败'],
      ['cancelled', '任务已取消'],
      ['interrupted', '任务被中断'],
      ['ask', '需要你作答'],
    ] as const) {
      expect(notificationBody({ status })).toBe(label)
      expect(notificationBody({ status, detail: ' 修复登录 ' })).toBe(`${label}：修复登录`)
    }
    expect(notificationBody({ status: 'whatever' })).toBe('已结束')
  })

  it('标题缺失/空白时只说状态，不产出「任务完成：（空）」', () => {
    expect(notificationBody({ status: 'done', detail: null })).toBe('任务完成')
    expect(notificationBody({ status: 'done', detail: '   ' })).toBe('任务完成')
  })
})

describe('标题徽标', () => {
  it('剥离已有徽标，避免叠成 (1) (2) coder', () => {
    expect(baseTitle('(2) coder')).toBe('coder')
    expect(baseTitle('(12) coder')).toBe('coder')
    expect(baseTitle('coder')).toBe('coder')
    expect(baseTitle('  (3) coder')).toBe('  (3) coder') // 只剥开头，不做 trim 猜测
    expect(baseTitle('(2) (1) 保留')).toBe('(1) 保留') // 每次只剥一层，反复派生才对
    expect(baseTitle('Coder (7)')).toBe('Coder (7)') // 中间的不是徽标
    expect(baseTitle('')).toBe('Coder')
    expect(baseTitle(null)).toBe('Coder')
  })

  it('0 / 负数 / 非有限数都不留残留徽标', () => {
    expect(titleWithBadge('coder', 0)).toBe('coder')
    expect(titleWithBadge('coder', -1)).toBe('coder')
    expect(titleWithBadge('coder', Number.NaN)).toBe('coder')
    expect(titleWithBadge('coder', 2)).toBe('(2) coder')
    expect(titleWithBadge('coder', 2.9)).toBe('(2) coder')
  })
})

describe('发送副作用（**服务端**弹原生 Toast）', () => {
  it('把「人不在看」如实交给服务端，而不是自己 new Notification', async () => {
    const n = await fresh()
    n.sendRunEndNotification({ status: 'done', title: '修复登录', sessionId: 's-1', foreground: false })
    await flushMicrotasks()
    // 这是本功能的全部意义：通知由常驻服务端弹，网页关掉/被挂起也照样能提醒到人
    expect(notifyEvent).toHaveBeenCalledTimes(1)
    expect(notifyEvent).toHaveBeenCalledWith({
      status: 'done',
      title: '修复登录',
      session_id: 's-1',
      foreground: false,
    })
    // 网页通知那条路径必须已经彻底不走：两套并存时会出现「弹两条」且谁也说不清是谁弹的
    expect(FakeNotification.instances).toHaveLength(0)
  })

  it('前台也照实上报（由服务端决定不弹）——前端不自己截断', async () => {
    const n = await fresh()
    n.sendRunEndNotification({ status: 'done', title: 'x', sessionId: 's-2', foreground: true })
    await flushMicrotasks()
    expect(notifyEvent).toHaveBeenCalledWith(expect.objectContaining({ foreground: true }))
  })

  it('标题缺失时不编造空标题', async () => {
    const n = await fresh()
    n.sendRunEndNotification({ status: 'error', title: null, sessionId: null, foreground: false })
    await flushMicrotasks()
    expect(notifyEvent).toHaveBeenCalledWith(
      expect.objectContaining({ title: null, session_id: null, status: 'error' }),
    )
  })

  it('服务端不可达时不抛错（跑在收尾链上，抛错会打断终态落库）', async () => {
    notifyEvent.mockRejectedValue(new Error('403 只允许本机请求'))
    const n = await fresh()
    expect(() =>
      n.sendRunEndNotification({ status: 'error', foreground: false }),
    ).not.toThrow()
    await flushMicrotasks()
  })

  it('测试通知走服务端原生 Toast（不是网页通知）', async () => {
    notifyTest.mockResolvedValue({ ok: true })
    const n = await fresh()
    await n.sendTestNotification()
    expect(notifyTest).toHaveBeenCalledTimes(1)
    expect(FakeNotification.instances).toHaveLength(0)
  })
})

describe('接线不变量（功能在、但没人调时纯逻辑用例全绿）', () => {
  it('收尾链真的调用「没在看」信号并传入会话标题', () => {
    const src = readFileSync(join(ROOT, 'src/live/finalize.ts'), 'utf8')
    expect(src).toContain('signalRunEnd({')
    expect(src).toContain('.find((s) => s.id === sessionId)?.title')
    expect(src).toContain('sendRunEndNotification')
    expect(src).toContain('isForeground()')
    // 收尾三类信号共用同一个判据：只对仍是当前视图、且**不是目标中间轮**的收尾放行
    // （目标 active 的那一轮结束后会自动续跑，响铃/弹通知会在每个续跑轮刷一次）
    expect(src).toContain('if (current && !goalContinues)')
    expect(src).toContain('playDoneCue(runId)')
    // 计数按会话记（侧栏圆点要用），不能只 bump 总数
    expect(src).toContain('useUnseen.getState().bump(sessionId)')
  })

  it('提问卡出现时发「需要你作答」信号（提问会阻塞，期间没有收尾事件）', () => {
    const src = readFileSync(join(ROOT, 'src/state/live.ts'), 'utf8')
    expect(src).toContain(
      'signalRunAskNow(next.sessionId, next.runId, callId, askDetail(data.args))',
    )
  })

  it('App 把未读计数写进标题，并在回到前台时清零', () => {
    const src = readFileSync(join(ROOT, 'src/app/App.tsx'), 'utf8')
    expect(src).toContain('titleWithBadge(baseDocTitle, unseen)')
    // 标题基值是当前会话标题（多标签时能认出是哪条），无会话才回落 coder
    expect(src).toContain("session?.title?.trim() || 'coder'")
    expect(src).toContain('useUnseen.getState().clear()')
    // 打开/切换会话时清掉该会话的侧栏圆点（标题计数另由 clear() 处理）
    expect(src).toContain('useUnseen.getState().clearSession(sessionId)')
    // 只靠 watchActivation 覆盖不了「同屏切应用再回来」（它没有 blur 监听，
    // 状态机停在「一直激活」）——必须直接听 focus 才能每次回来都清零。
    expect(src).toContain("window.addEventListener('focus', clearIfForeground)")
    expect(src).toContain('watchActivation(clearIfForeground)')
  })

  it('设置页的「带回桌面端」按钮经 state 层调服务端（与点通知同一条路）', () => {
    const src = readFileSync(
      join(ROOT, 'src/features/settings/sections/General.tsx'),
      'utf8',
    )
    // 按钮与通知点击必须共用同一个入口：各写一份时，改一处漏一处会让
    // 「测试按钮能用、点通知没反应」（或反之），且两处都不报错。
    // 另外它必须经 `state/` 取：`features/**` 不直接拿 `api`（`archBoundary` 把守）。
    const actions = readFileSync(join(ROOT, 'src/state/actions.ts'), 'utf8')
    expect(actions).toContain('export function useShellFocus()')
    expect(actions).toContain('api.focusShell()')
    expect(src).toContain('useShellFocus()')
    expect(src).not.toContain("from '@/api/client'")
    expect(src).toContain('id="set-shell-focus"')
    expect(src).toContain('shellFocusMessage(')
    // 壳路径可配：装到别的目录时，写死的默认路径会让「点通知拉起壳」静默失效
    expect(src).toContain('id="set-pake-path"')
    expect(src).toContain('pake_path: text.trim()')
    // 结局不得在组件里自己编：必须走统一的提示通道
    expect(src).toContain('notify(msg.text')
  })

  it('设置页的开关走服务端（发 Toast 的是服务端，它必须自己读得到开关）', () => {
    const src = readFileSync(
      join(ROOT, 'src/features/settings/sections/General.tsx'),
      'utf8',
    )
    expect(src).toContain('id="set-notify-desktop"')
    // 开关的权威值在服务端：走 useNotifyActions（读 + 写都回权威读数）
    expect(src).toContain('useNotifyActions()')
    // 写回走 `useSaveWithNotice`（2026-11 从本文件提到 `settings/saveNotice.ts`：
    // 「保存失败不动本地读数」这条契约两个分区都要用，双写必然分叉）。
    // 所以判据跟着实现走：**两边一起看**，且提到的那一份里必须真的调 `actions.save(`。
    expect(src).toContain('useSaveWithNotice')
    const save = readFileSync(
      join(ROOT, 'src/features/settings/saveNotice.ts'),
      'utf8',
    )
    expect(save).toContain('actions.save(')
    // 不得再回到「本地存一份 + 浏览器权限」的旧路径：那两套并存时
    // 症状是「开了却不弹」且界面看着正常
    expect(src).not.toContain('readNotifyEnabled')
    expect(src).not.toContain('requestNotifyPermission')
    expect(src).not.toContain("NOTIFY_STORAGE_KEY")
  })

  it('通知模块把信号交给服务端，而不是自己 new Notification', () => {
    const src = readFileSync(join(ROOT, 'src/app/notify.ts'), 'utf8')
    expect(src).toContain("import { api } from '@/api/client'")
    expect(src).toContain('api.notifyEvent(')
    expect(src).toContain('api.notifyTest()')
    expect(src).toContain('api.focusShell()')
    // 失败必须静默：一个 throw 会打断收尾链（终态落库）
    expect(src).toContain('.catch(() => undefined)')
    // 网页通知那条路径必须彻底断掉：两套并存会出现「弹两条」且分不清来源。
    // 只判构造调用（`new Notification(` 作为表达式）；注释里提到它是在解释为什么不那么做。
    expect(src).not.toMatch(/new Notification\(\s*['"`]/)
  })
})

describe('带回桌面端的结局文案', () => {
  it('两档成功不弹提示（用户已经看到窗口了，再提示只是多一次点击）', () => {
    expect(shellFocusMessage({ ok: true, outcome: 'focused' })).toBeNull()
    expect(shellFocusMessage({ ok: true, outcome: 'launched' })).toBeNull()
    // 冷却期内的连点：结局照实回上一次，但仍不该弹
    expect(shellFocusMessage({ ok: true, outcome: 'launched', throttled: true })).toBeNull()
  })

  it('托盘/启动中说实话：不是失败，也不是已聚焦', () => {
    const msg = shellFocusMessage({ ok: false, outcome: 'starting' })
    expect(msg?.tone).toBe('ok')
    expect(msg?.text).toContain('托盘')
  })

  it('没装时点名路径（排查第一手信息，不能只说「失败了」）', () => {
    const msg = shellFocusMessage({
      ok: false,
      outcome: 'missing',
      path: 'C:\\Program Files\\Coder\\pake-coder.exe',
    })
    expect(msg?.tone).toBe('error')
    expect(msg?.text).toContain('pake-coder.exe')
    expect(msg?.text).toContain('Coder.msi')
  })

  it('拉起失败带出系统原因', () => {
    const msg = shellFocusMessage({ ok: false, outcome: 'launch_failed', error: '拒绝访问' })
    expect(msg?.tone).toBe('error')
    expect(msg?.text).toContain('拒绝访问')
  })

  it('未识别的 outcome 也要有话说（不能静默空白）', () => {
    const msg = shellFocusMessage({ ok: false, outcome: 'something_new' })
    expect(msg?.tone).toBe('error')
    expect(msg?.text).toContain('something_new')
  })
})