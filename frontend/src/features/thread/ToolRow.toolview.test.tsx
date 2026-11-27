import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { ToolRow } from '@/features/thread/ToolRow'

/**
 * 工具卡接线的回归用例（**从 `ToolRow` 入口**，不直接渲染 `ToolCard`）。
 *
 * 为什么必须从入口：本仓记过这条教训——`AskCard.test.tsx` 全部通过，但把 `ToolRow`
 * 里的接入条件改坏后 45 个用例仍然全绿（组件写好了、没接进去）。所以这里的判据是
 * 「一行工具调用渲染出来是什么」，而不是「某个组件自己能不能渲染」。
 *
 * 每条都钉一个**会静默退化**的行为：退化后界面不报错，只是又变回一坨 JSON
 * 或一行没有信息的裸文字。
 */

/** 造一个后端真实形状的结果（`tools/mod.rs::execute` 的信封）。 */
function env(extra: Record<string, unknown>) {
  return JSON.stringify({ ok: true, duration_ms: 1, ...extra })
}

describe('ToolRow → ToolCard：折叠态必须能一眼看懂', () => {
  it('edit_file：给完整路径与 +N/−M（不是 JSON）', () => {
    const { container } = render(
      <ToolRow
        name="edit_file"
        args={{ path: 'crates/app/src/agent/tests.rs', old_string: 'a\nb', new_string: 'a\nB\nc' }}
        result={env({ output: '✓ 已应用 1 个编辑\n── crates/app/src/agent/tests.rs ──\n  ✓ edit #1 → line 3175 (exact)' })}
        running={false}
      />,
    )
    // 路径的两段都在（目录淡、文件名亮）
    expect(container.querySelector('.f-tool__dir')?.textContent).toBe('crates/app/src/agent/')
    expect(container.querySelector('.f-tool__file')?.textContent).toBe('tests.rs')
    // 增删读数来自 diff 行数，**各占一个定宽槽**：`[+2]` 绿、`[−1]` 红。
    // 反向对照：把 `fs.ts` 的 stats 改回合在一格（`{ text: '+N −M' }`）→ 本用例点名。
    const slots = [...container.querySelectorAll('.f-tool__stat')]
    expect(slots[0]?.textContent).toBe('+2')
    expect(slots[0]?.className).toContain('f-tool__add')
    expect(slots[1]?.textContent).toBe('−1')
    expect(slots[1]?.className).toContain('f-tool__del')
    // 动词是人读的（图标在 `.f-tool__glyph` 里，与动词同属第 2 列）
    expect(container.querySelector('.f-tool__verb')?.textContent).toBe('✎编辑')
    expect(container.querySelector('.f-tool__glyph')?.textContent).toBe('✎')
    // **不得**出现 JSON 片段
    const text = container.textContent ?? ''
    expect(text).not.toContain('"duration_ms"')
    expect(text).not.toContain('"ok":')
  })

  it('run_command：用退出码表达成败（`ok:true` 不等于命令成功）', () => {
    const { container } = render(
      <ToolRow
        name="run_command"
        args={{ command: 'pwsh ./check.ps1' }}
        result={env({ ok: false, output: 'stdout 部分\n--- stderr ---\nerror: boom\n\nExit code: 1' })}
        running={false}
        error
      />,
    )
    expect(container.querySelector('.f-tool__file')?.textContent).toBe('pwsh ./check.ps1')
    // 两格恒在（行数格 + stderr 行数格），而**成败在胶囊上**（不再是一格读数）：
    // `ok:true` 只说明工具跑完了，退出码非零才是「命令没成功」——那个含义只画一处。
    const slots = [...container.querySelectorAll('.f-tool__stat')]
    expect(slots[0]?.textContent).toBe('1 行')
    expect(slots[1]?.textContent).toBe('异常 1 行')
    expect(slots[1]?.className).toContain('f-tool__del')
    expect(container.querySelector('.f-tool__pill--fail')?.textContent).toBe('退出 1')
    // 左侧语义条亮到最高档（失败）
    expect(container.querySelector('.f-tool')?.getAttribute('data-sev')).toBe('3')
  })

  it('有 description 时折叠行显示说明，命令正文不在折叠行上出现', () => {
    const { container } = render(
      <ToolRow
        name="run_command"
        args={{ command: "pwsh -c 'Remove-Item .build -Recurse -Force'", description: '清理构建目录' }}
        result={env({ output: 'done', exit_code: 0 })}
        running={false}
      />,
    )
    const headline = container.querySelector('.f-tool__target')?.textContent ?? ''
    expect(headline).toBe('清理构建目录')
    expect(headline).not.toContain('Remove-Item')
    // 完整内容仍可拿到（折叠行的 `title` 就是它）：有 `info` 时目标不占文字位，
    // 所以 `title` 不能拼 `view.detail + view.target` —— 那会是空串。
    expect(container.querySelector('.f-tool__head')?.getAttribute('title')).toContain('Remove-Item')
  })

  it('search_code：折叠态给命中数与文件数（那才是点不点开的依据）', () => {
    const { container } = render(
      <ToolRow
        name="search_code"
        args={{ pattern: 'tool_start' }}
        result={env({ output: 'a.ts:1: x\nb.ts:2: y\n—— 匹配 11 处（输出 11 行），涉及 7 个文件；实际扫描 168 个文件.' })}
        running={false}
      />,
    )
    // 两槽：命中规模与扫描规模**各占一槽**（同一条里塞三样东西会让读数宽度
    // 随内容变化，同一列就对不齐）
    const slots = [...container.querySelectorAll('.f-tool__stat')]
    expect(slots[0]?.textContent).toBe('11 处 / 7 文件')
    expect(slots[1]?.textContent).toBe('扫 168')
    // 恰好两格：多一格会挤掉目标列，少一格会让后面的读数左移
    expect(slots).toHaveLength(2)
  })

  it('read_file：行范围拼在文件名上，读法进读数格', () => {
    const { container } = render(
      <ToolRow
        name="read_file"
        args={{ path: 'crates/app/src/agent/mod.rs', start_line: 10, end_line: 12 }}
        result={env({ output: '[行 10-12，全文共 1999 行]\n   10\ta\n   11\tb\n   12\tc' })}
        running={false}
      />,
    )
    expect(container.querySelector('.f-tool__range')?.textContent).toBe(':10-12')
    const slots = [...container.querySelectorAll('.f-tool__stat')]
    expect(slots[0]?.textContent).toBe('读 10–12 行')
    expect(slots[1]?.textContent).toBe('共 1999 行')
  })

  it('list_dir：报项数与目录数（两格各说一件事）', () => {
    const { container } = render(
      <ToolRow
        name="list_dir"
        args={{ path: 'frontend/src' }}
        result={env({ output: '{"name":"a.tsx","type":"file","size":10}\n{"name":"sub","type":"dir","size":0}' })}
        running={false}
      />,
    )
    const slots = [...container.querySelectorAll('.f-tool__stat')]
    expect(slots[0]?.textContent).toBe('2 项')
    expect(slots[1]?.textContent).toBe('1 目录')
  })

  it('todo_write：清单条数与完成数', () => {
    const { container } = render(
      <ToolRow
        name="todo_write"
        args={{ todos: [{ content: 'a', status: 'completed' }, { content: 'b', status: 'pending' }] }}
        result={JSON.stringify({
          ok: true,
          todos: [
            { id: '1', content: 'a', status: 'completed' },
            { id: '2', content: 'b', status: 'pending' },
          ],
          completed: 1,
          cancelled: 0,
          total: 2,
        })}
        running={false}
      />,
    )
    // 完成数**只能出现一次**：目标与读数各说一遍会读成两个不同的数
    // （2026-11 真机截图里就出现了「2 / 5 完成 2 / 5 完成 1 项进行中」）。
    // 所以读数两格只放「目标里没有的」两件东西：进行中计数与总量。
    const occurrences = (container.textContent ?? '').split('1 / 2 完成').length - 1
    expect(occurrences).toBe(1)
    const slots = [...container.querySelectorAll('.f-tool__stat')]
    expect(slots[0]?.textContent).toBe('无进行中')
    expect(slots[1]?.textContent).toBe('共 2 项')
  })

  it('未知工具：键值兜底，仍不出现 JSON', () => {
    const { container } = render(
      <ToolRow
        name="some_future_tool"
        args={{ target: 'workspace', script: 'do()' }}
        result={env({ output: '已完成' })}
        running={false}
      />,
    )
    expect(container.querySelector('.f-tool__verb')?.textContent).toBe('◻调用')
    const text = container.textContent ?? ''
    expect(text).not.toContain('"ok":')
    expect(text).not.toContain('{"')
  })

  it('MCP 工具：族名当动词、`server/工具名` 当目标（server 名住弹性列，不压定宽列）', () => {
    const { container } = render(
      <ToolRow name="mcp__github__search_code" args={{ q: 'x' }} result={env({ output: 'hit' })} running={false} />,
    )
    expect(container.querySelector('.f-tool__verb')?.textContent).toBe('⇄MCP')
    expect(container.querySelector('.f-tool__dir')?.textContent).toBe('github/')
    expect(container.querySelector('.f-tool__file')?.textContent).toBe('search_code')
    // 完整名字要能在折叠态拿到（`title` 拼的是 detail + target，两处必须同源）
    expect(container.querySelector('.f-tool__target')?.getAttribute('title')).toBe('github/search_code')
    // 截断层必须在场：动词格是定宽的，超长词靠文本子自己省略才不会被画到下一列
    expect(container.querySelector('.f-tool__verb-text')?.textContent).toBe('MCP')
  })

  it('长 server 名（windows-mcp）不进定宽动词列（2026-11 重叠的成因）', () => {
    const { container } = render(
      <ToolRow name="mcp__windows-mcp__Snapshot" args={{}} result={env({ output: 'ok' })} running={false} />,
    )
    // 反向对照：把 `verb` 改回 `split.source` → 本条与上一条同时红
    const verb = container.querySelector('.f-tool__verb')?.textContent ?? ''
    expect(verb).toBe('⇄MCP')
    expect(verb).not.toContain('windows-mcp')
    expect(container.querySelector('.f-tool__dir')?.textContent).toBe('windows-mcp/')
    expect(container.querySelector('.f-tool__file')?.textContent).toBe('Snapshot')
  })

  it('插件工具：族名「插件」+ plugin 名住目标列前缀', () => {
    const { container } = render(
      <ToolRow name="ex__myplugin__do_it" args={{}} result={env({ output: 'ok' })} running={false} />,
    )
    expect(container.querySelector('.f-tool__verb')?.textContent).toBe('⇄插件')
    expect(container.querySelector('.f-tool__dir')?.textContent).toBe('myplugin/')
    expect(container.querySelector('.f-tool__file')?.textContent).toBe('do_it')
  })
})

