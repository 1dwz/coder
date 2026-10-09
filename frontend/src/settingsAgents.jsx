// 设置页「子代理」分区的受控展示组件。
//
// 契约与 settingsModes.jsx 一致：数据与回调全由 App 注入，本模块只持有
// 「哪一项选中」「新建表单是否展开」这类局部 UI 状态。不持有全局状态，不直接调 API。
//
// 为什么与「模式」分区并列而不是塞进「工具与能力」的只读清单：子代理类型现在**可写**
// （`PUT/DELETE /api/agents`），而那个分区刻意保持只读（它的价值是「一眼核对现状」）。
// 一个既能改又只能看的分区会让人不知道该期待什么。
import React, { useState, useEffect, useMemo } from 'react'
import {
  validateAgentName, agentDraft, agentDraftFrom, agentPayload, agentDirty, agentToolsMode,
  canEditAgent, canDeleteAgent, agentEditableInScope, scopeOfAgentSource,
  agentPanelState, instructionsBytes, instructionsTooLong, instructionsEmpty,
  agentSourceLabel, INSTRUCTIONS_MAX_BYTES,
} from './agentEditor.js'
import {
  normalizeNames, errorMessage, briefDescription,
  groupCatalog, groupExternalTools, wildcardForGroup, groupToolNames,
} from './toolsCatalog.js'
// 工具行的两个状态（字面写入 vs 被通配覆盖）与「模式」分区共用同一实现——
// 两处各写一份必然分叉，而分叉的症状是「勾了没反应」这类不报错的失效。
import { entryCovers, toggleAll, wildcardEntries, isWildcardEntry } from './modeEditor.js'
// 生效预览面板与「模式」分区**共用同一个组件**（两处回答的是同一个问题：实际会下发哪些工具、
// 被哪一层拦下、白名单里哪些项命中不了）。
import { EffectivePanel } from './settingsEffective.jsx'
// 「新建」时的名字判据与「模式」分区共用同一份实现（同层同名才是覆盖，另一层同名是合法新建）。
import { definitionNameConflict } from './definitionNames.js'

/// 白名单里的一行工具。与 `settingsModes.jsx::ToolRow` 同形同义（见那边的文档：
/// 复选框只绑「字面写入」，覆盖态用只读标记——否则是一个按了没反应的控件）。
function ToolRow({ name, description, listed, covered, onToggle }) {
  const on = listed || covered
  return (
    <label className={`tool-policy-row ${on ? '' : 'off'}`} title={description || name}>
      <input type="checkbox" checked={listed} onChange={(e) => onToggle(e.target.checked)} />
      <code>{name}</code>
      <span className="tool-policy-desc">{briefDescription(description)}</span>
      {covered
        ? <span className="tool-policy-flag ok" title="由白名单里的通配规则覆盖（要关掉请移除那条通配）">通配</span>
        : <span className={`tool-policy-flag ${listed ? 'ok' : 'bad'}`}>{listed ? '启用' : '未启用'}</span>}
    </label>
  )
}

/// 外部来源（MCP server / 插件）的工具分组。与 `settingsModes.jsx::ExternalGroup` 同形同义。
function ExternalGroup({ group, draft, onPatch }) {
  const names = groupToolNames(group)
  const entries = draft.tools
  const allOn = names.length > 0 && names.every((n) => entries.includes(n))
  const wild = wildcardForGroup(group)
  const wildOn = !!wild && entries.includes(wild)
  return (
    <div className="modes-tools-group">
      <div className="modes-tools-group-head">
        <div className="mf-title">
          {group.kind === 'mcp' ? 'MCP' : '插件'}：{group.provider}
          <span className="hint"> （{names.length}）</span>
        </div>
        <div className="modes-tools-group-actions">
          <button type="button" className="btn small"
            onClick={() => onPatch({ tools: toggleAll(entries, names, !allOn) })}>
            {allOn ? '整组取消' : '整组启用'}
          </button>
          {wild && (
            <button type="button" className={`btn small ${wildOn ? 'primary' : ''}`}
              title={`写入一条 ${wild} 前缀规则：本 server 以后新增的工具也自动放行`}
              onClick={() => onPatch({
                tools: wildOn
                  ? normalizeNames(entries.filter((n) => n !== wild))
                  : normalizeNames([...entries, wild]),
              })}>
              {wildOn ? '取消通配' : '整组通配'}
            </button>
          )}
        </div>
      </div>
      <div className="tool-policy-list">
        {group.items.map((t) => (
          <ToolRow key={t.name} name={t.name} description={t.description}
            listed={entries.includes(t.name)}
            covered={entryCovers(t.name, entries) && !entries.includes(t.name)}
            onToggle={(checked) => onPatch({
              tools: checked
                ? normalizeNames([...entries, t.name])
                : normalizeNames(entries.filter((n) => n !== t.name)),
            })} />
        ))}
      </div>
    </div>
  )
}

