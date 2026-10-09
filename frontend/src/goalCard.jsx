// 长期目标（goal）卡片：会话头部的目标进度条 + 结束报告 + 开启面板。
//
// 数据来自 `GET /api/sessions/:id/goal`（会话最近一条目标，任意状态）。
// 卡片的判据全部来自 `goalCard.js`（纯函数、有单测）——本组件只做装配与事件绑定。

import React, { useState } from 'react'
import { Markdown } from './markdown.jsx'
import { unwrapCodeFence, isTruncatedHtml } from './finishCard.js'
import {
  GOAL_STATUS, GOAL_TEXT_LIMIT, isGoalActive, goalStatusLabel, goalProgressText, goalTitle,
  goalStopReason,
} from './goalCard.js'
import { IcoChevron } from './icons.jsx'

/// 目标区：目标条 + 开启面板的**唯一装配处**。
///
/// 为什么合成一个组件：两者都只属于「当前会话」，且装配规则互相咬合——目标条按
/// `owner === currentId` 归属显示，而面板只在开启时出现、且开启按钮受 `busy` 约束。
/// 分开写在 App 的 JSX 里时，改一处很容易漏掉另一处（漏掉归属判据就会跨会话残留）。
export function GoalSection({
  currentId, goal, goalOwner, panelOpen, busy, starting, stopping, error,
  onStart, onStop, onCancel,
}) {
  if (!currentId) return null
  return (
    <>
      {goalOwner === currentId && goal && (
        <GoalBar goal={goal} busy={busy} stopping={stopping} onStop={onStop} />
      )}
      {panelOpen && (
        <GoalStartPanel
          busy={busy}
          starting={starting}
          error={error}
          onStart={onStart}
          onCancel={onCancel}
        />
      )}
    </>
  )
}

/// 目标进度条：显示「目标 / 第 N/M 轮 / 状态」，进行中带「停止目标」，达成后展开显示报告。
///
/// 为什么单独成卡而不是塞进消息流：目标是**会话级**的持续状态，而消息流是**逐轮**的。
/// 把它放进消息流会让「当前目标是什么、跑到第几轮」随滚动消失；放在会话顶部（输入区之上、
/// 消息区之下）才始终可见。
///
/// `busy` = 本会话此刻有在跑的 run（后端一个会话同时只跑一个）。目标轮就是普通 run，
/// 所以「目标进行中 + busy」= 本轮真的在跑；这不是装饰——目标可以跑几十轮、每轮几分钟，
/// 用户需要一眼看出「它活着」而不是「界面卡住了」。
export function GoalBar({ goal, busy, onStop, stopping }) {
  const [showReport, setShowReport] = useState(false)   // 目标报告展开
  const [showFull, setShowFull] = useState(false)       // 目标全文展开（标题单行省略，窄屏看不出全文）
  if (!goal) return null
  const active = isGoalActive(goal)
  const statusLabel = goalStatusLabel(goal.status)
  const progress = goalProgressText(goal)
  const reason = goalStopReason(goal)
  const report = typeof goal.report === 'string' ? goal.report : ''
  const title = goalTitle(goal)
  // 全文与标题同源（都走 `goalTitle`），展开时不会被裁成单行。
  const fullObjective = title
  return (
    <div className={`goal-bar status-${goal.status}`}>
      <div className="gb-row">
        <span className="gb-star" title="长期目标">★</span>
        <span className={`gb-status ${goal.status}`}>{statusLabel}</span>
        <span className="gb-title" title={title}>{title}</span>
        {progress && <span className="gb-progress">{progress}</span>}
        {active && busy && (
          <span className="gb-live" title="后端正在跑本轮；本轮结束后会自动开下一轮">
            <span className="spinner" />本轮进行中
          </span>
        )}
        <span className="spacer" />
        <button
          type="button"
          className={`gb-expand ${showFull ? 'on' : ''}`}
          title={showFull ? '收起目标全文' : '展开目标全文（目标描述在标题处只显示一行）'}
          onClick={() => setShowFull((v) => !v)}
        >
          全文 <IcoChevron size={11} />
        </button>
        {active && onStop && (
          <button
            type="button"
            className="gb-stop"
            title="停止目标：停止自动续跑并取消当前轮"
            disabled={stopping}
            onClick={() => onStop(goal)}
          >
            {stopping ? '停止中…' : '停止目标'}
          </button>
        )}
        {goal.status === GOAL_STATUS.completed && report && (
          <button
            type="button"
            className="gb-report-toggle"
            title={showReport ? '收起目标报告' : '展开目标报告'}
            onClick={() => setShowReport((v) => !v)}
          >
            目标报告 <IcoChevron size={11} />
          </button>
        )}
      </div>
      {showFull && (
        <div className="gb-full">
          <div className="gbf-row">
            <span className="gbf-k">目标</span>
            <span className="gbf-v">{fullObjective}</span>
          </div>
          {goal.done_when && (
            <div className="gbf-row">
              <span className="gbf-k">完成标准</span>
              <span className="gbf-v">{goal.done_when}</span>
            </div>
          )}
        </div>
      )}
      {reason && <div className="gb-reason">{reason}</div>}
      {active && goal.done_when && (
        <div className="gb-donewhen" title="完成标准">完成标准：{goal.done_when}</div>
      )}
      {showReport && goal.status === GOAL_STATUS.completed && report && (
        <GoalReport report={report} />
      )}
    </div>
  )
}

