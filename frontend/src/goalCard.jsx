// 长期目标（goal）卡片：会话线程区的目标条 + 修改目标对话框。
//
// 数据来自 `GET /api/sessions/:id/goal`（会话最近一条目标，任意状态）。
// 卡片的判据全部来自 `goalCard.js`（纯函数、有单测）——本组件只做装配与事件绑定。
//
// 开启入口**不在这里**：目标由输入框的 `/goal` 斜杠命令开启（Goal 输入模式见
// composer.jsx），不再使用内联面板。

import React, { useEffect, useRef, useState } from 'react'
import { Markdown } from './markdown.jsx'
import { unwrapCodeFence, isTruncatedHtml } from './finishCard.js'
import {
  GOAL_STATUS, GOAL_EDIT_LIMIT, isGoalActive, isGoalDrafting, isGoalResumable, goalHeading,
  goalProgressText, goalBudgetText, goalTitle, goalStopReason,
} from './goalCard.js'
import { goalRetryLine, isGoalWaitingRetry } from './retryStatus.js'
import { IcoChevron, IcoEdit, IcoGoal, IcoPause, IcoPlay, IcoTrash } from './icons.jsx'

/// 目标区：目标条 + 修改对话框的**唯一装配处**。
///
/// 为什么合成一个组件：两者都只属于「当前会话」，且装配规则互相咬合——目标条按
/// `owner === currentId` 归属显示，编辑对话框只能由本会话目标条上的按钮唤起。
/// 分开写在 App 的 JSX 里时，改一处很容易漏掉另一处（漏掉归属判据就会跨会话残留）。
export function GoalSection({
  currentId, goal, goalOwner, busy, stopping, resuming,
  onPause, onResume, onEdit, onRemove, goalRetryMax,
}) {
  // 正在编辑的目标（点「修改目标」时挂上该 goal；关闭/成功后置空）。
  const [editing, setEditing] = useState(null)
  if (!currentId) return null
  return (
    <>
      {goalOwner === currentId && goal && (
        <GoalBar
          goal={goal}
          busy={busy}
          stopping={stopping}
          resuming={resuming}
          onPause={onPause}
          onResume={onResume}
          onEdit={setEditing}
          onRemove={onRemove}
          goalRetryMax={goalRetryMax}
        />
      )}
      {editing && (
        <GoalEditDialog
          goal={editing}
          onClose={() => setEditing(null)}
          onConfirm={async (text) => {
            const ok = await onEdit(editing, text)
            if (ok) setEditing(null)
          }}
        />
      )}
    </>
  )
}

