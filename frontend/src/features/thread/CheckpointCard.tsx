import { useMemo } from 'react'

import { renderMarkdown } from '@/text/markdown'
import { fmtToken } from '@/text/format'
import { Badge, Box, Button, Row } from '@/ui'
import { checkpointDomId } from '@/features/thread/insertedLanding'

import type { CheckpointInfo } from '@/features/thread/cut'

/**
 * 上下文检查点卡（`role='summary'`）：压缩把一段早期历史折成的那一条。
 *
 * # 它为什么必须有（不是「好看一点」）
 *
 * 压缩的语义是**替换**：被折叠的行不再可见（`superseded_by` 非空），对话流里
 * 换上这一条。用户点完「压缩上下文」，界面此前只有输入区一句 5 秒就消失的提示，
 * 而对话框里——那些消息凭空没了，**没有任何东西说明它们去哪了**。
 * 于是最自然的解读是「我的历史被删了」。
 *
 * 后端一直是对的：检查点行落在被折叠区间的起点（`surface_seq = MIN - 0.5`），
 * `load_history` 也一直把它当可见行返回。缺的是前端这一行渲染
 * ——`cut.ts` 把它归进「system 等其它角色：不渲染」丢掉了（实测该会话
 * 可见流第 1/56 位就是它，界面上却一条都没有）。
 *
 * # 为什么默认折叠
 *
 * 摘要动辄上万字（实测 19381 字符 / 20592 字符）。整段铺开会把「压缩之后
 * 真正发生了什么」推走几屏——而用户来这里就是要接着看那段。折叠成一行，
 * 想核对「它记住了什么」时再点开。
 *
 * # 为什么不用 `<details>` 裸写
 *
 * 与 `FinishCard` 同构（`Box` + `Badge` + 折叠加 `＋/－` 记号），
 * 让「压缩」和「结论」这两种「一段过程的收束」看起来是一家人。
 *
 * # 「原文仍在库中」必须有去处（2026-12）
 *
 * 这句话此前是一句空承诺：被折叠的行确实还在库里（`superseded_by` 非空，
 * 按设计不删除），但界面上没有任何入口能看见它们，用户的实际感受是
 * 「压缩后消息完全看不到了」。
 *
 * 形态经过一次纠正：第一版做的是「卡片下的一个展开区」（抽屉），
 * 操作者要求的是——**时间线一条不少、默认从压缩点开始读、更早的按需取回**。
 * 所以卡片上现在只有一个「加载更早的 N 条消息」键：点了之后那批行
 * **插到卡片上方**（时间顺序在卡之前），与正常历史行完全一样地渲染
 * （合并逻辑 `earlierMessages.ts::mergeEarlier`，渲染器与对话流同一份）。
 *
 * **卡片本身不持有加载态**：加载的取数与合并都在 `Thread`（那是唯一知道
 * 「哪些批次已加载」的地方）。卡片只接收 `earlier` 这一组状态 + 回调——
 * 状态放在这里会让 `RowView → 卡片 → 取数 → RowView` 成环。
 */
