// 设置页「子代理」分区的受控展示组件。
//
// 契约与 settingsModes.jsx 一致：数据与回调全由 App 注入，本模块只持有
// 「哪一项选中」「新建表单是否展开」这类局部 UI 状态。不持有全局状态，不直接调 API。
//
// 2026-10-11 第四次重写：与「模式」分区同步换成 扁平两节 + 单栏紧凑编辑页
// （两个分区是同一类东西——文件式定义的可写编辑器——形态必须同步，否则又是一次
// 「同一件事在两页长得不一样」）。
import React, { useState, useEffect, useMemo } from 'react'
import {
  validateAgentName, agentDraft, agentDraftFrom, agentPayload, agentDirty, agentToolsMode,
  canEditAgent, canDeleteAgent, scopeOfAgentSource,
  instructionsBytes, instructionsTooLong, instructionsEmpty,
  INSTRUCTIONS_MAX_BYTES,
} from './agentEditor.js'
import { errorMessage, groupCatalog, groupExternalTools } from './toolsCatalog.js'
// 工具白名单选择器与「模式」分区**共用同一个组件**（各写一份已实测漂移）。
import { ToolPickerBody } from './settingsToolPicker.jsx'
// 作用域的**两种**呈现（「模式」分区共用同一份）：只在新建时可选，已有定义只显示它属于哪层。
import { LayerTag, ScopePicker, TemplatePicker } from './settingsScope.jsx'
// 清单按「自定义 / 内置」两节分组的判据与「模式」分区共用（`scopeGroups.js`）。
import { groupItemsBySection, SECTION_LABEL, itemKeyOf, scopeKeyOfItem } from './scopeGroups.js'
// 生效预览面板与「模式」分区**共用同一个组件**（两处回答的是同一个问题）。
import { EffectivePanel } from './settingsEffective.jsx'
import { PromptPreviewPanel } from './settingsPromptPreview.jsx'
// 列表行 / 编辑页骨架：与「模式」分区**共用同一套**。
import {
  SectionShell, ListToolbar, ListRow, ListGroup,
  EditorTopBar, EditorBlock, EditorActions,
} from './settingsSplit.jsx'
// 「新建」时的名字判据与「模式」分区共用同一份实现。
import { definitionNameConflict } from './definitionNames.js'

