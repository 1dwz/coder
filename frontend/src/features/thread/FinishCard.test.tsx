import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { FinishCard, type FinishResult } from './FinishCard'
import { ToolRow } from './ToolRow'

/**
 * 结论卡（v3 块列表）的回归用例。
 *
 * 取向与仓内其它门禁一致：每条都钉**一个能静默失效的行为**。这类缺陷的共同点是
 * 「界面不报错，只是少了一块 / 显示成空白」——用户看到的是「模型好像没交付」，
 * 而任何功能测试都不会红。
 *
 * 特别记一条实测教训（照 `ToolRow.test.tsx` 的口径）：只测组件内部渲染是假绿，
 * 必须有一条从 `ToolRow` 入口走「工具名 → 结论卡」的接线用例。
 */

/** v4 形状：`{status, blocks}`（没有 summary、没有 report 包装）。 */
function result(report: { blocks?: FinishResult['blocks'] }, extra: Partial<FinishResult> = {}): FinishResult {
  // `extra` 放在后面：用例要能覆盖 status / outcome（`result({ blocks: [] }, { status: 'blocked' })`）。
  // `status` 只在调用方没给时才默认 done：`outcome` 回落的用例需要「外层真的缺 status」。
  const base: FinishResult = { ok: true, finished: true, v: 4, blocks: report.blocks }
  return { ...base, ...extra, status: extra.status ?? ('outcome' in extra ? undefined : 'done') }
}

function renderCard(r: FinishResult) {
  return render(<FinishCard result={r} />)
}

