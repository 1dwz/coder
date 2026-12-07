/**
 * 只读调用折叠成组：切段、摘要、折叠判据（**纯函数，无 JSX**）。
 *
 * ## 为什么需要
 *
 * 一次任务里「读文件 / 列目录 / 搜代码」往往连着十几条，每条占一行；它们在屏幕上
 * 排成的是一列**过程噪音**，而用户扫这一列要找的是「改了哪个文件、跑了什么命令」。
 * 同类产品（cline 的 `ToolGroupRenderer`）的做法是把这类低风险只读调用折成**一行
 * 摘要 + 逐条展开**，本模块提供它的判据，渲染在 `ReadOnlyRun.tsx`。
 *
 * ## 三条硬约束
 *
 * 1. **只读集合写死在这里**，且**只收没有副作用的工具**：`read_file` / `list_dir` /
 *    `search_code`。写入、编辑、命令、MCP、外部工具一律不进 —— 折叠一条有副作用的
 *    调用等于把「它到底做了什么」藏起来，那是本仓明确不要的形态。
 *    `gates/toolCardLayout.test.mjs` 会核对这张表里没有写工具与命令类。
 * 2. **判据只认后端声明的 `view`**，不做字符串归一化、不按工具名模糊匹配（同一判据
 *    一处实现，见 `toolview/index.ts` 文件头）。缺席 `view`（进行中被中断 / 旧事件）
 *    的项一律不算只读 —— 猜错方向就是把有副作用的行折走。
 * 3. **成败与进行中不参与「能不能折」之外的任何判断**：失败**必须看得见**（见
 *    `collapseDecision`），进行中也不折（一次调用跑着的时候把它的行收走，用户会以为
 *    任务卡住了）。
 *
 * ## 它是读时投影，不是新事实
 *
 * 摘要里的计数（`读取 3 · 搜索 1`）由**已有的行**算出来，不落库、不上报、不参与
 * 与后端的任何对账；折叠也不改变 `cut()` 的产物（`I6`：`cut` 只做映射，不增删条目）。
 * 因此刷新前后必然一致 —— 两条路径（历史行 / live 块）都走这里同一套函数。
 */

import { present } from '@/features/thread/toolview'

/**
 * 可折叠的只读展示器键（**后端归一化后的名字**，不是模型写的原始工具名）。
 *
 * 只有这三个：读文件、列目录、搜代码。新增前先问一句「这个调用会不会改到工作区」，
 * 会改的一律不进 —— 折叠的代价是用户不再逐条看到它。
 */
export const READ_ONLY_VIEWS = ['read_file', 'list_dir', 'search_code'] as const

/**
 * 折成一行所需的最少条数。
 *
 * 取 4 而不是 2：三条以内的只读调用占不了多少版面，折起来反而让人多点一次。
 * 这个值有测试与门禁钉住（`toolGroup.test.ts` / `toolCardLayout.test.mjs`），
 * 调整时两处一起改。
 */
export const READ_ONLY_COLLAPSE_MIN = 4

/**
 * 折叠判据需要的**最小事实集**。历史行（`cut` 的 `Row`）与 live 块（`Block`）都能
 * 投影出它，投影在两处调用点各写一行，而不是让本模块依赖两边的类型。
 */
export type ToolProbe = {
  /** 后端声明的展示器键（缺席 = 还没结果 / 旧事件）。 */
  view?: string
  args: unknown
  result?: string
  /** 这次调用还在跑。 */
  running?: boolean
  /** 事件层已经判定的失败（live 的 `status === 'error'`）。 */
  failed?: boolean
}

/** 一段连续的工具调用：`readonly` 为真表示整段都是只读调用。 */
export type RunPart<T> = { readonly: boolean; items: T[] }

/** 是否是「只读且可折叠」的展示器键。 */
export function isReadOnlyView(view: string | undefined): boolean {
  return !!view && (READ_ONLY_VIEWS as readonly string[]).includes(view)
}

/**
 * 把一串**连续的工具调用**切成「只读段」与「其它段」。
 *
 * 只切段，不判断折叠（那条判据在 `collapseDecision`）—— 段是结构，折是策略，
 * 两者分开才能各自被测。顺序与条目一个不丢：切段是纯划分，不重排、不合并跨段。
 */