/// 目标报告正文：与 finish_task 的结论卡同一套 HTML 渲染与截断提示。
/// （格式契约同源，见后端 `goal::report_format_contract`。）
function GoalReport({ report }) {
  const body = unwrapCodeFence(report || '')
  if (!body.trim()) return null
  const clipped = isTruncatedHtml(body)
  return (
    <div className="gb-report">
      {clipped && (
        <div className="fcon-note fcon-warn">
          报告超过后端长度上限，尾部内容已被截断。
        </div>
      )}
      <Markdown text={body} styleGuard />
    </div>
  )
}

/// 开启目标的输入面板：目标描述 + 可选完成标准（Done when）。
///
/// 为什么单独一个面板而不是直接复用输入框：目标与「单条消息」语义不同——它会自动续跑
/// 多轮、以报告收尾，需要一个明确的「开始 / 取消」边界，避免用户以为它是普通的一条消息。
///
/// `busy` 时禁用开启是**后端约束的如实反映**（`POST /api/sessions/:id/goal` 对忙碌会话回
/// 409「会话忙」），因此这里必须把原因说出来：只把按钮置灰、不给理由，用户只会以为面板坏了。
export function GoalStartPanel({ busy, onStart, onCancel, starting, error }) {
  const [objective, setObjective] = useState('')
  const [doneWhen, setDoneWhen] = useState('')
  const objLen = objective.trim().length
  const doneLen = doneWhen.trim().length
  const overLimit = objLen > GOAL_TEXT_LIMIT || doneLen > GOAL_TEXT_LIMIT
  const canStart = objLen > 0 && !overLimit && !starting && !busy
  // Esc 取消 / Ctrl(Cmd)+Enter 开启：面板是模态式的一次性输入，用户会自然地去按这两个键。
  const onKeyDown = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault()
      onCancel()
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      if (canStart) onStart(objective, doneWhen)
    }
  }
  return (
    <div className="goal-start-panel">
      <div className="gsp-head">
        <span className="gsp-star">★</span>
        <span className="gsp-title">开启长期目标</span>
        <span className="spacer" />
        <button type="button" className="gsp-cancel" onClick={onCancel}>取消</button>
      </div>
      <div className="gsp-hint">
        代理会跨多轮自动推进，直到目标达成（提交报告）或失败/停止。目标轮不提问；需要人拍板的事项由代理自行决策并写进报告。
      </div>
      {busy && (
        <div className="gsp-blocked">
          当前会话有任务在运行：后端不允许同一会话同时跑两个任务。等它结束后再开启目标（也可先把目标写在这里）。
        </div>
      )}
      <textarea
        className="gsp-objective"
        rows={3}
        autoFocus
        value={objective}
        placeholder="要达成什么？例如：把前端所有 any 类型替换成具体类型，保证类型检查通过"
        onChange={(e) => setObjective(e.target.value)}
        onKeyDown={onKeyDown}
      />
      <Counter n={objLen} />
      <textarea
        className="gsp-donewhen"
        rows={2}
        value={doneWhen}
        placeholder="完成标准（可选）：怎样算达成？例如：tsc --noEmit 无错误，且相关测试通过"
        onChange={(e) => setDoneWhen(e.target.value)}
        onKeyDown={onKeyDown}
      />
      <Counter n={doneLen} />
      {error && <div className="gsp-error">{error}</div>}
      <div className="gsp-actions">
        <span className="gsp-kbd-hint">Ctrl+Enter 开启 · Esc 取消</span>
        <button
          type="button"
          className="gsp-start"
          disabled={!canStart}
          title={busy ? '当前会话有任务在运行，等它结束后再开启目标' : ''}
          onClick={() => onStart(objective, doneWhen)}
        >
          {starting ? '开启中…' : '开启目标'}
        </button>
      </div>
    </div>
  )
}

/// 字符计数：**只在上限附近或超限时出现**——常驻一个 `12/8000` 只会是噪声。
/// 阈值与超限文案共用 `GOAL_TEXT_LIMIT`，与后端上限同源。
function Counter({ n }) {
  const near = n > GOAL_TEXT_LIMIT * 0.8
  if (!near) return null
  const over = n > GOAL_TEXT_LIMIT
  return (
    <div className={`gsp-count ${over ? 'over' : ''}`}>
      {over
        ? `超出上限 ${n - GOAL_TEXT_LIMIT} 字符（上限 ${GOAL_TEXT_LIMIT}）`
        : `${n}/${GOAL_TEXT_LIMIT} 字符`}
    </div>
  )
}