/// 白名单里**通配项**的清单与手工添加。与 `settingsModes.jsx::WildcardList` 同形同义。
function WildcardList({ draft, onPatch }) {
  const wild = wildcardEntries(draft.tools)
  const [manual, setManual] = useState('')
  const add = () => {
    const v = manual.trim()
    if (!isWildcardEntry(v)) return
    onPatch({ tools: normalizeNames([...draft.tools, v]) })
    setManual('')
  }
  return (
    <div className="modes-wildcards">
      <div className="mf-title">外部来源通配</div>
      <p className="hint">
        一条通配覆盖整个 MCP server 或插件的**全部工具**（含对端以后新增的），
        写法为 <code>mcp__&lt;server&gt;__*</code> 或 <code>ex__&lt;插件&gt;__*</code>。
      </p>
      {wild.length === 0 && <p className="hint">（没有通配项）</p>}
      {wild.map((w) => (
        <div key={w} className="modes-wildcard-row">
          <code>{w}</code>
          <button type="button" className="btn small"
            onClick={() => onPatch({ tools: normalizeNames(draft.tools.filter((n) => n !== w)) })}>
            移除
          </button>
        </div>
      ))}
      <div className="modes-wildcard-add">
        <input value={manual} placeholder="mcp__github__*"
          onChange={(e) => setManual(e.target.value)}
          onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); add() } }} />
        <button type="button" className="btn small"
          disabled={!isWildcardEntry(manual)} onClick={add}>添加通配</button>
      </div>
      {!!manual.trim() && !isWildcardEntry(manual) && (
        <p className="hint modes-err">
          只接受外部来源前缀通配（末尾一个 <code>*</code>，前缀以 <code>mcp__</code> 或
          <code>ex__</code> 开头）。
        </p>
      )}
    </div>
  )
}

