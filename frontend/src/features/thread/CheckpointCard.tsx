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
 * 「压缩后消息完全看不到了」。现在卡片上有一个「查看被折叠的原文」键，
 * 展开区由 `RowView` 挂载 `FoldedRange`（按需拉全量历史，按
 * `superseded_by === 本条 id` 过滤）。**卡片本身不持有展开态**：
 * 展开后要渲染的是同一批历史行，那需要 `RowView` 递归下去，
 * 状态放在这里会让 `RowView → 卡片 → 展开区 → RowView` 成环。
 */
export function CheckpointCard({
  info,
  messageId,
  foldedOpen = false,
  onToggleFolded,
}: {
  info: CheckpointInfo
  messageId?: number
  /** 展开区当前是否打开（由 `RowView` 持有，见 `CheckpointSection`） */
  foldedOpen?: boolean
  /**
   * 切换「被折叠的原文」展开区。
   *
   * 缺席时不渲染按钮：**没有展开能力的卡上不许出现一个按了没反应的键**
   * （本仓记过同类缺陷——提示条上的「定位」指向一个不存在的 DOM id）。
   */
  onToggleFolded?: () => void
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
      {onToggleFolded ? (
        <div className="f-ckpt__actions">
          <Button size="sm" tone="ghost" onClick={onToggleFolded}>
            {foldedOpen
              ? '收起被折叠的原文'
              : `查看被折叠的原文${info.dropped > 0 ? `（${info.dropped} 条）` : ''}`}
          </Button>
          <span className="f-ckpt__hint">
            被折叠的行不在下方列表里，但仍在库中——点这里按原样展开
          </span>
        </div>
      ) : null}
      {info.brief ? (
        <details className="f-ckpt__fold">
          <summary>摘要正文（这次压缩记下的内容）</summary>
          <div className="f-ckpt__body f-md" dangerouslySetInnerHTML={{ __html: html }} />
        </details>
      ) : (
        // 解析不出正文时**不装作有**：写清「这一条没有正文」，并指出原文仍在库里。
        // 空卡 + 「已折叠」徽标会让人以为摘要生成失败了。
        <p className="f-ckpt__empty">这条检查点没有可显示的摘要正文（原文可在卡上「查看被折叠的原文」展开）。</p>
      )}
    </Box>
  )
}
