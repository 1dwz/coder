import { fireEvent, render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { ReadOnlyRun } from './ReadOnlyRun'
import type { ToolProbe } from './toolGroup'

/**
 * 只读折叠组（渲染层）。
 *
 * 反向对照（改坏 → 本文件红）：
 * ① 把 `ReadOnlyRun` 里的 `collapsed ? null : …` 改成永远渲染子行
 *    → 「折叠态只有一行摘要」红（`body` 会存在）；
 * ② 把「有失败必须展开」那条判据去掉 → 「失败时逐条铺开」红；
 * ③ 把锁存（`latched`）去掉 → 「锁存后新来的进行中不再把组弹开」红；
 * ④ 让组头不复用 `ToolHead`、自己拼一份 DOM → 本文件仍绿，
 *    但 `gates/toolCardLayout.test.mjs` 的「组头不得另造栅格」会红（那条属静态门禁）。
 */

const done: ToolProbe = {
  view: 'read_file',
  args: { path: 'a.ts' },
  result: '{"ok":true,"output":"x"}',
}

function probes(n: number, over: Partial<ToolProbe> = {}): ToolProbe[] {
  return Array.from({ length: n }, (_, i) => ({ ...done, ...over, args: { path: `${i}.ts` } }))
}

function renderRun(items: ToolProbe[]) {
  return render(
    <ReadOnlyRun
      items={items}
      keyOf={(t) => JSON.stringify(t.args)}
      renderItem={(t) => <div data-testid="member">{(t.args as { path: string }).path}</div>}
    />,
  )
}

describe('只读折叠组', () => {
  it('不足 4 条时不出折叠头，逐条渲染（折 1–3 条只让人多点一次）', () => {
    const { container } = renderRun(probes(3))
    expect(container.querySelector('.f-tool')).toBeNull()
    expect(container.querySelectorAll('[data-testid="member"]')).toHaveLength(3)
  })

  it('4 条完成的只读调用折成一行摘要，成员不在 DOM 里', () => {
    const { container } = renderRun(probes(4))
    const head = container.querySelector('.f-tool--group')
    expect(head, '条数够了却没有任何折叠头').toBeTruthy()
    // 摘要文案：条数 + 动词归并（动词来自展示器，不是写死的中文表）
    expect(head!.textContent).toContain('读取 4')
    expect(head!.textContent).toContain('4 项')
    // 折叠态：成员的 DOM 一个都不该在（否则只是视觉上藏起来，噪音没减少）
    expect(container.querySelectorAll('[data-testid="member"]')).toHaveLength(0)
    expect(container.querySelector('.f-tool__body')).toBeNull()
  })

  it('点组头就地展开，成员逐个回到 DOM；再点收回', () => {
    const { container } = renderRun(probes(4))
    const head = container.querySelector('.f-tool--group > .f-tool__head')!
    fireEvent.click(head)
    expect(container.querySelectorAll('[data-testid="member"]')).toHaveLength(4)
    fireEvent.click(head)
    expect(container.querySelectorAll('[data-testid="member"]')).toHaveLength(0)
  })

  it('有失败时逐条铺开，胶囊说「失败 N」（失败不许折叠）', () => {
    const items = [...probes(3), { ...done, args: { path: 'bad.ts' }, result: '{"ok":false,"output":"ENOENT"}' }]
    const { container } = renderRun(items)
    // 组头仍在（用户可手动收），但默认展开
    expect(container.querySelectorAll('[data-testid="member"]')).toHaveLength(4)
    const pill = container.querySelector('.f-tool__pill')
    expect(pill?.textContent).toBe('失败 1')
    expect(pill?.className).toContain('f-tool__pill--fail')
    // 左侧语义条也要亮起来（失败不只靠胶囊说）
    expect(container.querySelector('.f-tool--group')?.getAttribute('data-sev')).toBe('3')
  })

  it('锁存后新来的进行中调用不再把组弹开（否则每来一条就跳一次）', () => {
    const { container, rerender } = renderRun(probes(4))
    expect(container.querySelectorAll('[data-testid="member"]')).toHaveLength(0)

    rerender(
      <ReadOnlyRun
        items={[...probes(4), { ...done, args: { path: 'r.ts' }, running: true, result: undefined }]}
        keyOf={(t) => JSON.stringify(t.args)}
        renderItem={(t) => <div data-testid="member">{(t.args as { path: string }).path}</div>}
      />,
    )
    expect(container.querySelectorAll('[data-testid="member"]')).toHaveLength(0)
    expect(container.querySelector('.f-tool__pill')?.textContent).toBe('进行中')
  })

  it('组头复用五列栅格那一条（`.f-tool__head` 里有箭头 / 短词 / 目标 / 读数 / 状态五格）', () => {
    const { container } = renderRun(probes(4))
    const head = container.querySelector('.f-tool--group > .f-tool__head')!
    for (const sel of ['.f-tool__caret', '.f-tool__verb', '.f-tool__target', '.f-tool__meter', '.f-tool__state']) {
      expect(head.querySelector(sel), `组头缺 ${sel}（五列栅格少一格会让读数竖线错位）`).toBeTruthy()
    }
    // 聚合行不对应任何一次工具调用：不能带 `data-tool`（那是机器事实工具名）
    expect(container.querySelector('.f-tool--group')?.hasAttribute('data-tool')).toBe(false)
  })
})