/// 目标条（Trae 样式）：
/// 收起态一行：靶心 +「进行中的目标」+ 目标摘要（单行省略）+ 编辑/停止/删除/展开；
/// 展开态：首行不变（摘要让位给正文区），下方显示目标全文、完成标准、轮次/活性、
/// 失败原因或最终报告。
///
/// 为什么单独成卡而不是塞进消息流：目标是**会话级**的持续状态，而消息流是**逐轮**的。
/// 把它放进消息流会让「当前目标是什么、跑到第几轮」随滚动消失；放在输入区之上、
/// 消息区之下才始终可见。
///
/// `busy` = 本会话此刻有在跑的 run（后端一个会话同时只跑一个）。目标轮就是普通 run，
/// 所以「目标进行中 + busy」= 本轮真的在跑；这不是装饰——目标可以跑几十轮、每轮几分钟，
/// 用户需要一眼看出「它活着」而不是「界面卡住了」。
export function GoalBar({ goal, busy, onPause, stopping, resuming, onResume, onEdit, onRemove, goalRetryMax }) {
  const [expanded, setExpanded] = useState(false)     // 展开正文（目标全文/进度/报告）
  const [confirmDel, setConfirmDel] = useState(false) // 删除两段式确认（活跃目标会被停止）
  const confirmTimer = useRef(null)
  // 每秒一个 tick 只为倒计时（照 `toolCards.jsx` 的计时器手法）：
  // 倒计时是**时间**驱动的，没有任何事件会通知「又过了一秒」，不自己推就永远是初值。
  const [nowMs, setNowMs] = useState(() => Date.now())
  const waitingRetry = isGoalWaitingRetry(goal)
  useEffect(() => {
    if (!waitingRetry) return undefined
    const t = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(t)
  }, [waitingRetry])
  useEffect(() => () => clearTimeout(confirmTimer.current), [])
  if (!goal) return null
  const active = isGoalActive(goal)
  // 草稿阶段：目标描述会被审批后的草稿覆盖，因此**不给修改入口**（后端也会 409）。
  const drafting = isGoalDrafting(goal)
  // 可恢复 = 未达成终态（判据在 goalCard.js，唯一来源；不在 JSX 里写状态字面量）。
  const resumable = isGoalResumable(goal)
  const heading = goalHeading(goal.status)
  const progress = goalProgressText(goal)
  const budget = goalBudgetText(goal)
  const reason = goalStopReason(goal)
  const report = typeof goal.report === 'string' ? goal.report : ''
  const title = goalTitle(goal)
  // 展开区的正文：`objective`（草稿批准后的执行指令）。缺它时回落标题。
  const objective = typeof goal.objective === 'string' ? goal.objective.trim() : ''
  const fullText = objective || title
  // blocked 与 completed 都有模型提交的报告（受阻报告含已尝试办法），都应能展开看。
  const hasReport = goal.status === GOAL_STATUS.completed || goal.status === GOAL_STATUS.blocked
  // 轮级重试的倒计时：数据全部来自后端的 `retry_attempt` / `next_retry_at`，
  // 前端不自己推阶梯（那一份只能是副本，必漂移）。
  const retry = waitingRetry ? goalRetryLine(goal, nowMs, goalRetryMax) : null

  /// 删除是破坏性操作（活跃目标还会被直接停止），用「再点一次确认」代替误触：
  /// 首次点按进入红色确认态，3 秒不操作自动复位。
  function handleDelete() {
    if (!confirmDel) {
      setConfirmDel(true)
      clearTimeout(confirmTimer.current)
      confirmTimer.current = setTimeout(() => setConfirmDel(false), 3000)
      return
    }
    clearTimeout(confirmTimer.current)
    setConfirmDel(false)
    onRemove?.(goal)
  }

  return (
    <div className={`goal-bar status-${goal.status}`}>
      <div className="gb-head">
        <span className="gb-ico" title="长期目标"><IcoGoal size={15} /></span>
        <span className="gb-name">{heading}</span>
        {/* 收起时活性用小点表达（省地方）；展开后在正文区显示完整「本轮进行中」。 */}
        {active && busy && !expanded && (
          <span className="gb-live gb-live-dot" title="后端正在跑本轮；本轮结束后会自动开下一轮">
            <span className="spinner" />
          </span>
        )}
        {!expanded && (
          <span className="gb-sum" title={title}>{title}</span>
        )}
        {/* 收起态也要能看到重试：把目标条收起来是常态，而「在等重试」正是用户最需要
            知道的时刻（否则他只会看到任务停了、以为卡死）。 */}
        {!expanded && retry && (
          <span className={`gb-retry ${retry.overdue ? 'overdue' : ''}`} title="失败后按阶梯排期，到点自动重开一轮（不占轮数）">
            {retry.text}
          </span>
        )}
        <span className="spacer" />
        <div className="gb-actions">
          {active && !drafting && onEdit && (
            <button
              type="button"
              className="gb-icon-btn"
              title="修改目标"
              onClick={() => onEdit(goal)}
            >
              <IcoEdit size={15} />
            </button>
          )}
          {active && onPause && (
            <button
              type="button"
              className="gb-icon-btn"
              title="暂停目标：取消当前轮，轮次与用量保留，随时可继续"
              disabled={stopping}
              onClick={() => onPause(goal)}
            >
              <IcoPause size={15} />
            </button>
          )}
          {resumable && onResume && (
            <button
              type="button"
              className="gb-icon-btn resume"
              // 两条恢复分支的口径**不同**：paused 是原地续跑（轮次与用量保留），
              // 其余终态是新周期（重算）。按钮文案必须跟着状态走，否则用户会以为
              // 「暂停后继续」会把进度清零而不敢点，或以为「失败后恢复」能接着上一轮。
              title={goal.status === GOAL_STATUS.paused
                ? '继续目标：从被中断的那一轮接着跑（轮次与用量保留，历史消息保留）'
                : '恢复目标：以同一目标开新一轮（轮数与用量重新计算，历史消息保留）'}
              disabled={resuming}
              onClick={() => onResume(goal)}
            >
              <IcoPlay size={15} />
            </button>
          )}
          <button
            type="button"
            className={`gb-icon-btn delete ${confirmDel ? 'confirm' : ''}`}
            title={confirmDel
              ? (active ? '再点一次确认删除（目标会被停止且记录不可恢复）' : '再点一次确认删除')
              : '删除目标'}
            onClick={handleDelete}
          >
            <IcoTrash size={15} />
          </button>
          <button
            type="button"
            className={`gb-icon-btn expand ${expanded ? 'on' : ''}`}
            title={expanded ? '收起' : '展开详情'}
            onClick={() => setExpanded((v) => !v)}
          >
            <IcoChevron size={15} />
          </button>
        </div>
      </div>
      {expanded && (
        <div className="gb-body">
          {/* 展开区显示**执行用的那份描述**（`objective`）：标题处是用户原话，
              这里才是草稿批准后模型真正照做的那份指令。两者相同时（未走草稿 / 旧记录）
              只渲染一次，避免同一句话重复两遍。 */}
          <div className="gb-objective">{fullText}</div>
          <div className="gb-meta">
            {progress && <span className="gb-progress">{progress}</span>}
            {budget && <span className="gb-budget" title="本目标已消耗/预算 tokens（两轮之间计量）">{budget}</span>}
            {retry && (
              <span className={`gb-retry ${retry.overdue ? 'overdue' : ''}`} title="失败后按阶梯排期，到点自动重开一轮（不占轮数）">
                {retry.text}
              </span>
            )}
            {active && busy && (
              <span className="gb-live" title="后端正在跑本轮；本轮结束后会自动开下一轮">
                <span className="spinner" />{drafting ? '草稿轮进行中' : '本轮进行中'}
              </span>
            )}
          </div>
          {reason && <div className="gb-reason">{reason}</div>}
          {hasReport && report && (
            <GoalReport report={report} />
          )}
        </div>
      )}
    </div>
  )
}