describe('ToolRow：展开体按语义渲染', () => {
  it('edit_file 展开是红绿 diff（不是 <pre> 里的原始文本）', () => {
    const { container } = render(
      <ToolRow
        name="edit_file"
        args={{ path: 'x.rs', old_string: 'a\nb', new_string: 'a\nB' }}
        result={env({ output: '✓ 已应用 1 个编辑\n── x.rs ──\n  ✓ edit #1 → line 10 (exact)' })}
        running={false}
      />,
    )
    // 默认收起：先点开（**必须用 fireEvent**：直接 `.click()` 不经过 React 的事件
    // 批处理，状态更新不会被 flush，断言会读到未展开的 DOM——本轮实测 5 条假红）
    fireEvent.click(container.querySelector('.f-tool__head')!)
    expect(container.querySelectorAll('.f-tv__row--add').length).toBe(1)
    expect(container.querySelectorAll('.f-tv__row--del').length).toBe(1)
    // 没有那种「整块 JSON」的 pre
    expect(container.querySelector('pre')?.textContent ?? '').not.toContain('"ok"')
  })

  it('run_command 展开把 stdout 与 stderr 分开着色', () => {
    const { container } = render(
      <ToolRow
        name="run_command"
        args={{ command: 'cmd' }}
        result={env({ ok: false, output: '--- stdout ---\ngood\n--- stderr ---\nbad' })}
        running={false}
        error
      />,
    )
    fireEvent.click(container.querySelector('.f-tool__head')!)
    expect(container.querySelector('.f-tv__out')?.textContent).toBe('good')
    expect(container.querySelector('.f-tv__out--err')?.textContent).toBe('bad')
  })

  it('search_code 展开按文件分组，且命中词被高亮', () => {
    const { container } = render(
      <ToolRow
        name="search_code"
        args={{ pattern: 'alpha' }}
        result={env({ output: 'a.ts:1: has alpha here\nb.ts:2: beta' })}
        running={false}
      />,
    )
    fireEvent.click(container.querySelector('.f-tool__head')!)
    expect(container.querySelectorAll('.f-tv__group').length).toBe(2)
    expect(container.querySelector('.f-tv mark')?.textContent).toBe('alpha')
  })

  it('展开体首行保留原始工具名（机器事实一个不丢）', () => {
    const { container } = render(
      <ToolRow name="read_file" args={{ path: 'a.rs' }} result={env({ output: 'x' })} running={false} callId="call_1" />,
    )
    fireEvent.click(container.querySelector('.f-tool__head')!)
    const raw = container.querySelector('.f-tool__raw')?.textContent ?? ''
    expect(raw).toContain('read_file')
    expect(raw).toContain('call_id=call_1')
  })
})

