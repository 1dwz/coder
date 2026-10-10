// 设置页「模式」分区的受控展示组件。
//
// 契约与 settingsCatalog.jsx / settingsCards.jsx 完全一致：数据与回调全由 App 注入，
// 本模块只持有「哪一项选中」「新建表单是否展开」这类局部 UI 状态。
// 不持有全局状态，不直接调用 API。
import React, { useState, useMemo, useEffect } from 'react'
import {
  validateModeName, modeDraft, modeDraftFrom, modePayload, modeDirty,
  modePanelState, canDelete, canEdit, scopeOfSource, skillsDraft,
  PROMPT_MAX_BYTES, promptBytes, promptTooLong,
  wildcardEntries,
  toolsSummary,
} from './modeEditor.js'
import { groupCatalog, errorMessage, groupExternalTools } from './toolsCatalog.js'
// 工具白名单选择器是**共享组件**（「子代理」分区用的是同一份）：两处各写一份已实测漂移，
// 成因与不可再分开的理由见 settingsToolPicker.jsx 头部。
import { ToolPickerBody } from './settingsToolPicker.jsx'
// 作用域切换是**共享组件**（「子代理」分区用的是同一个）：两处各写一份已实测漂移
// （按钮文案与提示行不一致），而漂移的症状是「同一件事在两个分区长得不一样」。
import { ScopeSwitch, ScopeMismatchNotice } from './settingsScope.jsx'
// 清单按「定义所在层」分组的判据也与「子代理」分区共用（`scopeGroups.js`）。
import { groupItemsByScope, SCOPE_GROUP_LABEL, scopeNameOfItem, scopeViewState } from './scopeGroups.js'
// 生效预览面板是**共享组件**（「子代理」分区用的是同一个）：两处回答的是同一个问题，
// 各写一份必然漂移，而漂移的症状是「同一件事在两页给出不同答案」。
import { EffectivePanel } from './settingsEffective.jsx'
// 两栏骨架 / 列表行 / 编辑页：与「子代理」分区**共用同一套**（本次重设计抽出的骨架）。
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
function NewModeForm({ modes, scope, globalDir, onSubmit, onCancel, busy }) {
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
    ? (globalDir ? `${globalDir}/<模式名>.md` : '<数据目录>/modes/<模式名>.md')
    : '.coder/modes/<模式名>.md'
  const picked = templateOptions.find((m) => m.name === template) || null

  return (
    <div className="modes-new-form">
      <label>
        <span>模式名 <b>*</b></span>
        <input
          value={name}
          placeholder="例如：rust / 只读复核 / 我的收窄模式"
          autoComplete="off"
          autoFocus
          onChange={(e) => setName(e.target.value)}
        />
        <small>写入 <code>{target}</code>（{scope === 'global' ? '全局层，所有工作区共用' : '项目级，只属于本工作区'}）；不得含路径分隔符或特殊字符。</small>
      </label>
      <label>
        <span>复制自</span>
        <select value={template} onChange={(e) => setTemplate(e.target.value)}>
          <option value="">（从零开始：不限制工具 + 空指令）</option>
          {templateOptions.map((m) => (
            <option key={m.name} value={m.name}>
              {m.name}{m.read_only ? '（只读）' : ''}{m.external === false ? '（不加载外部）' : ''}
            </option>
          ))}
        </select>
        <small>
          {picked
            ? '会照抄它的工具权限（含通配项）、技能加载策略、只读 / 外部资源 / 会话锁定开关与专属指令正文；' +
              '「描述」**不复制**——它显示在模式清单里，照抄会让两个模式难以区分。' +
              '专属技能的**文件**不在定义里，因此不会跟着复制，需要自己在新模式的容器里建 skills/。'
            : '模板只影响复制过去的字段：工具权限 + 技能策略 + 三个开关 + 专属指令正文。'}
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

/// 模式列表**行**：名字 + 徽标 + 描述，右侧「编辑 / 删除」两个按钮（与「模型」分区同形）。
/// **来源徽标分三种颜色**：内置（中性灰）、项目级（`.coder/modes/`，蓝）、全局
/// （`<数据目录>/modes/`，紫）——三者此前都写成 `.badge ok`，而 `.badge.ok` 在样式表里
/// 没有规则，项目级与全局因此完全同色：用户看不出这条属于哪一层（也就不知道删的/改的是哪层）。
/// 颜色与作用域切换里的两个选项一一对应。
///
/// 内置（无文件载体）两按钮都禁用：后端 PUT / DELETE 同样 400，给一个点下去报错的
/// 按钮比直接禁用更差（用户会以为是故障）。
function ModeRow({ mode, currentScope, onEdit, onDelete }) {
  const badges = []
  if (mode.source === 'workspace') badges.push(<span key="ws" className="badge scope-project">项目级</span>)
  if (mode.source === 'global') badges.push(<span key="gl" className="badge scope-global">全局</span>)
  // 内置名被手写文件覆盖时，「内置」与层徽标**同时**出现：只显示层会让用户以为
  // 这是一份可以随便改的普通自定义定义（它仍是内置名，界面不提供改写入口）。
  if (mode.builtin) badges.push(<span key="bi" className="badge">{mode.file ? '内置·已覆盖' : '内置'}</span>)
  if (mode.read_only) badges.push(<span key="ro" className="badge">只读</span>)
  if (mode.external === false) badges.push(<span key="nx" className="badge">不加载外部</span>)
  if (mode.lock) badges.push(<span key="lk" className="badge">会话锁定</span>)
  // 与当前作用域不同层的模式：压暗并标出（编辑页里可一键切到它那一层）。
  const offScope = !!mode.file && scopeOfSource(mode.source) !== currentScope
  if (offScope) badges.push(<span key="os" className="badge scope-other">非当前层</span>)

  const locked = mode.builtin === true && !mode.file
  const desc = String(mode.description || '').trim()
  return (
    <ListRow
      name={mode.name}
      subtitle={desc || '未填描述'}
      badges={badges}
      dim={offScope}
      actions={(
        <>
          <button type="button" className="btn small" onClick={onEdit}>编辑</button>
          <button type="button" className="btn small danger" disabled={locked}
            title={locked ? '内置模式的定义由宿主代码声明，不可删除' : '删除该层定义文件'}
            onClick={onDelete}>删除</button>
        </>
      )}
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
      : '全部（全局技能目录 + 本模式专属技能目录）'
  return (
    <div className="modes-readonly" data-testid="mode-readonly">
      <p className="hint modes-info">
        <b>内置模式，定义不可修改。</b>
        它的工具 roster、只读性与专属系统指令由宿主代码声明，是唯一来源，因此本页不提供编辑与保存。
        需要不同配置时，请点左侧「＋ 新建」建一个自定义模式（模式名不要与内置名重名）。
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
        <span>子代理模式</span>
        <div className="modes-ro-value">
          不适用：子代理的能力边界由它**自己的类型**决定（见「子代理」分区的「工具白名单」），
          与本次任务的模式无关。
        </div>
      </label>
      <label>
        <span>专属系统指令正文</span>
        <pre className="modes-ro-prompt">{mode.prompt || '（无）'}</pre>
      </label>
      <p className="hint">
        手写容器 <code>{`<工作区>/.coder/modes/${mode.name}/${'mode.md'}`}</code>（项目级）或
        <code>{`${String(globalDir || '<数据目录>/modes')}/${mode.name}/mode.md`}</code>（全局）
        仍会覆盖这份内置定义（那条路径不由本页写入）；专属技能放在同一容器内的 <code>skills/</code>。
      </p>
    </div>
  )
}

/// 右侧编辑器的「技能」块所需的两处**如实说明**（都从当前作用域与已保存定义推出）。
///
/// 为什么要单独抽出来：这两句都必须随作用域与目录实况变化，而它们属于「界面对用户解释
/// 实际会发生什么」的那一类文案——写死或漏写会让用户按错误的心智模型去配。
/// - `skillsDirHint`：专属技能的真实落点（`<层>/modes/<模式名>/skills/`）。**草稿的
///   `skillsMode` 不影响它**（专属目录与「加载哪些技能」无关，它是磁盘位置）。
/// - `skillsNote`：只在「不加载任何技能」与「加载外部资源已关」两种情形下给出提醒，
///   其余情况返回空串（不产生噪音行）。
function skillsHints(draft, scope, modeName, globalDir) {
  const base = scope === 'global'
    ? String(globalDir || '<数据目录>/modes')
    : '<工作区>/.coder/modes'
  const dir = `${base}/${modeName || '<模式名>'}/skills/`
  let note = ''
  if (draft && draft.external === false && draft.skillsMode !== 'none') {
    note = '「加载外部资源」已关闭：技能连目录都不会被扫描，此处的选择当前不产生效果。'
  } else if (draft && draft.skillsMode === 'none') {
    note = '技能清单段与 use_skill 都不出现：模型既看不到技能，也无法加载任何技能正文。'
  }
  return { dir, note }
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
  cwdMissing,
  onLoadMode,
  onLoadTemplate,
  onSave,
  onDelete,
  effective,
  previewBusy,
  onPreview,
  saving,
  deleting,
  error,
  success,
}) {
  const [selectedName, setSelectedName] = useState(null)
  const [showNew, setShowNew] = useState(false)
  const [draft, setDraft] = useState(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  // 作用域：决定「新建写哪层」与「保存/删除作用到哪层」。缺省项目级（与后端缺省一致）。
  const [scope, setScope] = useState('project')
  // 清单筛选（纯前端，见 `ListToolbar`）：模式一多时靠分组标题找条目很慢。
  const [filter, setFilter] = useState('')
  // 「以模板新建」在途 + 取模板详情失败的本地说明（都是本分区的一次性 UI 状态）。
  const [creating, setCreating] = useState(false)
  const [createNote, setCreateNote] = useState('')
  // 分区内视图：`'list'`（扁平列表）/ `'editor'`（全屏编辑页）。
  // 用状态而不是路由库：层次只有两级，引入路由只会多一层与 App 既有 `showSettings` 打架的状态。
  const [view, setView] = useState('list')
  // 列表行「删除」的二次确认：记住是**哪一行**在确认（`null` = 没有待确认的）。
  // 用行名而非布尔，避免「点了 A 的删除、又去点 B 的编辑」时确认框跟错行。
  const [confirmRow, setConfirmRow] = useState(null)

  const panelState = modePanelState(hasSession, cwdMissing)
  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])
  // 外部来源（MCP / 插件）工具按提供方分组：白名单勾选的单位是「一个 server」，不是一条工具全名。
  // **必须在提前 return 之前调用**：hook 的调用次数不能随 `panelState` 变化。
  const extGroups = useMemo(() => groupExternalTools(externalTools), [externalTools])
  // 清单按「定义所在层」分组：两层条目混在一起平铺时，用户看不出哪条属于哪层、
  // 也看不出当前作用域会写到哪一层。判据与「同层同名」查重同源（`scopeKeyOfItem`），
  // 且与「子代理」分区**共用同一份组头文案**（否则同一层在两边会叫不同名字）。
  // **同样必须在提前 return 之前调用**。
  const modeGroups = useMemo(() => groupItemsByScope(modes), [modes])
  // 筛选后的分组：筛选只裁剪条目，不改变分组结构（组的顺序与「写入此层」标记仍按完整清单算）。
  // 判据用模式名 + 描述，忽略大小写——用户记得的往往是「它是干嘛的」而不是确切名字。
  const visibleGroups = useMemo(() => {
    const q = filter.trim().toLowerCase()
    if (!q) return modeGroups
    return modeGroups.map((g) => ({
      ...g,
      items: g.items.filter((m) =>
        [m.name, m.description].some((v) => String(v || '').toLowerCase().includes(q))),
    }))
  }, [modeGroups, filter])

  // 切换作用域：作废当前选中与草稿（它们的归属可能属于另一层，留着会把改动写错层）。
  const onSwitchScope = (next) => {
    if (next === scope) return
    setScope(next)
    setSelectedName(null)
    setDraft(null)
    setShowNew(false)
    setConfirmDelete(false)
  }

  // 点「编辑」：拉详情并切到编辑页。用服务端详情，不用列表行——列表行没有 prompt 正文。
  const onSelect = (mode) => {
    setSelectedName(mode.name)
    setDraft(null)
    setConfirmDelete(false)
    setConfirmRow(null)
    setView('editor')
    onLoadMode(mode.name)
  }

  // 点「删除」（列表行）：调后端删除该层定义。二次确认在行内完成（`confirmRow`）。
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
  }

  // currentMode 到达 / 切换后同步草稿（详情接口回来才算真有正文可编辑）
  const detailFor = currentMode && currentMode.name === selectedName ? currentMode : null
  const effectiveDraft = draft || (detailFor ? modeDraft(detailFor) : null)

  // 服务端详情每次重新拉回（选中、保存后回填、删除后清空）都作废本地草稿：
  // 保存后若不丢弃草稿，编辑器会继续显示用户改前的那一份，而落盘的可能是被后端
  // 归一过的另一份（description 压成单行、tools 排序）——界面与磁盘因此分叉。
  useEffect(() => {
    setDraft(null)
    setConfirmDelete(false)
  }, [currentMode])

  // 详情所在层（`project` / `global`）与「一键切到它那一层」。
  // 旧实现只给一句「请先切到它所在的作用域」，而切作用域会清空选中——用户得先记住模式名、
  // 切层、再从列表里把它找回来。切到的恒是它自己所在的那一层，因此不会把定义写到别处。
  const detailLayerName = detailFor ? scopeNameOfItem(detailFor) : ''
  // 「切层」不清空选中：切到的恒是定义自己那一层，草稿本来就没变（只是之前存不下去）。
  const jumpToDetailScope = () => {
    if (!detailFor) return
    setScope(scopeOfSource(detailFor.source))
    setConfirmDelete(false)
  }

  const patchDraft = (patch) => {
    if (!effectiveDraft) return
    setDraft({ ...effectiveDraft, ...patch })
  }

  // 新建：从零开始，或以某个现有模式为模板。保存时才落盘。
  //
  // **模板正文必须再取一次详情**：`GET /api/modes` 清单刻意不返回 `prompt`（只给 `has_prompt`），
  // 拿清单行当模板会得到一个「正文被静默清空」的副本——用户以为复制了，实际是空的。
  // 取不到详情时**如实提示并回落从零开始**，而不是安静地建一份空正文的模式。
  const onCreate = async (name, templateName) => {
    setSelectedName(name)
    setShowNew(false)
    setConfirmDelete(false)
    setView('editor')
    setCreateNote('')
    if (!templateName) {
      setDraft(modeDraft({ name, description: '', external: true, tools: null }))
      return
    }
    setCreating(true)
    try {
      const detail = await onLoadTemplate(templateName)
      if (!detail) throw new Error('详情为空')
      setDraft(modeDraftFrom(detail, name))
    } catch (e) {
      // 回落从零开始 + 明说：静默生成一个「空正文副本」比直接报错更难发现
      setDraft(modeDraft({ name, description: '', external: true, tools: null }))
      setCreateNote(
        `读取模板「${templateName}」失败，已改为从零开始新建（工具权限与指令正文都没复制）：` +
        `${errorMessage(e, '未知错误')}`,
      )
    } finally {
      setCreating(false)
    }
  }

  // 守卫文案（与旧工具开关面板同口径：三态必须分开，下一步动作各不相同）
  if (panelState === 'no-session') {
    return (
      <div className="settings-form">
        <p className="hint" style={{ marginTop: 0 }}>
          还没有打开任务：模式可以按<strong>工作区</strong>定义（写在 <code>.coder/modes/</code> 下），
          也可以全局共用（写在数据目录的 <code>modes/</code> 下）。先打开（或新建）一个任务，
          这里就会显示可用模式。
        </p>
      </div>
    )
  }
  if (panelState === 'missing') {
    return (
      <div className="settings-form">
        <p className="hint modes-err" style={{ marginTop: 0 }}>
          工作区目录不存在，本会话已按只读处理：既读不到也写不了该工作区的模式文件。
          请在电脑上恢复该目录，或新建一个任务重新选择工作区。
        </p>
      </div>
    )
  }

  const dirty = detailFor ? modeDirty(detailFor, effectiveDraft || {}) : !!draft
  const bytes = effectiveDraft ? promptBytes(effectiveDraft.prompt) : 0
  const oversize = effectiveDraft ? promptTooLong(effectiveDraft.prompt) : false
  // 技能块的两处如实说明（专属技能真实落点 + 收窄时的提醒）。
  const skillsHint = skillsHints(effectiveDraft, scope, selectedName, globalDir)
  const isNew = !!draft && !detailFor
  // 内置模式只读：不渲染任何可改控件，也不给保存/删除入口（后端 PUT 同样 400）。
  // 新建草稿（isNew）永远可编辑——它还未落盘，不可能是内置定义。
  const readOnlyBuiltin = !isNew && !canEdit(detailFor)
  // 作用域视图状态（与「子代理」分区共用同一份判据，避免两处分叉）。
  // `fileInScope`：这条模式的文件载体是否在当前作用域那一层（新建草稿恒算在当前层）。
  const { fileInScope } = scopeViewState(detailFor, scope, isNew)
  // 写侧的**真实落点**（与后端 `scope_dir` 同口径）：全局层目录由服务端下发 `globalDir`，
  // 前端不硬编码数据目录（数据目录可被 `CODER_DATA_DIR` 覆盖）。
  const scopeDir = scope === 'global' ? (globalDir || '<数据目录>/modes') : '.coder/modes'
  const scopeWriteHint = (
    <>
      写入 <code>{scopeDir}/&lt;模式名&gt;.md</code>
      （{scope === 'global' ? '所有工作区共用' : '只属于当前工作区'}）
    </>
  )

  // 编辑页顶栏的层徽标（新建草稿没有落盘，不给层徽标；未保存单独标）。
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

  return (
    <div className="settings-form modes-section">
      <SectionShell
        view={view}
        list={
          <>
            <p className="hint" style={{ marginTop: 0 }}>
              自定义运行模式 = <strong>专属系统指令</strong> + <strong>工具白名单</strong>。
              同一份模式名可以在<strong>两层</strong>各存一份（项目级优先于全局，两者都优先于内置），
              下方按层分组、每行标明属于哪一层。点<strong>编辑</strong>进入编辑页（左上角可返回）。
              <strong>内置模式（default / minimal）只读</strong>：定义由宿主代码声明，需要变体请新建一个不重名的模式；
              模式的启用入口在输入框上方（每个任务开始时选一次）。
            </p>

            {error && <p className="hint modes-err">⚠ {errorMessage(error)}</p>}
            {success && <p className="hint modes-ok">✓ {success}</p>}

            <ListToolbar
              count={modes.length}
              filter={filter}
              onFilter={setFilter}
              placeholder="筛选模式名或描述…"
              action={(
                <button type="button" className="btn small primary"
                  disabled={!!showNew}
                  onClick={() => { setShowNew(true); setDraft(null); setConfirmDelete(false); }}>
                  ＋ 新建
                </button>
              )}
            />
            {showNew && (
              <NewModeForm
                modes={modes}
                scope={scope}
                globalDir={globalDir}
                onSubmit={onCreate}
                busy={creating}
                onCancel={() => { setShowNew(false); setCreateNote('') }}
              />
            )}
            {createNote && <p className="hint modes-warn">{createNote}</p>}

            {/* 清单为空是**异常态**（后端至少会返回内置模式），此时只给一句总说明：
                再把三个空组都渲染出来等于同一件事说四遍。
                筛选后一条都没有是**另一种**情况：说明筛的是什么、以及怎么退回去。 */}
            {modes.length === 0
              ? <p className="hint">（没有对外模式）</p>
              : visibleGroups.length === 0
                ? (
                  <p className="hint">
                    没有匹配「<b>{filter}</b>」的模式（筛选只作用于本分区的清单）。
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
                        {g.items.map((m) => (
                          <React.Fragment key={`${g.key}:${m.name}`}>
                            <ModeRow
                              mode={m}
                              currentScope={scope}
                              onEdit={() => onSelect(m)}
                              onDelete={() => setConfirmRow(`${g.key}:${m.name}`)}
                            />
                            {confirmRow === `${g.key}:${m.name}` && (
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
                        ))}
                      </ListGroup>
                    ))}
                  </div>
                )}
            <p className="hint">
              内置模式的两个按钮不可用：定义由宿主代码声明，后端同样拒绝改写与删除。
            </p>
          </>
        }
        editor={
          <>
            <EditorTopBar
              onBack={backToList}
              name={selectedName || '<模式名>'}
              badges={detailLayerBadge}
            />

            <div className="modes-editorbody">
              {/* 作用域切换（共享组件）：它决定**写入哪一层**，因此放在编辑页顶部——
                  与它真正影响的那几个动作（保存 / 删除）在同一屏里，而不是隔着一条列表。
                  **两层文件互不自动迁移**，所以必须让用户显式选择，不得静默假定。 */}
              <ScopeSwitch scope={scope} onChange={onSwitchScope} hint={scopeWriteHint} />

              {!selectedName ? (
                <p className="hint">没有选中的模式。</p>
              ) : !effectiveDraft ? (
                <p className="hint">正在读取该模式的详情…</p>
              ) : readOnlyBuiltin ? (
                <div className="modes-editorcols">
                  <div className="modes-editorfields">
                    <ModeReadOnlyView mode={detailFor} globalDir={globalDir} />
                  </div>
                  <aside className="modes-editoraside">
                    {/* 内置模式只读，但「它实际下发什么」仍要能看——这是配置前该知道的事。 */}
                    <EffectivePanel effective={effective} busy={previewBusy}
                      onRefresh={() => onPreview(selectedName)} />
                  </aside>
                </div>
              ) : (
                <div className="modes-editorcols">
                  <div className="modes-editorfields">
                    {/* ① 基本信息 + 三个开关：都是「这个模式是什么样」的定性描述。 */}
                    <EditorBlock title="基本信息" hint="描述显示在模式清单里，是用户挑模式时看到的唯一说明。">
                      <label>
                        <span>描述</span>
                        <input
                          value={effectiveDraft.description}
                          placeholder="一句话说明该模式的用途（会显示在模式清单里）"
                          onChange={(e) => patchDraft({ description: e.target.value })}
                        />
                      </label>

                      <label className="modes-chk">
                        <input type="checkbox" checked={effectiveDraft.read_only}
                          onChange={(e) => patchDraft({ read_only: e.target.checked })} />
                        <span>
                          <b>只读</b>
                          <small>不允许写文件与执行命令（宿主强制，不是靠提示词）</small>
                        </span>
                      </label>
                      <label className="modes-chk">
                        <input type="checkbox" checked={effectiveDraft.external}
                          onChange={(e) => patchDraft({ external: e.target.checked })} />
                        <span>
                          <b>加载外部资源</b>
                          <small>MCP / 插件 / 技能；取消勾选后只留内置能力（提示词里也不出现这些段）</small>
                        </span>
                      </label>
                      <label className="modes-chk">
                        <input type="checkbox" checked={effectiveDraft.lock}
                          onChange={(e) => patchDraft({ lock: e.target.checked })} />
                        <span>
                          <b>会话锁定</b>
                          <small>该模式一旦被任务使用，本会话后续任务都只能用它（不可再切换）</small>
                        </span>
                      </label>
                    </EditorBlock>

                    {/* ② 能力边界：技能与工具两条加载策略。 */}
                    <EditorBlock title="技能加载策略">
                      <p className="hint" style={{ marginTop: 0 }}>
                        它与上面「加载外部资源」是<strong>两条轴</strong>：后者更早，关掉后连技能目录都不扫。
                      </p>
                      <label className="modes-chk">
                        <input type="radio" name="modes-skills-mode" checked={effectiveDraft.skillsMode === 'all'}
                          onChange={() => patchDraft({ skillsMode: 'all' })} />
                        <span>
                          <b>全部</b>
                          <small>全局技能目录 + 本模式专属技能目录（默认）</small>
                        </span>
                      </label>
                      <label className="modes-chk">
                        <input type="radio" name="modes-skills-mode" checked={effectiveDraft.skillsMode === 'none'}
                          onChange={() => patchDraft({ skillsMode: 'none' })} />
                        <span>
                          <b>不加载任何技能</b>
                          <small>技能清单段与 use_skill 都不出现（上面的「加载外部资源」关掉时结果相同，但那条更早）</small>
                        </span>
                      </label>
                      <label className="modes-chk">
                        <input type="radio" name="modes-skills-mode" checked={effectiveDraft.skillsMode === 'only'}
                          onChange={() => patchDraft({ skillsMode: 'only' })} />
                        <span>
                          <b>只要指定的几个</b>
                          <small>逐个填技能名（与技能目录名或 SKILL.md 的 name 一致）；名单外的技能连正文都取不到</small>
                        </span>
                      </label>

                      {effectiveDraft.skillsMode === 'only' && (
                        <label>
                          <span>技能名（逗号或换行分隔）</span>
                          <textarea
                            className="modes-skills-names"
                            value={effectiveDraft.skills.join('\n')}
                            placeholder={'git-commit\nmobile-frida'}
                            onChange={(e) => patchDraft({
                              skills: e.target.value.split(/[\n,]/).map((s) => s.trim()).filter(Boolean),
                            })}
                          />
                        </label>
                      )}

                      {skillsHint.note && <p className="hint modes-warn" style={{ marginTop: 4 }}>{skillsHint.note}</p>}
                      {/* 专属技能是磁盘上的目录，不在定义文件里 —— 界面必须如实说明这一点，
                          否则用户会以为「保存」把技能一起写进去了。 */}
                      <p className="hint" style={{ marginTop: 4 }}>
                        本模式专属技能放在容器目录 <code>{skillsHint.dir}</code> 下（每个技能一个子目录 + <code>SKILL.md</code>，
                        与全局技能目录同格式）。改动磁盘后需新建会话才生效——上下文段只在会话首轮注入。
                      </p>
                    </EditorBlock>

                    <EditorBlock title="工具权限">
                      <label className="modes-chk">
                        <input type="radio" name="modes-tools-mode" checked={effectiveDraft.toolsMode === 'all'}
                          onChange={() => patchDraft({ toolsMode: 'all' })} />
                        <span>
                          <b>不限制</b>
                          <small>全部内置工具都可用（默认）</small>
                        </span>
                      </label>
                      <label className="modes-chk">
                        <input type="radio" name="modes-tools-mode" checked={effectiveDraft.toolsMode === 'list'}
                          onChange={() => patchDraft({ toolsMode: 'list' })} />
                        <span>
                          <b>白名单</b>
                          <small>只放行下面勾选的工具；一个都不勾 = 只剩两个协议工具，无任何实操能力</small>
                        </span>
                      </label>

                      {effectiveDraft.toolsMode === 'list' && (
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
                    </EditorBlock>

                    {/* ③ 指令正文：模式的核心内容，单独一张卡。 */}
                    <EditorBlock title="专属系统指令正文" hint="留空 = 不追加。它只进上下文段的「运行模式」段，不进身份段与行为内核。">
                      <textarea
                        className="modes-prompt"
                        value={effectiveDraft.prompt}
                        placeholder="该模式下的专属指令（追加进系统提示词）。留空 = 不追加。"
                        onChange={(e) => patchDraft({ prompt: e.target.value })}
                      />
                      <p className={`hint ${oversize ? 'modes-err' : ''}`} style={{ marginTop: 4 }}>
                        {bytes} / {PROMPT_MAX_BYTES} 字节（UTF-8）
                        {oversize && ' — 超出上限，保存前请先精简'}
                      </p>
                    </EditorBlock>
                  </div>

                  <aside className="modes-editoraside">
                    {/* 生效预览：按**已保存**的定义算——草稿未保存时预览仍是旧定义，面板里会如实说明 */}
                    <EffectivePanel effective={effective} busy={previewBusy} dirty={dirty}
                      onRefresh={() => onPreview(selectedName)} />
                  </aside>
                </div>
              )}
            </div>

            {/* 底部动作条：只在真的能编辑时出现（内置只读模式没有任何可提交的动作）。 */}
            {selectedName && effectiveDraft && !readOnlyBuiltin && (
              <EditorActions>
                <button type="button" className="btn primary"
                  disabled={!dirty || saving || oversize || deleting || !fileInScope}
                  onClick={() => onSave(selectedName, modePayload(effectiveDraft), scope)}>
                  {saving ? '保存中…' : (isNew ? '新建模式' : '保存模式')}
                </button>
                <button type="button" className="btn small" disabled={!dirty || saving}
                  onClick={backToList}>放弃改动</button>
                {!isNew && !fileInScope && (
                  <ScopeMismatchNotice layerName={detailLayerName} scope={scope}
                    onJump={jumpToDetailScope} />
                )}
                <span className="spacer" />
                {!isNew && fileInScope && canDelete(detailFor) && (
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
