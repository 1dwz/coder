// 设置页「模式」分区的受控展示组件。
//
// 契约与 settingsCatalog.jsx / settingsCards.jsx 完全一致：数据与回调全由 App 注入，
// 本模块只持有「哪一项选中」「新建表单是否展开」这类局部 UI 状态。
// 不持有全局状态，不直接调用 API。
import React, { useState, useMemo, useEffect } from 'react'
import {
  validateModeName, modeDraft, modePayload, modeDirty,
  modePanelState, canDelete, canEdit, editableInScope, scopeOfSource,
  PROMPT_MAX_BYTES, promptBytes, promptTooLong,
  entryCovers, toggleAll, wildcardEntries, isWildcardEntry,
  toolsSummary, flattenSources, unreachableEntries, effectiveSummary,
} from './modeEditor.js'
import { groupCatalog, normalizeNames, errorMessage, briefDescription, groupExternalTools, wildcardForGroup, groupToolNames } from './toolsCatalog.js'

/// 生效预览面板：这个模式下**实际会下发**哪些工具、被哪一层拦下、白名单里哪些项命中不了。
///
/// 它是「配完不知道对不对」的直接答案。此前用户只能靠试：白名单里写错一项的后果是那个工具
/// **静默消失**（模型只是说「我没有那个工具」），而这几种写法都不可见——外部工具名拼错、
/// 来源当前未连接、`external: false` 与名单里的 `mcp__*` 互相矛盾、工作区目录不存在导致整体只读。
///
/// 三条纪律：
/// 1. **必须说清「按已保存的定义计算」**：草稿未保存时预览仍是旧定义，不说就会出现
///    「我改了但预览没变」这类误判（用户会据此认为改动没生效）。
/// 2. **拦截项逐条给后端的原因**（`reason` 由后端生成，界面不另写一版）。
/// 3. **空白名单 ≠ 没有拦截**：`roster` 为空数组时白名单里一个项都没有，此时
///    「未命中」应为空（没有项可命中），而不是把「全部内置工具都被拦」说成配置错误。
function ModeEffectivePanel({ name, effective, busy, dirty, onPreview }) {
  const [open, setOpen] = useState(true)
  const allowed = Array.isArray(effective?.allowed) ? effective.allowed : []
  const blocked = Array.isArray(effective?.blocked) ? effective.blocked : []
  // 全集 = 放行 ∪ 拦截（后端把候选集恰好分成这两半，`counts` 也守着这条不变量）
  const universe = useMemo(
    () => [...allowed.map((a) => a.name), ...blocked.map((b) => b.name)],
    [allowed, blocked],
  )
  const sources = useMemo(() => flattenSources(effective), [effective])
  const unmatched = useMemo(
    () => unreachableEntries(effective?.roster, universe, sources),
    [effective, universe, sources],
  )
  const groups = useMemo(
    () => groupCatalog(allowed.map((a) => ({ name: a.name, group: a.group, source: a.source }))),
    [allowed],
  )
  const layerLabel = (layer) => (layer === 'agent_type' ? '子代理类型' : '模式')
  const sourceLabel = (src) => {
    if (src === 'mcp') return 'MCP'
    if (src === 'plugin') return '插件'
    if (src === 'dynamic') return '运行期注册'
    return '内置'
  }
  const offline = sources.filter((s) => s.status !== 'connected')

  return (
    <div className="modes-block modes-effective">
      <div className="mf-title">
        <button type="button" className="modes-effective-toggle" aria-expanded={open}
          onClick={() => setOpen((v) => !v)}>
          {open ? '▾' : '▸'} 生效预览
        </button>
        <button type="button" className="btn small" disabled={busy}
          onClick={() => onPreview(name)}>{busy ? '读取中…' : '刷新'}</button>
      </div>
      {!open ? null : !effective ? (
        <p className="hint">尚未读取。点「刷新」按<strong>已保存的</strong>定义算一遍实际会下发哪些工具。</p>
      ) : (
        <>
          <p className="hint" style={{ marginTop: 0 }}>{effectiveSummary(effective)}</p>
          {dirty && (
            <p className="hint modes-warn">
              这里有未保存的改动，预览仍是<strong>已保存</strong>的那份定义：先保存再看预览。
            </p>
          )}
          <p className="hint">
            放行 {allowed.length} 项 · 拦截 {blocked.length} 项
            {effective.external ? '' : ' · 不加载外部资源'}
            {effective.read_only ? ' · 只读' : ''}
            {effective.workspace_missing ? ' · 工作区目录不存在（宿主强制只读）' : ''}
          </p>
          {unmatched.length > 0 && (
            <div className="modes-warn modes-unmatched">
              <div className="mf-title">白名单里有 {unmatched.length} 项命中不了任何工具</div>
              <p className="hint" style={{ marginTop: 0 }}>
                这些项此刻<strong>不会放行任何东西</strong>（写错的工具名会静默消失，不会报错）。逐条看原因：
              </p>
              <ul className="modes-unmatched-list">
                {unmatched.map((u) => (
                  <li key={u.entry}>
                    <code>{u.entry}</code> — {u.reason}
                    {u.unresolved ? '（核对不了，不代表写错）' : ''}
                  </li>
                ))}
              </ul>
            </div>
          )}
          {offline.length > 0 && (
            <p className="hint">
              未连接的外部来源：{offline.map((s) => `${s.name}（${s.status}）`).join('、')}
              —— 未连接的来源列不出具体工具名，因此上表里不会有它们的工具。
              {" "}<strong>预览不会去连接它们</strong>（只读，不拉起任何外部进程）。
            </p>
          )}
          {groups.length > 0 && (
            <div className="modes-effective-groups">
              {groups.map((g) => (
                <div key={g.group} className="modes-effective-group">
                  <div className="mf-title">{g.group}（{g.items.length}）</div>
                  <div className="tool-policy-list">
                    {g.items.map((t) => (
                      <span key={t.name} className="modes-effective-chip" title={sourceLabel(t.source)}>
                        {t.name}
                      </span>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )}
          {blocked.length > 0 && (
            <details className="modes-effective-blocked">
              <summary className="hint">被拦下的 {blocked.length} 项（含原因）</summary>
              <ul className="modes-unmatched-list">
                {blocked.map((b) => (
                  <li key={b.name}>
                    <code>{b.name}</code> — <b>{layerLabel(b.layer)}</b> 拦下：{b.reason}
                  </li>
                ))}
              </ul>
            </details>
          )}
        </>
      )}
    </div>
  )
}

/// 新建模式表单：输入模式名 + 实时校验 + 重名拦截。
/// 用内联展开块而不是弹窗：它是本分区内的一次输入，不需要遮罩层与关闭逻辑。
function NewModeForm({ existingNames, scope, globalDir, onSubmit, onCancel }) {
  const [name, setName] = useState('')
  const trimmed = String(name || '').trim()
  const validateErr = validateModeName(trimmed)
  const dupErr = existingNames.includes(trimmed) ? '该模式名已存在（会覆盖同层同名文件）' : ''
  const err = trimmed ? (validateErr || dupErr) : ''
  const canSubmit = !!trimmed && !validateErr && !dupErr
  const target = scope === 'global'
    ? (globalDir ? `${globalDir}/<模式名>.md` : '<数据目录>/modes/<模式名>.md')
    : '.coder/modes/<模式名>.md'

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
      {err && <p className="hint modes-err">{err}</p>}
      <div className="modes-new-actions">
        <button type="button" className="btn small" onClick={onCancel}>取消</button>
        <button type="button" className="btn small primary" disabled={!canSubmit}
          onClick={() => { if (canSubmit) onSubmit(trimmed) }}>新建</button>
      </div>
    </div>
  )
}

/// 模式列表项：标「内置 / 项目 / 全局」「只读」「不加载外部」「会话锁定」徽章。
/// **来源徽标分三种**：内置（无文件）、项目级（`.coder/modes/`）、全局（`<数据目录>/modes/`）——
/// 把手写覆盖文件当自定义会误导用户，把两个层级混成一个会让用户不知道删的/改的是哪一层。
function ModeListItem({ mode, selected, currentScope, onClick }) {
  const badges = []
  if (mode.source === 'workspace') badges.push(<span key="ws" className="badge ok">项目</span>)
  if (mode.source === 'global') badges.push(<span key="gl" className="badge ok">全局</span>)
  if (mode.source === 'builtin' && !mode.file) badges.push(<span key="bi" className="badge">内置</span>)
  if (mode.source === 'builtin' && mode.file) badges.push(<span key="ov" className="badge">内置·已覆盖</span>)
  if (mode.read_only) badges.push(<span key="ro" className="badge">只读</span>)
  if (mode.external === false) badges.push(<span key="nx" className="badge">不加载外部</span>)
  if (mode.lock) badges.push(<span key="lk" className="badge">会话锁定</span>)
  // 与当前作用域不同层的模式：标一个淡提示（仍可选中查看，但保存/删除入口会禁用）。
  const offScope = mode.file && scopeOfSource(mode.source) !== currentScope

  return (
    <button
      type="button"
      className={`modes-list-item ${selected ? 'selected' : ''}`}
      onClick={onClick}
      title={mode.description || mode.name}
    >
      <span className="modes-list-name">{mode.name}</span>
      <span className="modes-list-badges">{badges}{offScope && <span className="badge">其他层</span>}</span>
    </button>
  )
}

/// 模式详情字段的**只读快照**：内置模式用格式展示定义，不渲染任何可改控件。
/// 为什么要单一个组件而不是给 input 加 `disabled`：一屏灰蒙蒙的控件仍会被当成
/// 「可以改只是暂时改不了」，而这里的语义是「这些值属于宿主代码，从来就不归你改」。
function ModeReadOnlyView({ mode }) {
  const wild = wildcardEntries(mode?.tools)
  const toolsText = toolsSummary(mode, wild)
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
        手写 <code>.coder/modes/{mode.name}.md</code>（项目级）或数据目录 <code>modes/{mode.name}.md</code>
        （全局）仍会覆盖这份内置定义（那条路径不由本页写入）。
      </p>
    </div>
  )
}

/// 白名单里的一行工具（内置 / MCP / 插件共用同一行形态）。
///
/// 两个状态**必须分开表达**，否则会出现「勾了却关不掉」的控件：
/// - `listed`（复选框）：这条工具名**被字面写进**白名单——勾/取消都直接改名单，效果明确；
/// - `covered`（`通配` 标记）：它没被字面写入，但被白名单里的某条通配规则（`mcp__github__*`）覆盖，
///   因此**实际可用**。
///
/// 旧实现把复选框绑在「是否被覆盖」上：写着通配时整列都是勾着的，用户点一下取消，
/// 名字被移除但通配仍在 → 它依然可用 → 界面毫无变化。一个按了没反应的控件比没有更糟。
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

/// 外部来源（MCP server / 插件）的工具分组，组头带「整组」与「通配」两个动作。
///
/// 两个动作分工不同，**不得合并**：
/// - **整组**把当前清单里的工具逐条写入白名单——用户在编辑器里看得见每一条，
///   且对端以后新增的工具**不会**自动获得权限（这是更保守的一侧）；
/// - **通配**写入一条 `mcp__<server>__*`——对端增删工具都自动覆盖，
///   适合「这个 server 就是我信任的能力来源」；代价是白名单里看不见具体有哪些工具。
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

/// 白名单里**通配项**的清单与手工添加。
///
/// 通配项必须单独可见：它们在工具清单里没有对应条目（`mcp__github__*` 不是一个工具），
/// 若只在保存后的文件里存在，用户就无从知道「我什么时候放行了一整个来源」，
/// 也无从取消——「看不见的权限」正是最该避免的一类界面。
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
        需要「写死一批具体工具」时用上面各组的「整组启用」，不要用通配。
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
          <code>ex__</code> 开头）。内置工具是固定集合，请在上面的分组里逐项勾选；
          「不限制」请选上面的单选项。
        </p>
      )}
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
  cwdMissing,
  onLoadMode,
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

  const panelState = modePanelState(hasSession, cwdMissing)
  const existingNames = modes.map((m) => m.name)
  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])
  // 外部来源（MCP / 插件）工具按提供方分组：白名单勾选的单位是「一个 server」，不是一条工具全名。
  // **必须在提前 return 之前调用**：hook 的调用次数不能随 `panelState` 变化。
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

  // 选中模式时初始化草稿（用服务端详情，不用列表行——列表行没有 prompt 正文）。
  const onSelect = (mode) => {
    setSelectedName(mode.name)
    setDraft(null)
    setConfirmDelete(false)
    onLoadMode(mode.name)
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

  const patchDraft = (patch) => {
    if (!effectiveDraft) return
    setDraft({ ...effectiveDraft, ...patch })
  }

  // 新建：直接建一份空草稿，保存时才落盘
  const onCreate = (name) => {
    setSelectedName(name)
    setDraft(modeDraft({ name, description: '', external: true, tools: null }))
    setShowNew(false)
    setConfirmDelete(false)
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
  const isNew = !!draft && !detailFor
  // 内置模式只读：不渲染任何可改控件，也不给保存/删除入口（后端 PUT 同样 400）。
  // 新建草稿（isNew）永远可编辑——它还未落盘，不可能是内置定义。
  const readOnlyBuiltin = !isNew && !canEdit(detailFor)
  // 这条模式的**文件载体是否在当前作用域那一层**：新建草稿永远算「在当前层」（尚未落盘）。
  // 旧定义若在另一层，保存按钮禁用并提示切换作用域（否则会把定义复制到另一层而不自知）。
  const fileInScope = isNew || editableInScope(detailFor, scope)
  const scopeHint = scope === 'global'
    ? (globalDir ? `全部工作区共用（${globalDir}/）` : '全部工作区共用（<数据目录>/modes/）')
    : '只属于当前工作区（.coder/modes/）'

  return (
    <div className="settings-form modes-section">
      <p className="hint" style={{ marginTop: 0 }}>
        自定义运行模式：配置专属系统指令与工具白名单。<strong>项目级</strong>写在当前工作区的
        <code> .coder/modes/&lt;模式名&gt;.md</code>（只属于本工作区，优先级最高）；
        <strong>全局</strong>写在数据目录的 <code>modes/</code> 下（所有工作区共用）。
        <strong>内置模式（default / minimal）只读</strong>，不可在本页修改——需要变体请新建一个不重名的模式；
        模式的启用入口在输入框上方（每个任务开始时选一次）。
      </p>

      {error && <p className="hint modes-err">⚠ {errorMessage(error)}</p>}
      {success && <p className="hint modes-ok">✓ {success}</p>}

      <div className="modes-layout">
        {/* 左侧模式列表 */}
        <div className="modes-sidebar">
          {/* 作用域切换：决定新建/保存/删除作用到哪一层。**两层文件互不自动迁移**，
              所以必须让用户显式选择，不得静默假定。 */}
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
            <span className="mf-title">模式（{modes.length}）</span>
            <button type="button" className="btn small" disabled={!!showNew}
              onClick={() => setShowNew(true)}>＋ 新建</button>
          </div>
          {showNew && (
            <NewModeForm
              existingNames={existingNames}
              scope={scope}
              globalDir={globalDir}
              onSubmit={onCreate}
              onCancel={() => setShowNew(false)}
            />
          )}
          <div className="modes-list">
            {modes.length === 0 && <p className="hint">（没有对外模式）</p>}
            {modes.map((m) => (
              <ModeListItem
                key={m.name}
                mode={m}
                selected={selectedName === m.name}
                currentScope={scope}
                onClick={() => onSelect(m)}
              />
            ))}
          </div>
        </div>

        {/* 右侧编辑器 */}
        <div className="modes-editor">
          {!selectedName ? (
            <p className="hint">从左侧选一个模式，或点「＋ 新建」。</p>
          ) : !effectiveDraft ? (
            <p className="hint">正在读取该模式的详情…</p>
          ) : readOnlyBuiltin ? (
            <>
              <ModeReadOnlyView mode={detailFor} />
              {/* 内置模式只读，但「它实际下发什么」仍要能看——这是配置前该知道的事。 */}
              <ModeEffectivePanel name={selectedName} effective={effective}
                busy={previewBusy} dirty={false} onPreview={onPreview} />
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

              {/* 工具白名单三态 */}
              <div className="modes-block">
                <div className="mf-title">工具权限</div>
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
                  <div className="modes-tools">
                    <p className="hint" style={{ marginTop: 0 }}>
                      白名单是<strong>绝对名单</strong>：名单外的一切（含 MCP 与插件工具）都不下发、也不执行。
                      外部来源需在这里显式放行——<strong>「不加载外部资源」是另一条开关</strong>（上面那个勾选框）。
                    </p>
                    {groups.length === 0 && (
                      <p className="hint">读不到内置工具清单（见浏览器控制台），并非「没有工具」。</p>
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
                  </div>
                )}
              </div>

              {/* Prompt 编辑器 */}
              <div className="modes-block">
                <div className="mf-title">专属系统指令正文</div>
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
              </div>

              {/* 操作 */}
              <div className="modes-actions">
                <button type="button" className="btn primary"
                  disabled={!dirty || saving || oversize || deleting || !fileInScope}
                  onClick={() => onSave(selectedName, modePayload(effectiveDraft), scope)}>
                  {saving ? '保存中…' : (isNew ? '新建模式' : '保存模式')}
                </button>
                {!isNew && !fileInScope && (
                  <span className="hint modes-warn">
                    这条定义在{scope === 'global' ? '项目级' : '全局'}层，当前作用域是
                    {scope === 'global' ? '全局' : '项目级'}：请先切到它所在的作用域再保存/删除
                    （不会替你把定义搬到另一层）。
                  </span>
                )}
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
              </div>

              {/* 生效预览：按**已保存**的定义算——草稿未保存时预览仍是旧定义，面板里会如实说明 */}
              <ModeEffectivePanel name={selectedName} effective={effective}
                busy={previewBusy} dirty={dirty} onPreview={onPreview} />
            </>
          )}
        </div>
      </div>
    </div>
  )
}
