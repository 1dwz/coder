// 设置页「模式」分区的受控展示组件。
//
// 契约与 settingsCatalog.jsx / settingsCards.jsx 完全一致：数据与回调全由 App 注入，
// 本模块只持有「哪一项选中」「新建表单是否展开」这类局部 UI 状态。
// 不持有全局状态，不直接调用 API。
import React, { useState, useMemo, useEffect } from 'react'
import {
  validateModeName, modeDraft, modePayload, modeDirty,
  modePanelState, canDelete,
  PROMPT_MAX_BYTES, promptBytes, promptTooLong,
} from './modeEditor.js'
import { groupCatalog, normalizeNames, errorMessage, briefDescription } from './toolsCatalog.js'

/// 新建模式表单：输入模式名 + 实时校验 + 重名拦截。
/// 用内联展开块而不是弹窗：它是本分区内的一次输入，不需要遮罩层与关闭逻辑。
function NewModeForm({ existingNames, onSubmit, onCancel }) {
  const [name, setName] = useState('')
  const trimmed = String(name || '').trim()
  const validateErr = validateModeName(trimmed)
  const dupErr = existingNames.includes(trimmed) ? '该模式名已存在（会覆盖同名文件）' : ''
  const err = trimmed ? (validateErr || dupErr) : ''
  const canSubmit = !!trimmed && !validateErr && !dupErr

  return (
    <div className="modes-new-form">
      <label>
        <span>模式名 <b>*</b></span>
        <input
          value={name}
          placeholder="例如：minimal / 编排者 / 只读复核"
          autoComplete="off"
          autoFocus
          onChange={(e) => setName(e.target.value)}
        />
        <small>写入 <code>.coder/modes/&lt;模式名&gt;.md</code>；不得含路径分隔符或特殊字符。</small>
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

/// 模式列表项：标「内置 / 自定义 / 已覆盖」「只读」「不加载外部」「会话锁定」徽章。
function ModeListItem({ mode, selected, onClick }) {
  const badges = []
  if (mode.file && mode.source === 'workspace') badges.push(<span key="ws" className="badge ok">自定义</span>)
  if (mode.source === 'builtin' && !mode.file) badges.push(<span key="bi" className="badge">内置</span>)
  if (mode.source === 'builtin' && mode.file) badges.push(<span key="ov" className="badge">内置·已覆盖</span>)
  if (mode.read_only) badges.push(<span key="ro" className="badge">只读</span>)
  if (mode.external === false) badges.push(<span key="nx" className="badge">不加载外部</span>)
  if (mode.lock) badges.push(<span key="lk" className="badge">会话锁定</span>)

  return (
    <button
      type="button"
      className={`modes-list-item ${selected ? 'selected' : ''}`}
      onClick={onClick}
      title={mode.description || mode.name}
    >
      <span className="modes-list-name">{mode.name}</span>
      <span className="modes-list-badges">{badges}</span>
    </button>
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
  hasSession,
  cwdMissing,
  onLoadMode,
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

  const panelState = modePanelState(hasSession, cwdMissing)
  const existingNames = modes.map((m) => m.name)
  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])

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
          还没有打开任务：模式是<strong>按工作区</strong>的（写在该工作区的 <code>.coder/modes/</code> 下），
          先打开（或新建）一个任务，这里就会显示那个工作区的模式。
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

  return (
    <div className="settings-form modes-section">
      <p className="hint" style={{ marginTop: 0 }}>
        自定义运行模式：配置专属系统指令与工具白名单，写入当前工作区的
        <code> .coder/modes/&lt;模式名&gt;.md</code>。内置模式可被工作区同名文件覆盖；
        模式的启用入口在输入框上方（每个任务开始时选一次）。
      </p>

      {error && <p className="hint modes-err">⚠ {errorMessage(error)}</p>}
      {success && <p className="hint modes-ok">✓ {success}</p>}

      <div className="modes-layout">
        {/* 左侧模式列表 */}
        <div className="modes-sidebar">
          <div className="modes-sidebar-head">
            <span className="mf-title">模式（{modes.length}）</span>
            <button type="button" className="btn small" disabled={!!showNew}
              onClick={() => setShowNew(true)}>＋ 新建</button>
          </div>
          {showNew && (
            <NewModeForm
              existingNames={existingNames}
              onSubmit={onCreate}
              onCancel={() => setShowNew(false)}
            />
          )}
          <div className="modes-list">
            {modes.length === 0 && <p className="hint">（该工作区没有对外模式）</p>}
            {modes.map((m) => (
              <ModeListItem
                key={m.name}
                mode={m}
                selected={selectedName === m.name}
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
          ) : (
            <>
              <div className="modes-editor-head">
                <span className="mf-title">{selectedName}{isNew ? '（新建，保存后生效）' : ''}</span>
                {isNew && <span className="badge">未保存</span>}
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

              {/* 子代理模式：决定「这个模式派出去的子代理跑在哪套 roster 下」。
                  遗漏它会在保存时静默抹掉该字段（保存是整份覆盖），而编排者正是靠它
                  把能力交给子代理——抹掉就等于把编排者的只读侦察 roster 重新按到子代理头上。 */}
              <div className="modes-block">
                <div className="mf-title">子代理模式</div>
                <label className="modes-chk">
                  <input type="radio" name="modes-subagent" checked={!effectiveDraft.subagentMode}
                    onChange={() => patchDraft({ subagentMode: '' })} />
                  <span>
                    <b>继承本模式</b>
                    <small>默认：派出的子代理与本模式用同一套工具与限制</small>
                  </span>
                </label>
                <label className="modes-chk">
                  <input type="radio" name="modes-subagent" checked={!!effectiveDraft.subagentMode}
                    onChange={() => patchDraft({ subagentMode: 'default' })} />
                  <span>
                    <b>指定模式</b>
                    <small>子代理改用下面这个模式的能力（编排者用 default：它自己不写文件、只能靠子代理）</small>
                  </span>
                </label>
                {effectiveDraft.subagentMode && (
                  <>
                    <input className="modes-input modes-subagent" list="modes-subagent-options"
                      value={effectiveDraft.subagentMode}
                      placeholder="模式名（如 default）"
                      onChange={(e) => patchDraft({ subagentMode: e.target.value })} />
                    {/* 候选项用 datalist 而不是下拉：允许填一个当前清单里还没有的名字（例如
                        正在新建那个模式），但常见选择得能一点就到。 */}
                    <datalist id="modes-subagent-options">
                      {(modes || []).filter((m) => m.name !== effectiveDraft.name)
                        .map((m) => <option key={m.name} value={m.name} />)}
                    </datalist>
                  </>
                )}
                {!effectiveDraft.read_only && (
                  <p className="hint">
                    只读模式的子代理一律继承只读：本模式勾了「只读」时，这里设的值不生效。
                  </p>
                )}
              </div>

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
                    {groups.length === 0 && (
                      <p className="hint">读不到内置工具清单（见浏览器控制台），并非「没有工具」。</p>
                    )}
                    {groups.map((g) => (
                      <div key={g.group} className="modes-tools-group">
                        <div className="mf-title">{g.group}</div>
                        <div className="tool-policy-list">
                          {g.items.map((t) => {
                            const on = effectiveDraft.tools.includes(t.name)
                            return (
                              <label key={t.name} className={`tool-policy-row ${on ? '' : 'off'}`}
                                title={t.description || t.name}>
                                <input type="checkbox" checked={on}
                                  onChange={(e) => patchDraft({
                                    tools: e.target.checked
                                      ? normalizeNames([...effectiveDraft.tools, t.name])
                                      : effectiveDraft.tools.filter((n) => n !== t.name),
                                  })} />
                                <code>{t.name}</code>
                                <span className="tool-policy-desc">{briefDescription(t.description)}</span>
                                <span className={`tool-policy-flag ${on ? 'ok' : 'bad'}`}>{on ? '启用' : '未启用'}</span>
                              </label>
                            )
                          })}
                        </div>
                      </div>
                    ))}
                    <p className="hint">MCP 与插件工具不受本白名单管辖（它们只受模式是否加载外部资源约束）。</p>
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
                  disabled={!dirty || saving || oversize || deleting}
                  onClick={() => onSave(selectedName, modePayload(effectiveDraft))}>
                  {saving ? '保存中…' : '保存模式'}
                </button>
                {!isNew && canDelete(detailFor) && (
                  confirmDelete ? (
                    <>
                      <span className="hint modes-warn">确认删除该模式的文件？不可撤销。</span>
                      <button type="button" className="btn danger" disabled={deleting}
                        onClick={() => onDelete(selectedName)}>{deleting ? '删除中…' : '确认删除'}</button>
                      <button type="button" className="btn small" onClick={() => setConfirmDelete(false)}>取消</button>
                    </>
                  ) : (
                    <button type="button" className="btn danger small"
                      onClick={() => setConfirmDelete(true)}>删除该模式文件</button>
                  )
                )}
                {!isNew && !canDelete(detailFor) && (
                  <span className="hint">内置模式没有工作区文件，不可删除；保存会写出覆盖文件。</span>
                )}
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  )
}
