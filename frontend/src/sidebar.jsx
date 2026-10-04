// 侧栏行与「工具查看」弹窗：工作区行、会话行、可折叠分区、工具/技能/规则清单。
//
// 从 App.jsx 抽出：这是**侧栏与弹窗的展示层**，只依赖 icons 与运行态判定函数，
// 不参与主界面的状态机（所有交互经 props 回调传出）。

import React, { useState } from 'react'
import { isSessionRunning, sessionRunningPhase } from './sessionRunning.js'
import { gateDotClass, gateMarkText, toolGateMark } from './toolPolicy.js'
import {
  IcoChevronRight, IcoEdit, IcoFolder, IcoPin, IcoPlus, IcoTrash,
} from './icons.jsx'

/// 运行阶段文案（复用 run.phase：thinking/tool/subagent）——用于侧栏标记 tooltip 与相位样式。
/// 仅供本模块 `SessionRow` 使用，不外导出。
const RUN_PHASE_LABEL = { thinking: '思考中', tool: '工具执行中', subagent: '子代理执行中' }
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

// ---------------- 工具查看弹窗 ----------------
/// 可折叠分区（默认折叠）：标题 + 计数 + 展开箭头。
export function CollapsibleSection({ title, count, defaultOpen = false, children }) {
  const [open, setOpen] = useState(defaultOpen)
  return (
    <div className={`tool-section ${open ? 'open' : ''}`}>
      <div className="tool-section-head" onClick={() => setOpen(!open)}>
        <span className={`chev ${open ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
        <span className="tool-section-title">{title}</span>
        <span className="badge">{count}</span>
      </div>
      {open && <div className="tool-section-body">{children}</div>}
    </div>
  )
}

/// 工具查看弹窗正文：工具按来源（内置 / MCP / 插件）分三组折叠，技能 / 子代理 / 规则各一组。
/// 默认全部折叠，点击分区标题展开查看。
///
/// `policySource` 是 `GET /api/tools?cwd=` 回显的标注来源（project / default / null）：
/// 有它时逐条区分「可用 / 未启用」（判据与真实下发同源），没有它时**不出标记**——
/// 把「没标注」渲染成「可用」等于宣称默认开着全部工具，而默认只有三个。
export function ToolsModalBody({ tools, skills, wsAgents, wsRules, current, policySource }) {
  // 按来源拆分：MCP 工具带 mcp 标记，插件工具带 plugin 标记，其余为内置
  const builtinTools = tools.filter((t) => !t.mcp && !t.plugin)
  const mcpTools = tools.filter((t) => t.mcp)
  const pluginTools = tools.filter((t) => t.plugin)
  const offCount = builtinTools.filter((t) => toolGateMark(t, policySource) === 'off').length
  const toolCard = (t, extra) => {
    const mark = toolGateMark(t, policySource)
    return (
      <div key={t.name} className={`tool-card ${mark === 'off' ? 'gated-off' : ''}`}>
        <div className="tool-head">
          <span className={gateDotClass(mark)} />
          {extra}
          <b><code>{t.name}</code></b>
          {mark && (
            <span className={`tool-policy-flag ${mark === 'on' ? 'ok' : 'bad'}`}>{gateMarkText(mark)}</span>
          )}
        </div>
        <div className="skill-desc">{t.description || '（无描述）'}</div>
      </div>
    )
  }
  return (
    <>
      <h3>工具（{tools.length}）</h3>
              <p className="hint" style={{ marginTop: 0 }}>
                按来源分组：内置工具编译进主程序，<b>能不能用由当前工作区的
                <code>.coder/tools.json</code> 开关决定</b>（默认不限制 = 全部可用；一旦保存清单，就只有清单里的工具可用。开关在「设置 → 工具」里按项目改）；
                <code>MCP ××</code> 为外部 MCP server 工具（<code>mcp__&lt;server&gt;__&lt;tool&gt;</code>）；
                <code>插件 ××</code> 为外部 HTTP 插件工具（<code>ex__&lt;plugin&gt;__&lt;tool&gt;</code>）。点击分组标题展开。
              </p>

      <CollapsibleSection title="内置工具" count={builtinTools.length}>
        {policySource && (
          <p className="hint" style={{ marginTop: 0 }}>
            按当前会话工作区的开关标注（来源：{policySource === 'project' ? '该项目的 .coder/tools.json' : '无配置文件（不限制）'}）：
            {offCount > 0 ? `${offCount} 个未启用——不下发、调用也会被拒绝；` : '本工作区未收窄内置工具；'}
            <b>MCP 工具也在管辖范围内</b>（该文件的 <code>mcp</code> 段：默认不收窄、已连接的 MCP 工具全部可用，
            勾上静态白名单后才只放行清单里的）；只有 <code>update_plan</code> / <code>finish_task</code>
            与插件工具（<code>ex__</code> 前缀）不受该开关管辖。
            两类开关都在「设置 → 工具」里按项目改。
          </p>
        )}
        {!policySource && (
          <p className="hint" style={{ marginTop: 0 }}>
            本次没有按工作区标注启用状态（尚未打开会话，或清单早于该标注）：这里列出的是「存在的工具」，不代表模型当前能不能调用它。
          </p>
        )}
        {builtinTools.length === 0 && <p className="hint">（无）</p>}
        {builtinTools.map((t) => toolCard(t))}
      </CollapsibleSection>

      <CollapsibleSection title="MCP 工具" count={mcpTools.length}>
        <p className="hint" style={{ marginTop: 0 }}>来自外部 MCP server（配置于 <code>%APPDATA%\coder\mcp.json</code>，工具名形如 <code>mcp__&lt;server&gt;__&lt;tool&gt;</code>）。<b>可用性还受当前工作区的 MCP 开关约束</b>（默认不收窄 = 全部可用；勾上静态白名单后只放行清单里的），开关在「设置 → 工具 → 静态 MCP 白名单」。</p>
        {mcpTools.length === 0 && <p className="hint">（无已连接 MCP 工具）</p>}
        {mcpTools.map((t) => toolCard(t, <span className="hint" style={{ marginRight: 6 }}>MCP</span>))}
      </CollapsibleSection>

      <CollapsibleSection title="插件工具" count={pluginTools.length}>
        <p className="hint" style={{ marginTop: 0 }}>来自外部 HTTP 插件（配置于 <code>%APPDATA%\coder\plugins.json</code>，工具名 <code>ex__&lt;plugin&gt;__&lt;tool&gt;</code>）。</p>
        {pluginTools.length === 0 && <p className="hint">（无已连接插件工具）</p>}
        {pluginTools.map((t) => toolCard(t, <span className="hint" style={{ marginRight: 6 }}>插件</span>))}
      </CollapsibleSection>

      <CollapsibleSection title="技能" count={skills.length}>
        {skills.length === 0 && <p className="hint">技能目录下暂无技能（每个技能 = 一个含 SKILL.md 的子目录）</p>}
        {skills.map((s) => (
          <div key={s.name} className="tool-card">
            <div className="tool-head"><span className="dot ok" /><b>{s.name}</b></div>
            <div className="skill-desc">{s.description || '（无描述）'}</div>
          </div>
        ))}
      </CollapsibleSection>

      <CollapsibleSection title="子代理类型" count={(wsAgents || []).length}>
        <p className="hint" style={{ marginTop: 0 }}>
          主 agent 用 <code>spawn_subagent</code> 派发子任务时的可选类型：内置 <code>general</code>
          （通用）与 <code>research</code>（研究分析），或工作区 <code>.coder/agents/*.md</code> / 全局
          <code>%APPDATA%\coder\agents\*.md</code> 自定义。文件用 frontmatter 写
          <code>name</code>/<code>description</code>/<code>when_to_use</code>/<code>tools</code>，正文即子代理系统指令。
        </p>
        {!current && <p className="hint">打开一个任务会话后可查看该工作区的子代理类型。</p>}
        {current && !wsAgents && <p className="hint">子代理清单读取失败（见浏览器控制台），并非「该工作区没有」。</p>}
        {(wsAgents || []).map((a) => (
          <div key={a.name} className="tool-card">
            <div className="tool-head">
              <span className="dot ok" />
              {a.builtin && <span className="hint" style={{ marginRight: 6 }}>内置</span>}
              <b><code>{a.name}</code></b>
            </div>
            <div className="skill-desc">{a.description || '（无描述）'}</div>
            {a.when_to_use && <div className="skill-desc dim-text">何时用：{a.when_to_use}</div>}
            {Array.isArray(a.tools) && a.tools.length > 0 && (
              <div className="skill-desc">工具：<code>{a.tools.join(', ')}</code></div>
            )}
          </div>
        ))}
      </CollapsibleSection>

      <CollapsibleSection title="项目规则（当前工作区）" count={(wsRules || []).length}>
        <p className="hint" style={{ marginTop: 0 }}>
          工作区根目录 <code>AGENTS.md</code> 与 <code>.coder/rules/*.md</code> 自动载入并注入系统提示词（含无人值守与子代理）。
        </p>
        {!current && <p className="hint">打开一个任务会话后可查看该工作区的规则。</p>}
        {current && !wsRules && <p className="hint">规则读取失败（见浏览器控制台），并非「该工作区没有」。</p>}
        {current && Array.isArray(wsRules) && wsRules.length === 0 && <p className="hint">当前工作区暂无规则文件。</p>}
        {(wsRules || []).map((r) => (
          <div key={r.name} className="tool-card">
            <div className="tool-head">
              <span className="dot ok" /><b>{r.name}</b>
              <span className="hint">{r.bytes} 字节{r.truncated ? ' · 已截断' : ''}</span>
            </div>
            <div className="skill-desc">{r.preview}</div>
          </div>
        ))}
      </CollapsibleSection>
    </>
  )
}