/// 新建类型表单：**可从零开始，也可以以现有类型为模板**（含内置类型——它们只读但可复制，
/// 而内置只读类型 `explore` 的 `tools` 恰好就是「只读」该怎么写）。
/// 层的选择器也在这个表单里（用户是在这里决定「要建什么」的，填写途中就该能看到并改掉落点）。
function NewAgentForm({ agents, scope, canWriteProject, globalDir, onScopeChange, onSubmit, onCancel, busy }) {
  const [name, setName] = useState('')
  // 模板名（'' = 从零开始）。拷贝在提交时做，这样用户改了名字才发现冲突也不必重选模板。
  const [template, setTemplate] = useState('')
  const trimmed = String(name || '').trim()
  const validateErr = validateAgentName(trimmed)
  const templateOptions = Array.isArray(agents) ? agents : []
  // 保留名**由清单自己带出来**（`builtin: true`），不硬编码：硬编码会在后端新增内置类型时静默失效。
  const reservedNames = templateOptions.filter((a) => a.builtin).map((a) => a.name)
  const conflict = definitionNameConflict(trimmed, {
    items: templateOptions,
    scope,
    reservedNames,
    reservedMessage:
      '内置类型（general / explore）的定义由宿主代码声明，不可改写；' +
      '想定制请换一个不重名的名字新建一份（也可以先把它作为模板）',
  })
  const err = trimmed ? (validateErr || (conflict?.blocking ? conflict.message : '')) : ''
  const canSubmit = !!trimmed && !validateErr && !conflict?.blocking && !busy
  const target = scope === 'global'
    ? (globalDir ? `${globalDir}/<类型名>.md` : '<数据目录>/agents/<类型名>.md')
    : '.coder/agents/<类型名>.md'
  const picked = templateOptions.find((a) => itemKeyOf(a) === template) || null

  return (
    <div className="modes-new-form">
      <ScopePicker scope={scope} onChange={onScopeChange} canWriteProject={canWriteProject} />
      <label>
        <span>类型名 <b>*</b></span>
        <input
          value={name}
          placeholder="例如：db-migrator / sql-reviewer / rust-helper"
          autoComplete="off"
          autoFocus
          onChange={(e) => setName(e.target.value)}
        />
        <small>
          写入 <code>{target}</code>；只能用字母、数字与 <code>- _ .</code>（
          <b>不支持中文与空格</b>），不得以 <code>.</code> 开头。
          内置类型（general / explore）是保留名。
        </small>
      </label>
      <div className="modes-new-field">
        <span>复制自</span>
        <TemplatePicker
          value={template}
          onChange={setTemplate}
          items={templateOptions}
          itemKey={itemKeyOf}
          itemName={(a) => a.name}
          itemMeta={(a) => `${a.source === 'global' ? '全局' : a.source === 'workspace' ? '项目级' : '内置'} · ${Array.isArray(a.tools) ? `${a.tools.length} 项工具` : '不限制工具'}`}
          emptyLabel="空指令 + 不限制工具"
        />
        {picked && (
          <small>
            复制它的指令正文与工具白名单（{picked.tools?.length || 0} 项）；
            「一句话职责」与「何时选用」不复制（它们是模型选型依据，照抄会让两个类型难以区分）。
          </small>
        )}
      </div>
      {err && <p className="hint modes-err">{err}</p>}
      {conflict && !conflict.blocking && (
        <p className="hint modes-warn">{conflict.message}</p>
      )}
      <div className="modes-new-actions">
        <button type="button" className="btn small" onClick={onCancel}>取消</button>
        <button type="button" className="btn small primary" disabled={!canSubmit}
          onClick={() => { if (canSubmit) onSubmit(trimmed, picked ? picked.name : '') }}>
          {busy ? '读取模板…' : '新建'}
        </button>
      </div>
    </div>
  )
}

/// 清单**行**：名字 + 层小徽标 + 职责副标题，右侧「编辑 / 删除」两个按钮。
/// 内置类型无文件载体：后端 PUT/DELETE 都 400，两个按钮都禁用。
///
/// 副标题优先用「一句话职责」（那是这条类型存在的理由，也是主代理选型的依据）；
/// 没有职责时如实给「未声明职责」——留空会让这一行在视觉上塌成单行。
function AgentRow({ agent, onEdit, onDelete }) {
  const badges = []
  if (agent.source === 'workspace') badges.push(<span key="ws" className="modes-tier">项目级</span>)
  if (agent.source === 'global') badges.push(<span key="gl" className="modes-tier">全局</span>)
  if (agent.builtin) badges.push(<span key="bi" className="modes-tier">{agent.file ? '内置·已覆盖' : '内置'}</span>)
  const toolCount = Array.isArray(agent.tools) ? agent.tools.length : 0
  if (toolCount > 0) badges.push(<span key="tt" className="modes-tier">{toolCount} 工具</span>)

  const locked = agent.builtin === true && !agent.file
  const desc = String(agent.description || '').trim()
  return (
    <ListRow
      name={agent.name}
      subtitle={desc || '未声明职责'}
      badges={badges}
      actions={(
        <>
          <button type="button" className="btn small" onClick={onEdit}>编辑</button>
          <button type="button" className="btn small danger" disabled={locked}
            title={locked ? '内置子代理类型的定义由宿主代码声明，不可删除' : '删除定义文件'}
            onClick={onDelete}>删除</button>
        </>
      )}
    />
  )
}

