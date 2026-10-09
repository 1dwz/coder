// 设置页「子代理」分区的受控展示组件。
//
// 契约与 settingsModes.jsx 一致：数据与回调全由 App 注入，本模块只持有
// 「哪一项选中」「新建表单是否展开」这类局部 UI 状态。不持有全局状态，不直接调 API。
//
// 为什么与「模式」分区并列而不是塞进「工具与能力」的只读清单：子代理类型现在**可写**
// （`PUT/DELETE /api/agents`），而那个分区刻意保持只读（它的价值是「一眼核对现状」）。
// 一个既能改又只能看的分区会让人不知道该期待什么。
import React, { useState, useEffect } from 'react'
import {
  validateAgentName, agentDraft, agentPayload, agentDirty,
  canEditAgent, canDeleteAgent, agentEditableInScope, scopeOfAgentSource,
  agentPanelState, instructionsBytes, instructionsTooLong, instructionsEmpty,
  agentSourceLabel, INSTRUCTIONS_MAX_BYTES,
} from './agentEditor.js'
import { normalizeNames, errorMessage } from './toolsCatalog.js'

/// 新建类型表单：输入类型名 + 实时校验 + 重名拦截。
/// 用内联展开块而不是弹窗：它是本分区内的一次输入，不需要遮罩层与关闭逻辑。
function NewAgentForm({ existingNames, scope, globalDir, onSubmit, onCancel }) {
  const [name, setName] = useState('')
  const trimmed = String(name || '').trim()
  const validateErr = validateAgentName(trimmed)
  const dupErr = existingNames.includes(trimmed) ? '该类型名已存在（会覆盖同层同名文件）' : ''
  const err = trimmed ? (validateErr || dupErr) : ''
  const canSubmit = !!trimmed && !validateErr && !dupErr
  const target = scope === 'global'
    ? (globalDir ? `${globalDir}/<类型名>.md` : '<数据目录>/agents/<类型名>.md')
    : '.coder/agents/<类型名>.md'

  return (
    <div className="modes-new-form">
      <label>
        <span>类型名 <b>*</b></span>
        <input
          value={name}
          placeholder="例如：db-migrator / 分析员 / sql-reviewer"
          autoComplete="off"
          autoFocus
          onChange={(e) => setName(e.target.value)}
        />
        <small>
          写入 <code>{target}</code>（{scope === 'global' ? '全局层，所有工作区共用' : '项目级，只属于本工作区'}）；
          不得含路径分隔符或特殊字符。内置四类（general / explore / research / plan）是保留名，不可重名。
        </small>
      </label>
      {err && <p className="hint modes-err">{err}</p>}
      <div className="modes-new-actions">
        <button type="button" className="btn small" onClick={onCancel}>取消</button>
        <button type="button" className="btn small primary" disabled={!canSubmit}
          onClick={() => { if (canSubmit) onSubmit(trimmed) }}>新建</button>
      </div>
    </div>
  )
}

/// 清单项：标「内置 / 项目 / 全局」与工具建议条数。
function AgentListItem({ agent, selected, currentScope, onClick }) {
  const badges = []
  const label = agentSourceLabel(agent)
  if (label.includes('项目')) badges.push(<span key="ws" className="badge ok">项目</span>)
  if (label.includes('全局')) badges.push(<span key="gl" className="badge ok">全局</span>)
  if (label.includes('内置')) badges.push(<span key="bi" className="badge">{label}</span>)
  const toolCount = Array.isArray(agent.tools) ? agent.tools.length : 0
  if (toolCount > 0) badges.push(<span key="tt" className="badge">{toolCount} 工具</span>)
  const offScope = agent.file && scopeOfAgentSource(agent.source) !== currentScope

  return (
    <button
      type="button"
      className={`modes-list-item ${selected ? 'selected' : ''}`}
      onClick={onClick}
      title={agent.description || agent.name}
    >
      <span className="modes-list-name">{agent.name}</span>
      <span className="modes-list-badges">
        {badges}
        {offScope && <span className="badge">其他层</span>}
      </span>
    </button>
  )
}

