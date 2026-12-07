import { Fragment, useEffect, useState, type ReactNode } from 'react'

import { ToolHead } from '@/features/thread/toolview/ToolCard'
import {
  collapseDecision,
  summarizeRun,
  READ_ONLY_COLLAPSE_MIN,
  type ToolProbe,
} from '@/features/thread/toolGroup'

/**
 * 只读调用折叠组：**一行摘要 + 点开逐条**。
 *
 * ## 它解决什么
 *
 * 一次任务里连着十几条「读文件 / 列目录 / 搜代码」，每条占一行；用户扫这一列要找的
 * 是「改了哪个文件、跑了什么命令」，而一屏里全是读过程。同类产品（cline）的做法是
 * 把这类低风险只读调用折成一行摘要，本组件是它的落地。
 *
 * ## 判据不在这个文件里
 *
 * 哪些展示器算只读（`READ_ONLY_VIEWS`）、多少条起折（`READ_ONLY_COLLAPSE_MIN`）、
 * 什么情况**不许**折（有失败、还在跑、没锁存）全部住 `toolGroup.ts`，是纯函数、有单测。
 * 这里只做三件渲染层的事：持有锁存与人工展开的状态、画折叠行、决定子行渲不渲染。
 *
 * ## 三条形态约束
 *
 * 1. **折叠行是五列栅格那一条**（复用 `ToolHead`），不是另造一行：列宽与手机端回落
 *    只有一份实现，否则组头与工具行的读数竖线会对不齐而没有任何用例会红。
 * 2. **失败绝不折叠**（`collapseDecision` 第一条）：有失败就逐条铺开，折叠行的胶囊
 *    只负责说「失败 N」——不能把「哪个文件读失败了」藏进一次点击。
 * 3. **锁存**：一旦折过就锁住。否则一个长只读链每来一条新调用就「跑完折叠 → 下一条
 *    弹开 → 跑完再折」，屏幕上来回跳。锁存状态住组件本地（不跨会话、不落库），
 *    切会话时随组件卸载归零（与 `ToolCard` 的展开态同一口径）。
 *
 * ## 刷新前后必须一样
 *
 * 历史行与 live 块都调用本组件（`Thread.tsx` 两处），投影函数由调用点给：折叠只看
 * `view` / 条数 / 成败，与「是历史还是流式」无关，因此 F5 之后折出同一行摘要。
 */
export function ReadOnlyRun<T extends ToolProbe>({
  items,
  keyOf,
  probe,
  renderItem,
}: {
  items: T[]
  /** 稳定 key（组内第一条的 key：组头随首条存续，中途增条不改身份）。 */
  keyOf: (t: T) => string
  /**
   * 投影成折叠判据需要的最小事实集。
   *
   * 两条渲染路径给的字段不同（历史行**没有** `running` 字段，只能由「有没有结果」
   * 推；live 块有 `status`），所以投影写在调用点，本组件不依赖任何一边的类型。
   */
  probe?: (t: T) => ToolProbe
  renderItem: (t: T) => ReactNode
}) {
  const [latched, setLatched] = useState(false)
  /**
   * 人工干预：`auto` 交给 `collapseDecision`，`open`/`closed` 是用户点过之后的意志。
   *
   * 为什么需要三态：规则 1（有失败不折）会**压过**锁存，用户如果要求折起来，那之后
   * 又冒出失败，规则会把组弹开——那不是用户点的结果。三态让「用户说了算」只在
   * 他自己动过之后生效，而不是把两条规则揉成一个 if。
   */
  const [choice, setChoice] = useState<'auto' | 'open' | 'closed'>('auto')

  const summary = summarizeRun(items.map((t) => (probe ? probe(t) : t)))
  const decision = collapseDecision(summary, latched)
  useEffect(() => {
    if (decision === 'collapsed') setLatched(true)
  }, [decision])

  // 条数不够就是普通工具行：不给折叠头（折 1–3 条只让人多点一次，没有收益）。
  if (summary.total < READ_ONLY_COLLAPSE_MIN) {
    return <>{items.map((t) => <Fragment key={keyOf(t)}>{renderItem(t)}</Fragment>)}</>
  }

  const collapsed = choice === 'closed' ? true : choice === 'open' ? false : decision === 'collapsed'
  // 三档胶囊：失败 / 进行中 / **已中断**，剩下才是 ok。
  // 「已中断」派给 `run` 的配色（它不是成功，也不是失败），而文案必须自己说出来——
  // 否则用户读到的是「ok」，而实际上那几条调用根本没有结果（2026-12 审查 P2）。
  const tone = summary.failed > 0 ? 'fail' : summary.running ? 'run' : summary.interrupted > 0 ? 'run' : 'ok'
  const label =
    summary.failed > 0
      ? `失败 ${summary.failed}`
      : summary.running
        ? '进行中'
        : summary.interrupted > 0
          ? `已中断 ${summary.interrupted}`
          : 'ok'

  return (
    <ToolHead
      group
      open={!collapsed}
      onToggle={() => setChoice(collapsed ? 'open' : 'closed')}
      // 失败要亮左侧语义条（3 档）；否则 0 档（与普通工具行同一条灰）。
      sev={summary.failed > 0 ? 3 : 0}
      tone={tone}
      title={
        // 与工具行同一约定：整行是按钮，title 说清动作与内容。
        // 摘要文案可能被省略号截断，所以完整摘要必须在这里也有一份。
        `${collapsed ? '展开' : '折叠'} · 只读 ${summary.total} 项 · ${summary.text}`
      }
      verb={
        <>
          <span className="f-tool__glyph" aria-hidden="true">
            ▤
          </span>
          <span className="f-tool__verb-text">只读</span>
        </>
      }
      target={
        <span className="f-tool__target" title={summary.text}>
          <span className="f-tool__file">{summary.text}</span>
        </span>
      }
      meter={
        <>
          {/* 与 `ToolCard` 同一套两格槽位：这一格是**规模**（条数），
              成败不进读数格（它只属于胶囊）。第二格为空占位，列宽不随内容跳。 */}
          <span className="f-tool__stat">{summary.total} 项</span>
          <span className="f-tool__stat" />
        </>
      }
      state={<span className={`f-tool__pill f-tool__pill--${tone}`}>{label}</span>}
    >
      {/*
        子行直接铺进展开体，**不再包一层 div**：`styles/feature/thread.css` 里
        `.f-tool--group > .f-tool__body > .f-tool` 的分隔线与缩进按「子行是展开体的
        直接子元素」写；多包一层会让那些规则静默失效（不报错，只是展开后没有分隔线）。
        `Fragment` 只承载 key，不产生元素 —— 展开体里留给子行的仍是它们自己。
      */}
      {collapsed ? null : items.map((t) => <Fragment key={keyOf(t)}>{renderItem(t)}</Fragment>)}
    </ToolHead>
  )
}