describe('结论卡：块列表渲染', () => {
  it('九种块都渲染出各自的形态', () => {
    renderCard(
      result({
        blocks: [
          { t: 'text', v: '一段正文' },
          { t: 'list', title: '做了什么', items: ['条目一', '条目二'] },
          { t: 'checks', title: '验证', items: [{ label: 'cargo test', value: '958 passed', ok: true }] },
          { t: 'files', title: '改动', items: [{ path: 'crates/app/src/finish.rs', add: 120, del: 40 }] },
          { t: 'kv', title: '读数', items: [{ k: '内存峰值', v: '312 MB' }] },
          { t: 'table', title: '对比', head: ['项', '基线', '实测'], rows: [['内存', '1.2 GB', '312 MB']] },
          { t: 'code', title: '输出', lang: 'text', v: '$ cargo test' },
          // md 块**不折叠**（2026-11 操作者要求删掉「展开完整报告」）：
          // 因此这里不再需要 `open: true` 才能读到内容——回退到折叠形态时，
          // 下面那几条 md 断言会立刻红（旧的 `open: true` 写法是假绿，已删）。
          { t: 'md', title: '报告', v: '# 完整报告\n\n正文段落\n\n| a | b |\n|---|---|\n| 1 | 2 |' },
          { t: 'note', tone: 'warn', v: '一条提示' },
        ],
      }),
    )
    expect(screen.getByText('一段正文')).toBeTruthy()
    expect(screen.getByText('条目一')).toBeTruthy()
    expect(screen.getByText('cargo test')).toBeTruthy()
    expect(screen.getByText('958 passed')).toBeTruthy()
    expect(screen.getByText('crates/app/src/finish.rs')).toBeTruthy()
    //
    // `files` 块的增删读数现在**出现两次**：标题栏的汇总（`1 个 +120 −40`，
    // 收起态也能读到）+ 该行自己的数字。这不是重复渲染，是折叠设计的一部分——
    // 列表默认收起时必须能读到「改了多少」，否则折叠等于隐藏信息。
    // 断言因此从「唯一一处」改成「两处都在」，比原来那条更强（原来只证明有一处）。
    expect(screen.getAllByText('+120')).toHaveLength(2)
    expect(screen.getAllByText('−40')).toHaveLength(2)
    // 标题栏汇总的条目数：用 `.f-finish__sec-sum` 精确定位（`/1 个/` 会同时命中
    // 「展开全部 1 个文件」——那正是本仓记过的「断言扫错语料」形态）
    const sum = [...document.querySelectorAll('.f-finish__sec-sum')].map((n) => n.textContent ?? '')
    expect(sum.some((s) => s.includes('1 个') && s.includes('+120') && s.includes('−40'))).toBe(true)
    expect(screen.getByText('内存峰值')).toBeTruthy()
    // `312 MB` 同时在 kv 与 table 里出现：这是有意的示例数据，用 getAllByText 消歧。
    expect(screen.getAllByText('312 MB').length).toBe(2)
    expect(screen.getByText('基线')).toBeTruthy()
    expect(screen.getByText('$ cargo test')).toBeTruthy()
    expect(screen.getByText('一条提示')).toBeTruthy()
    // md 走 Markdown 渲染（不再是 `<pre>` 原样显示）——判据是**真的出现了块级元素**，
    // 而不是字符串里含某个词：`<pre>` 里也会含那些字，两种实现都会过（假绿）。
    //
    // 注意不要断言 `<h1>`：happy-dom 下 DOMPurify 会把 `h1` 的标签剥成纯文本
    // （真 Chromium 里完整保留，已用 Playwright 实测）。拿它断言等于让**测试环境**
    // 决定成败——而 `<p>` 与 `<table>` 两边都保真。
    expect(screen.queryByText(/^# 完整报告/)).toBeNull()
    expect(document.querySelector('.f-finish__md p')?.textContent).toBe('正文段落')
    expect(document.querySelector('.f-finish__md table th')?.textContent).toBe('a')
  })

  it('块的顺序原样渲染（顺序就是用户读到的顺序）', () => {
    const { container } = renderCard(
      result({
        blocks: [{ t: 'note', v: '先看这条' }, { t: 'list', items: ['再读这个'] }, { t: 'text', v: '最后一句' }],
      }),
    )
    const text = container.querySelector('.f-finish')?.textContent ?? ''
    expect(text.indexOf('先看这条')).toBeLessThan(text.indexOf('再读这个'))
    expect(text.indexOf('再读这个')).toBeLessThan(text.indexOf('最后一句'))
  })

  it('未知块类型降级渲染并带徽标（不得静默丢弃）', () => {
    // 静默丢弃最糟：模型写了 `{t:"chart"}`，界面上什么都不出现，用户以为它没交付。
    renderCard(
      result({
        blocks: [{ t: 'chart', title: '自定义块', v: '纵向对比内容' }],
      }),
    )
    expect(screen.getByText(/未识别的块/)).toBeTruthy()
    expect(screen.getByText('纵向对比内容')).toBeTruthy()
    expect(screen.getByText('自定义块')).toBeTruthy()
  })

  it('checks 的三态用不同标记（通过/失败/未标注）', () => {
    const { container } = renderCard(
      result({
        blocks: [
          {
            t: 'checks',
            items: [
              { label: '过', ok: true },
              { label: '挂', ok: false },
              { label: '没标' },
            ],
          },
        ],
      }),
    )
    const marks = [...container.querySelectorAll('.f-finish__mark')].map((n) => n.textContent)
    expect(marks).toEqual(['✓', '✗', '·'])
    // 失败的条目要带高亮类，否则「有一项挂了」在一屏绿里看不出来
    expect(container.querySelector('.f-finish__bad')).toBeTruthy()
  })

  it('status 出现在卡头', () => {
    renderCard(result({ blocks: [] }, { status: 'partial' }))
    expect(screen.getAllByText(/部分完成/).length).toBeGreaterThan(0)
  })

  it('truncated 显示「已截断」徽标', () => {
    renderCard(result({ blocks: [{ t: 'text', v: 'x' }] }, { truncated: true }))
    expect(screen.getByText('已截断')).toBeTruthy()
  })
})

describe('结论卡：只有一种形状', () => {
  it('没有 blocks 的卡不报错，也不谎称「旧格式」', () => {
    // 情形一：完全没有 blocks（v4 的 blocks 必填非空，这里只防历史/截断结果）
    const a = renderCard({ ok: true, finished: true, v: 4, status: 'done' })
    expect(screen.getByText('（本轮没有分块内容）')).toBeTruthy()
    expect(screen.queryByText(/旧版/)).toBeNull()
    a.unmount()

    // 情形二：v2 的 `sections` 历史数据——不渲染、也不编造旧版说明
    const b = renderCard({
      ok: true,
      finished: true,
      report: { sections: [{ k: 'did', items: ['不该被渲染出来'] }] } as never,
    })
    expect(screen.queryByText('不该被渲染出来')).toBeNull()
    expect(b.container.querySelectorAll('.f-finish__sec').length).toBe(0)
    expect(screen.queryByText(/旧版结论卡/)).toBeNull()
  })

  it('v3 历史卡：块取自 report.blocks，summary 作为结论正文保留（不是标题）', () => {
    // 2026-11 删 summary 时这里曾断言「summary 不渲染」——那是错的：v3 卡的块往往只有
    // 分组标题（「做了什么」），结论那句在 summary 里。只渲染 blocks 等于把结论删掉。
    // 判据用**真实 v3 形状**：summary 是结论，块是分组标题 + 条目。
    const r = renderCard({
      ok: true,
      finished: true,
      v: 3,
      summary: '修好了重启后成员车道被占住的问题',
      status: 'done',
      report: {
        blocks: [{ t: 'list', title: '做了什么', items: ['成员 run 落 interrupted'] }],
      },
    } as unknown as FinishResult)
    expect(screen.getByText('修好了重启后成员车道被占住的问题')).toBeTruthy()
    expect(screen.getByText('做了什么')).toBeTruthy()
    expect(screen.getByText('成员 run 落 interrupted')).toBeTruthy()
    // summary 放在块之前：历史卡里它就是开头那句结论。
    const text = r.container.querySelector('.f-finish')?.textContent ?? ''
    expect(text.indexOf('修好了重启后')).toBeLessThan(text.indexOf('做了什么'))
    // 有 summary 时不再补「（本轮没有分块内容）」。
    expect(screen.queryByText('（本轮没有分块内容）')).toBeNull()
  })

  it('v3 历史卡只有 summary、没有 blocks 时也只显示结论一句', () => {
    renderCard({
      ok: true,
      finished: true,
      v: 3,
      summary: '只有一句话的旧卡',
      status: 'done',
    } as unknown as FinishResult)
    expect(screen.getByText('只有一句话的旧卡')).toBeTruthy()
    expect(screen.queryByText('（本轮没有分块内容）')).toBeNull()
  })

  it('v4 新卡即使残留 summary 键也不显示它（该字段只在历史形状里才有意义）', () => {
    // 判据：外层有 `blocks`（哪怕是空数组）就是 v4 —— summary 一律不读。
    renderCard({
      ok: true,
      finished: true,
      v: 4,
      status: 'done',
      summary: '不该出现的旧字段',
      blocks: [{ t: 'text', v: '新卡正文' }],
    } as unknown as FinishResult)
    expect(screen.getByText('新卡正文')).toBeTruthy()
    expect(screen.queryByText('不该出现的旧字段')).toBeNull()
  })

  it('blocks 为空数组时同样走「没有分块内容」而非报错', () => {
    renderCard(result({ blocks: [] }))
    expect(screen.getByText('（本轮没有分块内容）')).toBeTruthy()
  })
})

describe('结论卡：文件的折叠与汇总（2026-11 操作者要求）', () => {
  /** 造 n 个文件条目，`add`/`del` 递增，便于断言汇总。 */
  function filesBlock(n: number) {
    return {
      t: 'files',
      title: '改动',
      items: Array.from({ length: n }, (_, i) => ({
        path: `crates/app/src/f${i}.rs`,
        add: 10,
        del: 2,
      })),
    }
  }

  it('标题栏给出「N 个 +add −del」汇总，且收起时也读得到', () => {
    // 判据不是「渲染了 N 行」（那两种实现都过），而是**收起态下汇总读数在场**——
    // 折叠若把改动量一起藏起来，等于把用户最需要的一眼信息换成了两次点击。
    const { container } = renderCard(result({ blocks: [filesBlock(20)] }))
    const sum = container.querySelector('.f-finish__sec-sum')?.textContent ?? ''
    expect(sum).toContain('20 个')
    expect(sum).toContain('+200')
    expect(sum).toContain('−40')
    // 20 > FILES_PREVIEW(8) → 默认收起
    const fold = container.querySelector('.f-finish__fold') as HTMLDetailsElement
    expect(fold.open).toBe(false)
    // 收起态下文件行**不在渲染树的可访问路径上**（details 收起即隐藏内容）——
    // 这条是「真的折叠了」的证据，而不是只加了一个 summary。
    expect(fold.textContent).toContain('展开全部 20 个文件')
  })

  it('少量文件（≤8）默认展开，开合文案随状态切换', () => {
    const { container } = renderCard(result({ blocks: [filesBlock(3)] }))
    const fold = container.querySelector('.f-finish__fold') as HTMLDetailsElement
    expect(fold.open).toBe(true)
    // 两段文案都在 DOM 里，靠 CSS 只显示当前正确的那一句（`display:none` 不进无障碍树）。
    // 判据是**两句都存在**：写成按条目数判断的单句会在点开后继续写「展开」或「收起」错的那半。
    expect(container.querySelector('.f-finish__fold-more')?.textContent).toContain('展开全部')
    expect(container.querySelector('.f-finish__fold-less')?.textContent).toContain('收起明细')
  })

  it('没有增删数时汇总只给条目数（不编造 +0 −0）', () => {
    const { container } = renderCard(
      result({ blocks: [{ t: 'files', items: [{ path: 'a/b.rs' }] }] }),
    )
    const sum = container.querySelector('.f-finish__sec-sum')?.textContent ?? ''
    expect(sum).toContain('1 个')
    expect(sum).not.toContain('+0')
  })

  it('note 块渲成带语气徽标 + 块级 Markdown 的卡片', () => {
    // 旧形态是 `<p>{文字}</p>`：列表的 `-` 会原样露出来、段落之间没有间距。
    // 判据取**块级元素真的出现了**（`<li>` / `<code>`），而不是「文本里含某个词」——
    // `<p>` 里也会含那些字（假绿）。
    const { container } = renderCard(
      result({
        blocks: [
          {
            t: 'note',
            tone: 'warn',
            v: '未验证项：\n\n- `cargo test` 只跑了 lib\n- 真机未测\n\n其余已覆盖。',
          },
        ],
      }),
    )
    const note = container.querySelector('.f-finish__note')
    expect(note?.className).toContain('f-finish__note--warn')
    // 语气徽标：色盲用户靠文字分辨「这是问题还是说明」
    expect(note?.querySelector('.u-badge')?.textContent).toBe('注意')
    expect(note?.querySelectorAll('.f-md li')).toHaveLength(2)
    expect(note?.querySelector('.f-md code')?.textContent).toBe('cargo test')
  })

  it('note 的 info 缺省语气用中性徽标（不冒充 ok/warn）', () => {
    const { container } = renderCard(
      result({ blocks: [{ t: 'note', v: '一条说明' }] }),
    )
    const badge = container.querySelector('.f-finish__note .u-badge')
    expect(badge?.textContent).toBe('说明')
    expect(badge?.className).toContain('u-badge--dim')
  })
})

describe('结论卡：md 块是正文，不折叠（2026-11 操作者截图报「每段一个展开完整报告」）', () => {
  /**
   * 判据：`md` 块**不得**产出任何可点开的折叠控件，且正文首屏可读。
   *
   * 为什么必须有一条：把 `<details>` 加回去之后，原来的 366 条用例**全部通过**
   * （本轮实测）——因为旧的 md 用例用了 `open: true`，收起的容器也照样能读到内容。
   * 这就是「测了内容、没测形态」的假绿：报告被切成几段各挂一个开关，
   * 而所有断言都是绿的。
   */
  it('md 块不产出 <details>/<summary>（折叠被真正删掉）', () => {
    const { container } = renderCard(
      result({ blocks: [{ t: 'md', title: '二、工具', v: '正文段落一\n\n正文段落二' }] }),
    )
    const sec = container.querySelector('.f-finish__md')
    expect(sec).toBeTruthy()
    // 这三条一起看：任何一条命中就说明折叠长回来了
    expect(container.querySelector('details')).toBeNull()
    expect(container.querySelector('summary')).toBeNull()
    expect(container.textContent).not.toContain('展开完整报告')
    expect(container.textContent).not.toContain('完整报告')
  })

  it('md 正文不靠「点开」才存在（默认就在 DOM 的可读位置）', () => {
    // 用**纯文本**（不带 markdown 标记）：本用例的判据是「有没有被折叠容器包住」
    // 与「文本能不能在 DOM 里读到」，与行内标记渲染无关。
    // 不取 `<strong>`/`<p>` 的标签形态：happy-dom 下 DOMPurify 的净化结果与真
    // Chromium 不同（旧用例已记过一次），拿它断言等于让测试环境决定成败。
    const { container } = renderCard(result({ blocks: [{ t: 'md', v: '正文第一段' }] }))
    const md = container.querySelector('.f-finish__md')
    expect(md?.textContent).toContain('正文第一段')
    // 内容不在 `details` 里：收起的 details 内容仍留在 DOM，靠这条才抓得住折叠
    expect(md?.closest('details')).toBeNull()
  })

  it('md 的 title 进的是「正文小节标题」档，不是 11px 大写标签档', () => {
    // 判据取 class：它直接决定 `.f-finish__sec-title--heading` 那条样式是否生效。
    // 用 `tag` 档渲染模型写的「三、一个关键的踩坑…」会把它压成小号大写小字。
    const { container } = renderCard(
      result({ blocks: [{ t: 'md', title: '三、一个关键的踩坑', v: 'x' }] }),
    )
    const header = container.querySelector('.f-finish__sec-title')
    expect(header?.className).toContain('f-finish__sec-title--heading')
    expect(header?.textContent).toContain('三、一个关键的踩坑')
  })

  it('md 正文不限高、不内滚（与本仓「结论卡正文不限高」的硬结论一致）', () => {
    // 折叠删掉之后最容易顺手犯的错就是「换成 max-height + overflow:auto」——
    // 那仍然是二次操作。判据在这里钉住「不许出现限高容器」。
    const { container } = renderCard(result({ blocks: [{ t: 'md', v: 'x\ny' }] }))
    expect(container.querySelector('.f-finish__md details')).toBeNull()
    // 样式层面由 `styles/feature/toolview.css` 保证；这里只确认没有内嵌的可滚容器
    expect(container.querySelector('.f-finish__md > *')?.className ?? '').not.toContain('scroll')
  })
})

describe('结论卡：接线（ToolRow → FinishCard）', () => {
  it('finish_task 的块列表经 ToolRow 渲染成结论卡', () => {
    const raw = JSON.stringify({
      ok: true,
      finished: true,
      v: 4,
      status: 'done',
      blocks: [
        { t: 'text', v: '接线用例' },
        { t: 'list', title: '做了什么', items: ['从 ToolRow 进来'] },
      ],
    })
    render(<ToolRow name="finish_task" args={{}} result={raw} running={false} />)
    expect(screen.getByText('接线用例')).toBeTruthy()
    expect(screen.getByText('从 ToolRow 进来')).toBeTruthy()
    // 关键：**不得**退化成普通工具行（那样这一整张卡都不见了）
    expect(screen.queryByText('ok')).toBeNull()
  })

  it('失败的 finish 调用仍渲染成普通工具行（让用户看见它没成功）', () => {
    const raw = JSON.stringify({ ok: false, error: 'summary 已删除：把内容写进 blocks' })
    render(<ToolRow name="finish_task" args={{}} result={raw} running={false} />)
    // 普通工具行特征：工具名 + 状态胶囊（先版是 `ok` / `fail` 英文徽标，
    // 2026-11 版式统一成中文，失败档读「失败」）
    expect(screen.getByText('finish_task')).toBeTruthy()
    expect(screen.getByText('失败')).toBeTruthy()
  })
})

/**
 * 2026-11 操作者提的五条，逐条钉住（每条都能静默失效：不报错，只是显示不对）。
 *
 * 1. 表格单元格 / `checks` 读数 / `kv` 值必须走**行内 Markdown**（此前只有 list 条目走，
 *    同一份报告里一半渲染、一半露星号）；
 * 3. `files` 的 `path:line` 可点，点开是这一行的预览窗口；
 * 4. `status` 在外层（与 `blocks` 平级），旧卡不参与渲染。
 */
describe('结论卡：五条落地项', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('表格单元格 / checks 读数 / kv 值都渲染行内 Markdown', () => {
    const { container } = renderCard(
      result({
        blocks: [
          { t: 'table', head: ['项', '读数'], rows: [['**关键**', '`42`']] },
          { t: 'checks', items: [{ label: '测试', value: '**全通过**', ok: true }] },
          { t: 'kv', items: [{ k: '耗时', v: '`1.2s`' }] },
        ],
      }),
    )
    expect(container.querySelector('td strong')?.textContent).toBe('关键')
    expect(container.querySelector('td code')?.textContent).toBe('42')
    expect(container.querySelector('.f-finish__value strong')?.textContent).toBe('全通过')
    expect(container.querySelector('.f-finish__kv-row dd code')?.textContent).toBe('1.2s')
    // 反向对照：记号不能原样露出（那正是这条要防的形态）
    expect(container.textContent).not.toContain('**关键**')
    expect(container.textContent).not.toContain('`42`')
  })

  it('status 只读外层，缺省按 outcome 回落', () => {
    const top = render(<FinishCard result={result({ blocks: [] }, { status: 'blocked' })} />)
    // 两处都写「受阻」：标题栏文本 + 右侧徽标
    expect(top.getAllByText('受阻').length).toBeGreaterThanOrEqual(1)
    top.unmount()

    const fallback = render(
      <FinishCard result={result({ blocks: [] }, { outcome: 'blocked' })} />,
    )
    expect(fallback.getAllByText('受阻').length).toBeGreaterThanOrEqual(1)
    fallback.unmount()

    render(<FinishCard result={result({ blocks: [] }, { status: 'partial' })} />)
    expect(screen.getAllByText('部分完成').length).toBeGreaterThanOrEqual(1)
  })

  it('files 的 path:line 点开预览窗口，并高亮目标行', async () => {
    const urls: string[] = []
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        urls.push(String(input))
        return new Response(
          JSON.stringify({
            ok: true,
            path: 'src/a.ts',
            line: 12,
            first: 10,
            last: 13,
            total_lines: 40,
            lines: [
              { n: 10, t: 'const a = 1' },
              { n: 12, t: 'TARGET LINE' },
              { n: 13, t: 'return a' },
            ],
            truncated: false,
            encoding: 'utf-8',
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        )
      }),
    )
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={client}>
        <FinishCard
          result={result({
            blocks: [{ t: 'files', items: [{ path: 'src/a.ts', line: 12, add: 3, del: 1 }] }],
          })}
          sessionId="s_1"
        />
      </QueryClientProvider>,
    )

    fireEvent.click(screen.getByRole('button', { name: /src\/a\.ts:12/ }))
    await waitFor(() => expect(urls.some((u) => u.includes('/api/file'))).toBe(true))
    expect(urls[0]).toContain('session_id=s_1')
    expect(urls[0]).toContain('line=12')
    await waitFor(() =>
      expect(document.querySelector('.f-peek__line--target')?.textContent).toContain('TARGET LINE'),
    )
    // 行号是后端给的绝对行号，不是数组下标（窗口从 10 起，下标从 0 起会全错位）
    expect(document.querySelector('.f-peek__n')?.textContent).toBe('10')
  })

  it('没有 sessionId 时 files 只显示纯文本，不给点不动的按钮', () => {
    const { container } = renderCard(
      result({ blocks: [{ t: 'files', items: [{ path: 'src/a.ts', line: 12 }] }] }),
    )
    expect(container.querySelector('button.f-finish__filepath')).toBeNull()
    expect(screen.getByText('src/a.ts:12')).toBeTruthy()
  })
})
