// 设置页「模式」分区的受控展示组件。
//
// 契约与 settingsCatalog.jsx / settingsCards.jsx 完全一致：数据与回调全由 App 注入，
// 本模块只持有「哪一项选中」「新建表单是否展开」这类局部 UI 状态。
// 不持有全局状态，不直接调用 API。
//
// 2026-10-11 第四次重写（用户拍板：扁平列表 + 单栏紧凑编辑页）：
//   列表 = 「自定义 / 内置 · 只读」两节，层降级为行内小徽标；
//   编辑页 = 单栏，技能策略变下拉、工具白名单默认收成摘要条、生效预览折叠到页底。
import React, { useState, useMemo, useEffect } from 'react'
import {
  validateModeName, modeDraft, modeDraftFrom, modePayload, modeDirty,
  canDelete, canEdit, scopeOfSource, skillsDraft, PROMPT_MAX_BYTES, promptBytes, promptTooLong,
  wildcardEntries,
  toolsSummary,
} from './modeEditor.js'
import { errorMessage, groupCatalog, groupExternalTools } from './toolsCatalog.js'
// 工具白名单选择器是**共享组件**（「子代理」分区用的是同一份）：两处各写一份已实测漂移，
// 成因与不可再分开的理由见 settingsToolPicker.jsx 头部。
import { ToolPickerBody } from './settingsToolPicker.jsx'
// 作用域的**两种**呈现（「子代理」分区共用同一份）：只在新建时可选，已有定义只显示它属于哪层。
import { LayerTag, ScopePicker, TemplatePicker } from './settingsScope.jsx'
// 清单按「自定义 / 内置」两节分组的判据与「子代理」分区共用（`scopeGroups.js`）。
import { groupItemsBySection, SECTION_LABEL, scopeNameOfItem, itemKeyOf, scopeKeyOfItem } from './scopeGroups.js'
// 生效预览面板是**共享组件**（「子代理」分区用的是同一个）：两处回答的是同一个问题，
// 各写一份必然漂移，而漂移的症状是「同一件事在两页给出不同答案」。
import { EffectivePanel } from './settingsEffective.jsx'
import { PromptPreviewPanel } from './settingsPromptPreview.jsx'
// 列表行 / 编辑页骨架：与「子代理」分区**共用同一套**。
import {
  SectionShell, ListToolbar, ListRow, ListGroup,
  EditorTopBar, EditorBlock, EditorActions,
} from './settingsSplit.jsx'
// 「新建」时的名字判据与「子代理」分区共用同一份实现。
import { definitionNameConflict } from './definitionNames.js'

/// 新建模式表单：**可从零开始，也可以以现有模式为模板**（含内置模式——它们只读但可复制，
/// 而「照极简改一个」正是最常见的变体需求）。用内联展开块而不是弹窗。
///
/// 与「子代理」分区共用同一份名字判据（`definitionNames.js`）。后端的写侧事实：落点是
/// **目标作用域**那一层，因此「另一层已有同名」是合法的本层新建（项目级覆盖全局），
/// 只有**同层同名**才是覆盖、只有**内置名**才是硬拒（`PUT /api/modes/<内置名>` → 400）。
/// 新建模式的**默认骨架**：只写指令的第一部分（角色声明 + 专属规则）。后两部分——工作目录/系统
/// 与项目上下文（AGENTS.md + 规则）——由宿主补在正文之后（`prompt_render::fill` 的兜底），不要求
/// 作者手抄两个占位符——这正是「指令框只写它是谁，其余由宿主接上」这条约定的可见形态。
/// 直接保存也能跑（宿主会把后两部分接在 `</instructions>` 之前）。
export const NEW_MODE_PROMPT = [
  '<instructions>',
  '你是 <模式名>，<一句话角色与风格>。',
  '',
  '# 模式专属规则',
  '- <该模式特有的纪律与工具边界>',
  '</instructions>',
].join('\n')

