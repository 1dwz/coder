// 设置页「子代理」分区：**单页滚动表单**（定义下拉 + 分区字段 + 保存条 + 页底预览）。
//
// # 形态（2026-10-25 第六次重写）
//
// 用户拿参考实现（Zoo Code 的模式配置页）对比后拍板：一页到底——顶部一个定义下拉 +
// 动作图标（＋ 新建 / ✕ 删除），下面是一列竖排分区（角色定义 / 简短描述 / 使用场景 /
// 可用功能 / 模型），再往下是保存条，页底两块折叠预览（生效工具 / 预览系统提示词）。
// 理由：一次只配一个东西时不需要导航。两级视图（列表 ↔ 全屏编辑页）让每次改一个字段都要
// 「点编辑 → 改 → 返回」，而列表页在一屏里只贡献「选哪一条」这一个信息——那正好是下拉能表达的。
//
// # 这一版修掉的 P0：**编辑器按「有没有草稿」渲染，不按「清单里查不查得到」**
//
// 上一版把整张表单的渲染条件写成 `selected && effectiveDraft`，而
// `selected = ordered.find(a => itemKeyOf(a) === selectedKey)` —— 新建草稿的名字**还没落盘**，
// 清单里当然没有它 ⇒ `selected === null` ⇒ 表单整块不渲染，也没有任何报错。
// 用户看到的就是「点＋填名字点新建，什么都没发生，我添加了但是看不到」。
// 同一处连带两个坑：①「选中项已不存在就清掉」的 effect 会把刚建好的草稿当成已删项清空；
// ② 之后即使勉强渲染，保存也因为要读 `selected.name` 而写不到文件。
//
// 判据因此拆成两条：
//   ① 表单渲染的唯一依据是 **`effectiveDraft` 非空**（有东西可编辑就渲染）；
//   ② 新建草稿有**独立身份键** `NEW_DRAFT_KEY`：层来自 `newScope`、名字来自 `newName`，
//      不从 `ordered` 里查；保存时直接 `PUT` 到那一层。
//
// 存留的硬约束（改了会静默坏）：
//   ① 选中态按 **(层, 名字)** 寻址（`itemKeyOf`）：两层同名是合法用法，按名选会编辑到另一层；
//   ② 内置类型只读（`canEditAgent` 为假 → 全部输入框只读 + 删除入口禁用）；
//   ③ 工具白名单**默认收起**成摘要条（几百行工具不能默认铺开），点开才渲染选择器；
//   ④ 切换选中定义必须作废本地草稿，否则界面显示的是上一份的编辑态；
//   ⑤ 新建草稿的身份不得靠清单查得到——它落盘前本就不在清单里。
import React, { useState, useEffect, useMemo } from 'react'
import {
  validateAgentName, agentDraft, agentDraftFrom, agentPayload, agentDirty, agentToolsMode,
  canEditAgent, canDeleteAgent, scopeOfAgentSource,
  instructionsBytes, instructionsTooLong, instructionsEmpty,
  INSTRUCTIONS_MAX_BYTES,
} from './agentEditor.js'
import { errorMessage, groupCatalog, groupExternalTools } from './toolsCatalog.js'
// 工具白名单选择器**共享同一个组件**（各写一份已实测漂移）。
import { ToolPickerBody } from './settingsToolPicker.jsx'
// 作用域的两种呈现：新建时可选（`ScopePicker`），已有定义只显示它属于哪层（`LayerTag`）。
import { LayerTag, ScopePicker } from './settingsScope.jsx'
// 「自定义 / 内置」分节标题的文案与身份键（与定义清单同源）。
import { groupItemsBySection, itemKeyOf } from './scopeGroups.js'
// 生效预览与指令预览：两处回答的是同一个问题，各有唯一实现。
import { EffectivePanel } from './settingsEffective.jsx'
import { PromptPreviewPanel } from './settingsPromptPreview.jsx'
// 「新建」时的名字判据。
import { definitionNameConflict } from './definitionNames.js'
// 模型下拉的选项与「跟随上一层」的哨兵值（与「模型」分区同源）。
import { modelOptions, FOLLOW_VALUE } from './settingsModel.js'