describe('ToolRow：专属卡片分派不被破坏', () => {
  it('finish_task 仍渲染结论卡（不退回工具卡）', () => {
    const raw = JSON.stringify({
      ok: true,
      finished: true,
      v: 4,
      status: 'done',
      blocks: [{ t: 'text', v: '结论一句' }, { t: 'text', v: '正文' }],
    })
    const { container } = render(<ToolRow name="finish_task" args={{}} result={raw} running={false} />)
    expect(screen.getByText('结论一句')).toBeTruthy()
    expect(screen.getByText('正文')).toBeTruthy()
    // 普通工具卡的特征不该出现
    expect(container.querySelector('.f-tool')).toBeNull()
  })

  it('未知工具的失败态：胶囊写失败，语义条亮起', () => {
    const { container } = render(
      <ToolRow
        name="nope_tool"
        args={{}}
        result={JSON.stringify({ ok: false, error: '未知工具: nope_tool' })}
        running={false}
        error
      />,
    )
    expect(container.querySelector('.f-tool__pill--fail')?.textContent).toBe('失败')
    expect(container.querySelector('.f-tool')?.getAttribute('data-sev')).toBe('3')
    // 错误原因要能被读到（不是被吞掉）
    fireEvent.click(container.querySelector('.f-tool__head')!)
    expect(container.textContent).toContain('未知工具')
  })

  /**
   * **MCP / 插件工具**的失败态必须与未知工具同款（胶囊与语义条同源）。
   *
   * 2026-11 实测缺陷：`externalView` 只给了 `sev: env.ok ? 0 : 3` 而漏了 `state`，
   * 于是失败的 MCP 调用渲染成「红色语义条 + 绿色 ok 胶囊」——`resolveState` 在展示器
   * 没自报时回落成 `ok`，而语义条已经亮了。`genericView` 是对的，`externalView` 漏同步。
   *
   * 反向对照：把 `externalView` 里那行 `state: env.ok ? undefined : {…}` 删掉 → 本条红
   * （胶囊变回 `ok`，语义条仍是 3）。注意 `error` prop **不传**：`mcp__` 工具失败时
   * 组件拿不到 `error`（那是内置工具调用失败才有的），全靠展示器自报。
   */
  it('MCP 工具失败态：胶囊写失败，语义条亮起（不传 error prop）', () => {
    const { container } = render(
      <ToolRow
        name="mcp__github__search_code"
        args={{ q: 'x' }}
        result={JSON.stringify({ ok: false, error: 'boom' })}
        running={false}
      />,
    )
    expect(container.querySelector('.f-tool__pill--fail')?.textContent).toBe('失败')
    expect(container.querySelector('.f-tool')?.getAttribute('data-sev')).toBe('3')
  })

  /**
   * 折叠行**不显示耗时**（2026-11 版式：耗时任何位置都不在工具行上出现）。
   *
   * 反向对照：把 `elapsedMs` 重新渲染回折叠头（例如旧版的 `.f-tool__ms` 列）→ 本条红。
   */
  it('折叠行不显示耗时（任何位置都没有）', () => {
    const { container } = render(
      <ToolRow
        name="read_file"
        args={{ path: 'a.rs' }}
        result={env({ output: 'x', duration_ms: 1234 })}
        running={false}
        elapsedMs={1234}
      />,
    )
    const head = container.querySelector('.f-tool__head')?.textContent ?? ''
    expect(head).not.toContain('1.2s')
    expect(head).not.toContain('1234ms')
    expect(head).not.toMatch(/\d+ms\b/)
  })
})