export function splitReadOnlyRuns<T extends ToolProbe>(items: T[]): RunPart<T>[] {
  const out: RunPart<T>[] = []
  for (const it of items) {
    const readonly = isReadOnlyView(it.view)
    const last = out[out.length - 1]
    if (last && last.readonly === readonly) last.items.push(it)
    else out.push({ readonly, items: [it] })
  }
  return out
}

/** 一段只读调用的摘要（折叠行上显示的东西）。 */
export type RunSummary = {
  total: number
  running: boolean
  /** 失败条数（>0 时不允许折叠）。 */
  failed: number
  /**
   * **中断**条数：「没有结果、但也确实没有任何 run 在等它」。
   *
   * 与 `running` 必须分开：历史里的调用本来就已结束，没有结果行的那条是被中断的。
   * 合成一档的后果是折叠行对一个几天前被中断的段永久写着「进行中」，或者（另一头）
   * 被当成全部成功的 `ok`（2026-12 审查 P2）。
   */
  interrupted: number
  /** 按动词归并的摘要文案：`读取 3 · 搜索 1`。 */
  text: string
}

/**
 * 摘要。**动词取自展示器**（`present().verb`），不在这里另立一张「工具 → 中文」表：
 * 那一表的第二份副本一定会与展示器漂移，症状是同一工具在卡片里叫「读取」、
 * 在摘要里叫别的。
 *
 * 失败判定同样走 `present()` 的唯一入口：它已经把「信封 `ok:false`」与展示器自报的
 * 状态合成了一处（`withFailureFallback`），这里只读结果，不再自己解析一遍。
 */
export function summarizeRun<T extends ToolProbe>(items: T[]): RunSummary {
  const counts = new Map<string, number>()
  let running = false
  let failed = 0
  let interrupted = 0
  for (const it of items) {
    const v = present(String(it.view ?? ''), it.args, it.result)
    if (it.failed === true || v.state?.tone === 'fail' || v.sev === 3) failed += 1
    if (it.running === true) running = true
    // 没有结果、又没人在等它 = 被中断（判据与 `RowView` 的 `noResult` 同源）。
    else if (it.result === undefined) interrupted += 1
    counts.set(v.verb, (counts.get(v.verb) ?? 0) + 1)
  }
  const text = [...counts].map(([verb, n]) => `${verb} ${n}`).join(' · ')
  return { total: items.length, running, failed, interrupted, text }
}

/** 折叠决策：`collapsed` = 只留折叠头与展开入口，`expanded` = 逐条铺开。 */
export type RunDecision = 'collapsed' | 'expanded'

/**
 * 折叠判据（顺序即优先级，每一条都是一个真实形态）：
 *
 * 1. **有失败 → 绝不折叠**。失败行是用户必须看见的东西，折起来只剩一个「失败 1」，
 *    等于把「哪个文件读失败了」藏进一次点击。这是唯一**压过锁存**的规则。
 * 2. **已锁存 → 折叠**。锁存解决的是抖动：一条只读链跑到第 4 条时折起来，第 5 条
 *    一开始跑又弹开、跑完再折 —— 屏幕上来回跳。折一次就锁住，后续条目直接进组。
 * 3. 条数不够 → 展开（`READ_ONLY_COLLAPSE_MIN`）。
 * 4. 还在跑 → 展开（首次定型前不折，避免行突然消失）。
 * 5. **有中断 → 展开**：中断条是不确定的东西，与「还在跑」同理不能折（见条 4）。
 *    折起来只会剩下一个「只读 4 · ok」，用户根本不知道自己少了四条结果。
 * 6. 其余 → 折叠。
 *
 * `latched` 由渲染层持有（组件本地 state，不跨会话、不落库）。
 */
export function collapseDecision(s: RunSummary, latched: boolean): RunDecision {
  if (s.failed > 0) return 'expanded'
  if (latched) return 'collapsed'
  if (s.total < READ_ONLY_COLLAPSE_MIN) return 'expanded'
  if (s.running) return 'expanded'
  if (s.interrupted > 0) return 'expanded'
  return 'collapsed'
}
