// 侧栏行：工作区行与会话行（置顶、别名、重命名、运行中标记）。
//
// 从 App.jsx 抽出：这是**侧栏的展示层**，只依赖 icons 与运行态判定函数，
// 不参与主界面的状态机（所有交互经 props 回调传出）。
// 「工具 / 技能 / 子代理 / 规则」那份只读清单不在这里 —— 它已并入设置页
// （见 `settingsCatalog.jsx`：清单属于配置面，不该占一个一级入口）。

import React from 'react'
import { isSessionRunning, sessionRunningPhase } from './sessionRunning.js'
import {
  IcoChevronRight, IcoEdit, IcoFolder, IcoPin, IcoPlus, IcoTrash,
} from './icons.jsx'

/// 运行阶段文案（复用 run.phase：thinking/tool/subagent）——用于侧栏标记 tooltip 与相位样式。
/// 仅供本模块 `SessionRow` 使用，不外导出。
const RUN_PHASE_LABEL = {
  thinking: '思考中', tool: '工具执行中', subagent: '子代理执行中',
  // 重试等待：不列出来时侧栏只能显示裸的「正在执行中」，用户看不出是卡住了
  // 还是在等上游。取值与后端 `runs.phase` 的 `retrying` 逐字一致。
  retrying: '等待重试中',
}
/// 侧栏工作区标题行（「置顶」与「工作区」两处共用）。
/// 展示别名（无别名回落目录名），支持内联重命名：点铅笔进入编辑，Enter/失焦提交、Esc 取消。
/// 重命名只改显示名，`cwd` 仍是真实工作目录（鼠标悬停 title 给出完整路径）。
export function WsRow({ cwd, name, pinned, open, editing, editingName, onToggle, onStart, onPin, onBeginRename, onEditingName, onCommitRename }) {
  return (
    <div
      className={`ws-row ${pinned ? 'pinned' : ''} ${editing ? 'editing' : ''}`}
      onClick={() => !editing && onToggle()}
      onDoubleClick={(e) => onBeginRename(e)}
      title={editing ? undefined : `${cwd}\n双击或点铅笔图标重命名工作区`}
    >
      <span className={`chev ${open ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
      <span className="ws-icon"><IcoFolder size={14} /></span>
      {editing ? (
        <input
          className="ws-name-input"
          autoFocus
          value={editingName}
          placeholder="工作区名称（留空恢复默认）"
          onClick={(e) => e.stopPropagation()}
          onChange={(e) => onEditingName(e.target.value)}
          onKeyDown={(e) => {
            e.stopPropagation()
            if (e.key === 'Enter') onCommitRename()
            else if (e.key === 'Escape') onCommitRename({ cancel: true })
          }}
          onBlur={() => onCommitRename()}
        />
      ) : (
        <span className="ws-name">{name}</span>
      )}
      <span className="ws-plus" title="在此工作区开启新会话"
        onClick={(e) => { e.stopPropagation(); onStart() }}>
        <IcoPlus size={13} />
      </span>
      <span className="ws-rename" title="重命名工作区" onClick={onBeginRename}>
        <IcoEdit size={12} />
      </span>
      <span className={`ws-pin ${pinned ? 'on' : ''}`}
        title={pinned ? '取消固定工作区' : '固定工作区（无会话也保留）'} onClick={onPin}>
        <IcoPin filled={pinned} size={13} />
      </span>
    </div>
  )
}

/// 侧栏会话行。支持内联重命名（点铅笔图标进入，Enter/失焦提交、Esc 取消）。
///
/// 与 `WsRow` 的**一处有意差异**：这里不绑双击进入编辑。工作区行的单击只是展开/折叠，
/// 而本行的单击是 `openSession`（换草稿、断订阅、清撤销条）—— 双击改名会顺手把当前视图切走，
/// 用户只是想改个名。所以只留铅笔一个入口，并让它 `stopPropagation` 不吃掉单击。
export function SessionRow({ s, current, editing, editingName, onOpen, onDelete, onBeginRename, onEditingName, onCommitRename }) {
  // 运行标记由后端最新任务摘要提供（active_run）：刷新/切换会话后仍准确。
  // 判定口径集中在 `sessionRunning.js`（含「队列待执行也算在跑」的交接窗口处理），
  // 与轮询节奏 `anyRunningRef` 共用同一函数，避免两处口径漂移。
  const running = isSessionRunning(s)
  const phase = sessionRunningPhase(s)
  const runTitle = running
    ? `该会话正在执行中${RUN_PHASE_LABEL[phase] ? ` · ${RUN_PHASE_LABEL[phase]}` : ''}`
    : undefined
  // 工作区目录已不存在（后端 `cwd_exists`）：该会话只读。
  // 侧栏也要标出来，否则用户只有点进去才发现——而那时他已经在打字了。
  const gone = s.cwd_exists === false
  const title = editing ? undefined : [
    s.title || '任务',
    s.cwd,
    gone ? '⚠ 工作区目录已不存在：该会话只读（不能写文件、执行命令）' : '',
    '点铅笔图标重命名',
  ].filter(Boolean).join('\n')
  return (
    <div
      className={`session ${current?.id === s.id ? 'active' : ''} ${running ? 'running' : ''} ${editing ? 'editing' : ''} ${gone ? 'ws-gone' : ''}`}
      onClick={() => !editing && onOpen(s)}
      title={title}
    >
      {running && <span className={`s-run ${phase || ''}`} title={runTitle} />}
      {/* 工作区丢失：用一个明确的记号，而不是只把标题压暗（那看起来像「已归档」） */}
      {gone && <span className="s-gone" title="工作区目录已不存在：该会话只读">🗂</span>}
      {editing ? (
        <input
          className="s-name-input"
          autoFocus
          value={editingName}
          placeholder="会话标题"
          onClick={(e) => e.stopPropagation()}
          onChange={(e) => onEditingName(e.target.value)}
          onKeyDown={(e) => {
            e.stopPropagation()
            if (e.key === 'Enter') onCommitRename()
            else if (e.key === 'Escape') onCommitRename({ cancel: true })
          }}
          onBlur={() => onCommitRename()}
        />
      ) : (
        <span className="s-title">{s.title || '任务'}</span>
      )}
      <span className="s-actions">
        {!editing && (
          <span className="s-rename" title="重命名会话" onClick={(e) => onBeginRename(s, e)}>
            <IcoEdit size={12} />
          </span>
        )}
        <span className="s-del" title="删除会话" onClick={(e) => onDelete(s, e)}>
          <IcoTrash size={13} />
        </span>
      </span>
    </div>
  )
}
