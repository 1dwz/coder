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
  canEditAgent, canDeleteAgent, scopeOfAgentSource,
  agentPanelState, instructionsBytes, instructionsTooLong, instructionsEmpty,
  agentSourceLabel, INSTRUCTIONS_MAX_BYTES,
} from './agentEditor.js'
import { errorMessage, groupCatalog, groupExternalTools } from './toolsCatalog.js'
// 工具白名单选择器与「模式」分区**共用同一个组件**（各写一份已实测漂移，见 settingsToolPicker.jsx）。
import { ToolPickerBody } from './settingsToolPicker.jsx'
// 作用域切换是**共享组件**（「模式」分区用的是同一个）：两处各写一份已实测漂移
// （按钮文案与提示行不一致），而漂移的症状是「同一件事在两个分区长得不一样」。
import { ScopeSwitch, ScopeMismatchNotice } from './settingsScope.jsx'
// 清单按「定义所在层」分组的判据也与「模式」分区共用（`scopeGroups.js`）。
import { groupItemsByScope, SCOPE_GROUP_LABEL, scopeNameOfItem, scopeViewState } from './scopeGroups.js'
// 生效预览面板与「模式」分区**共用同一个组件**（两处回答的是同一个问题：实际会下发哪些工具、
// 被哪一层拦下、白名单里哪些项命中不了）。
import { EffectivePanel } from './settingsEffective.jsx'
// 两栏骨架 / 列表行 / 编辑页：与「模式」分区**共用同一套**（本次重设计抽出的骨架）。
import {
  SectionShell, ListToolbar, ListRow, ListGroup,
  EditorTopBar, EditorBlock, EditorActions,
} from './settingsSplit.jsx'
// 「新建」时的名字判据与「模式」分区共用同一份实现（同层同名才是覆盖，另一层同名是合法新建）。
import { definitionNameConflict } from './definitionNames.js'

/// 新建类型表单：**可从零开始，也可以以现有类型为模板**（含内置类型——它们只读但可复制，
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
      '内置类型（general / explore）的定义由宿主代码声明，不可改写；' +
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
          不得含路径分隔符或特殊字符。内置类型（general / explore）是保留名，不可重名。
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