/// 内置类型的**只读快照**：用格式展示定义，不渲染任何可改控件。
///
/// 为什么不让控件 disabled：一屏灰蒙蒙的控件仍会被当成「可以改只是暂时改不了」，
/// 而这里的语义是「这些值属于宿主代码，从来就不归你改」。
function AgentReadOnlyView({ agent }) {
  return (
    <div className="modes-readonly" data-testid="agent-readonly">
      <p className="hint modes-info">
        <b>内置子代理类型，定义不可修改。</b>
        它的指令与工具建议由宿主代码声明，是唯一来源（系统的「可用子代理类型」清单也按它讲选型），
        因此本页不提供编辑与保存。需要不同配置时，请点左侧「＋ 新建」建一个自定义类型
        （名字不要与内置四类重名）。
      </p>
      <label>
        <span>一句话职责</span>
        <div className="modes-ro-value">{agent.description || '（无）'}</div>
      </label>
      <label>
        <span>何时选用</span>
        <div className="modes-ro-value">{agent.when_to_use || '（未声明）'}</div>
      </label>
      <label>
        <span>工具建议</span>
        <div className="modes-ro-value">
          {Array.isArray(agent.tools) && agent.tools.length
            ? agent.tools.join(' / ')
            : '不限制（建议中未限定工具）'}
        </div>
      </label>
      <label>
        <span>专属指令正文</span>
        <pre className="modes-ro-prompt">{agent.instructions || '（无）'}</pre>
      </label>
      <p className="hint">
        这段指令会作为该类型子代理的**系统指令前缀**注入（拼进它收到的任务正文）。
      </p>
    </div>
  )
}

