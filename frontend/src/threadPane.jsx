// 会话线程区：消息流 + 状态标记 + 撤销条 + 目标条 + 压缩说明 + 待执行队列。
//
// 为什么从 App.jsx 抽出（自 App 抽出，DOM 与文案逐字保持）：这一整段都是「当前会话
// 现在长什么样」的**展示**——历史消息与本轮实时 blocks 的接续、只读/工作区缺失标记、
// 上一条任务的撤销入口、目标条、压缩说明、待执行队列。它不持有状态，也不参与
// 「一个任务怎么跑」的状态机，只是把宿主的状态画出来；抽出后主界面从 3700 行降到
// 3400 行左右，且这一块的回归面收敛为「props 是否齐」。
//
// 唯一搬进来的是 `isInjectedUserMessage`：它只在「本轮用户输入在哪」这一处判据里用
// （见下方注释），跟着用法一起搬才不会出现两处实现。

import React from 'react'
import { MessageView, BlockRenderer, parseContextNotice } from './messages.jsx'
import { classifyLiveTextBlocks } from './messageDecorate.js'
import { WorkChip } from './settingsCards.jsx'
import { GoalSection } from './goalCard.jsx'
import { isUndoForSession, undoSummaryText } from './runChanges.js'
import { isCompactNoteForSession, compactNoteText } from './compactContext.js'
import { isQueueForSession } from './queueState.js'
import { messagesPaneKey } from './sessionScope.js'
import { wsMissingNote } from './toolsCatalog.js'

/// 是否为服务端注入的「非用户主动输入」的 user 消息（⟦ctx⟧ 工作区上下文）。
/// 这类消息在 messages 中 role 也是 "user"，定位「本轮用户输入」时必须跳过它们。
function isInjectedUserMessage(m) {
  if (!m || m.role !== 'user') return false
  return parseContextNotice(m.content) != null
}