export function CheckpointCard({
  info,
  messageId,
  earlier,
}: {
  info: CheckpointInfo
  messageId?: number
  /**
   * 「加载更早的消息」的状态与回调。
   *
   * 缺席时整块不渲染：**没有加载能力的卡上不许出现一个按了没反应的键**
   * （本仓记过同类缺陷——提示条上的「定位」指向一个不存在的 DOM id）。
   */
  earlier?: {
    /** 后端信封声明的被折叠条数（`0` = 没给，此时不写进文案） */
    total: number
    state: EarlierState
    /** `state === 'error'` 时的人话原因 */
    error?: string
    onLoad: () => void
  }
}) {
  const html = useMemo(() => renderMarkdown(info.brief), [info.brief])
  // 三个读数都可能缺（硬裁剪路径的 token 是 0，旧库信封没有 dropped_count）：
  // 用 0 当「后端没给」，**不显示 0** —— `折叠 0 条` 是在陈述一件不实的事。
  const parts: string[] = []
  if (info.dropped > 0) parts.push(`折叠 ${info.dropped} 条`)
  if (info.before > 0 || info.after > 0) {
    parts.push(`估算 ${info.before > 0 ? fmtToken(info.before) : '?'} → ${info.after > 0 ? fmtToken(info.after) : '?'}`)
  }

  return (
    <Box
      tone="flat"
      className="f-ckpt"
      // 稳定 DOM id：这张卡落在被折叠区间的**起点**（对话流最上面），
      // 而用户盯着底部。「已折叠 N 条」提示条的「定位」靠它把卡滚进视野
      // （见 `useCheckpointLanding`）。缺了它，提示条上的按钮就是个死键。
      {...(messageId !== undefined ? { id: checkpointDomId(messageId) } : {})}
      title={
        <Row between>
          <span className="f-ckpt__head">🗜 上下文检查点{parts.length ? ` · ${parts.join(' · ')}` : ''}</span>
          <Badge tone="dim">早期消息已折叠</Badge>
        </Row>
      }
    >
      {earlier ? (
        <EarlierAction total={earlier.total} state={earlier.state} error={earlier.error} onLoad={earlier.onLoad} />
      ) : null}
      {info.brief ? (
        <details className="f-ckpt__fold">
          <summary>摘要正文（这次压缩记下的内容）</summary>
          <div className="f-ckpt__body f-md" dangerouslySetInnerHTML={{ __html: html }} />
        </details>
      ) : (
        // 解析不出正文时**不装作有**：写清「这一条没有正文」，并指出原文仍在库里。
        // 空卡 + 「已折叠」徽标会让人以为摘要生成失败了。
        <p className="f-ckpt__empty">这条检查点没有可显示的摘要正文（原文可在上方「加载更早的消息」取回）。</p>
      )}
    </Box>
  )
}

/** 「加载更早的消息」的五种状态（`Thread` 算出来，卡片只负责画）。 */
export type EarlierState = 'idle' | 'loading' | 'done' | 'empty' | 'error'

/**
 * 「加载更早的消息」那一行：一个键 + 一句状态。
 *
 * 为什么文案是「加载更早的消息」而不是「查看被折叠的原文」：后者暗示这是
 * 一个**独立查询的东西**（抽屉），而这批行本来就在这条时间线上，只是默认没读
 * （操作者原话：「所有消息都在里面 但是按需求读取 … 只有用户需要查看 1-200 才进行加载」）。
 */
function EarlierAction({
  total,
  state,
  error,
  onLoad,
}: {
  total: number
  state: EarlierState
  error?: string
  onLoad: () => void
}) {
  const count = total > 0 ? `${total} 条` : '更早的'
  return (
    <div className="f-ckpt__actions">
      {state === 'idle' ? (
        <>
          <Button size="sm" tone="ghost" onClick={onLoad}>
            加载更早的 {count}消息
          </Button>
          <span className="f-ckpt__hint">默认只读这个压缩点之后；更早的原文仍在库中，需要时再取</span>
        </>
      ) : state === 'loading' ? (
        <Button size="sm" tone="ghost" disabled>
          读取中…
        </Button>
      ) : state === 'done' ? (
        <span className="f-ckpt__state">↑ 更早的 {count}原文已加载（在卡片上方）</span>
      ) : state === 'empty' ? (
        // 查不到就**如实说**：硬裁剪降级只标 `superseded_by` 不写正文，
        // 「从这里重发」会把那段真删掉。空着不显示＝用户以为按钮坏了。
        <span className="f-ckpt__state">
          库里查不到被这条检查点折叠的消息{total > 0 ? `（信封记着 ${total} 条）` : ''}，可能已在「从这里重发」时被截断删除
        </span>
      ) : (
        <>
          <span className="f-ckpt__state f-ckpt__state--err">读取更早的消息失败：{error ?? '未知错误'}</span>
          <Button size="sm" tone="ghost" onClick={onLoad}>
            重试
          </Button>
        </>
      )}
    </div>
  )
}