/// 分区正文。
export function AgentsSection({
  agents,
  shadowed,
  currentAgent,
  globalDir,
  hasSession,
  cwdMissing,
  onLoadAgent,
  onSave,
  onDelete,
  saving,
  deleting,
  error,
  success,
}) {
  const [selectedName, setSelectedName] = useState(null)
  const [showNew, setShowNew] = useState(false)
  const [draft, setDraft] = useState(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [scope, setScope] = useState('project')

  const panelState = agentPanelState(hasSession, cwdMissing)
  const existingNames = (agents || []).map((a) => a.name)

  // 切换作用域：作废当前选中与草稿（它们的归属可能属于另一层，留着会把改动写错层）。
  const onSwitchScope = (next) => {
    if (next === scope) return
    setScope(next)
    setSelectedName(null)
    setDraft(null)
    setShowNew(false)
    setConfirmDelete(false)
  }

  const onSelect = (agent) => {
    setSelectedName(agent.name)
    setDraft(null)
    setConfirmDelete(false)
    onLoadAgent(agent.name)
  }

  const detailFor = currentAgent && currentAgent.name === selectedName ? currentAgent : null
  const effectiveDraft = draft || (detailFor ? agentDraft(detailFor) : null)

  // 服务端详情每次重新拉回都作废本地草稿：保存后若不丢弃，编辑器会继续显示用户改前的那一份，
  // 而落盘的可能是被后端归一过的另一份（description 压成单行、tools 排序）——界面与磁盘分叉。
  useEffect(() => {
    setDraft(null)
    setConfirmDelete(false)
  }, [currentAgent])

  const patchDraft = (patch) => {
    if (!effectiveDraft) return
    setDraft({ ...effectiveDraft, ...patch })
  }

  const onCreate = (name) => {
    setSelectedName(name)
    setDraft(agentDraft({ name, description: '', when_to_use: '', tools: [], instructions: '' }))
    setShowNew(false)
    setConfirmDelete(false)
  }

  if (panelState === 'no-session') {
    return (
      <div className="settings-form">
        <p className="hint" style={{ marginTop: 0 }}>
          还没有打开任务：子代理类型可以按<strong>工作区</strong>定义（写在 <code>.coder/agents/</code> 下），
          也可以全局共用（写在数据目录的 <code>agents/</code> 下）。先打开（或新建）一个任务，
          这里就会显示可用类型。
        </p>
      </div>
    )
  }
  if (panelState === 'missing') {
    return (
      <div className="settings-form">
        <p className="hint modes-err" style={{ marginTop: 0 }}>
          工作区目录不存在，本会话已按只读处理：既读不到也写不了该工作区的类型文件。
          请在电脑上恢复该目录，或新建一个任务重新选择工作区。
        </p>
      </div>
    )
  }

  const dirty = detailFor ? agentDirty(detailFor, effectiveDraft || {}) : !!draft
  const bytes = effectiveDraft ? instructionsBytes(effectiveDraft.instructions) : 0
  const oversize = effectiveDraft ? instructionsTooLong(effectiveDraft.instructions) : false
  const emptyBody = effectiveDraft ? instructionsEmpty(effectiveDraft.instructions) : false
  const isNew = !!draft && !detailFor
  // 内置只读：不渲染任何可改控件，也不给保存/删除入口（后端 PUT 同样 400）。
  // 新建草稿（isNew）永远可编辑——它还未落盘，不可能是内置定义。
  const readOnlyBuiltin = !isNew && !canEditAgent(detailFor)
  const fileInScope = isNew || agentEditableInScope(detailFor, scope)
  const scopeHint = scope === 'global'
    ? (globalDir ? `全部工作区共用（${globalDir}/）` : '全部工作区共用（<数据目录>/agents/）')
    : '只属于当前工作区（.coder/agents/）'

  return (
    <div className="settings-form modes-section">
      <p className="hint" style={{ marginTop: 0 }}>
        自定义子代理类型：配置该类型子代理的<strong>专属指令</strong>与工具建议。
        <strong>项目级</strong>写在当前工作区的 <code>.coder/agents/&lt;类型名&gt;.md</code>（只属本工作区，优先级最高）；
        <strong>全局</strong>写在数据目录的 <code>agents/</code> 下（所有工作区共用）。
        <strong>内置四类（general / explore / research / plan）只读</strong>，不可在本页修改——需要变体请新建一个不重名的类型；
        类型由主代理在 <code>spawn_subagent</code> 的 <code>agent</code> 字段选用。
      </p>

      {error && <p className="hint modes-err">⚠ {errorMessage(error)}</p>}
      {success && <p className="hint modes-ok">✓ {success}</p>}

      {/* 被忽略的定义文件（同名冲突）。**必须显示**：子代理的内置类型不可被文件覆盖，
          被挡掉的文件若不说出来，用户看到的就是「我改了那个文件，一点变化都没有」。
          原因文案由后端给（唯一出处），前端不再另写一版——两版必然漂移。 */}
      {Array.isArray(shadowed) && shadowed.length > 0 && (
        <div className="modes-shadowed">
          <div className="mf-title">⚠ 有 {shadowed.length} 份定义文件不会生效</div>
          {shadowed.map((s) => (
            <p key={s.file} className="hint modes-warn">
              <code>{s.file}</code>
              <br />{s.reason}
            </p>
          ))}
        </div>
      )}

      <div className="modes-layout">
        {/* 左侧类型列表 */}
        <div className="modes-sidebar">
          <div className="modes-scope-switch">
            <button type="button"
              className={`btn small ${scope === 'project' ? 'primary' : ''}`}
              onClick={() => onSwitchScope('project')}>项目级</button>
            <button type="button"
              className={`btn small ${scope === 'global' ? 'primary' : ''}`}
              onClick={() => onSwitchScope('global')}>全局</button>
          </div>
          <p className="hint modes-scope-hint">{scopeHint}</p>
          <div className="modes-sidebar-head">
            <span className="mf-title">类型（{(agents || []).length}）</span>
            <button type="button" className="btn small" disabled={!!showNew}
              onClick={() => setShowNew(true)}>＋ 新建</button>
          </div>
          {showNew && (
            <NewAgentForm
              existingNames={existingNames}
              scope={scope}
              globalDir={globalDir}
              onSubmit={onCreate}
              onCancel={() => setShowNew(false)}
            />
          )}
          <div className="modes-list">
            {(agents || []).length === 0 && <p className="hint">（读不到类型清单）</p>}
            {(agents || []).map((a) => (
              <AgentListItem
                key={a.name}
                agent={a}
                selected={selectedName === a.name}
                currentScope={scope}
                onClick={() => onSelect(a)}
              />
            ))}
          </div>
        </div>

        {/* 右侧编辑器 */}
        <div className="modes-editor">
          {!selectedName ? (
            <p className="hint">从左侧选一个类型，或点「＋ 新建」。</p>
          ) : !effectiveDraft ? (
            <p className="hint">正在读取该类型的详情…</p>
          ) : readOnlyBuiltin ? (
            <AgentReadOnlyView agent={detailFor} />
          ) : (
            <>
              <div className="modes-editor-head">
                <span className="mf-title">{selectedName}{isNew ? '（新建，保存后生效）' : ''}</span>
                {isNew && <span className="badge">未保存</span>}
                {!isNew && detailFor?.source && (
                  <span className="badge">
                    {detailFor.source === 'global' ? `全局 · ${scopeHint}`
                      : detailFor.source === 'workspace' ? '项目级'
                      : '内置'}
                  </span>
                )}
              </div>

              <label>
                <span>一句话职责</span>
                <input
                  value={effectiveDraft.description}
                  placeholder="会显示在主代理的「可用子代理类型」清单里，帮助它选型"
                  onChange={(e) => patchDraft({ description: e.target.value })}
                />
              </label>

              <label>
                <span>何时选用</span>
                <input
                  value={effectiveDraft.whenToUse}
                  placeholder="可选：什么情况下该挑这个类型（也进清单）"
                  onChange={(e) => patchDraft({ whenToUse: e.target.value })}
                />
              </label>

              {/* 工具建议：与模式白名单是同一个控件形态（同一份工具清单），
                  但语义不同——这里是**建议**，真门禁在运行模式。 */}
              <div className="modes-block">
                <div className="mf-title">工具建议</div>
                <p className="hint" style={{ marginTop: 0 }}>
                  这是给子代理看的<strong>建议</strong>（会拼进它的指令正文），不是门禁：
                  真正的工具裁剪由子代理跑的那个**运行模式**决定。留空 = 不限定。
                </p>
                <input
                  className="modes-input modes-subagent"
                  value={effectiveDraft.tools.join(', ')}
                  placeholder="逗号分隔，如 read_file, list_dir, search_code（留空 = 不限定）"
                  onChange={(e) => patchDraft({ tools: normalizeNames(e.target.value.split(',')) })}
                />
                <p className="hint">
                  可写内置工具名、协议工具名，以及外部来源（<code>mcp__&lt;server&gt;__&lt;tool&gt;</code> 或
                  <code>ex__&lt;插件&gt;__&lt;tool&gt;</code>），也接受一条通配
                  <code>mcp__&lt;server&gt;__*</code>（整个 server）。写法与模式白名单同口径。
                </p>
              </div>

              {/* 指令正文 */}
              <div className="modes-block">
                <div className="mf-title">专属指令正文 <b>*</b></div>
                <textarea
                  className="modes-prompt"
                  value={effectiveDraft.instructions}
                  placeholder="该类型子代理的系统指令主体：它的职责、工作方式、汇报格式。不能为空。"
                  onChange={(e) => patchDraft({ instructions: e.target.value })}
                />
                <p className={`hint ${oversize || emptyBody ? 'modes-err' : ''}`} style={{ marginTop: 4 }}>
                  {bytes} / {INSTRUCTIONS_MAX_BYTES} 字节（UTF-8）
                  {oversize && ' — 超出上限，保存前请先精简'}
                  {emptyBody && ' — 不能为空：空正文的定义读回时会被跳过，等于存了个看不见的类型'}
                </p>
              </div>

              <div className="modes-actions">
                <button type="button" className="btn primary"
                  disabled={!dirty || saving || oversize || emptyBody || deleting || !fileInScope}
                  onClick={() => onSave(selectedName, agentPayload(effectiveDraft), scope)}>
                  {saving ? '保存中…' : (isNew ? '新建类型' : '保存类型')}
                </button>
                {!isNew && !fileInScope && (
                  <span className="hint modes-warn">
                    这条定义在{scope === 'global' ? '项目级' : '全局'}层，当前作用域是
                    {scope === 'global' ? '全局' : '项目级'}：请先切到它所在的作用域再保存/删除
                    （不会替你把定义搬到另一层）。
                  </span>
                )}
                {!isNew && fileInScope && canDeleteAgent(detailFor) && (
                  confirmDelete ? (
                    <>
                      <span className="hint modes-warn">确认删除该{scope === 'global' ? '全局' : '项目级'}定义文件？不可撤销。</span>
                      <button type="button" className="btn danger" disabled={deleting}
                        onClick={() => onDelete(selectedName, scope)}>{deleting ? '删除中…' : '确认删除'}</button>
                      <button type="button" className="btn small" onClick={() => setConfirmDelete(false)}>取消</button>
                    </>
                  ) : (
                    <button type="button" className="btn danger small"
                      onClick={() => setConfirmDelete(true)}>删除该定义文件</button>
                  )
                )}
                {!isNew && !readOnlyBuiltin && !canDeleteAgent(detailFor) && (
                  <span className="hint">这个类型没有定义文件（内置定义），不可删除。</span>
                )}
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  )
}