/// 新建草稿的身份键。**不能**用 `itemKeyOf` 造：它的形态是「层\u0000名字」，而草稿在落盘前
/// 根本不在清单里——那正是上一版「点新建什么都看不到」的根因。
/// 取值只要不与 `(层, 名字)` 撞上即可：名字字符集是 `[A-Za-z0-9._-]`，层前缀只有三个字面值。
const NEW_DRAFT_KEY = '\u0000new-draft'

/// 顶部「新建定义」区：类型名 + 落点 + 可选的模板。
///
/// 模板下拉（`TemplatePicker` 式的原生 select）保留，是因为「照 `explore` 改一个只读变体」
/// 是最常见的新建方式：内置只读类型的 `tools` 恰好就是「只读」该怎么写，而此前只能手抄。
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
    ? (globalDir ? `${globalDir}/<类型名>.yaml` : '<数据目录>/agents/<类型名>.yaml')
    : '.coder/agents/<类型名>.yaml'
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
        <select
          className="modes-select"
          value={template}
          onChange={(e) => setTemplate(e.target.value)}
        >
          <option value="">从零开始（空指令 + 不限制工具）</option>
          {templateOptions.map((a) => (
            <option key={itemKeyOf(a)} value={itemKeyOf(a)}>
              {a.name}
              {a.source === 'global' ? '（全局）' : a.source === 'workspace' ? '（项目级）' : '（内置）'}
            </option>
          ))}
        </select>
        {picked && (
          <small>
            复制它的指令正文与工具白名单（{picked.tools?.length || 0} 项）；
            「简短描述」与「使用场景」不复制（它们是模型选型依据，照抄会让两个类型难以区分）。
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

/// 被忽略的定义文件（同名冲突）：**必须显示**。
///
/// 子代理的内置类型不可被文件覆盖，被挡掉的文件若不说出来，用户看到的就是
/// 「我改了那个文件，一点变化都没有」。原因文案由后端给（唯一出处），前端不另写一版；
/// `scope` 也由后端下发——从路径反推的后果是删错层。
function ShadowedBlock({ shadowed, deleting, onDelete }) {
  if (!Array.isArray(shadowed) || shadowed.length === 0) return null
  return (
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
            onClick={() => onDelete(s)}>
            删除这份文件
          </button>
        </div>
      ))}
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
  models,
  modelBinding,
  onPickModel,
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
  // 被编辑对象的身份：`''` = 什么都没打开；`NEW_DRAFT_KEY` = 尚未落盘的新建草稿；
  // 其它 = `itemKeyOf(item)`，即「层\u0000名字」（理由见文件头 ①）。
  const [selectedKey, setSelectedKey] = useState('')
  const [showNew, setShowNew] = useState(false)
  // 本地改动。**两种身份共用**：新建草稿时它就是草稿本体；编辑已有定义时它是改动层
  // （`null` = 显示服务端那一份）。
  const [draft, setDraft] = useState(null)
  // 新建草稿的类型名（落盘前它不在清单里，只能存在这里）。
  const [newName, setNewName] = useState('')
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [newScope, setNewScope] = useState(() => (hasSession ? 'project' : 'global'))
  // 工具白名单展开态：默认收起（几百条工具行不能默认铺开）。
  const [toolsOpen, setToolsOpen] = useState(false)

  const groups = useMemo(() => groupCatalog(builtinTools), [builtinTools])
  const extGroups = useMemo(() => groupExternalTools(externalTools), [externalTools])
  const sections = useMemo(() => groupItemsBySection(agents), [agents])
  // 「自定义」在前、「内置」在后：下拉里也按这个顺序，用户先看到自己配的。
  const ordered = useMemo(() => sections.flatMap((g) => g.items), [sections])

  // 新建草稿 ≠ 清单里的任何一条：它的身份只由 NEW_DRAFT_KEY 表达。
  const isNewDraft = selectedKey === NEW_DRAFT_KEY

  // 服务端详情每次重新拉回都作废本地草稿：保存后若不丢弃，表单会继续显示用户改前的那一份，
  // 而落盘的可能是被后端归一过的另一份——界面与磁盘分叉。
  //
  // **新建草稿不在此列**：它不是从任何服务端详情派生的（清单刷新会把 `agentCurrent` 置空，
  // 而那时用户正在填的这张新表单与它毫无关系）。一并清掉就会重演本文件头部那个 P0 的另一面：
  // 「填到一半，清单刷新一下，我写的东西没了」。
  //
  // 依赖是 `[currentAgent, isNewDraft]`，**不得加 draft / newName**：它们每次键入都会变，
  // 加进去就等于「每敲一个字就清一次草稿」。
  // 含 `isNewDraft` 是因为「新建草稿保存成功后身份切到真定义」那一刻 `currentAgent` 与它
  // 同时变，两条路径都该把草稿丢掉，不能只靠其中一条。
  useEffect(() => {
    if (!isNewDraft) setDraft(null)
    setConfirmDelete(false)
  }, [currentAgent, isNewDraft])

  // 新建草稿保存成功后，App 会把刚落盘的那一份读回成 `currentAgent`：此时必须把身份切到它
  // （`itemKeyOf` 现在查得到它了）。否则 NEW_DRAFT_KEY 仍指向一份不存在的草稿，编辑器当场消失
  // ——用户以为「保存把我刚建的东西弄丢了」。
  //
  // **切换的同时丢掉本地草稿**：后端会归一化落盘内容（描述压平、工具排序、YAML 回写），
  // 留在界面上继续显示用户改前那份就是「界面与磁盘分叉」。丢掉之后表单显示的是读回的那份。
  //
  // 三条判据缺一不可：
  // - 名字对得上；**层也要对得上**——两层可以各有同名定义，只按名字切会把全局那份
  //   加载进「刚在项目级新建」的表单里；
  // - 清单里**已经**有它：`agentList` 与 `currentAgent` 是两次独立更新，两者之间可能隔着
  //   一帧。此时若先切身份，「选中项已不存在」那条 effect 会在下一帧把它清掉（又一次
  //   「保存后东西不见了」）。所以 `ordered` 也进依赖，等清单到位再切。
  useEffect(() => {
    if (!isNewDraft || !currentAgent || !newName) return
    if (currentAgent.name !== newName) return
    if (scopeOfAgentSource(currentAgent.source) !== newScope) return
    if (!ordered.some((a) => itemKeyOf(a) === itemKeyOf(currentAgent))) return
    setSelectedKey(itemKeyOf(currentAgent))
    setNewName('')
    setDraft(null)
    setToolsOpen(false)
  }, [currentAgent, ordered])

  const selected = ordered.find((a) => itemKeyOf(a) === selectedKey) || null

  // currentAgent 必须同时匹配名字与层：只按名字匹配时，两层同名会让表单显示另一层的内容。
  const detailFor = currentAgent && selected
    && currentAgent.name === selected.name
    && String(currentAgent.source || '') === String(selected.source || '')
    ? currentAgent
    : null
  // **渲染的唯一依据**：有东西可编辑就渲染。新建草稿走前半段（它必然不在 `detailFor` 里）。
  const effectiveDraft = draft || (detailFor ? agentDraft(detailFor) : null)

  // 清单变了（保存 / 删除 / 切工作区）而选中的那条已不存在 → 清掉选中，不要停在
  // 一个指向不存在定义的编辑器上（保存会写到「一个已经删掉的名字」）。
  //
  // **必须先排除新建草稿**：它本来就不在清单里（还没落盘），旧写法在这里把它当成
  // 「已被删掉的选中项」，于是点完「新建」当场清空 draft 与选中——用户看到的现象是
  // 「新建无效，什么都看不到」（2026-10-24 实测事故，P0）。
  useEffect(() => {
    if (!selectedKey || isNewDraft) return
    if (!ordered.some((a) => itemKeyOf(a) === selectedKey)) {
      setSelectedKey('')
      setDraft(null)
      setConfirmDelete(false)
    }
  }, [ordered, selectedKey, isNewDraft])

  const patchDraft = (patch) => {
    if (!effectiveDraft) return
    setDraft({ ...effectiveDraft, ...patch })
  }

  // 切换新建层只改变新定义的落点；表单已输入的名字与模板必须保留。
  // 旧版在这里 `setShowNew(false)`，用户一点击「全局」整张新建卡就消失，
  // 等于把一个选择操作错误地做成了取消操作。
  const onSwitchNewScope = (next) => {
    if (next === newScope) return
    setNewScope(next)
  }

  // 选中某条定义：拉**那一层**的详情。
  // **必须带上该条自己的层**：两层同名时按名读只能拿到生效的那一份。
  // **内置条目例外**：传 project 在无工作区会话下会吃「需要 cwd」的 400——内置直接不带 scope。
  const pick = (key) => {
    if (key === selectedKey) return
    setSelectedKey(key)
    setDraft(null)
    setNewName('')
    setConfirmDelete(false)
    setToolsOpen(false)
    // 选别的定义即放弃「正在新建」这一步（表单里那个已输入的名字不够重要，
    // 留着会让两个输入区同时出现在屏幕上）。
    setShowNew(false)
    if (!key) return
    const agent = ordered.find((a) => itemKeyOf(a) === key)
    if (!agent) return
    const layer = scopeOfAgentSource(agent.source)
    onLoadAgent(agent.name, agent.builtin && !agent.file ? '' : layer)
  }

  // 新建：从零开始，或以某个现有类型为模板（含内置类型——只读但可复制）。
  //
  // 与「模式」侧不同，这里**不需要再取一次详情**：子代理清单本身就带 `instructions` 与 `tools`
  // （见 `agents_admin::agents_payload`），清单行就是完整的可复制源。所以是同步的。
  //
  // 这一步**不落盘**（落盘在用户填完正文后点「新建类型」），因此身份必须靠 NEW_DRAFT_KEY
  // 与 newName 表达——清单里查不到它。
  const onCreate = (name, templateName) => {
    const template = (agents || []).find((a) => a.name === templateName) || null
    setSelectedKey(NEW_DRAFT_KEY)
    setNewName(name)
    setDraft(agentDraftFrom(template, name))
    setShowNew(false)
    setConfirmDelete(false)
    setToolsOpen(false)
  }

  // 放弃改动：新建草稿连身份一起撤回（回到「什么都没打开」），已有定义只丢本地改动。
  const discardDraft = () => {
    setDraft(null)
    setToolsOpen(false)
    if (isNewDraft) {
      setSelectedKey('')
      setNewName('')
    }
  }

  // 守卫：**没有工作区时不再整页挡掉**（全局层不依赖工作区）。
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

  const dirty = isNewDraft ? true : (detailFor ? agentDirty(detailFor, effectiveDraft || {}) : false)
  const bytes = effectiveDraft ? instructionsBytes(effectiveDraft.instructions) : 0
  const oversize = effectiveDraft ? instructionsTooLong(effectiveDraft.instructions) : false
  const emptyBody = effectiveDraft ? instructionsEmpty(effectiveDraft.instructions) : false
  // 内置类型只读（判据是 `builtin` 标记，见 `agentEditor.js::canEditAgent`）。
  const locked = !isNewDraft && !canEditAgent(detailFor)
  // 保存 / 删除作用到**哪一层**：新建用用户选的那一层；已有定义恒用它自己那一层。
  const writeScope = isNewDraft ? newScope : scopeOfAgentSource(detailFor?.source || '')
  // 保存作用到**哪个名字**：同样不依赖 `selected`（草稿阶段查不到它）。
  const saveName = isNewDraft ? newName : (detailFor?.name || '')
  const toolsMode = agentToolsMode(effectiveDraft)
  const toolCount = toolsMode === 'list' && Array.isArray(effectiveDraft?.tools)
    ? effectiveDraft.tools.length
    : 0
  const modelOpts = modelOptions(models)
  const canSave = !!effectiveDraft && !emptyBody && !oversize && !saving && !deleting
    && (isNewDraft || dirty)

  return (
    <div className="settings-form modes-section">
      {error && <p className="hint modes-err">⚠ {errorMessage(error)}</p>}
      {success && <p className="hint modes-ok">✓ {success}</p>}

      <ShadowedBlock shadowed={shadowed} deleting={deleting} onDelete={onDeleteShadowed} />

      {/* ---- 顶部：定义选择 + 动作图标 ---- */}
      <div className="modes-topbar">
        <select
          className="modes-select modes-topbar-select"
          value={selectedKey}
          aria-label="选择子代理类型"
          onChange={(e) => pick(e.target.value)}
        >
          {ordered.length === 0 && <option value="">（读不到类型清单）</option>}
          {ordered.length > 0 && !selectedKey && <option value="">选择要配置的子代理类型…</option>}
          {/* 新建草稿也在下拉里占一格：否则顶栏看起来「什么都没选中」，
              用户无从知道下面那张表单是干什么的。名字后标「未保存」= 它还没有文件。 */}
          {isNewDraft && <option value={NEW_DRAFT_KEY}>＋ {newName || '（未命名）'}（未保存）</option>}
          {sections.map((g) => (
            g.items.length === 0 ? null : (
              <optgroup key={g.key} label={g.key === 'builtin' ? `${SECTION_LABEL_TEXT.builtin}` : SECTION_LABEL_TEXT.custom}>
                {g.items.map((a) => (
                  <option key={itemKeyOf(a)} value={itemKeyOf(a)}>{a.name}</option>
                ))}
              </optgroup>
            )
          ))}
        </select>
        <div className="modes-topbar-actions">
          <button type="button" className="modes-icon-btn" title="新建子代理类型"
            aria-label="新建子代理类型" disabled={!!showNew || saving || deleting}
            onClick={() => { setShowNew(true); setConfirmDelete(false) }}>
            ＋
          </button>
          <button type="button" className="modes-icon-btn" title="删除这个定义文件"
            aria-label="删除这个定义文件"
            disabled={!detailFor || isNewDraft || locked || deleting || !canDeleteAgent(detailFor)}
            onClick={() => setConfirmDelete(true)}>
            ✕
          </button>
        </div>
      </div>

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

      {/* 删除确认：不可逆，因此单独一条常驻行而不是靠图标二次点击（图标上做二次点击
          用户看不出自己已经点过一次）。 */}
      {confirmDelete && !isNewDraft && !locked && detailFor && (
        <div className="modes-row-confirm">
          <span className="hint modes-warn">
            确认删除{writeScope === 'global' ? '全局' : '项目级'}层的「{detailFor.name}」定义文件？不可撤销。
          </span>
          <button type="button" className="btn danger small" disabled={deleting}
            onClick={() => { setConfirmDelete(false); onDelete(detailFor.name, writeScope) }}>
            {deleting ? '删除中…' : '确认删除'}
          </button>
          <button type="button" className="btn small" onClick={() => setConfirmDelete(false)}>取消</button>
        </div>
      )}

      {!effectiveDraft && !showNew && (
        <p className="hint">
          {ordered.length === 0
            ? '（读不到类型清单）'
            : isNewDraft
              // 草稿被清掉（清单刷新）而身份还指着它：不能显示「正在读取详情」——那份详情
              // 永远不会来，用户会一直等一个不存在的响应。
              ? '这份新建草稿已作废（期间清单刷新过）。点「＋」重新开始。'
              : selectedKey
                ? '正在读取该类型的详情…'
                : '还没有打开任何类型。用上面的下拉选一个，或点「＋」新建。'}
        </p>
      )}

      {effectiveDraft && (
        <div className="modes-editorbody">
          {/* 层：只读结论（保存/删除恒作用在它自己那一层）。 */}
          <p className="modes-layer-line">
            <LayerTag layer={writeScope} file={detailFor?.file} />
            {isNewDraft && (
              <span className="modes-layer-line-note">
                （新类型 <b>{newName}</b>，保存后写入这一层）
              </span>
            )}
            {locked && <span className="modes-layer-line-note">（内置类型，只读）</span>}
          </p>

          {locked && (
            <p className="hint modes-info">
              <b>内置子代理类型，定义不可修改。</b>
              需要不同配置时，点「＋」新建一个自定义类型（名字不要与内置类型重名），
              或先去「模型」分区给它单独绑定模型。
            </p>
          )}

          {/* ① 角色定义：该类型子代理系统指令的**第一部分**。 */}
          <section className="modes-field">
            <div className="modes-field-title">角色定义</div>
            <p className="hint modes-field-hint">
              这个子代理是谁、怎么干活。宿主会把工作目录与项目规则接在这段之后的<strong>别处</strong>
              （不在同一段里），因此这里只写角色本身。不能为空。
            </p>
            <textarea
              className="modes-prompt"
              value={effectiveDraft.instructions}
              readOnly={locked}
              placeholder="例如：你是一名只读的代码审查员。先取完整 diff，再逐条列出本次改动引入的缺陷……"
              onChange={(e) => patchDraft({ instructions: e.target.value })}
            />
            <p className={`hint modes-tiny ${oversize || emptyBody ? 'modes-err' : ''}`}>
              {bytes} / {INSTRUCTIONS_MAX_BYTES} 字节（UTF-8）
              {oversize && ' — 超出上限，保存前请先精简'}
              {emptyBody && ' — 不能为空'}
            </p>
          </section>

          {/* ② 简短描述：主代理选型时看到的唯一一句话。 */}
          <section className="modes-field">
            <div className="modes-field-title">简短描述（给人看的）</div>
            <input
              value={effectiveDraft.description}
              readOnly={locked}
              placeholder="例如：数据库迁移专家"
              onChange={(e) => patchDraft({ description: e.target.value })}
            />
            <p className="hint modes-field-hint">
              显示在子代理清单里，是主代理派发时挑类型的依据之一。
            </p>
          </section>

          {/* ③ 使用场景：与描述分工——描述回答「是什么」，这里回答「什么时候用」。 */}
          <section className="modes-field">
            <div className="modes-field-title">使用场景（可选）</div>
            <textarea
              className="modes-scene"
              value={effectiveDraft.whenToUse}
              readOnly={locked}
              placeholder="例如：需要新增/修改表结构、写迁移脚本时"
              onChange={(e) => patchDraft({ whenToUse: e.target.value })}
            />
            <p className="hint modes-field-hint">
              也进清单，帮主代理在原话没提「该用谁」时也能选对类型。
            </p>
          </section>

          {/* ④ 可用功能：工具白名单（**真门禁**），默认收成摘要条。 */}
          <section className="modes-field">
            <div className="modes-field-title">可用功能</div>
            <p className="hint modes-field-hint">
              {toolsMode === 'list'
                ? `白名单：只放行 ${toolCount} 项。名单外的工具既不下发也不可执行（宿主强制）。`
                : '不限制：该类型的子代理可用全部工具。想让某种子代理写不了文件，就改成一白名单并去掉写类工具。'}
            </p>
            {!locked && (
              <>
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
                {toolsMode === 'list' && (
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
                            MCP 与插件工具同样受这份名单管辖（绝对白名单，名单外不下发），
                            含 <code>mcp__&lt;server&gt;__*</code> 通配写法。
                          </p>
                        )}
                      />
                    )}
                  </div>
                )}
              </>
            )}
          </section>

          {/* ⑤ 模型：该类型专属绑定（与「模型」分区写同一份 `subagent_models.types`）。 */}
          <section className="modes-field">
            <div className="modes-field-title">模型</div>
            <select
              className="modes-select"
              value={isNewDraft ? FOLLOW_VALUE : (modelBinding || FOLLOW_VALUE)}
              disabled={locked || !onPickModel || isNewDraft}
              onChange={(e) => onPickModel(saveName, e.target.value)}
            >
              <option value={FOLLOW_VALUE}>跟随上层（子代理默认 → 当前对话模型）</option>
              {modelOpts.map((o) => (
                <option key={o.value} value={o.value}>
                  {o.label}{o.usable ? '' : '（未启用）'}
                </option>
              ))}
              {/* 绑的名字已不在列表里：仍然显示出来，否则下拉会静默跳到「跟随上层」，
                  用户以为自己的绑定丢了，实际只是模型被改名/删了。 */}
              {!isNewDraft && modelBinding && !modelOpts.some((o) => o.value === modelBinding) && (
                <option value={modelBinding}>{modelBinding}（已不存在）</option>
              )}
            </select>
            <p className="hint modes-field-hint">
              {isNewDraft
                ? '绑定按类型名存在设置里，而这个名字此刻还没有定义文件：先保存，回到这里就能单独绑模型。'
                : '只对这一个类型生效，优先于「模型」分区里的「子代理默认模型」。改动当场落盘（无草稿），但对已派发的子代理不生效。'}
            </p>
          </section>

          {/* 保存条：紧跟在最后一个可改字段之后（不必滚过两块参考面板才找到它）。 */}
          {!locked && (
            <div className="modes-actions">
              <button type="button" className="btn primary"
                disabled={!canSave}
                onClick={() => onSave(saveName, agentPayload(effectiveDraft), writeScope)}>
                {saving ? '保存中…' : (isNewDraft ? '新建类型' : '保存')}
              </button>
              <button type="button" className="btn small" disabled={!dirty || saving}
                onClick={discardDraft}>放弃改动</button>
              <span className="spacer" />
              {!isNewDraft && canDeleteAgent(detailFor) && (
                <button type="button" className="btn danger small" disabled={deleting}
                  onClick={() => setConfirmDelete(true)}>删除</button>
              )}
              {!isNewDraft && !canDeleteAgent(detailFor) && (
                <span className="hint">这个类型没有定义文件（内置定义），不可删除。</span>
              )}
            </div>
          )}

          {/* ⑥ / ⑦ 页底两块预览：都按**已保存**的定义算（草稿阶段没有可算的东西，面板自己会说）。
              新建草稿也照样渲染，只是给一句说明——否则「页底有预览」这件事只在部分状态下成立，
              用户会以为功能丢了。 */}
          <EffectivePanel title="生效工具预览" effective={effective} busy={previewBusy}
            dirty={dirty} onRefresh={() => onPreview(saveName)}
            hint={isNewDraft
              ? '这个类型还没有落盘，没有可算的定义。点上面的「新建类型」保存后再点「刷新」。'
              : '尚未读取。点「刷新」按已保存的定义算一遍实际会下发哪些工具。'} />
          <PromptPreviewPanel data={promptPreview} busy={promptPreviewBusy} dirty={dirty}
            title="预览系统提示词" onRefresh={() => onPreviewPrompt('agent', saveName)} />
        </div>
      )}
    </div>
  )
}

/// 下拉里两个分组的人读标题。与 `scopeGroups.js::SECTION_LABEL` 同值，
/// 但那里是短标签（`内置 · 只读`），`<optgroup>` 的 label 要的是分组名本身。
const SECTION_LABEL_TEXT = { custom: '自定义', builtin: '内置' }