/// 清单**行**：标「内置 / 项目级 / 全局」与工具条数，右侧「编辑 / 删除」两个按钮。
/// **来源徽标分色**（与「模式」分区同一套类名）：都写成 `.badge ok` 时项目级与全局同色，
/// 用户看不出这条类型属于哪一层。
///
/// 副标题优先用「一句话职责」（那是这条类型存在的理由，也是主代理选型的依据）；
/// 没有职责时如实给「未声明职责」——留空会让这一行在视觉上塌成单行，与其它行不一致。
function AgentRow({ agent, currentScope, onEdit, onDelete }) {
  const badges = []
  const label = agentSourceLabel(agent)
  if (label.includes('项目')) badges.push(<span key="ws" className="badge scope-project">项目级</span>)
  if (label.includes('全局')) badges.push(<span key="gl" className="badge scope-global">全局</span>)
  if (label.includes('内置')) badges.push(<span key="bi" className="badge">{label}</span>)
  const toolCount = Array.isArray(agent.tools) ? agent.tools.length : 0
  if (toolCount > 0) badges.push(<span key="tt" className="badge">{toolCount} 工具</span>)
  const offScope = !!agent.file && scopeOfAgentSource(agent.source) !== currentScope
  if (offScope) badges.push(<span key="os" className="badge scope-other">非当前层</span>)

  // 内置类型无文件载体：后端 PUT/DELETE 都 400，两个按钮都禁用。
  const locked = agent.builtin === true && !agent.file
  const desc = String(agent.description || '').trim()
  return (
    <ListRow
      name={agent.name}
      subtitle={desc || '未声明职责'}
      badges={badges}
      dim={offScope}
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
        （名字不要与内置类型重名）。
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
  // 清单筛选（纯前端，见 `ListToolbar`）：类型一多时靠分组标题找条目很慢。
  const [filter, setFilter] = useState('')
  // 分区内视图：`'list'` / `'editor'`（全屏编辑页），与「模式」分区同构。
  const [view, setView] = useState('list')
  // 列表行「删除」的二次确认：记住是**哪一行**在确认（`null` = 没有待确认的）。
  const [confirmRow, setConfirmRow] = useState(null)

  const panelState = agentPanelState(hasSession, cwdMissing)
  // 工具清单与「模式」分区同源同形：内置按 group 分组，外部按提供方分组。
  // **必须在提前 return 之前调用**（hook 调用次数不得随 `panelState` 变化）。
  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])
  const extGroups = useMemo(() => groupExternalTools(externalTools), [externalTools])
  // 清单按「定义所在层」分组（与「模式」分区同一份判据与组头文案）。
  // **必须在提前 return 之前调用**。
  const agentGroups = useMemo(() => groupItemsByScope(agents), [agents])
  // 筛选后的分组：筛选只裁剪条目，不改变分组结构（组的顺序与「写入此层」标记仍按完整清单算）。
  // 判据用名称 + 描述 + 选用说明，忽略大小写——用户记得的往往是「它是干嘛的」而不是确切名字。
  const visibleGroups = useMemo(() => {
    const q = filter.trim().toLowerCase()
    if (!q) return agentGroups
    return agentGroups.map((g) => ({
      ...g,
      items: g.items.filter((a) =>
        [a.name, a.description, a.when_to_use]
          .some((v) => String(v || '').toLowerCase().includes(q))),
    }))
  }, [agentGroups, filter])

  // 切换作用域：作废当前选中与草稿（它们的归属可能属于另一层，留着会把改动写错层）。
  const onSwitchScope = (next) => {
    if (next === scope) return
    setScope(next)
    setSelectedName(null)
    setDraft(null)
    setShowNew(false)
    setConfirmDelete(false)
  }

  // 点「编辑」：拉详情并切到编辑页。
  const onSelect = (agent) => {
    setSelectedName(agent.name)
    setDraft(null)
    setConfirmDelete(false)
    setConfirmRow(null)
    setView('editor')
    onLoadAgent(agent.name)
  }

  // 点「删除」（列表行）：调后端删除该层定义文件。二次确认在行内完成（`confirmRow`）。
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
  }

  const detailFor = currentAgent && currentAgent.name === selectedName ? currentAgent : null
  const effectiveDraft = draft || (detailFor ? agentDraft(detailFor) : null)

  // 服务端详情每次重新拉回都作废本地草稿：保存后若不丢弃，编辑器会继续显示用户改前的那一份，
  // 而落盘的可能是被后端归一过的另一份（description 压成单行、tools 排序）——界面与磁盘分叉。
  useEffect(() => {
    setDraft(null)
    setConfirmDelete(false)
  }, [currentAgent])

  // 详情所在层与「一键切到它那一层」：旧实现只给一句「请先切到它所在的作用域」，
  // 而切作用域会清空选中 —— 用户得先记住类型名、切层、再从列表里找回来。
  // 切到的恒是它自己所在的那一层，因此不会把定义写到别处。
  const detailLayerName = detailFor ? scopeNameOfItem(detailFor) : ''
  // 「切层」不清空选中：切到的恒是定义自己那一层，草稿本来就没变（只是之前存不下去）。
  const jumpToDetailScope = () => {
    if (!detailFor) return
    setScope(scopeOfAgentSource(detailFor.source))
    setConfirmDelete(false)
  }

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
    setDraft(agentDraftFrom(template, name))
    setShowNew(false)
    setConfirmDelete(false)
    setView('editor')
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
  // 作用域视图状态（与「模式」分区共用同一份判据，避免两处分叉）。
  const { fileInScope } = scopeViewState(detailFor, scope, isNew)
  // 写侧的**真实落点**（与后端同口径）：全局层目录由服务端下发 `globalDir`，
  // 前端不硬编码数据目录（数据目录可被 `CODER_DATA_DIR` 覆盖）。
  const scopeDir = scope === 'global' ? (globalDir || '<数据目录>/agents') : '.coder/agents'
  const scopeWriteHint = (
    <>
      写入 <code>{scopeDir}/&lt;类型名&gt;.md</code>
      （{scope === 'global' ? '所有工作区共用' : '只属于当前工作区'}）
    </>
  )

  // 编辑页顶栏的层徽标。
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

  return (
    <div className="settings-form modes-section">
      <SectionShell
        view={view}
        list={
          <>
            <p className="hint" style={{ marginTop: 0 }}>
              自定义子代理类型 = <strong>专属指令</strong> + <strong>工具白名单</strong>（后者是真门禁：
              子代理只能用名单内工具）。同一份类型名可以在<strong>两层</strong>各存一份（项目级优先于全局），
              下方按层分组、每行标明属于哪一层。点<strong>编辑</strong>进入编辑页（左上角可返回）。
              <strong>内置类型（general / explore）只读</strong>：定义由宿主代码声明，需要变体请新建一个不重名的类型；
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

            <ListToolbar
              count={(agents || []).length}
              filter={filter}
              onFilter={setFilter}
              placeholder="筛选类型名或职责…"
              action={(
                <button type="button" className="btn small primary"
                  disabled={!!showNew}
                  onClick={() => { setShowNew(true); setDraft(null); setConfirmDelete(false); }}>
                  ＋ 新建
                </button>
              )}
            />
            {showNew && (
              <NewAgentForm
                agents={agents}
                scope={scope}
                globalDir={globalDir}
                onSubmit={onCreate}
                onCancel={() => setShowNew(false)}
              />
            )}

            {/* 读不到清单是异常态（后端至少会给内置类型），此时只给一句总说明：
                再把三个空组都渲染出来等于同一件事说四遍。
                筛选后一条都没有是**另一种**情况：说明筛的是什么、以及怎么退回去。 */}
            {(agents || []).length === 0
              ? <p className="hint">（读不到类型清单）</p>
              : visibleGroups.length === 0
                ? (
                  <p className="hint">
                    没有匹配「<b>{filter}</b>」的类型（筛选只作用于本分区的清单）。
                    <button type="button" className="btn small modes-filter-clear"
                      onClick={() => setFilter('')}>清除筛选</button>
                  </p>
                )
                : (
                  <div className="modes-list">
                    {visibleGroups.map((g) => (
                      <ListGroup
                        key={g.key}
                        label={SCOPE_GROUP_LABEL[g.key]}
                        count={g.items.length}
                        writing={g.key === scope}
                        empty="（本层还没有条目）"
                      >
                        {g.items.map((a) => (
                          <React.Fragment key={`${g.key}:${a.name}`}>
                            <AgentRow
                              agent={a}
                              currentScope={scope}
                              onEdit={() => onSelect(a)}
                              onDelete={() => setConfirmRow(`${g.key}:${a.name}`)}
                            />
                            {confirmRow === `${g.key}:${a.name}` && (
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
                        ))}
                      </ListGroup>
                    ))}
                  </div>
                )}
            <p className="hint">
              内置类型的两个按钮不可用：定义由宿主代码声明，后端同样拒绝改写与删除。
            </p>
          </>
        }
        editor={
          <>
            <EditorTopBar
              onBack={backToList}
              name={selectedName || '<类型名>'}
              badges={detailLayerBadge}
            />

            <div className="modes-editorbody">
              {/* 作用域切换（共享组件）：它决定**写入哪一层**，因此放在编辑页顶部——
                  与它真正影响的那几个动作（保存 / 删除）在同一屏里。 */}
              <ScopeSwitch scope={scope} onChange={onSwitchScope} hint={scopeWriteHint} />

              {!selectedName ? (
                <p className="hint">没有选中的类型。</p>
              ) : !effectiveDraft ? (
                <p className="hint">正在读取该类型的详情…</p>
              ) : readOnlyBuiltin ? (
                <div className="modes-editorcols">
                  <div className="modes-editorfields">
                    <AgentReadOnlyView agent={detailFor} />
                  </div>
                  <aside className="modes-editoraside">
                    {/* 内置类型只读，但「它实际能调用哪些工具」仍要能看——这是选用/照它建变体前该知道的事。 */}
                    <EffectivePanel title="生效工具预览" effective={effective} busy={previewBusy}
                      onRefresh={() => onPreview(selectedName)} />
                  </aside>
                </div>
              ) : (
                <div className="modes-editorcols">
                  <div className="modes-editorfields">
                    {/* ① 身份信息：决定主代理「能不能挑中它」。 */}
                    <EditorBlock title="选型信息" hint="这两项进主代理的「可用子代理类型」清单，是它决定挑哪个类型的依据。">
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
                    </EditorBlock>

                    {/* ② 能力边界：工具白名单是**真门禁**（子代理的 run_exec 按它裁剪）。
                        与「模式」分区的工具权限同一个控件形态与同一份工具清单——
                        两处语法不同会让用户写出「在模式里合法、在子代理里 400」的同一串字符。 */}
                    <EditorBlock title="工具白名单">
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
                    </EditorBlock>

                    {/* ③ 指令正文：这条类型的能力边界之外，「它该怎么干活」。 */}
                    <EditorBlock title="专属指令正文" hint="不能为空：空正文的定义读回时会被跳过，等于存了个看不见的类型。">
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
                    </EditorBlock>
                  </div>

                  <aside className="modes-editoraside">
                    {/* 生效预览（共享组件）：把这个类型的 `tools`（**真门禁**）实际放行/拦下什么摆出来。
                        它按**已保存**的定义算，草稿未保存时面板会如实说明。 */}
                    <EffectivePanel title="生效工具预览" effective={effective} busy={previewBusy}
                      dirty={dirty} onRefresh={() => onPreview(selectedName)} />
                  </aside>
                </div>
              )}
            </div>

            {selectedName && effectiveDraft && !readOnlyBuiltin && (
              <EditorActions>
                <button type="button" className="btn primary"
                  disabled={!dirty || saving || oversize || emptyBody || deleting || !fileInScope}
                  onClick={() => onSave(selectedName, agentPayload(effectiveDraft), scope)}>
                  {saving ? '保存中…' : (isNew ? '新建类型' : '保存类型')}
                </button>
                <button type="button" className="btn small" disabled={!dirty || saving}
                  onClick={backToList}>放弃改动</button>
                {!isNew && !fileInScope && (
                  <ScopeMismatchNotice layerName={detailLayerName} scope={scope}
                    onJump={jumpToDetailScope} />
                )}
                <span className="spacer" />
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
              </EditorActions>
            )}
          </>
        }
      />
    </div>
  )
}