/// 新建类型表单：**可从零开始，也可以以现有类型为模板**（含内置四类——它们只读但可复制，
/// 而它们恰好是最有参考价值的样板）。用内联展开块而不是弹窗：它是本分区内的一次输入。
///
/// 名字判据走**共享实现** `definitionNameConflict`（与「模式」分区同一份）：两处各写一份
/// 必然分叉，而分叉的症状是「同一个名字在一个分区能建、在另一个分区被拦」。
/// 后端的写侧事实：落点是**目标作用域**那一层，因此「另一层已有同名」是合法的本层新建
/// （项目级覆盖全局），只有**同层同名**才是覆盖、只有**内置名**才是硬拒。
function NewAgentForm({ agents, scope, globalDir, onSubmit, onCancel, busy }) {
  const [name, setName] = useState('')
  // 模板名（'' = 从零开始）。拷贝在提交时做，这样用户改了名字才发现冲突也不必重选模板。
  const [template, setTemplate] = useState('')
  const trimmed = String(name || '').trim()
  const validateErr = validateAgentName(trimmed)
  const templateOptions = Array.isArray(agents) ? agents : []
  // 保留名**由清单自己带出来**（`builtin: true`），不在这里硬编码四类名字：
  // 硬编码会在后端新增内置类型时静默失效（界面允许输入 → 保存 400）。
  const reservedNames = templateOptions.filter((a) => a.builtin).map((a) => a.name)
  const conflict = definitionNameConflict(trimmed, {
    items: templateOptions,
    scope,
    reservedNames,
    reservedMessage:
      '内置四类（general / explore / research / plan）的定义由宿主代码声明，不可改写；' +
      '想定制请换一个不重名的名字新建一份（也可以先把它作为模板）',
  })
  const err = trimmed ? (validateErr || (conflict?.blocking ? conflict.message : '')) : ''
  const canSubmit = !!trimmed && !validateErr && !conflict?.blocking && !busy
  const target = scope === 'global'
    ? (globalDir ? `${globalDir}/<类型名>.md` : '<数据目录>/agents/<类型名>.md')
    : '.coder/agents/<类型名>.md'
  const picked = templateOptions.find((a) => a.name === template) || null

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
      <label>
        <span>复制自</span>
        <select value={template} onChange={(e) => setTemplate(e.target.value)}>
          <option value="">（从零开始：空指令 + 不限制工具）</option>
          {templateOptions.map((a) => (
            <option key={a.name} value={a.name}>
              {a.name}{agentSourceLabel(a) ? `（${agentSourceLabel(a)}）` : ''}
            </option>
          ))}
        </select>
        <small>
          {picked
            ? `会照抄它的指令正文与工具白名单（${picked.tools?.length || 0} 项）；` +
              '「一句话职责」与「何时选用」**不复制**——它们是模型选型的依据，照抄会让两个类型难以区分。'
            : '模板只影响复制过去的字段：指令正文 + 工具白名单。'}
        </small>
      </label>
      {err && <p className="hint modes-err">{err}</p>}
      {conflict && !conflict.blocking && (
        <p className="hint modes-warn">{conflict.message}</p>
      )}
      <div className="modes-new-actions">
        <button type="button" className="btn small" onClick={onCancel}>取消</button>
        <button type="button" className="btn small primary" disabled={!canSubmit}
          onClick={() => { if (canSubmit) onSubmit(trimmed, template || '') }}>
          {busy ? '读取模板…' : '新建'}
        </button>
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
        <span>工具白名单</span>
        <div className="modes-ro-value">
          {Array.isArray(agent.tools) && agent.tools.length
            ? `${agent.tools.length} 项：${agent.tools.join(' / ')}`
            : '不限制（该类型的子代理可用全部工具）'}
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
  builtinTools,
  externalTools,
  globalDir,
  hasSession,
  cwdMissing,
  onLoadAgent,
  onSave,
  onDelete,
  effective,
  previewBusy,
  onPreview,
  onDeleteShadowed,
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
  // 工具清单与「模式」分区同源同形：内置按 group 分组，外部按提供方分组。
  // **必须在提前 return 之前调用**（hook 调用次数不得随 `panelState` 变化）。
  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])
  const extGroups = useMemo(() => groupExternalTools(externalTools), [externalTools])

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

  // 新建：从零开始，或以某个现有类型为模板（含内置四类——只读但可复制）。
  //
  // 与模式侧不同，这里**不需要再取一次详情**：子代理清单本身就带 `instructions` 与 `tools`
  // （见 `agents_admin::agents_payload`），清单行就是完整的可复制源。所以是同步的。
  const onCreate = (name, templateName) => {
    const template = (agents || []).find((a) => a.name === templateName) || null
    setSelectedName(name)
    setDraft(agentDraftFrom(template, name))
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
          原因文案由后端给（唯一出处），前端不再另写一版——两版必然漂移。
          这里还给出**删除入口**：说清「这份文件不生效，不需要就删掉」而不给删的按钮，
          等于让用户自己去文件管理器找路径——而「改了个没反应的文件」最想做的正是删掉它。
          `scope` 由后端下发（它知道文件在哪一层），前端**不从路径反推**：反推的后果是删错层。 */}
      {Array.isArray(shadowed) && shadowed.length > 0 && (
        <div className="modes-shadowed">
          <div className="mf-title">⚠ 有 {shadowed.length} 份定义文件不会生效</div>
          {shadowed.map((s) => (
            <div key={s.file} className="modes-shadowed-item">
              <p className="hint modes-warn" style={{ margin: 0 }}>
                <code>{s.file}</code>
                <br />{s.reason}
              </p>
              <button type="button" className="btn small danger"
                disabled={deleting || !s.scope}
                onClick={() => onDeleteShadowed(s)}>
                删除这份文件
              </button>
            </div>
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
              agents={agents}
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
            <>
              <AgentReadOnlyView agent={detailFor} />
              {/* 内置四类只读，但「它实际能调用哪些工具」仍要能看——这是选用/照它建变体前该知道的事。 */}
              <EffectivePanel title="生效工具预览" effective={effective} busy={previewBusy}
                onRefresh={() => onPreview(selectedName)} />
            </>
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

              {/* 工具白名单：**真门禁**（子代理的 run_exec 按它裁剪）。
                  与「模式」分区的工具权限同一个控件形态与同一份工具清单——
                  两处语法不同会让用户写出「在模式里合法、在子代理里 400」的同一串字符。 */}
              <div className="modes-block">
                <div className="mf-title">工具白名单</div>
                <p className="hint" style={{ marginTop: 0 }}>
                  这是该类型子代理<strong>实际能用</strong>的工具（宿主强制，不是靠提示词自律）：
                  名单外的工具既不下发也不可执行。留空 = 不限制。
                  <br />
                  <strong>它与运行模式无关</strong>：父任务选了什么模式都不会改变这里的边界；
                  想让某种子代理写不了文件，就把写类工具从它的名单里去掉。
                </p>
                <label className="modes-chk">
                  <input type="radio" name="agent-tools-mode"
                    checked={agentToolsMode(effectiveDraft) === 'all'}
                    onChange={() => patchDraft({ tools: [] })} />
                  <span>
                    <b>不限制</b>
                    <small>该类型的子代理可用全部工具（含写文件、执行命令、派发等）</small>
                  </span>
                </label>
                <label className="modes-chk">
                  <input type="radio" name="agent-tools-mode"
                    checked={agentToolsMode(effectiveDraft) === 'list'}
                    onChange={() => patchDraft({
                      // 从「不限制」切到白名单时给一个**可用的起点**：全空名单会让子代理
                      // 一个工具都没有（下发出去它什么也做不了，且没有任何报错）。
                      // 起始值取「收起写类与执行类之外的全部常用只读工具」——最保守又可用。
                      tools: effectiveDraft.tools.length ? effectiveDraft.tools : ['read_file', 'list_dir', 'search_code'],
                    })} />
                  <span>
                    <b>白名单</b>
                    <small>只放行下面勾选的工具</small>
                  </span>
                </label>

                {agentToolsMode(effectiveDraft) === 'list' && (
                  <div className="modes-tools">
                    {groups.length === 0 && (
                      <p className="hint">读不到工具清单（见浏览器控制台），并非「没有工具」。</p>
                    )}
                    {groups.map((g) => (
                      <div key={g.group} className="modes-tools-group">
                        <div className="mf-title">{g.group}</div>
                        <div className="tool-policy-list">
                          {g.items.map((t) => (
                            <ToolRow key={t.name} name={t.name} description={t.description}
                              listed={effectiveDraft.tools.includes(t.name)}
                              covered={entryCovers(t.name, effectiveDraft.tools)
                                && !effectiveDraft.tools.includes(t.name)}
                              onToggle={(checked) => patchDraft({
                                tools: checked
                                  ? normalizeNames([...effectiveDraft.tools, t.name])
                                  : effectiveDraft.tools.filter((n) => n !== t.name),
                              })} />
                          ))}
                        </div>
                      </div>
                    ))}
                    {extGroups.length === 0 && (
                      <p className="hint">
                        （当前没有已连接的 MCP / 插件工具可勾；白名单里仍可手工写通配项——
                        在下方「外部来源通配」里添加，或先到「MCP 服务器 / 工具插件」分区把服务接上。）
                      </p>
                    )}
                    {extGroups.map((g) => (
                      <ExternalGroup key={`${g.kind}:${g.provider}`} group={g}
                        draft={effectiveDraft} onPatch={patchDraft} />
                    ))}
                    <WildcardList draft={effectiveDraft} onPatch={patchDraft} />
                    <p className="hint">
                      MCP 与插件工具同样受这份名单管辖（绝对白名单，名单外不下发）；
                      写法与「模式」分区一致，含 <code>mcp__&lt;server&gt;__*</code> 通配。
                    </p>
                  </div>
                )}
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

              {/* 生效预览（共享组件）：把这个类型的 `tools`（**真门禁**）实际放行/拦下什么摆出来。
                  它按**已保存**的定义算，草稿未保存时面板会如实说明。 */}
              <EffectivePanel title="生效工具预览" effective={effective} busy={previewBusy}
                dirty={dirty} onRefresh={() => onPreview(selectedName)} />
            </>
          )}
        </div>
      </div>
    </div>
  )
}
