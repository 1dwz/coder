import { useEffect } from 'react'
import { create } from 'zustand'

import { useHealth } from '@/state/query'
import { useLive } from '@/state/live'

/**
 * 连接状态机（ADR-13）：**与业务错误分开**。
 *
 * 为什么必须分开：一次业务 400（例如「内容为空」）不说明网络断了；
 * 用「最后一次请求是否失败」当连接态，会让用户看到「断网」横幅却什么也修不了。
 *
 * 四个状态的判据：
 * - `online`：最近一次 health 探测成功；
 * - `degraded`：health 返回 `degraded`（DB 探针失败 / 完整性校验没过 / 常驻任务停摆）；
 *   **MCP / 插件连不上不算**——那是外部能力缺一块，进程本身完全可用（见后端
 *   `health::snapshot` 的判据分族），它们的失败由「运行」面板的 MCP / 插件读数与设置页点名；
 * - `offline`：health 探测失败（传输层）；
 * - `reconnecting`：SSE 断流后正在重连（由 live store 的 reconnects 驱动）。
 */

type Connection = 'online' | 'degraded' | 'offline' | 'reconnecting'

type State = {
  connection: Connection
  /** 连续失败次数（离线时用来显示「重试 n 次」） */
  failures: number
  /** degraded 的判据码（直接来自 /api/health 的 degraded_because） */
  reasons: string[]
  /** 构建标识不一致：新版本已部署但页面还是旧的（ADR-19） */
  staleBuild: boolean
  /**
   * 后端当前部署的构建 id（`health.frontend_build`，没读到时空串）。
   *
   * 存在的意义是给**自动装载**当分桶键：同一目标构建只自动刷新一次
   * （`app/autoReload.ts`），下一次真的新部署会换一个 id，于是又允许刷一次。
   * 不能用「布尔 + 某个时机清零」代替：那个时机在页面刚打开时是「未知」而不是
   * 「一致」，判错了就是无限自我刷新。
   */
  buildTarget: string
  setReconnecting: (v: boolean) => void
}

export const useConnectionStore = create<State & { _apply: (s: Partial<State>) => void }>((set) => ({
  connection: 'online',
  failures: 0,
  reasons: [],
  staleBuild: false,
  buildTarget: '',
  setReconnecting: (v) =>
    set((s) => ({ connection: v && s.connection !== 'offline' ? 'reconnecting' : s.connection })),
  _apply: (patch) => set(patch),
}))

/**
 * health → 连接态。单独抽出来便于单测（不依赖 React）。
 */
export function deriveConnection(input: {
  ok: boolean
  status?: string
  reasons?: string[]
}): { connection: Connection; reasons: string[] } {
  if (!input.ok) return { connection: 'offline', reasons: [] }
  if (input.status === 'degraded') return { connection: 'degraded', reasons: input.reasons ?? [] }
  return { connection: 'online', reasons: [] }
}

/**
 * 构建标识的**可比形态**：只取提交号，丢掉 `+dirty` 后缀。
 *
 * 为什么必须丢（2026-10-28 线上实测，横幅「新版本已部署 · 刷新」永不消失）：
 * 前端在 `vite build` 时**实时**跑 `git status` 算 dirty，后端是 `build.rs` 的**编译期
 * 常量**——而 `rerun-if-changed` 只盯 `.git/` 下的文件，改源码不会触发它重跑。于是同一份
 * 部署里两侧读数是 `e76d488+dirty` 与 `e76d488`：判据 `!==` 恒真，横幅只能靠 F5 之后
 * **恰好**没人再改文件才消失。
 *
 * 判据的本意是「页面里跑的 bundle 是不是旧的那一份」，那件事由**提交号**完全决定；
 * 脏标记说的是「构建时工作区还有未提交改动」，它既不改变「这是哪一份部署」，又天然
 * 在两侧取样于不同时刻。留它等于给这条判据注入一个必然的假阳性。
 *
 * `dev` / 空串仍原样返回：前者是开发模式（不参与比对，由调用方跳过），后者代表后端
 * 没提供（同样不该报「有新版本」）。
 */
export function comparableBuild(id: string | null | undefined): string {
  return (id ?? '').trim().replace(/\+dirty$/, '')
}

/**
 * 前后端构建标识是否表示**同一次部署**。
 *
 * `dev`（开发模式）与空串一律判为「一致」：前者本来就没有版本概念，后者是旧后端没提供
 * 该字段。两者的正确表现都是**不提示**——提示出来只会训练用户忽略它。
 */
export function sameBuild(frontend: string, backend: string | null | undefined): boolean {
  const f = comparableBuild(frontend)
  const b = comparableBuild(backend)
  if (!f || !b || f === 'dev' || b === 'dev') return true
  return f === b
}

/** 挂一次（App 顶层）：把 health 轮询接到状态机，并比对构建标识。 */
export function useConnectionBridge() {
  const { data, error, failureCount } = useHealth()
  const apply = useConnectionStore((s) => s._apply)
  const setReconnecting = useConnectionStore((s) => s.setReconnecting)
  const liveReconnects = useLiveReconnects()

  useEffect(() => {
    const d = deriveConnection({
      ok: Boolean(data) && !error,
      status: data?.status,
      reasons: data?.degraded_because,
    })
    // 正在重连时优先显示 reconnecting（它比「一次 health 成功」更能解释当前卡顿）
    const connection = liveReconnects > 0 && d.connection === 'online' ? 'reconnecting' : d.connection
    apply({ connection, failures: failureCount, reasons: d.reasons })
  }, [data, error, failureCount, liveReconnects, apply])

  useEffect(() => {
    if (!data?.frontend_build) return
    // 判据唯一实现在 `sameBuild`：`dev` / 空串 / 仅 `+dirty` 之差都不算「新版本已部署」。
    // 别把它写成内联 `!==`——那个形态正是横幅永不消失的成因（见 `sameBuild` 的注释）。
    apply({
      staleBuild: !sameBuild(__BUILD__, data.frontend_build),
      buildTarget: data.frontend_build,
    })
  }, [data?.frontend_build, apply])

  useEffect(() => {
    setReconnecting(liveReconnects > 0)
  }, [liveReconnects, setReconnecting])
}

/**
 * 从 live store 读重连计数。
 *
 * 为什么可以直接 import：`state→state` 是同层引用（边界规则只禁止跨层与回指），
 * 而连接状态本来就要反映 SSE 的断流/重连——两处各记一份必然漂移。
 */
function useLiveReconnects(): number {
  return useLive((s) => s.reconnects)
}