/// 目标报告正文：与 finish_task 的结论卡同一套 HTML 渲染与截断提示。
/// （格式契约同源，见后端 `goal::report_format_contract`。）
///
/// 这里**没有**后端给的 `truncated` 标记：`goal.report` 是落库后的正文
/// （`goal::execute_finish` 存的是已截断的 `report.text`），截断与否的原始读数
/// 没有随它一起存。因此本组件只能报告「标签未闭合」这一可观测事实，
/// **不得**把它说成「超过后端长度上限」——那是另一件事，且需要后端标记才能判定。
function GoalReport({ report }) {
  const body = unwrapCodeFence(report || '')
  if (!body.trim()) return null
  const unbalanced = isTruncatedHtml(body)
  return (
    <div className="gb-report">
      {unbalanced && (
        <div className="fcon-note fcon-warn">
          正文末尾有未闭合的 HTML 标签（模型少写了结束标签），<strong>内容未丢失</strong>——浏览器已自动补全，下方即全文。
        </div>
      )}
      <Markdown text={body} styleGuard />
    </div>
  )
}

/// 「修改目标」对话框：只改目标描述（完成标准在开启时已确定，这里不动）。
///
/// 为什么用模态而不是内联输入：目标条常驻在输入区上方，就地编辑会和待发送输入框
/// 抢焦点；模态给出明确的「确认 / 取消」边界，与截图里的交互一致。
/// Esc 取消 · Ctrl(Cmd)+Enter 确认（与常见模态一致）。
export function GoalEditDialog({ goal, onClose, onConfirm }) {
  const [text, setText] = useState(() => goalTitle(goal) === '（未命名目标）' ? '' : goal.objective || '')
  const [saving, setSaving] = useState(false)
  const len = text.trim().length
  const overLimit = len > GOAL_EDIT_LIMIT
  const canSave = len > 0 && !overLimit && !saving

  async function confirm() {
    if (!canSave) return
    setSaving(true)
    try {
      await onConfirm(text)
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="modal-mask" onClick={onClose}>
      <div className="modal goal-edit-modal" onClick={(e) => e.stopPropagation()}>
        <div className="ged-head">
          <h3>修改目标</h3>
          <button type="button" className="ged-close" title="取消" onClick={onClose}>×</button>
        </div>
        <textarea
          className="ged-textarea"
          rows={6}
          autoFocus
          value={text}
          placeholder="要达成什么？"
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') { e.preventDefault(); onClose() }
            else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); confirm() }
          }}
        />
        <div className="ged-foot">
          <Counter n={len} limit={GOAL_EDIT_LIMIT} />
          <span className="spacer" />
          <span className="ged-kbd">Ctrl+Enter 确认 · Esc 取消</span>
          <button type="button" className="btn" onClick={onClose} disabled={saving}>取消</button>
          <button type="button" className="btn primary" disabled={!canSave} onClick={confirm}>
            {saving ? '保存中…' : '确认'}
          </button>
        </div>
      </div>
    </div>
  )
}

/// 字符计数：**只在上限附近或超限时出现**——常驻一个 `12/40000` 只会是噪声。
/// `limit` 由调用方给（修改目标用 `GOAL_EDIT_LIMIT`）：这里不再自带一个默认值，
/// 否则两处上限又会各自演进。
function Counter({ n, limit }) {
  const near = n > limit * 0.8
  if (!near) return null
  const over = n > limit
  return (
    <div className={`ged-count ${over ? 'over' : ''}`}>
      {over
        ? `超出上限 ${n - limit} 字符（上限 ${limit}）`
        : `${n}/${limit} 字符`}
    </div>
  )
}
