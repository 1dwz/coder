import { readFileSync } from 'node:fs'
import { join } from 'node:path'

import { describe, expect, it } from 'vitest'

/** 仓库前端根（vitest 的 cwd）：`import.meta.url` 在 jsdom 下不是 file scheme。 */
const ROOT = process.cwd()

/**
 * 订阅 effect 的 cleanup **不得无条件清 live**。
 *
 * 事件序列（每次任务收尾都会走）：服务端先发 `Done`、后写终态 → 收尾时
 * `invalidateQueries(sessions)` 几乎必然先于 `/messages` 重拉落地 → `activeRunId` 变 null →
 * 订阅 effect 重跑 → cleanup 先把 live 清掉。而此刻最后一轮正文**只在 live 里**（对应消息行
 * 还没到），于是屏幕上的最后一段凭空消失，直到那次重拉回来；重拉失败就一直空白。
 *
 * 分工：run 结束一律交给 `live/finalize.ts` 的 `landed` 门槛（权威数据到位才摘副本），
 * cleanup 只管切会话 / 卸载。
 *
 * 为何是结构断言：要复现这条得同时控住「sessions 先返回、messages 后返回」的时序，
 * 而 cleanup 是 React 内部注册表里的闭包，jsdom 下无法直接调用那两个返回时刻。
 * 判据落在 cleanup 的源码形状上：必须先拦「已终态」，且不得保留 `owner===key → end()` 的无条件清理。
 *
 * 反向对照：把 cleanup 改回 `if (useLive.getState().owner === key) end()` → 本条红。
 */
describe('订阅 cleanup 不得在 run 终态时清 live', () => {
  const cleanupOf = () => {
    const src = readFileSync(join(ROOT, 'src/features/thread/hooks.ts'), 'utf8')
    const pos = src.indexOf('return () => {')
    expect(pos, '找不到订阅 effect 的 cleanup（改名后本判据失联）').toBeGreaterThan(0)
    // 切到 cleanup **结束**（`}, [deps]`），不按字符数切：
    // 第一次写的是 `pos + 900`，而我后来在那段里加的注释超过了 900 字，
    // 于是 `answerLanded` 被切到窗口外、用例对着半段代码断言（实测踩到）。
    const tail = src.indexOf('}, [sessionId, activeRunId', pos)
    expect(tail, '找不到 cleanup 的依赖数组（结构变了）').toBeGreaterThan(pos)
    return src.slice(pos, tail)
  }

  it('终态时把清理让给 finalize', () => {
    const seg = cleanupOf()
    expect(seg, 'cleanup 必须先看 live 是否已终态').toContain("st.live?.status")
    expect(seg).toContain("status === 'done'")
    expect(seg).toContain("status === 'cancelled'")
    expect(seg).toContain("status === 'error'")
  })

  it('不得保留「owner 匹配就 end()」的无条件清理', () => {
    const seg = cleanupOf()
    expect(seg).not.toContain('if (useLive.getState().owner === key) end()')
  })

  /**
   * **终态事件还没到时的那一条**（2026-12 审查 P2）。
   *
   * 上面两条只守住了「已终态 → 交给 finalize」。而真正丢掉正文的那一支是：
   * `activeRunId` 变 null（服务端已终态）而 `live.status` 仍是 `running`（`Done` 还要一会儿），
   * 旧实现在这一支里直接 `end()`。那时 `useFinalize` 因 `activeRunId === null` 第一行就
   * return，landed 门槛根本没机会被调用。
   *
   * 判据落在源码形状上（与上面两条同一理由：jsdom 里控不住那两个返回时刻）：
   * 最后的清理必须先问 `answerLanded`。
   *
   * 反向对照：把那条 `if (st.live && answerLanded(st.live)) end()` 改回无条件 `end()` → 本条红。
   */
  it('终态事件未到时，只有正文已落库才能清 live', () => {
    const seg = cleanupOf()
    expect(seg, 'cleanup 的最后一次清理必须先问 answerLanded').toContain('answerLanded(st.live)')
    // 不得出现“先 end 再判”的形状：`end()` 必须落在 answerLanded 那个条件里
    const tail = seg.slice(seg.lastIndexOf('answerLanded'))
    expect(tail, 'answerLanded 判据后面必须跟着 end()').toContain('end()')
  })
})