/// 内置类型的**只读快照**：用格式展示定义，不渲染任何可改控件。
function AgentReadOnlyView({ agent }) {
  return (
    <div className="modes-readonly" data-testid="agent-readonly">
      <p className="hint modes-info">
        <b>内置子代理类型，定义不可修改。</b>
        需要不同配置时，请返回列表点「＋ 新建类型」建一个自定义类型（名字不要与内置类型重名）。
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
        <span>系统提示词（指令的第一部分）</span>
        <pre className="modes-ro-prompt">{agent.instructions || '（无）'}</pre>
      </label>
      <p className="hint">
        上面这段就是指令的第一部分（角色定义）；后两部分——工作目录/系统与项目上下文——由宿主接在正文之后。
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
  promptPreview,
  promptPreviewBusy,
  onPreviewPrompt,
  onDeleteShadowed,
  saving,
  deleting,
  error,
  success,
}) {
  const [selectedName, setSelectedName] = useState(null)
  // 选中的那一层（`project` / `global` / `builtin`）：编辑器按 (层, 名字) 寻址。
  const [detailScope, setDetailScope] = useState('project')
  const [showNew, setShowNew] = useState(false)
  const [draft, setDraft] = useState(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [newScope, setNewScope] = useState(() => (hasSession ? 'project' : 'global'))
  const [filter, setFilter] = useState('')
  const [view, setView] = useState('list')
  // 列表行「删除」的二次确认：记住是**哪一行**在确认。用 (层,名字) 而非纯名字。
  const [confirmRow, setConfirmRow] = useState(null)
  // 工具白名单展开态（与「模式」分区同一处理：默认收成摘要条）。
  const [toolsOpen, setToolsOpen] = useState(false)

  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])
  const extGroups = useMemo(() => groupExternalTools(externalTools), [externalTools])
  const sections = useMemo(() => groupItemsBySection(agents), [agents])
  const visibleSections = useMemo(() => {
    const q = filter.trim().toLowerCase()
    if (!q) return sections
    return sections.map((g) => ({
      ...g,
      items: g.items.filter((a) =>
        [a.name, a.description, a.when_to_use]
          .some((v) => String(v || '').toLowerCase().includes(q))),
    }))
  }, [sections, filter])

  // 切换新建层只改变新定义的落点；表单已输入的名字与模板必须保留。
  // 旧版在这里 `setShowNew(false)`，用户一点击「全局」整张新建卡就消失，
  // 等于把一个选择操作错误地做成了取消操作。
  const onSwitchNewScope = (next) => {
    if (next === newScope) return
    setNewScope(next)
  }

  // 点「编辑」：拉**那一层**的详情并切到编辑页。
  // **必须带上该条自己的层**：两层同名时按名读只能拿到生效的那一份。
  // **内置条目例外**（与「模式」分区同一处修复）：传 project 在无工作区会话下会吃
  // 「需要 cwd」的 400——内置直接不带 scope。
  const onSelect = (agent) => {
    const layer = scopeKeyOfItem(agent)
    setSelectedName(agent.name)
    setDetailScope(layer)
    setDraft(null)
    setConfirmDelete(false)
    setConfirmRow(null)
    setToolsOpen(false)
    setView('editor')
    onLoadAgent(agent.name, layer === 'builtin' ? '' : layer)
  }

  // 点「删除」（列表行）：调后端删除**该条自己那一层**的定义文件。二次确认在行内完成。
  const onDeleteFromRow = (agent) => {
    const layer = scopeOfAgentSource(agent.source)
    setConfirmRow(null)
    onDelete(agent.name, layer)
  }

  // 从编辑页返回列表：清掉选中与草稿（再进来时重新拉详情，不带着上一次的编辑态）。
  const backToList = () => {
    setView('list')
    setSelectedName(null)
    setDraft(null)
    setConfirmDelete(false)
    setToolsOpen(false)
  }

  // currentAgent 必须同时匹配名字与层：只按名字匹配时，两层同名会让编辑页显示另一层的内容。
  // 层判定用 scopeKeyOfItem（三态），与 onSelect 存下的 detailScope 同源。
  const detailFor = currentAgent && currentAgent.name === selectedName
    && scopeKeyOfItem(currentAgent) === detailScope
    ? currentAgent
    : null
  const effectiveDraft = draft || (detailFor ? agentDraft(detailFor) : null)

  // 服务端详情每次重新拉回都作废本地草稿：保存后若不丢弃，编辑器会继续显示用户改前的那一份，
  // 而落盘的可能是被后端归一过的另一份——界面与磁盘分叉。
  useEffect(() => {
    setDraft(null)
    setConfirmDelete(false)
  }, [currentAgent])

  const patchDraft = (patch) => {
    if (!effectiveDraft) return
    setDraft({ ...effectiveDraft, ...patch })
  }

  // 新建：从零开始，或以某个现有类型为模板（含内置类型——只读但可复制）。
  //
  // 与模式侧不同，这里**不需要再取一次详情**：子代理清单本身就带 `instructions` 与 `tools`
  // （见 `agents_admin::agents_payload`），清单行就是完整的可复制源。所以是同步的。
  const onCreate = (name, templateName) => {
    const template = (agents || []).find((a) => a.name === templateName) || null
    setSelectedName(name)
    setDetailScope(newScope)
    setDraft(agentDraftFrom(template, name))
    setShowNew(false)
    setConfirmDelete(false)
    setView('editor')
  }

  // 守卫：**没有工作区时不再整页挡掉**（与「模式」分区同一处修改）。
  if (cwdMissing) {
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
  const readOnlyBuiltin = !isNew && !canEditAgent(detailFor)
  // 保存 / 删除作用到**哪一层**：新建用用户选的那一层；已有定义恒用它自己那一层。
  const writeScope = isNew ? newScope : scopeOfAgentSource(detailFor?.source || '')

  const detailLayerBadge = isNew
    ? <span className="badge">未保存</span>
    : detailFor?.source
      ? (
        <span className={`badge ${detailFor.source === 'global' ? 'scope-global' : detailFor.source === 'workspace' ? 'scope-project' : ''}`}>
          {detailFor.source === 'global' ? '全局层定义'
            : detailFor.source === 'workspace' ? '项目级定义'
            : '内置定义（无文件）'}
        </span>
      )
      : null

  // 工具白名单摘要条（与「模式」分区同一形态）。
  const toolCount = agentToolsMode(effectiveDraft) === 'list'
    ? (Array.isArray(effectiveDraft?.tools) ? effectiveDraft.tools.length : 0)
    : 0

  return (
    <div className="settings-form modes-section">
      <SectionShell
        view={view}
        list={
          <>
            {error && <p className="hint modes-err">⚠ {errorMessage(error)}</p>}
            {success && <p className="hint modes-ok">✓ {success}</p>}

            {/* 被忽略的定义文件（同名冲突）。**必须显示**：子代理的内置类型不可被文件覆盖，
                被挡掉的文件若不说出来，用户看到的就是「我改了那个文件，一点变化都没有」。
                原因文案由后端给（唯一出处），前端不另写一版。`scope` 由后端下发，
                前端**不从路径反推**：反推的后果是删错层。 */}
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

            <ListToolbar
              filter={filter}
              onFilter={setFilter}
              placeholder="筛选类型名或职责…"
              action={(
                <button type="button" className="btn small primary"
                  disabled={!!showNew}
                  onClick={() => { setShowNew(true); setDraft(null); setConfirmDelete(false); }}>
                  ＋ 新建类型
                </button>
              )}
            />
            {showNew && (
              <NewAgentForm
                agents={agents}
                scope={newScope}
                canWriteProject={!!hasSession}
                globalDir={globalDir}
                onScopeChange={onSwitchNewScope}
                onSubmit={onCreate}
                onCancel={() => setShowNew(false)}
              />
            )}

            {(agents || []).length === 0
              ? <p className="hint">（读不到类型清单）</p>
              : visibleSections.every((g) => g.items.length === 0)
                ? (
                  <p className="hint">
                    没有匹配「<b>{filter}</b>」的类型。
                    <button type="button" className="btn small modes-filter-clear"
                      onClick={() => setFilter('')}>清除筛选</button>
                  </p>
                )
                : (
                  <div className="modes-list">
                    {visibleSections.map((g) => (
                      <ListGroup
                        key={g.key}
                        label={SECTION_LABEL[g.key]}
                        count={g.items.length}
                        note={g.key === 'builtin' ? '定义由宿主代码声明，不可改写' : undefined}
                      >
                        {g.items.length === 0 && g.key === 'custom' && (
                          <p className="hint modes-group-empty">
                            还没有自定义类型。点上方「＋ 新建类型」（可先拿内置 explore 当模板改一个只读变体）。
                          </p>
                        )}
                        {g.items.map((a) => {
                          const rowKey = itemKeyOf(a)
                          return (
                            <React.Fragment key={rowKey}>
                              <AgentRow
                                agent={a}
                                onEdit={() => onSelect(a)}
                                onDelete={() => setConfirmRow(rowKey)}
                              />
                              {confirmRow === rowKey && (
                                <div className="modes-row-confirm">
                                  <span className="hint modes-warn">
                                    确认删除{scopeOfAgentSource(a.source) === 'global' ? '全局' : '项目级'}层的
                                    「{a.name}」定义文件？不可撤销。
                                  </span>
                                  <button type="button" className="btn danger small" disabled={deleting}
                                    onClick={() => onDeleteFromRow(a)}>{deleting ? '删除中…' : '确认删除'}</button>
                                  <button type="button" className="btn small"
                                    onClick={() => setConfirmRow(null)}>取消</button>
                                </div>
                              )}
                            </React.Fragment>
                          )
                        })}
                      </ListGroup>
                    ))}
                  </div>
                )}
          </>
        }
        editor={
          <>
            <EditorTopBar
              onBack={backToList}
              name={selectedName || '<类型名>'}
              badges={detailLayerBadge}
            />

            {!selectedName ? (
              <p className="hint">没有选中的类型。</p>
            ) : !effectiveDraft ? (
              <p className="hint">正在读取该类型的详情…</p>
            ) : readOnlyBuiltin ? (
              <div className="modes-editorbody">
                <AgentReadOnlyView agent={detailFor} />
                {/* 内置类型只读，但「它实际能调用哪些工具」仍要能看。 */}
                <EffectivePanel title="生效工具预览" effective={effective} busy={previewBusy}
                  onRefresh={() => onPreview(selectedName)} />
                <PromptPreviewPanel data={promptPreview} busy={promptPreviewBusy}
                  onRefresh={() => onPreviewPrompt('agent', selectedName)} />
              </div>
            ) : (
              <div className="modes-editorbody">
                {/* 层：只读结论（保存/删除恒作用在它自己那一层）。 */}
                <p className="modes-layer-line">
                  <LayerTag layer={writeScope} file={detailFor?.file} />
                  {isNew && <span className="modes-layer-line-note">（保存后写入这一层）</span>}
                </p>

                {/* ① 身份信息：决定主代理「能不能挑中它」。 */}
                <EditorBlock title="一句话职责"
                  hint="显示在子代理清单里，是主代理派发 `spawn_subagent` 时挑类型的依据。">
                  <input
                    value={effectiveDraft.description}
                    placeholder="例如：数据库迁移专家"
                    onChange={(e) => patchDraft({ description: e.target.value })}
                  />
                </EditorBlock>
                <EditorBlock title="何时选用">
                  <input
                    value={effectiveDraft.whenToUse}
                    placeholder="可选：什么情况下该挑这个类型（也进清单）"
                    onChange={(e) => patchDraft({ whenToUse: e.target.value })}
                  />
                </EditorBlock>

                {/* ② 工具白名单：**真门禁**（子代理的 run_exec 按它裁剪），默认收成摘要条。 */}
                <EditorBlock title="工具白名单"
                  hint="名单外的工具既不下发也不可执行（宿主强制）。留空 = 不限制。与运行模式无关：想让某种子代理写不了文件，就把写类工具从名单里去掉。">
                  <label className="modes-chk">
                    <input type="radio" name="agent-tools-mode"
                      checked={agentToolsMode(effectiveDraft) === 'all'}
                      onChange={() => { patchDraft({ tools: [] }); setToolsOpen(false) }} />
                    <span><b>不限制</b> — 该类型的子代理可用全部工具</span>
                  </label>
                  <label className="modes-chk">
                    <input type="radio" name="agent-tools-mode"
                      checked={agentToolsMode(effectiveDraft) === 'list'}
                      onChange={() => {
                        patchDraft({
                          // 从「不限制」切到白名单时给一个**可用的起点**：全空名单会让子代理
                          // 一个工具都没有（下发出去它什么也做不了，且没有任何报错）。
                          tools: effectiveDraft.tools.length ? effectiveDraft.tools : ['read_file', 'list_dir', 'search_code'],
                        })
                        setToolsOpen(true)
                      }} />
                    <span><b>白名单</b> — 只放行选中的工具</span>
                  </label>
                  {agentToolsMode(effectiveDraft) === 'list' && (
                    <div className="modes-tools-toggle">
                      <button type="button" className="btn small modes-tools-toggle-btn"
                        aria-expanded={toolsOpen}
                        onClick={() => setToolsOpen((v) => !v)}>
                        {toolsOpen ? '收起白名单' : '管理白名单'}（已选 {toolCount} 项）
                      </button>
                      {toolsOpen && (
                        <ToolPickerBody
                          draft={effectiveDraft}
                          onPatch={patchDraft}
                          groups={groups}
                          extGroups={extGroups}
                          emptyBuiltinHint="读不到工具清单（见浏览器控制台），并非「没有工具」。"
                          outro={(
                            <p className="hint">
                              MCP 与插件工具同样受这份名单管辖（绝对白名单，名单外不下发）；
                              写法与「模式」分区一致，含 <code>mcp__&lt;server&gt;__*</code> 通配。
                            </p>
                          )}
                        />
                      )}
                    </div>
                  )}
                </EditorBlock>

                {/* ③ 系统提示词：指令的**第一部分**（角色定义）；后两部分由宿主接在正文之后。 */}
                <EditorBlock title="系统提示词"
                  hint="这里写指令的第一部分：这个子代理类型的角色定义。工作目录/系统与项目上下文由宿主补在正文之后（想在指定位置出现就写 {{env}} / {{project_context}} 占位符）。不能为空。">
                  <textarea
                    className="modes-prompt"
                    value={effectiveDraft.instructions}
                    placeholder="指令的第一部分：职责、工作方式、工具纪律、汇报格式。不能为空。"
                    onChange={(e) => patchDraft({ instructions: e.target.value })}
                  />
                  <p className={`hint modes-tiny ${oversize || emptyBody ? 'modes-err' : ''}`}>
                    {bytes} / {INSTRUCTIONS_MAX_BYTES} 字节（UTF-8）
                    {oversize && ' — 超出上限，保存前请先精简'}
                    {emptyBody && ' — 不能为空'}
                  </p>
                </EditorBlock>

                {/* ④ 生效预览：页底默认折叠。 */}
                <EffectivePanel title="生效工具预览" effective={effective} busy={previewBusy}
                  dirty={dirty} onRefresh={() => onPreview(selectedName)} />
                {/* ⑤ 指令预览：该类型实际下发的 system 全文（与真实运行同源）。 */}
                <PromptPreviewPanel data={promptPreview} busy={promptPreviewBusy} dirty={dirty}
                  onRefresh={() => onPreviewPrompt('agent', selectedName)} />
              </div>
            )}

            {selectedName && effectiveDraft && !readOnlyBuiltin && (
              <EditorActions>
                <button type="button" className="btn primary"
                  disabled={!dirty || saving || oversize || emptyBody || deleting}
                  onClick={() => onSave(selectedName, agentPayload(effectiveDraft), writeScope)}>
                  {saving ? '保存中…' : (isNew ? '新建类型' : '保存')}
                </button>
                <button type="button" className="btn small" disabled={!dirty || saving}
                  onClick={backToList}>放弃改动</button>
                <span className="spacer" />
                {!isNew && canDeleteAgent(detailFor) && (
                  confirmDelete ? (
                    <>
                      <span className="hint modes-warn">确认删除该{writeScope === 'global' ? '全局' : '项目级'}定义文件？不可撤销。</span>
                      <button type="button" className="btn danger" disabled={deleting}
                        onClick={() => onDelete(selectedName, writeScope)}>{deleting ? '删除中…' : '确认删除'}</button>
                      <button type="button" className="btn small" onClick={() => setConfirmDelete(false)}>取消</button>
                    </>
                  ) : (
                    <button type="button" className="btn danger small"
                      onClick={() => setConfirmDelete(true)}>删除</button>
                  )
                )}
                {!isNew && !readOnlyBuiltin && !canDeleteAgent(detailFor) && (
                  <span className="hint">这个类型没有定义文件（内置定义），不可删除。</span>
                )}
              </EditorActions>
            )}
          </>
        }
      />
    </div>
  )
}