function NewModeForm({ modes, scope, canWriteProject, globalDir, onScopeChange, onSubmit, onCancel, busy }) {
  const [name, setName] = useState('')
  const [template, setTemplate] = useState('')
  const trimmed = String(name || '').trim()
  const validateErr = validateModeName(trimmed)
  const templateOptions = Array.isArray(modes) ? modes : []
  // 保留名由清单自己带出来（`builtin: true`），不硬编码——后端新增内置模式时不会静默失效。
  const reservedNames = templateOptions.filter((m) => m.builtin).map((m) => m.name)
  const conflict = definitionNameConflict(trimmed, {
    items: templateOptions,
    scope,
    reservedNames,
    reservedMessage:
      '内置模式（default / minimal）的定义由宿主代码声明，界面与接口都不可改写；' +
      '想定制请换一个不重名的名字新建一份（也可以先把它作为模板）',
  })
  const err = trimmed ? (validateErr || (conflict?.blocking ? conflict.message : '')) : ''
  const canSubmit = !!trimmed && !validateErr && !conflict?.blocking && !busy
  const target = scope === 'global'
    ? (globalDir ? `${globalDir}/<模式名>/mode.md` : '<数据目录>/modes/<模式名>/mode.md')
    : '.coder/modes/<模式名>/mode.md'
  const picked = templateOptions.find((m) => itemKeyOf(m) === template) || null

  return (
    <div className="modes-new-form">
      <ScopePicker scope={scope} onChange={onScopeChange} canWriteProject={canWriteProject} />
      <label>
        <span>模式名 <b>*</b></span>
        <input
          value={name}
          placeholder="例如：rust / review / limited"
          autoComplete="off"
          autoFocus
          onChange={(e) => setName(e.target.value)}
        />
        <small>
          写入 <code>{target}</code>；只能用字母、数字与 <code>- _ .</code>（
          <b>不支持中文与空格</b>）。
        </small>
      </label>
      <div className="modes-new-field">
        <span>复制自</span>
        <TemplatePicker
          value={template}
          onChange={setTemplate}
          items={templateOptions}
          itemKey={itemKeyOf}
          itemName={(m) => m.name}
          itemMeta={(m) => [scopeNameOfItem(m), m.read_only ? '只读' : '', m.external === false ? '不加载外部' : ''].filter(Boolean).join(' · ')}
          emptyLabel="不限制工具 + 空指令"
        />
        {picked && (
          <small>
            复制它的工具权限（含通配项）、技能策略、三个开关与指令正文；
            「描述」与专属技能目录（<code>skills/</code>）不复制。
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
          onClick={() => { if (canSubmit) onSubmit(trimmed, picked ? picked.name : '', picked ? scopeOfSource(picked.source) : '') }}>
          {busy ? '读取模板…' : '新建'}
        </button>
      </div>
    </div>
  )
}

/// 模式列表**行**：名字 + 层小徽标 + 描述，右侧「编辑 / 删除」。
/// 内置（无文件载体）两按钮都禁用：后端 PUT / DELETE 同样 400，给一个点下去报错的
/// 按钮比直接禁用更差（用户会以为是故障）。
///
/// `covered` 标记这一条**被更高优先层压住**（同名定义在更高层也存在，它是没生效的那份）。
/// 它必须显示出来：那份文件仍在磁盘上、仍可在这里编辑与删除，只是此刻不生效。
function ModeRow({ mode, onEdit, onDelete }) {
  const badges = []
  if (mode.source === 'workspace') badges.push(<span key="ws" className="modes-tier">项目级</span>)
  if (mode.source === 'global') badges.push(<span key="gl" className="modes-tier">全局</span>)
  if (mode.builtin) badges.push(<span key="bi" className="modes-tier">{mode.file ? '内置·已覆盖' : '内置'}</span>)
  if (mode.read_only) badges.push(<span key="ro" className="modes-tier">只读</span>)
  if (mode.external === false) badges.push(<span key="nx" className="modes-tier">不加载外部</span>)
  if (mode.lock) badges.push(<span key="lk" className="modes-tier">会话锁定</span>)
  if (mode.covered) badges.push(<span key="cv" className="modes-tier is-muted">不生效（被同名覆盖）</span>)

  const locked = mode.builtin === true && !mode.file
  const desc = String(mode.description || '').trim()
  return (
    <ListRow
      name={mode.name}
      subtitle={desc || '未填描述'}
      badges={badges}
      actions={
        <>
          <button type="button" className="btn small" onClick={onEdit}>编辑</button>
          <button type="button" className="btn small danger" disabled={locked}
            title={locked ? '内置模式的定义由宿主代码声明，不可删除' : '删除该层定义文件'}
            onClick={onDelete}>删除</button>
        </>
      }
    />
  )
}

/// 模式详情字段的**只读快照**：内置模式用格式展示定义，不渲染任何可改控件。
/// 为什么要单一个组件而不是给 input 加 `disabled`：一屏灰蒙蒙的控件仍会被当成
/// 「可以改只是暂时改不了」，而这里的语义是「这些值属于宿主代码，从来就不归你改」。
function ModeReadOnlyView({ mode, globalDir }) {
  const wild = wildcardEntries(mode?.tools)
  const toolsText = toolsSummary(mode, wild)
  const sk = skillsDraft(mode?.skills)
  const skillsText = sk.skillsMode === 'none'
    ? '不加载任何技能'
    : sk.skillsMode === 'only'
      ? `只加载：${sk.skills.join('、') || '（名单为空）'}`
      : '全部'
  return (
    <div className="modes-readonly" data-testid="mode-readonly">
      <p className="hint modes-info">
        <b>内置模式，定义不可修改。</b>
        需要不同配置时，请返回列表点「＋ 新建」建一个自定义模式（名字不要与内置名重名）。
      </p>
      <label>
        <span>说明</span>
        <div className="modes-ro-value">{mode.description || '（无）'}</div>
      </label>
      <label>
        <span>只读</span>
        <div className="modes-ro-value">{mode.read_only ? '是（写类与执行类工具一律拒绝）' : '否'}</div>
      </label>
      <label>
        <span>加载外部资源</span>
        <div className="modes-ro-value">{mode.external === false ? '否（不加载 MCP / 插件 / 技能）' : '是'}</div>
      </label>
      <label>
        <span>技能</span>
        <div className="modes-ro-value">{skillsText}</div>
      </label>
      <label>
        <span>会话锁定</span>
        <div className="modes-ro-value">{mode.lock ? '是（一旦被使用，本会话后续任务都只能用它）' : '否'}</div>
      </label>
      <label>
        <span>工具</span>
        <div className="modes-ro-value">{toolsText}</div>
      </label>
      <label>
        <span>系统提示词（指令的第一部分）</span>
        <pre className="modes-ro-prompt">{mode.prompt || '（无）'}</pre>
      </label>
      <p className="hint">
        这段是指令的第一部分（角色定义）；后两部分——工作目录/系统与项目上下文——由宿主接在正文之后。
      </p>
      <p className="hint">
        手写容器 <code>{`<工作区>/.coder/modes/${mode.name}/${'mode.md'}`}</code>（项目级）或
        <code>{`${String(globalDir || '<数据目录>/modes')}/${mode.name}/mode.md`}</code>（全局）
        仍会覆盖这份内置定义（那条路径不由本页写入）。
      </p>
    </div>
  )
}

/// 分区正文。
///
/// 受控组件：所有数据（modes / currentMode / builtinTools）与回调（onLoadMode / onSave / onDelete）
/// 全部由 App 注入，本模块只持有局部 UI 状态。
export function ModesSection({
  modes,
  currentMode,
  builtinTools,
  externalTools,
  globalDir,
  hasSession,
  cwdMissing,  onLoadMode,
  onLoadTemplate,
  onSave,
  onDelete,
  effective,
  previewBusy,
  onPreview,
  promptPreview,
  promptPreviewBusy,
  onPreviewPrompt,
  saving,
  deleting,
  error,
  success,
}) {
  const [selectedName, setSelectedName] = useState(null)
  // 选中的那一层（`project` / `global` / `builtin`）：编辑器按 (层, 名字) 寻址。
  // **必须记住层**：两层同名时只按名字读会拿到生效的那一份，于是点全局那行却加载项目级的内容。
  const [detailScope, setDetailScope] = useState('project')
  const [showNew, setShowNew] = useState(false)
  const [draft, setDraft] = useState(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  // 新建写到哪一层（**只有新建时才是个选择**，见 settingsScope.jsx 的说明）。
  // 缺省项目级（与后端 `scope` 缺省一致）；**没有工作区时缺省全局**——
  // 那时项目级写不进去（后端 `require_cwd` 会 400），预设一个必失败的值等于让用户白填一遍。
  const [newScope, setNewScope] = useState(() => (hasSession ? 'project' : 'global'))
  // 清单筛选（纯前端）：条目一多时靠节标题找东西很慢。
  const [filter, setFilter] = useState('')
  // 「以模板新建」在途 + 取模板详情失败的本地说明（都是本分区的一次性 UI 状态）。
  const [creating, setCreating] = useState(false)
  const [createNote, setCreateNote] = useState('')
  // 分区内视图：`'list'`（两节扁平列表）/ `'editor'`（编辑页）。
  const [view, setView] = useState('list')
  // 列表行「删除」的二次确认：记住是**哪一行**在确认（`null` = 没有待确认的）。
  // 用 (层,名字) 而非布尔或纯名字：两层同名时纯名字会让确认框跟错行。
  const [confirmRow, setConfirmRow] = useState(null)
  // 工具白名单展开态：默认收成一行摘要条，点开才渲染选择器正文
  // （MCP 一装就是几百条工具行，默认展开会把编辑页撑成万像素）。
  const [toolsOpen, setToolsOpen] = useState(false)

  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])
  // 外部来源（MCP / 插件）工具按提供方分组：白名单勾选的单位是「一个 server」，不是一条工具全名。
  const extGroups = useMemo(() => groupExternalTools(externalTools), [externalTools])
  // 清单分两节（自定义 / 内置），层信息降级为行内徽标。
  const sections = useMemo(() => groupItemsBySection(modes), [modes])
  // 筛选后的节：只裁条目不改变节结构。判据用名字 + 描述，忽略大小写。
  const visibleSections = useMemo(() => {
    const q = filter.trim().toLowerCase()
    if (!q) return sections
    return sections.map((g) => ({
      ...g,
      items: g.items.filter((m) =>
        [m.name, m.description].some((v) => String(v || '').toLowerCase().includes(q))),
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
  // 用服务端详情而不是列表行——列表行没有 `prompt` 正文。
  // **必须带上该条自己的层**：两层同名时按名读只能拿到生效的那一份。
  // **内置条目例外**：它没有层文件，`scope` 只认 project/global，传 project 在无工作区
  // 会话下会吃「需要 cwd」的 400——内置直接不带 scope（读生效层，后端 `find` 本就含内置）。
  const onSelect = (mode) => {
    const layer = scopeKeyOfItem(mode)
    setSelectedName(mode.name)
    setDetailScope(layer)
    setDraft(null)
    setConfirmDelete(false)
    setConfirmRow(null)
    setToolsOpen(false)
    setView('editor')
    onLoadMode(mode.name, layer === 'builtin' ? '' : layer)
  }

  // 点「删除」（列表行）：调后端删除**该条自己那一层**的定义文件。二次确认在行内完成。
  const onDeleteFromRow = (mode) => {
    const layer = scopeOfSource(mode.source)
    setConfirmRow(null)
    onDelete(mode.name, layer)
  }

  // 从编辑页返回列表：清掉选中与草稿（再进来时重新拉详情，不带着上一次的编辑态）。
  const backToList = () => {
    setView('list')
    setSelectedName(null)
    setDraft(null)
    setConfirmDelete(false)
    setToolsOpen(false)
  }

  // currentMode 必须同时匹配名字与层：只按名字匹配时，两层同名会让编辑页显示另一层的内容。
  // 层判定用 scopeKeyOfItem（三态：project/global/builtin）——服务端返回的内置详情
  // source='builtin'，与 onSelect 存下的 detailScope 对得上。
  const detailFor = currentMode && currentMode.name === selectedName
    && scopeKeyOfItem(currentMode) === detailScope
    ? currentMode
    : null
  const effectiveDraft = draft || (detailFor ? modeDraft(detailFor) : null)

  // 服务端详情每次重新拉回（选中、保存后回填、删除后清空）都作废本地草稿：
  // 保存后若不丢弃草稿，编辑器会继续显示用户改前的那一份，而落盘的可能是被后端
  // 归一过的另一份（description 压成单行、tools 排序）——界面与磁盘因此分叉。
  useEffect(() => {
    setDraft(null)
    setConfirmDelete(false)
  }, [currentMode])

  const patchDraft = (patch) => {
    if (!effectiveDraft) return
    setDraft({ ...effectiveDraft, ...patch })
  }

  // 新建：从零开始，或以某个现有模式为模板。保存时才落盘。
  //
  // **模板正文必须再取一次详情**：`GET /api/modes` 清单刻意不返回 `prompt`（只给 `has_prompt`），
  // 拿清单行当模板会得到一个「正文被静默清空」的副本——用户以为复制了，实际是空的。
  // 取不到详情时**如实提示并回落从零开始**，而不是安静地建一份空正文的模式。
  const onCreate = async (name, templateName, templateScope) => {
    setSelectedName(name)
    setDetailScope(newScope)
    setShowNew(false)
    setConfirmDelete(false)
    setView('editor')
    setCreateNote('')
    if (!templateName) {
      setDraft(modeDraft({ name, description: '', external: true, tools: null, prompt: NEW_MODE_PROMPT }))
      return
    }
    setCreating(true)
    try {
      const detail = await onLoadTemplate(templateName, templateScope)
      if (!detail) throw new Error('详情为空')
      setDraft(modeDraftFrom(detail, name))
    } catch (e) {
      // 回落从零开始 + 明说：静默生成一个「空正文副本」比直接报错更难发现
      setDraft(modeDraft({ name, description: '', external: true, tools: null, prompt: NEW_MODE_PROMPT }))
      setCreateNote(
        `读取模板「${templateName}」失败，已改为从零开始新建（工具权限与指令正文都没复制）：` +
        `${errorMessage(e, '未知错误')}`,
      )
    } finally {
      setCreating(false)
    }
  }

  // 守卫：**没有工作区时不再整页挡掉**（2026-10-10 改）。
  //
  // 旧实现 `!hasSession` 直接 `return` 一句「先打开一个新任务」，而 `/api/modes` 不带 cwd
  // 本就能正常返回内置 + 全局两层（用户那条全局模式就在里面）。于是「打开设置 → 模式」
  // 看到的永远同一句话——前面几轮把列表/两栏/三层导航重做了个遍，用户全都没看见，
  // 这正是「改了跟没改一样」的直接原因。
  //
  // 现在：读得到的那两层照常列出、照常可改；项目级那一层自然为空（没有工作区就没有它），
  // 新建项目级定义时后端会如实 400（`require_cwd`），界面把原因写在新建表单里。
  if (cwdMissing) {
    return (
      <div className="settings-form">
        <p className="hint modes-err" style={{ marginTop: 0 }}>
          工作区目录不存在，本会话已按只读处理：读不到也写不了该工作区的模式文件。
          请在电脑上恢复该目录，或新建一个任务重新选择工作区。全局层不受影响。
        </p>
      </div>
    )
  }

  const dirty = detailFor ? modeDirty(detailFor, effectiveDraft || {}) : !!draft
  const bytes = effectiveDraft ? promptBytes(effectiveDraft.prompt) : 0
  const oversize = effectiveDraft ? promptTooLong(effectiveDraft.prompt) : false
  const isNew = !!draft && !detailFor
  // 内置模式只读：不渲染任何可改控件，也不给保存/删除入口（后端 PUT 同样 400）。
  // 新建草稿（isNew）永远可编辑——它还未落盘，不可能是内置定义。
  const readOnlyBuiltin = !isNew && !canEdit(detailFor)
  // 保存 / 删除作用到**哪一层**：新建用用户选的那一层；已有定义恒用它自己那一层。
  const writeScope = isNew ? newScope : scopeOfSource(detailFor?.source || '')
  // 技能三态的下拉值与文案（紧凑形态：不再用三行单选占一屏）。
  const skillsChoice = effectiveDraft
    ? (effectiveDraft.skillsMode === 'none' ? 'none'
      : effectiveDraft.skillsMode === 'only' ? 'only' : 'all')
    : 'all'
  const skillsBase = writeScope === 'global'
    ? String(globalDir || '<数据目录>/modes')
    : '<工作区>/.coder/modes'

  // 编辑页顶栏的层徽标（新建草稿还没有落盘，标「未保存」）。
  const detailLayerBadge = isNew
    ? <span className="badge">未保存</span>
    : detailFor
      ? (
        <span className={`badge ${detailFor.source === 'global' ? 'scope-global' : detailFor.source === 'workspace' ? 'scope-project' : ''}`}>
          {detailFor.source === 'global' ? '全局层定义'
            : detailFor.source === 'workspace' ? '项目级定义'
            : '内置定义（无文件）'}
        </span>
      )
      : null

  // 工具白名单摘要条的内容：已选几项 + 通配几条；「不限制」时不需要展开。
  const toolCount = effectiveDraft?.toolsMode === 'list'
    ? (Array.isArray(effectiveDraft.tools) ? effectiveDraft.tools.length : 0)
    : 0
  const wildCount = effectiveDraft?.toolsMode === 'list'
    ? wildcardEntries(effectiveDraft.tools).length
    : 0

  return (
    <div className="settings-form modes-section">
      <SectionShell
        view={view}
        list={
          <>
            {error && <p className="hint modes-err">⚠ {errorMessage(error)}</p>}
            {success && <p className="hint modes-ok">✓ {success}</p>}

            <ListToolbar
              filter={filter}
              onFilter={setFilter}
              placeholder="筛选模式名或描述…"
              action={(
                <button type="button" className="btn small primary"
                  disabled={!!showNew}
                  onClick={() => { setShowNew(true); setDraft(null); setConfirmDelete(false); }}>
                  ＋ 新建模式
                </button>
              )}
            />
            {showNew && (
              <NewModeForm
                modes={modes}
                scope={newScope}
                canWriteProject={!!hasSession}
                globalDir={globalDir}
                onScopeChange={onSwitchNewScope}
                onSubmit={onCreate}
                busy={creating}
                onCancel={() => { setShowNew(false); setCreateNote('') }}
              />
            )}
            {createNote && <p className="hint modes-warn">{createNote}</p>}

            {/* 清单为空是**异常态**（后端至少会返回内置模式），此时只给一句总说明。
                筛选后一条都没有是**另一种**情况：说明筛的是什么、以及怎么退回去。 */}
            {modes.length === 0
              ? <p className="hint">（没有对外模式）</p>
              : visibleSections.every((g) => g.items.length === 0)
                ? (
                  <p className="hint">
                    没有匹配「<b>{filter}</b>」的模式。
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
                            还没有自定义模式。点上方「＋ 新建模式」，或在聊天输入框选好模式后回来看看。
                          </p>
                        )}
                        {g.items.map((m) => {
                          // 身份 = (层, 名字)：两层同名时不能只按名字定位。
                          const rowKey = itemKeyOf(m)
                          return (
                            <React.Fragment key={rowKey}>
                              <ModeRow
                                mode={m}
                                onEdit={() => onSelect(m)}
                                onDelete={() => setConfirmRow(rowKey)}
                              />
                              {confirmRow === rowKey && (
                                <div className="modes-row-confirm">
                                  <span className="hint modes-warn">
                                    确认删除{scopeOfSource(m.source) === 'global' ? '全局' : '项目级'}层的
                                    「{m.name}」定义文件？不可撤销。
                                  </span>
                                  <button type="button" className="btn danger small" disabled={deleting}
                                    onClick={() => onDeleteFromRow(m)}>{deleting ? '删除中…' : '确认删除'}</button>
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
              name={selectedName || '<模式名>'}
              badges={detailLayerBadge}
            />

            {!selectedName ? (
              <p className="hint">没有选中的模式。</p>
            ) : !effectiveDraft ? (
              <p className="hint">正在读取该模式的详情…</p>
            ) : readOnlyBuiltin ? (
              <div className="modes-editorbody">
                <ModeReadOnlyView mode={detailFor} globalDir={globalDir} />
                {/* 内置模式只读，但「它实际下发什么」仍要能看——这是配置前该知道的事。 */}
                <EffectivePanel effective={effective} busy={previewBusy}
                  onRefresh={() => onPreview(selectedName)} />
                <PromptPreviewPanel data={promptPreview} busy={promptPreviewBusy}
                  onRefresh={() => onPreviewPrompt('mode', selectedName)} />
              </div>
            ) : (
              <div className="modes-editorbody">
                {/* 层：只读结论（保存/删除恒作用在它自己那一层；新建时选择器在新建表单里）。 */}
                <p className="modes-layer-line">
                  <LayerTag layer={writeScope} file={detailFor?.file} />
                  {isNew && <span className="modes-layer-line-note">（保存后写入这一层）</span>}
                </p>

                {/* ① 基本信息 */}
                <EditorBlock title="描述" hint="显示在模式清单里，是挑模式时看到的唯一说明。">
                  <input
                    value={effectiveDraft.description}
                    placeholder="一句话说明该模式的用途"
                    onChange={(e) => patchDraft({ description: e.target.value })}
                  />
                </EditorBlock>

                {/* ② 行为开关：一行一个，不再堆成三块卡片 */}
                <EditorBlock title="行为开关">
                  <label className="modes-chk">
                    <input type="checkbox" checked={effectiveDraft.read_only}
                      onChange={(e) => patchDraft({ read_only: e.target.checked })} />
                    <span><b>只读</b> — 不允许写文件与执行命令（宿主强制）</span>
                  </label>
                  <label className="modes-chk">
                    <input type="checkbox" checked={effectiveDraft.external}
                      onChange={(e) => patchDraft({ external: e.target.checked })} />
                    <span><b>加载外部资源</b> — MCP / 插件 / 技能；关掉后只留内置能力</span>
                  </label>
                  <label className="modes-chk">
                    <input type="checkbox" checked={effectiveDraft.lock}
                      onChange={(e) => patchDraft({ lock: e.target.checked })} />
                    <span><b>会话锁定</b> — 该模式一旦被任务使用，本会话后续任务都只能用它</span>
                  </label>
                </EditorBlock>

                {/* ③ 技能策略：下拉（三态收成一个控件，选「指定的几个」才出现名单输入） */}
                <EditorBlock title="技能"
                  hint={effectiveDraft.external === false && skillsChoice !== 'none'
                    ? '「加载外部资源」已关闭：技能连目录都不会被扫描，此处选择当前不产生效果。'
                    : undefined}>
                  <select
                    className="modes-select"
                    value={skillsChoice}
                    onChange={(e) => patchDraft({ skillsMode: e.target.value })}
                  >
                    <option value="all">全部（全局 + 本模式专属目录）</option>
                    <option value="none">不加载任何技能</option>
                    <option value="only">只要指定的几个</option>
                  </select>
                  {skillsChoice === 'only' && (
                    <textarea
                      className="modes-skills-names"
                      value={effectiveDraft.skills.join('\n')}
                      placeholder={'git-commit\nmobile-frida'}
                      onChange={(e) => patchDraft({
                        skills: e.target.value.split(/[\n,]/).map((s) => s.trim()).filter(Boolean),
                      })}
                    />
                  )}
                  <p className="hint modes-tiny">
                    专属技能放在 <code>{`${skillsBase}/${selectedName || '<模式名>'}/skills/`}</code>
                    （磁盘目录，不随保存写入、也不随「复制自」复制）。
                  </p>
                </EditorBlock>

                {/* ④ 工具权限：默认收成一行摘要条；白名单是最重的控件，不该默认铺开。 */}
                <EditorBlock title="工具">
                  <label className="modes-chk">
                    <input type="radio" name="modes-tools-mode" checked={effectiveDraft.toolsMode === 'all'}
                      onChange={() => { patchDraft({ toolsMode: 'all' }); setToolsOpen(false) }} />
                    <span><b>不限制</b> — 全部内置工具都可用</span>
                  </label>
                  <label className="modes-chk">
                    <input type="radio" name="modes-tools-mode" checked={effectiveDraft.toolsMode === 'list'}
                      onChange={() => { patchDraft({ toolsMode: 'list' }); setToolsOpen(true) }} />
                    <span><b>白名单</b> — 只放行选中的工具</span>
                  </label>
                  {effectiveDraft.toolsMode === 'list' && (
                    <div className="modes-tools-toggle">
                      <button type="button" className="btn small modes-tools-toggle-btn"
                        aria-expanded={toolsOpen}
                        onClick={() => setToolsOpen((v) => !v)}>
                        {toolsOpen ? '收起白名单' : '管理白名单'}（已选 {toolCount} 项{wildCount ? `，含 ${wildCount} 条通配` : ''}）
                      </button>
                      {toolsOpen && (
                        <ToolPickerBody
                          draft={effectiveDraft}
                          onPatch={patchDraft}
                          groups={groups}
                          extGroups={extGroups}
                          emptyBuiltinHint="读不到内置工具清单（见浏览器控制台），并非「没有工具」。"
                          intro={(
                            <p className="hint" style={{ marginTop: 0 }}>
                              白名单是<strong>绝对名单</strong>：名单外的一切（含 MCP 与插件工具）都不下发、也不执行。
                              外部来源需在这里显式放行——<strong>「不加载外部资源」是另一条开关</strong>（上面那个勾选框）。
                            </p>
                          )}
                        />
                      )}
                    </div>
                  )}
                </EditorBlock>

                {/* ⑤ 系统提示词：指令的**第一部分**（角色定义 + 专属规则）；工作目录/系统与
                    项目上下文是后两部分，由宿主接在正文之后（`prompt_render::fill`）。
                    写了 `{{env}}` / `{{project_context}}` 占位符就按作者指定的位置替换、不再补第二次。 */}
                <EditorBlock title="系统提示词"
                  hint="这里写指令的第一部分：角色定义（你是谁 + 专属规则）。后两部分——工作目录/系统，以及项目上下文（AGENTS.md + 规则）——由宿主补在正文之后，不必手抄；想在指定位置出现就写 {{env}} / {{project_context}} 占位符。">
                  <textarea
                    className="modes-prompt"
                    value={effectiveDraft.prompt}
                    placeholder="指令的第一部分：角色定义（留空 = 该模式不产生 system 内容，后两部分也不注入）。"
                    onChange={(e) => patchDraft({ prompt: e.target.value })}
                  />
                  <p className={`hint modes-tiny ${oversize ? 'modes-err' : ''}`}>
                    {bytes} / {PROMPT_MAX_BYTES} 字节（UTF-8）{oversize && ' — 超出上限，保存前请先精简'}
                  </p>
                </EditorBlock>

                {/* ⑥ 生效预览：页底默认折叠（核心信息是数量，逐条清单只在核对时才需要）。 */}
                <EffectivePanel effective={effective} busy={previewBusy} dirty={dirty}
                  onRefresh={() => onPreview(selectedName)} />
                {/* ⑦ 指令预览：该模式实际下发的 system 全文（与真实运行同源）。 */}
                <PromptPreviewPanel data={promptPreview} busy={promptPreviewBusy} dirty={dirty}
                  onRefresh={() => onPreviewPrompt('mode', selectedName)} />
              </div>
            )}

            {/* 底部动作条：只在真的能编辑时出现（内置只读模式没有任何可提交的动作）。 */}
            {selectedName && effectiveDraft && !readOnlyBuiltin && (
              <EditorActions>
                <button type="button" className="btn primary"
                  disabled={!dirty || saving || oversize || deleting}
                  onClick={() => onSave(selectedName, modePayload(effectiveDraft), writeScope)}>
                  {saving ? '保存中…' : (isNew ? '新建模式' : '保存')}
                </button>
                <button type="button" className="btn small" disabled={!dirty || saving}
                  onClick={backToList}>放弃改动</button>
                <span className="spacer" />
                {!isNew && canDelete(detailFor) && (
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
                {!isNew && !readOnlyBuiltin && !canDelete(detailFor) && (
                  <span className="hint">这个模式没有定义文件（内置定义），不可删除。</span>
                )}
              </EditorActions>
            )}
          </>
        }
      />
    </div>
  )
}
