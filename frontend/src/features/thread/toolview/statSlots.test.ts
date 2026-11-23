import { describe, expect, it } from 'vitest'

import { PRESENTERS, present } from '@/features/thread/toolview'
import { displayWidth } from '@/features/thread/toolview/presenters/width'

/**
 * 折叠态**读数槽位**的回归用例（2026-11 操作者报「完全不对称」）。
 *
 * ## 一条判据：同一含义必须落在同一个下标上
 *
 * 折叠头是栅格，`view.stats[i]` 直接决定第 i 个格子画什么。于是「槽位数与顺序」
 * 本身就是排版契约：某类工具少 push 一个槽，它后面所有读数就会左移一格，与别的
 * 卡片对不齐——这正是操作者截图里那 26 张卡片读数起点乱跳的机制。
 *
 * 这些问题**不会**让任何功能测试变红：卡片照常渲染、数据一个不少，只是不齐。
 * 所以必须有机械判据。
 *
 * 反向对照（实测）：把 `shell.ts` 里行数那一槽改回 `if (total > 0) stats.push(...)`
 * → ② 变红；把 `editFileView` 成功档的第三槽删掉 → ③ 变红。
 */

/** 所有内置展示器（两张表合并）的代表性输入：够让每个展示器产出完整读数。 */
const SAMPLES: Array<{ name: string; args: unknown; result: string }> = [
  {
    name: 'read_file',
    args: { path: 'a/b.rs', start_line: 1, end_line: 20 },
    result: JSON.stringify({ ok: true, output: '[行 1-20，全文共 100 行]\n    1\ta' }),
  },
  { name: 'write_file', args: { path: 'a/b.rs', content: 'x\ny\n' }, result: JSON.stringify({ ok: true }) },
  {
    name: 'edit_file',
    args: { path: 'a/b.rs', old_string: 'x', new_string: 'y' },
    result: JSON.stringify({ ok: true, output: '✓ 已应用 1 个编辑' }),
  },
  {
    name: 'list_dir',
    args: { path: 'a' },
    result: JSON.stringify({ ok: true, output: '{"name":"a.ts","type":"file","size":1}' }),
  },
  { name: 'search_code', args: { pattern: 'x' }, result: JSON.stringify({ ok: true, output: 'a.ts:1: x\n—— 匹配 1 处（输出 1 行），涉及 1 个文件；实际扫描 3 个文件.' }) },
  { name: 'run_command', args: { command: 'echo hi' }, result: JSON.stringify({ ok: true, output: 'hi\n', exit_code: 0 }) },
  { name: 'run_background', args: { command: 'npm run dev' }, result: JSON.stringify({ ok: true, output: '后台任务已启动。' }) },
  { name: 'wait_task', args: { task_id: 't1' }, result: JSON.stringify({ ok: true, output: 'done' }) },
  { name: 'get_task_output', args: { task_id: 't1' }, result: JSON.stringify({ ok: true, output: 'x' }) },
  { name: 'kill_task', args: { task_id: 't1' }, result: JSON.stringify({ ok: true, output: '已终止' }) },
  {
    name: 'todo_write',
    args: {},
    result: JSON.stringify({ ok: true, todos: [{ id: '1', content: 'a', status: 'in_progress' }], total: 1 }),
  },
  { name: 'use_skill', args: { name: 's' }, result: JSON.stringify({ ok: true, output: '正文' }) },
  { name: 'use_command', args: { name: 'c' }, result: JSON.stringify({ ok: true, output: '正文' }) },
  { name: 'mcp_reconnect', args: { server: 'github' }, result: JSON.stringify({ ok: true, output: '已连接' }) },
  { name: 'mcp__github__search_code', args: { q: 'x' }, result: JSON.stringify({ ok: true, output: 'hit' }) },
  { name: 'some_future_tool', args: { a: 1 }, result: JSON.stringify({ ok: true, output: 'done' }) },
]