export function ThreadPane({
  current, busy, messages, decorated, blocks, bottomRef,
  phaseActive, activeEmpty, planActive, wsMissing,
  undoInfo, undoOpen, setUndoOpen, setUndoInfo, undoNote, handleUndoChanges,
  goalCtl, compact, setCompact,
  queue, queueEdit, setQueueEdit, saveQueueEdit, beginQueueEdit, handleUnqueue,
}) {
  return (
    <>

  <div className="messages" key={messagesPaneKey(current?.id)}>
    <div className="messages-inner">
      {busy && blocks.length > 0 ? (() => {
        // 只保留到「本轮用户输入」为止的历史，其后由 blocks（本轮实时渲染）接续。
        // 关键：必须跳过服务端注入的 ⟦ctx⟧ / ⟦mode:…⟧ 等 user 角色的通知消息，
        // 否则「最后一条 user」会落在通知上，导致真正的用户输入被截断在视图之外（任务结束后才出现）。
        // 同样跳过「本轮中途插入」的消息（mid_turn）：它属于**本轮之后**的上下文，
        // 若被当成 lastUser，插入的气泡会出现在本轮输出之前，看起来像是它的结果。
        let lastUser = -1
        for (let i = messages.length - 1; i >= 0; i--) {
          const m = messages[i]
          if (m.role === 'user' && !isInjectedUserMessage(m) && !m.mid_turn) { lastUser = i; break }
        }
        let end = lastUser >= 0 ? lastUser + 1 : messages.length
        // 顺带带上紧随本轮用户输入之后、首条 assistant/tool 之前注入的通知消息（保持卡片可见）
        while (end < messages.length) {
          const m = messages[end]
          if (m.role === 'user' && isInjectedUserMessage(m)) { end++; continue }
          break
        }
        // 直接用 `decorated`（= decorateMessages(messages) 的缓存结果）切片，
        // 不再重新跑一次 decorateMessages，去掉每次重渲染的重复解析。
        // 本轮中途插入的消息：按 insertAnchor（插入时刻已产生的 block 数）钉在对应
        // block 之后渲染 —— 这样它像普通历史消息一样落位在对话流里，本轮其后新产生的
        // block 接在它下面，不再一直挂在底部。anchor 缺失（旧记录/恢复重放）回退到末尾。
        const mids = messages.filter((m) => m.mid_turn)
        // 锚点有效区间 [0, blocks.length]：超界（恢复重放后 block 变少）或无锚点的
        // 消息归入 tail 兜底渲染，避免因 clamp 导致重复或丢失。
        const anchorValid = (m) => typeof m.insertAnchor === 'number'
          && m.insertAnchor >= 0 && m.insertAnchor <= blocks.length
        const midsAfter = (n) => mids.filter((m) => anchorValid(m) && m.insertAnchor === n)
        const midsTail = mids.filter((m) => !anchorValid(m))
        const renderMid = (m) => <MessageView key={m.id} msg={m} />
        // 文本块分类（echo/process/body/none）整批只算一遍：逐块调单块版会让每个块
        // 都全量重扫整批 blocks（流式每帧 O(n²)~O(n³)，长会话卡顿）。
        const textKinds = classifyLiveTextBlocks(blocks)
        return <>
          {decorated.slice(0, end).map((m) => <MessageView key={m.id} msg={m} />)}
          {midsAfter(0).map(renderMid)}
          {blocks.map((block, i) => (
            <React.Fragment key={block.id}>
              <BlockRenderer block={block} blocks={blocks} textKind={textKinds[i]} />
              {midsAfter(i + 1).map(renderMid)}
            </React.Fragment>
          ))}
          {/* 无法定位锚点的插入消息：兜底排在实时 blocks 之后 */}
          {midsTail.map(renderMid)}
        </>
      })() : decorated.map((m) => (
        <MessageView key={m.id} msg={m} />
      ))}
      {messages.length === 0 && blocks.length === 0 && <div className="empty">开始你的第一个任务 →</div>}
      <div ref={bottomRef} />
    </div>

  </div>
  {/* 底部固定阶段状态条：仅当活跃气泡为空时显示（有文字流出自动隐去） */}
  <WorkChip phase={phaseActive} visible={activeEmpty} />
  {/* 只读回合的常驻标记：与 WorkChip 不同，它在整段回合里都在（文字流出后仍需
      让人确认「这一条不会改我的文件」）。来源是 run.mode，不是输入框开关。 */}
  {planActive && (
    <div className="plan-flag">🔒 只读回退 — 本任务只查证、给方案，不写文件也不执行命令</div>
  )}
  {/* 工作区目录已不存在：这条比只读标记更基础——它解释**为什么**只读，
      并且是会话级事实（不随回合开始/结束变化），所以放在只读标记之外单独常驻。
      单独说一句「只读」不够：用户会去设置里找那个开关，而这件事他关不掉。 */}
  {wsMissing && (
    <div className="ws-missing-flag" title={current?.cwd}>
      <span className="wm-ico">🗂</span>
      <span>{wsMissingNote(current.cwd)}</span>
    </div>
  )}
  {/* 上一条任务的文件改动 → 撤销入口。只有后端确认「有可恢复项」时才出现，
      并且只属于刚刚那一条 run（切会话 / 开新回合即清空）。 */}
  {isUndoForSession(undoInfo, current?.id) && !busy && (
    <div className="undo-bar">
      <div className="ub-row">
        <span className="ub-text">
          {undoSummaryText(undoInfo)}
        </span>
        <button
          type="button"
          className="ub-toggle"
          onClick={() => setUndoOpen((v) => !v)}
        >
          {undoOpen ? '收起' : '查看文件'}
        </button>
        <button type="button" className="ub-btn" onClick={() => handleUndoChanges()}>
          ↩ 撤销改动
        </button>
        {/* 有文件此后又被改过时，必须给一条「不吃掉那些改动」的出路；
            只报后果而不给选项，等于把人逼回「要么全撤、要么手工拷」。 */}
        {undoInfo.drifted > 0 && undoInfo.unchanged > 0 && (
          <button
            type="button"
            className="ub-btn alt"
            title={`只撤销这 ${undoInfo.unchanged} 个此后没被人改过的文件，另外 ${undoInfo.drifted} 个原样保留`}
            onClick={() => handleUndoChanges(true)}
          >
            ↩ 只撤未变的 {undoInfo.unchanged} 个
          </button>
        )}
        <button
          type="button"
          className="ub-dismiss"
          title="留着改动，关闭这条提示"
          onClick={() => setUndoInfo(null)}
        >
          ✕
        </button>
      </div>
      {/* 点撤销=覆盖磁盘，所以清单必须在**按下之前**就能看到，而不是事后解释。 */}
      {undoOpen && (
        <ul className="ub-files">
          {undoInfo.files.map((f) => (
            <li key={f.path} className={f.recoverable ? '' : 'skip'} title={f.path}>
              <span className="uf-name">{f.name || f.path}</span>
              {!!f.dir && <span className="uf-dir">{f.dir}</span>}
              {/* 三态各有说法：`被改过` 是必须按下之前就看到的后果，`未变` 说明撤销
                  对它无效（空操作），而 null（后端判不了/没镜像）什么都不标——不猜。 */}
              {f.willChange === true && (
                <span className="uf-drift" title="任务之后这个文件又被改过，撤销会覆盖掉那些改动">被改过</span>
              )}
              {f.willChange === false && (
                <span className="uf-same" title="当前内容与任务开始前一致，撤销对它是什么都不会做的事">未变</span>
              )}
              <span className="uf-kind">{f.label}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  )}
  {undoNote && !busy && (
    <div className="undo-note">{undoNote}</div>
  )}
  {/* 长期目标：目标条 + 开启面板的装配在 `goalCard.jsx::GoalSection`（归属判据、
      忙态与面板开关三者的咬合关系只有一处实现，不在 App 里再拼一遍）。 */}
  <GoalSection
    currentId={current?.id}
    goal={goalCtl.goal}
    goalOwner={goalCtl.owner}
    panelOpen={goalCtl.panelOpen}
    busy={busy}
    starting={goalCtl.starting}
    stopping={goalCtl.stopping}
    error={goalCtl.error}
    onStart={goalCtl.start}
    onStop={goalCtl.stop}
    onCancel={() => { goalCtl.setPanelOpen(false); goalCtl.setError('') }}
  />
  {/* 上下文压缩的一行说明：折叠了几条 / 为什么没压成 / 为什么失败。
      **不按 busy 隐藏**（与撤销说明相反）：压缩是会话级的一次性事实，
      新任务开始不会让它变成假话——上下文确实已经变小了；而失败原因更该一直
      留到用户看见为止（他得据此判断「是有任务在跑」还是「模型没配好」）。
      文字走 `compactNoteText`：失败信息住在 `error` 字段里，只读 `note`
      就会让失败变成静默失败（点完按钮界面毫无反应，只有 title 里有原因）。
      可点掉。归属仍按会话判定，不跨会话残留。 */}
  {isCompactNoteForSession(compact, current?.id) && (
    <div
      className={`undo-note compact-note ${compact.error ? 'is-error' : ''}`}
      title="点击关闭这条说明"
      onClick={() => setCompact((st) => ({ ...st, note: '', error: '' }))}
    >
      {compactNoteText(compact)}
    </div>
  )}
  {/* 待执行队列：当前任务完成后自动依次执行（FIFO）。可撤销尚未开始的任务。
      **只在它自己那条会话里显示**：队列是会话级的，而拉取是异步的，旧会话的响应
      可能晚于切会话那一刻到达（切换时清空发生在请求之前，挡不住）。归属判据由渲染处
      自己验，与撤销条（isUndoForSession）同一手法。 */}
  {isQueueForSession(queue, current?.id) && queue.items.length > 0 && (
    <div className="queue-bar">
      <span className="qb-label">待执行 {queue.items.length}</span>
      <div className="qb-list">
        {queue.items.map((q, i) => (
          <div className="qb-item" key={q.id}>
            <span className="qb-idx">{i + 1}</span>
            {q.mode === 'plan' && (
              <span className="qb-mode" title="该任务以只读模式执行：只查不改">只读</span>
            )}
            {queueEdit?.id === q.id ? (
              /* 行内编辑：Enter 保存 · Shift+Enter 换行 · Esc 取消。
                 用 textarea 而不是 input —— 任务正文常常是多行的（列表、代码片段），
                 单行框会把换行悄悄吃掉，而换行对模型是有意义的。
                 编辑期间不渲染 ✎/✕：同一行里三个按钮在手机上必然点错。 */
              <>
                <textarea
                  className="qb-edit"
                  autoFocus
                  rows={2}
                  value={queueEdit.text}
                  placeholder="修改这条待执行任务（Enter 保存 · Shift+Enter 换行）"
                  onChange={(e) => setQueueEdit({ id: q.id, text: e.target.value })}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); saveQueueEdit() }
                    else if (e.key === 'Escape') { e.preventDefault(); setQueueEdit(null) }
                  }}
                />
                <button type="button" className="qb-act edit" title="保存修改（Enter）"
                  aria-label="保存待执行任务的修改"
                  disabled={!queueEdit.text.trim()} onClick={saveQueueEdit}>✓</button>
                <button type="button" className="qb-act" title="取消修改（Esc）"
                  aria-label="取消修改待执行任务"
                  onClick={() => setQueueEdit(null)}>✕</button>
              </>
            ) : (
              <>
                <span className="qb-text" title={q.content}>{q.content}</span>
                <button type="button" className="qb-act edit" title="修改这条待执行任务的内容"
                  aria-label="修改待执行任务" onClick={() => beginQueueEdit(q)}>✎</button>
                <button type="button" className="qb-act del" title="撤销该任务"
                  aria-label="撤销待执行任务" onClick={() => handleUnqueue(q.id)}>✕</button>
              </>
            )}
          </div>
        ))}
      </div>
    </div>
  )}

    </>
  )
}