describe('折叠态读数：槽位契约', () => {
  it('① 每个内置展示器都注册在表里（样本与实现同源，漏一个就查不到）', () => {
    const names = Object.keys(PRESENTERS)
    // 外部工具与未知工具走兜底，不在表里
    const builtin = SAMPLES.filter((s) => !s.name.startsWith('mcp__') && s.name !== 'some_future_tool')
    const missing = builtin.map((s) => s.name).filter((n) => !names.includes(n))
    expect(missing).toEqual([])
  })

  it('② 槽位里没有空串以外的「缺席」：有含义的读数必须真的产出', () => {
    // 反向对照：把 shell.ts 的行数格改回「0 行不报」→ 这条即红。
    const v = present('run_command', { command: 'x' }, JSON.stringify({ ok: true, output: '', exit_code: 0 }))
    expect(v.stats[0]?.text).toBe('0 行')
    // 第二格是 stderr 行数（没有 stderr 就空着）；退出码不进读数格
    expect(v.stats[1]?.text).toBe('')
    // 非零退出码 → 胶囊说「退出 N」+ 语义条亮起（成败只有这一个去处）
    const bad = present('run_command', { command: 'x' }, JSON.stringify({ ok: true, output: 'a', exit_code: 1 }))
    expect(bad.state?.label).toBe('退出 1')
    expect(bad.sev).toBe(3)
    // 退出码拿不到时不编 0，胶囊也不谎报失败
    const noExit = present('run_command', { command: 'x' }, JSON.stringify({ ok: true, output: 'a' }))
    expect(noExit.state).toBeUndefined()
    expect(noExit.sev).toBe(0)
    expect(noExit.stats[0]?.text).toBe('1 行')
  })

  it('③ 同类工具在任何输入下槽位数与顺序都一致（这是对齐的前提）', () => {
    // 成功 / 失败 / 空结果三种输入下，编辑类的两格含义不能变：[增] [删]。
    //
    // 2026-11-18 改口径：旧版是 `[+N −M] [处数]`，两段颜色挤在同一格（屏幕上是两个
    // 一样亮的数字），操作者要求「+绿 −红」。槽位数恒为 2（只是含义从「增删/处数」
    // 换成「增/删」），所以定宽与对齐不受影响。
    const okCase = present('edit_file', { path: 'a', old_string: 'x', new_string: 'y' }, JSON.stringify({ ok: true, output: '✓ 已应用 1 个编辑' }))
    const failed = present(
      'edit_file',
      { path: 'a', old_string: 'x', new_string: 'y' },
      JSON.stringify({ ok: false, error: '✗ edit failed：1 个失败，**磁盘未改动**' }),
    )
    const empty = present('edit_file', { path: 'a' }, JSON.stringify({ ok: true }))
    for (const v of [okCase, failed, empty]) {
      expect(v.stats.length).toBe(2)
      // 成败不进读数格：它只应该出现在胶囊上（`state` 缺失时由组件推）
      expect(v.stats.some((s) => s.text === '失败')).toBe(false)
    }
    expect(okCase.stats[0]?.text).toBe('+1')
    expect(okCase.stats[0]?.tone).toBe('add')
    expect(okCase.stats[1]?.text).toBe('−1')
    expect(okCase.stats[1]?.tone).toBe('del')
    // 失败不改变计数口径：参数侧两侧原文在，增删照报（成败只归胶囊）
    expect(failed.stats[0]?.text).toBe('+1')
    expect(failed.stats[1]?.text).toBe('−1')
    // 算不出增删时第一格退处处数，第二格空着——仍占位（不左移）
    expect(empty.stats[0]?.text).toBe('无编辑内容')
    expect(empty.stats[1]?.text).toBe('')
  })

  it('④ 同一列读数的最长宽度不超过格位给的额度（超了就永远显示省略号）', () => {
    // 两格宽度对应 CSS 的 `--f-meter-c1`（76px）/ `--f-meter-c2`（4.7em ≈ 54px），
    // 11px 等宽字体下一 em ≈ 1 个汉字宽或 2 个半角字符，所以第一格给到 12 个
    // 汉字宽、第二格 8 个。按**显示宽度**核一遍：超了就会被 ellipsis 裁掉。
    const LIMIT = [24, 16]
    for (const s of SAMPLES) {
      const v = present(s.name, s.args, s.result)
      expect(v.stats.length, `${s.name} 必须有恰好两格读数（没内容也要占位）`).toBe(2)
      v.stats.forEach((slot, i) => {
        const w = displayWidth(slot.text)
        expect(w, `${s.name} 第 ${i + 1} 格「${slot.text}」宽 ${w}，超出格宽额度`).toBeLessThanOrEqual(LIMIT[i]!)
      })
    }
  })

  it('⑤ 耗时不进读数格（也不进折叠行）', () => {
    // 反向对照：任一把耗时 push 回 stats → 这条即红。
    //
    // 耗时由**行层**（`cut.ts` / `live/reduce.ts`）从 `duration_ms` 取出后挂在
    // `ToolView.elapsedMs` 上，展示器一律不得自己往 `stats` 里塞。
    for (const s of SAMPLES) {
      const v = present(s.name, s.args, JSON.stringify({ ok: true, output: 'x', duration_ms: 1500 }))
      expect(
        v.stats.some((slot) => /\d+\s*(ms|s)/.test(slot.text)),
        `${s.name} 的读数格里出现了耗时`,
      ).toBe(false)
    }
  })

  /**
   * ⑥ stderr 读数用中文短词（`异常 N 行`），不用 `err N 行`。
   *
   * 2026-11 操作者截图：`err 2 行` 在真机上被裁成了 `err 2 亍`——两个字挤成一个别字。
   * 根因有两层：① 格宽是估算的（已按真实量重定，见 CSS 的 `--f-meter-c1/c2`）；
   * ② 文案本身夾了一个英文缩写，既比中文短词宽、又与整行其余中文读起来像两个系统。
   * 这里只守②：文案形状变了就会话就再挤回去。
   *
   * 反向对照：把 `异常 ${errLines} 行` 改回 `err ${errLines} 行` → 本用例红。
   */
  it('⑥ stderr 读数是中文短词，不是英文缩写', () => {
    const v = present('run_command', { command: 'x' }, JSON.stringify({ ok: false, output: '--- stderr ---\nboom\nboom2' }))
    expect(v.stats[1]?.text).toBe('异常 2 行')
    expect(v.stats[1]?.text).not.toContain('err')
    expect(v.stats[1]?.tone).toBe('del')
  })
})
