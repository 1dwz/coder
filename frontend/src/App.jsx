import React, { useEffect, useMemo, useRef, useState } from 'react'
import 'katex/dist/katex.min.css'
import {
  getSessions, getMessages, createSession, deleteSession, renameSession, sessionExists, togglePin, getPins, getAgents, setSessionModel,
  getWorkspaceNames, renameWorkspace,
  getSettings, putSettings, getTools, getSkills, getFiles, getHealth,
  getToolPolicy, putToolPolicy,
  getRules, getSessionTokens,
  pickWorkspace, newWorkspace,
  getMcpServers, mcpAction, mcpSetEnabled,
  getPlugins, pluginAction, pluginSetEnabled, pluginUpsert, pluginDelete,
  listDirs, addBookmark, removeBookmark,
  startChat, getActiveRun, getRunStatus, cancelRun, subscribeRun, savePaste, getModes,
  insertRunInput, queueChat, getQueue, removeQueuedChat, updateQueuedChat, getRuns, retryRun,
  getRunChanges, undoRun, getSessionLastChanges,
  getCompactPreview, compactSession,
  getBackgroundTasks, cancelBackgroundTask,
  AUTH_REQUIRED_EVENT, rotateLanToken, submitLanToken,
} from './api.js'
import {
  compactIdle, compactBegin, compactSettled, compactRejected,
  compactPreviewSet, compactResetForTurn, compactButtonState, compactTooltip,
  isCompactNoteForSession, compactNoteText,
} from './compactContext.js'
import { basename as wsBasename, disambiguateNames, samePath } from './wsName.js'
import { modeSelectorState, modePayload, modeLabel } from './runModes.js'
import {
  buildPayload, briefDescription, checkedFromPolicy, groupCatalog, hasChanges, normalizeNames,
  removalWarnings, sourceNote, errorMessage, toolPanelState, wsMissingNote,
  mcpSectionModel, mcpPayload, mcpHasChanges, mcpUnavailableNote,
  toggleServerChecked, configProblemLines, configProblemTitle,
} from './toolPolicy.js'
import { isForeground, isPageHidden, watchVisibility, watchActivation } from './visibility.js'
import { hasAnyRunningSession } from './sessionRunning.js'
import { shouldProbe, probeAction } from './sessionGone.js'
import { classifyRunStatus, createBannerMachine, isViewStale, isRunActive } from './connectivity.js'
import { findAssistantTargetIndex, finalizeAssistantContent, applyFinalize, appendAssistantNotice, withFailureNotice, needsAuthoritativeReload } from './streamFinalize.js'
import { mergeServerHistoryWithInflight } from './contextHistory.js'
import { isAtBottom, shouldFollow } from './scrollStick.js'
import { beginToolRound } from './turnMessages.js'
import { fmtToken, cacheHitRate } from './format.js'
import { fileToImage, pickImageFiles, ACCEPT_IMAGE_ATTR } from './images.js'
import { Fuzzy } from './fuzzy.jsx'
import { detectMention as detectMentionImpl, buildSlashItems, buildAtItems } from './mention.js'
import { IcoChevron, IcoChevronRight, IcoEdit, IcoPlus, IcoSearch, IcoSidebar, IcoUp } from './icons.jsx'
import { backfillToolArgs } from './toolCards.jsx'
import { mergePendingInputs } from './blocks.js'
import { messagesPaneKey, shouldClearSessionError } from './sessionScope.js'
import { WorkChip, McpCard, PluginCard, PluginEditor, LanCard, StorageCard } from './settingsCards.jsx'
import { PurposeSection, DanglingSection, ModelLibraryList, ModelWizard } from './settingsCardsModel.jsx'
import {
  purposeRows, bindingsPayload, thinkingPayload, draftFromSettings, settingsDirtyScopes,
  filterSettingsGroups, settingsItem, emptyModel, advanceFromStep1,
} from './settingsModel.js'
import { TokenGate } from './tokenGate.jsx'
import { tokenFromRotateResponse, tokenFromHash } from './lanSettings.js'
import { MessageView, BlockRenderer, parseContextNotice } from './messages.jsx'
import { decorateMessages } from './messageDecorate.js'
import { summarizeChanges, splitByDrift, undoSummaryText, isUndoForSession } from './runChanges.js'
import { EMPTY_QUEUE, queueFor, isQueueForSession } from './queueState.js'
import { composerHint } from './composerHint.js'
import {
  baseTitle, canNotify, notificationBody, permissionText, shouldCountUnseen, titleWithBadge,
} from './unseen.js'
import { storageRows, warnCount } from './storageStats.js'
import { WsRow, SessionRow } from './sidebar.jsx'
import TaskPanel from './taskPanel.jsx'
import { CatalogSection } from './settingsCatalog.jsx'

// ---------------- 消息装饰 ----------------
/// 渲染派生字段的补充逻辑（并行分组头、后台任务命令关联、追问复述折叠）在
/// `messageDecorate.js`：那里是纯函数、有行为契约单测。`App` 只负责 `useMemo` 缓存。

// ---------------- 主界面 ----------------

// ---------------- 工具调用：紧凑可折叠行 ----------------
/// 本地时区日期（toISOString 是 UTC，UTC+8 早上 8 点前会显示前一天）
const fmtLocalDate = (d) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
/// 本地时区时间（目录名用；Windows 目录名不允许冒号 → 用短横线分隔）
const fmtLocalTime = (d) =>
  [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, '0')).join('-')
/// 工作目录显示名：目录名消歧与别名优先的实现见 `wsName.js`（纯函数、有单测）。
/// 这里仅保留侧栏表格行组件所需的少量视图逻辑。

/// 窄屏（手机）监听：用于**换文案**这类 CSS 管不到的地方。
///
/// 为什么需要：输入区占位提示里写全了「Enter 排队 · Ctrl+Enter 插入 · 大段文本自动存为附件」，
/// 桌面宽屏一行放得下，手机上同一段要占三行 —— 输入区是屏幕上最贵的一块地方。
/// 断点**必须与移动端样式一致（700px）**，否则会出现「样式已按手机排版、文案还是长句」的错配。
/// 判据用 `matchMedia` 而不是「窗口宽度快照」：旋转屏幕/分屏拖动都要即时跟上。
function useNarrowScreen(maxWidth = 700) {
  const query = `(max-width: ${maxWidth}px)`
  const [narrow, setNarrow] = useState(() => (
    typeof window !== 'undefined' && window.matchMedia(query).matches
  ))
  useEffect(() => {
    const mq = window.matchMedia(query)
    const on = (e) => setNarrow(e.matches)
    setNarrow(mq.matches)
    mq.addEventListener('change', on)
    return () => mq.removeEventListener('change', on)
  }, [query])
  return narrow
}

// ---------------- 主界面 ----------------
export default function App() {
  const [sessions, setSessions] = useState([])
  const [pins, setPins] = useState([])   // 置顶工作区 cwd 列表（工作区级；无会话也常驻侧栏）
  const [wsNames, setWsNames] = useState([])  // 工作区别名列表 [{cwd,name}]（工作区级显示名，按 cwd）
  const [editingWs, setEditingWs] = useState(null)  // 正在重命名的工作区 cwd（内联输入框）
  const [editingName, setEditingName] = useState('') // 重命名输入框内容
  const [editingSess, setEditingSess] = useState(null)      // {id, from} 正在重命名的会话与入口（'side' | 'head'）
  const [editingSessName, setEditingSessName] = useState('') // 会话标题输入框内容
  const [tools, setTools] = useState([])
  // 工具清单的标注来源（`GET /api/tools?cwd=` 的 policy_source）：project / default / null。
  // null 表示这次没带 cwd、后端没标注 —— 设置页「工具与能力」据此**不出**「可用/未启用」
  // 标记，把缺失当成「全部可用」会让人以为已经比对过开关。
  const [toolsPolicySource, setToolsPolicySource] = useState(null)
  const [skills, setSkills] = useState([])
  const [current, setCurrent] = useState(null)
  const [messages, setMessages] = useState([])
  const [input, setInput] = useState('')
  const [images, setImages] = useState([])   // 待发送图片：[{ mime, data, url }]（粘贴/拖拽）
  const [pastes, setPastes] = useState([])   // 待发送大文本附件：[{ path, bytes, preview }]（超长粘贴落盘）
  // 会话级草稿（输入框隔离）：per-session 保存未发送的 input/images/pastes，
  // 切换会话时先存回旧会话、再恢复新会话的草稿，互不串扰。
  // 用 ref 存（切会话是同步读写，无需触发重渲染）；每条草稿形如 { input, images, pastes }。
  const draftsRef = useRef({})
  // 会话级模型选择：session_id → 模型名（来自 GET /api/sessions 的 model 字段）。
  // 未指定（无该键）= 跟随全局 llm_active；切换会话即切换当前生效模型。
  const [sessionModels, setSessionModels] = useState({})
  const [dragOver, setDragOver] = useState(false)   // 拖拽进入输入区高亮
  const [busy, setBusy] = useState(false)   // 当前视图会话是否有回合在跑（切到运行中会话时恢复 true）
  const [runPhase, setRunPhase] = useState(null)   // 回合反馈阶段：thinking / tool / subagent / null
  const [queue, setQueue] = useState(EMPTY_QUEUE)
  // 待执行条目的**行内编辑态**：`{ id, text }`（null = 没在编辑）。
  // 只放一条 —— 同时编辑两条待执行任务既无意义，也让「Enter 保存」的归属变得含糊。
  // 它属于某条队列条目，切会话/新建会话时随队列一并收起（见各会话切换路径）。
  const [queueEdit, setQueueEdit] = useState(null)
  // 待执行队列（完成后自动依次执行）。**必须带上会话归属**：
  // 队列是**会话级**的，而拉取是异步的——旧会话的响应可能晚于切会话那一刻到达，
  // 只靠「切换时清空」挡不住（清空发生在请求之前）。渲染处据此强制只在本会话显示，
  // 与撤销条（`isUndoForSession`）同一手法：归属判据由渲染处自己验，而不是
  // 依赖「每个切换路径都记得清」——那种约定每多一条路径就会漏一次（新建会话漏过、切会话也漏过）。
  // 只读（plan）模式：本回合不下发、也不可执行写类工具（write/edit/run_command…）。
  // `planMode` 是**提交前**的开关（下一次发送/排队带上 mode:'plan'）；
  // `activePlan` 是**提交后**的回显（这一条在跑的确实是只读任务）——两者分开是因为
  // 发送期间用户可能立刻把开关拨回默认，标记却必须跟到该回合结束。
  const [planMode, setPlanMode] = useState(false)
  const [activePlan, setActivePlan] = useState(false)
  // 模式系统（多模式）：模式清单 + 当前选中的模式名（'' = 默认全能力）。
  //
  // 与 `planMode` 的关系：`planMode` 是只读开关的快捷入口，模式选择器是它的超集。
  // 两者共用同一个提交参数（模式名）；`planMode` 被保留是因为只读是最常用的一种模式
  // （一键切换比下拉快），且既有测试与标记逻辑都依赖它。
  // `modeSel` 只在**会话未锁定**时可改；锁定后恒等于会话记录的模式（作者：后端）。
  const [modes, setModes] = useState([])
  const [modeSel, setModeSel] = useState('')
  // 模式系统被禁用的原因（非 null = 本工作区有 `.coder/system.md`）。由 `GET /api/modes` 下发。
  const [modesDisabled, setModesDisabled] = useState(null)
  // 上一条已结束任务的文件改动（快照）：{ runId, files[], mirrored, unmirrored }。
  // 只在终态后拉一次，且**失败时静默清空**——撤销入口没取到数据就不出现，
  // 绝不能出现一个不知道会做什么的按钮。
  const [undoInfo, setUndoInfo] = useState(null)
  // 文件清单默认收起：改动多时一长串路径会把输入区顶出视野，但**必须在**，
  // 点撤销前得能看到到底会波及哪几个文件。
  const [undoOpen, setUndoOpen] = useState(false)
  // 撤销结果的一行说明（逐文件汇总），留在会话里直到下一次任务开始。
  const [undoNote, setUndoNote] = useState('')
  // 手动压缩上下文：一份状态机（预览值 / 请求中 / 结果一行话 / 发起方会话）。
  // 用状态机而不是几个散装 bool：这个动作有连点、切会话后回写、预览值过期三个并发风险，
  // 三处都靠 `owner`（发起方会话）这一个字段挡，而不是靠每个调用点记得检查。
  // 判据与文案的唯一实现是 `compactContext.js`（有单测），这里只做装配。
  const [compact, setCompact] = useState(compactIdle)
  // 「存储与运行状态」卡片：/api/health 的原始读数 + 拉取状态。只在进入该分区时取，
  // 不参与轮询——它是容量趋势读数，不需要秒级新鲜度，但需要能手动刷新。
  const [health, setHealth] = useState(null)
  const [healthErr, setHealthErr] = useState('')
  const [healthBusy, setHealthBusy] = useState(false)
  // 「没被看到」的收尾提醒：在后台标签页 / 失焦窗口里跑完的任务计数，写进标题徽标。
  const [unseen, setUnseen] = useState(0)
  // 终态状态由事件里捕获（handleRunEnd 的调用点有 5 处，逐处传参会漏）。
  const terminalStatusRef = useRef(null)
  // 桌面通知**默认关**：静默 requestPermission 会被浏览器判为打扰，且等于没经用户同意。
  const [desktopNotify, setDesktopNotify] = useState(() => localStorage.getItem('coder:notifyDesktop') === '1')
  const [notifyPerm, setNotifyPerm] = useState(() => (
    typeof Notification === 'undefined' ? 'unsupported' : Notification.permission))
  // Typed UI Block：实时运行期间的统一渲染投影；历史 messages 仍作为 LLM/兼容事实源。
  const [blocks, setBlocks] = useState([])
  const blockSeqRef = useRef(0)
  const [showNew, setShowNew] = useState(false)
  const [showTasks, setShowTasks] = useState(true)     // 侧栏「任务」列表折叠
  const [wsOpen, setWsOpen] = useState({})             // 各工作区分组折叠（默认展开）
  const [pinnedOpen, setPinnedOpen] = useState(true)   // 侧栏「置顶」分组折叠
  const [searchOpen, setSearchOpen] = useState(false)  // 侧栏搜索框展开
  const [searchQ, setSearchQ] = useState('')           // 侧栏搜索关键字（过滤会话标题/工作区名）
  const [sidebarHidden, setSidebarHidden] = useState(
    // 移动端初始收起侧栏（抽屉式）；桌面默认展开
    typeof window !== 'undefined' && window.matchMedia('(max-width: 700px)').matches,
  ) // 侧栏收起：宽屏为折叠按钮，移动端为抽屉开关
  const [settings, setSettings] = useState(null)
  const [showSettings, setShowSettings] = useState(false)
  // 设置页草稿的**基线**：最后一次从服务端读到的设置（打开页面时 / 保存成功后各刷一次）。
  // 「有未保存的改动」= 草稿与它逐字段对不上；没有基线就只能拿草稿跟自己比（旧实现正是如此）。
  const [settingsSaved, setSettingsSaved] = useState(null)
  const [settingsBusy, setSettingsBusy] = useState(false) // 保存请求在途（禁用按钮，防重复提交）
  const [leaveConfirm, setLeaveConfirm] = useState(false) // 「返回应用」撞上未保存改动时的确认条
  const [saveNote, setSaveNote] = useState(false)         // 保存成功后的短暂回执
  const saveNoteTimerRef = useRef(null)                   // 回执的定时器（重设前先清，避免叠加）
  const [settingsTab, setSettingsTab] = useState('model')      // 设置页：当前分区（见 settingsModel.js::SETTINGS_GROUPS）
  const [settingsQuery, setSettingsQuery] = useState('')        // 设置页：左侧导航的搜索词
  const [addWizard, setAddWizard] = useState(null)              // 添加模型向导：null=关闭；{ step, draft }
  const [mcpServers, setMcpServers] = useState([])
  const [mcpBusy, setMcpBusy] = useState('')                // 正在操作（重连/断开/启停）的 server 名
  const [pluginServers, setPluginServers] = useState([])
  const [pluginBusy, setPluginBusy] = useState('')          // 正在操作的插件名
  const [pluginEditor, setPluginEditor] = useState(null)    // 插件编辑表单：null=关闭；{originalName?, name, url, enabled, vars:[{k,v}]}
  // 「工具」分区：项目级白名单（`<工作区根>/.coder/tools.json`）。
  // 策略只有项目级一层，所以这里必须记住**正在编辑哪个工作区**，而不是无条件跟着当前会话：
  // 用户可能没开任何会话就进设置页，跟着会话走会让面板一片空白。
  const [toolCwd, setToolCwd] = useState('')            // 正在编辑的工作区（= 打开面板时当前会话的 cwd）
  const [toolPolicy, setToolPolicy] = useState(null)    // GET /api/tools/policy 的原始响应
  const [toolChecked, setToolChecked] = useState([])    // 勾选集合（草稿；保存后由响应回填）
  const [mcpStatic, setMcpStatic] = useState(false)     // MCP 静态白名单开关（草稿；后端默认不裁剪）
  const [mcpChecked, setMcpChecked] = useState([])      // 启用的 MCP 工具全名（草稿；含当前不可用的）
  const [toolBusy, setToolBusy] = useState(false)       // 该分区的读/写在途（禁用控件，防并发覆盖）
  const [toolErr, setToolErr] = useState('')            // 错误条（加载或保存失败；保存失败时后端**未落文件**）
  const [toolSaved, setToolSaved] = useState('')        // 保存成功的一行说明（改动立即生效，见下）
  const [modelPickerOpen, setModelPickerOpen] = useState(false) // 输入框模型切换下拉
  // 网页内置文件夹选择器
  const [dirPicker, setDirPicker] = useState(null)        // { path, dirs, files, parent, is_root, base, drives, bookmarks, loading, error }
  const [expandedModels, setExpandedModels] = useState({})  // 设置页：各模型卡展开状态（默认全部折叠）
  // 模型用途绑定的**草稿**（与 `settings` 里的 llm_models 分开，因为后端下发的是「已保存值 +
  // 解析视图」，而用户改完未保存时界面必须显示「保存后会怎样」，不能照抄已保存值）。
  const [subDraft, setSubDraft] = useState({ llm_active: '', subagentDefault: '', subagentTypes: {} })
  // null = 没读到（未打开会话 / 请求失败），[] = 读成功但该工作区确实没有。
  // 必须区分：把失败渲染成空列表等于告诉用户「你没有规则文件」——
  // 之前 /api/rules 恒 400 时正是这样把缺陷藏了好一阵（见 routes/files.rs::RulesQuery）。
  const [wsRules, setWsRules] = useState(null)              // 设置页「工具与能力」：当前工作区规则列表
  const [wsAgents, setWsAgents] = useState(null)            // 设置页「工具与能力」：当前工作区可用子代理类型
  const [error, setError] = useState('')
  // 局域网鉴权门：任何 API 返回 401 就置位（判定在 api.js，事件名 AUTH_REQUIRED_EVENT）。
  // 之所以不在各调用点分别处理：首屏是并行拉 会话/设置/工具 三批，逐处分支必漏，
  // 漏掉的那处只会显示「加载失败」，而真相只是没输口令。
  const [needsToken, setNeedsToken] = useState(false)
  useEffect(() => {
    const on = () => setNeedsToken(true)
    window.addEventListener(AUTH_REQUIRED_EVENT, on)
    return () => window.removeEventListener(AUTH_REQUIRED_EVENT, on)
  }, [])
  // 扫码登录：二维码链接形如 `http://192.168.1.5:7610/#t=<口令>`（见 settingsCards::LanCard）。
  // 口令放在**哈希**里而不是查询串里，所以它永不发给服务端；读出后立刻从地址栏抹掉——
  // 留在地址栏等于把它一并写进浏览历史与书签。成功后整页重载：首屏那批请求是在还没有
  // Cookie 的时候发出去的，不重新拉一遍会是一片空界面。
  const [scanToken] = useState(() => tokenFromHash(window.location.hash))
  const [scanErr, setScanErr] = useState('')
  const [scanPending, setScanPending] = useState(!!scanToken)
  useEffect(() => {
    if (!scanToken) return
    if (window.location.hash) {
      // 口令已进内存；`replaceState` 不触发导航，也不留历史条目
      window.history.replaceState(null, '', window.location.pathname + window.location.search)
    }
    let alive = true
    submitLanToken(scanToken).then(
      () => { if (alive) window.location.reload() },
      (e) => {
        if (!alive) return
        setScanErr(e.message)
        setScanPending(false)
        setNeedsToken(true) // 把口令门放出来，并带上这次失败的原因
      },
    )
    return () => { alive = false }
  }, [scanToken])
  const [sessionTokens, setSessionTokens] = useState({
    prompt_tokens_billed: 0, completion_tokens: 0, current_prompt_tokens: 0,
    cache_read_tokens: 0, cache_write_tokens: 0,
    // 子代理子会话消耗（来自 GET /tokens 的 subagent 段；流式期间不更新，
    // 因为它不在主会话 SSE 里 —— 运行结束时会刷新为 DB 权威值）
    subagent: { prompt_tokens_billed: 0, completion_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 },
  })                                       // 顶栏 token 面板：切会话读历史汇总，流式期间累加本轮
  const [mention, setMention] = useState(null)          // { type: '@'|'/', start, query }
  const [mentionItems, setMentionItems] = useState([])
  const [mentionIdx, setMentionIdx] = useState(0)
  const allFilesRef = useRef(null)                      // 当前会话文件列表缓存
  const bottomRef = useRef(null)
  const runSubRef = useRef(null)                        // 当前会话活跃 run 的 EventSource 订阅
  const replayingRunRef = useRef(false)                // 恢复任务的历史事件直接落地，不播放打字机
  const activeRunRef = useRef(null)                     // 当前回合 run id（停止按钮 → cancelRun）
  const cancelRequestedRef = useRef(false)              // POST /api/chat 尚未返回时记录停止意图
  const taRef = useRef(null)
  const fileRef = useRef(null)                                 // 附件按钮触发的隐藏 file input
  const pickerRef = useRef(null)                            // 输入框模型切换下拉（点击外部收起）
  const turnRef = useRef({ assistantId: null })        // 当前回合：用于工具调用插在 assistant 气泡之间
  // 回合内 React key 序号（单调递增）：为「工具行 / 工具后新建的 assistant 气泡」生成唯一 key。
  // 严禁改用 `Date.now()` —— 同一毫秒内插入多条（并行工具调用 / 工具紧接工具）会撞 key，
  // 使 React 误判为同一节点而迁移 DOM，把 markdown 子树搬来搬去，表现为输出闪屏。
  // 每回合开始时归零（key 只需在**本列表内**唯一，跨回合不复用即可）。
  const turnKeySeqRef = useRef(0)
  const busyRef = useRef(false)                        // busy 镜像：定时器回调里读最新值
  busyRef.current = busy
  const currentIdRef = useRef(null)                    // 最新 current.id 镜像：流式回调/状态条判定是否仍对应当前会话
  // 最新 current.cwd 镜像：工具清单按工作区标注 enabled/gated，而 8 秒轮询与可见性补刷的
  // 定时器只建立一次，闭包里的 `current` 会停在首屏（无会话）那一份 —— 用 ref 才拿得到当下项目。
  const currentCwdRef = useRef(null)
  const probedSessionRef = useRef(null)                // 已就「是否被别处删除」问过后端的会话 id（一会话只问一次）
  currentIdRef.current = current?.id ?? null
  currentCwdRef.current = current?.cwd ?? null

  // 当前会话的工作区是否已被删除/改名（后端 `GET /api/sessions` 每轮轮询给出 `cwd_exists`）。
  // 从**列表行**读而不是 `current.cwd_exists`：`current` 是打开会话那一刻的快照，
  // 工作区可以在会话开着的时候被删掉，而列表每轮都会刷新。
  //
  // ⚠ 这两个值必须在这里（任何 effect 之前）算出来：它们被下面的 `useEffect` 依赖数组引用，
  // 而 `const` 在同一函数作用域里**先引用后声明会抛 TDZ**（`Cannot access 'x' before
  // initialization`）——渲染期就炸，整棵 React 树白屏，而 `npm test` / vite build 都拦不住
  // （静态检查只看「有没有声明」，不做时序分析）。这是 2026-10-04 真实踩过一次的坑。
  const wsRow = sessions.find((s) => s.id === current?.id) || current
  const wsMissing = !!current && wsRow?.cwd_exists === false
  // 模式选择器状态（纯函数，见 runModes.js）。
  // `hasMessages` 传的是当前会话是否已有消息：后端在**首个任务**时写会话模式锁，
  // 因此「有消息」就是「已锁定」的可靠前端判据（无需额外开端口）。
  // `modeLockedOf(session)` 从会话 DTO 读：DTO 带 `mode` 与 `mode_selectable`。
  const modeState = modeSelectorState(
    modes,
    { mode: (wsRow?.mode ?? null), mode_selectable: wsRow?.mode_selectable },
    !!(current && messages.length > 0),
  )
  // 冲突时以后端禁用原因为准（它比前端的两条推断更准确）。
  const modeReason = modesDisabled || modeState.reason
  // 本轮**真正要提交**的模式（'' = 默认）。已锁定时以锁定值为准（选择器不可改）；
  // 未锁定时以用户选择为准。`planMode` 快捷开关与之同步：切到只读时把选择器也置为 'plan'。
  const effectiveMode = modeState.selectable
    ? (modeSel || '')
    : (modeState.value || '')
  const modePayloadValue = modePayload(effectiveMode)
  const modeCur = effectiveMode || 'default'
  // 工具开关的目标工作区恒为当前会话那个（没有选择器，见 loadToolPolicy 上方注释）。
  const toolState = toolPanelState(!!current?.cwd, wsMissing)
  // MCP 区块的展示模型与「有未保存改动」判定（都是纯函数，见 toolPolicy.js）。
  // 依赖两个草稿（勾选清单 + 开关位置）：两者都随用户操作实时变，只传其一会让界面自相矛盾
  // ——曾出现「勾选框已置灰、说明却仍写着『静态白名单已开启』」。
  const mcpModel = mcpSectionModel(toolPolicy, mcpChecked, mcpStatic)
  const toolDirty = !!toolPolicy && (
    hasChanges(toolPolicy.enabled, toolChecked) || mcpHasChanges(toolPolicy, mcpStatic, mcpChecked)
  )

  const turnSessionIdRef = useRef(null)                // 当前回合所属会话：切换会话后不再污染旧会话状态/视图
  const turnNoRef = useRef(0)                          // 回合递增序号：旧回合 finally 不得复位新回合状态（代际守卫）
  const sessionEpochRef = useRef(0)                    // 会话代际：切换/新建/删除会话时递增；异步回调捕获发起时代际，过期即丢弃（会话隔离守卫）
  const lastEventAtRef = useRef(0)                     // 最近一次收到 SSE 事件的时间戳（delta/usage/tool_start 等）
  const runningToolsRef = useRef(0)                    // 正在执行中的工具数（含并行、含 spawn_subagent）
  // 工具计时起点按 call_id 保存在回合级 ref 中，避免 SSE 重放/刷新重建组件后从 0 秒重计。
  const toolStartTimesRef = useRef(new Map())
  const toolStartedAt = (callId) => {
    if (!callId) return Date.now()
    const existing = toolStartTimesRef.current.get(callId)
    if (existing) return existing
    const startedAt = Date.now()
    toolStartTimesRef.current.set(callId, startedAt)
    return startedAt
  }
  // 终态权威正文：done 事件携带的 `text`（= 后端 run_exec 返回的完整正文）。
  // 存 ref 而非直接写消息，是为了让收尾（handleRunEnd）能**无条件**用它覆盖目标气泡，
  // 不依赖 done 分支里那次 findIndex 是否命中（指针失效时旧实现会静默丢弃全文）。
  const finalTextRef = useRef(null)
  const pinPendingRef = useRef(false)                  // 置顶请求在途：期间跳过 sessions 轮询覆盖（保乐观更新不闪回）
  const modelPendingRef = useRef(false)                // 模型切换请求在途：同上，避免轮询覆盖乐观值
  const anyRunningRef = useRef(false)                  // 是否有任一会话在跑：驱动轮询节奏（快/慢）
  // ---- 页面可见性与事件流健康（「切后台再回来就卡住 / 看着却不同步」的修复）----
  // 浏览器只对**隐藏**页面节流定时器并掐断 SSE；可见但未聚焦的窗口不受影响。
  // 因此「要不要继续轮询」的判据必须是 `pageHiddenRef`（仅 hidden 才跳过），
  // **不能**用 hasFocus——那会让用户在别的窗口操作时本页彻底停摆（已实测复现）。
  const pageHiddenRef = useRef(false)                  // 页面是否对用户隐藏（初值在挂载 effect 里同步）
  const lastSeqRef = useRef(0)                         // 本轮已消费到的最大事件 seq（重订阅起点 & 陈旧判定）
  const streamClosedRef = useRef(null)                 // 事件流关闭原因：有值即「流已不可信」
  const resubscribingRef = useRef(false)               // 正在重建订阅（幂等守卫，防并发建流）
  const resyncBusyRef = useRef(false)                  // 正在向后端重对齐（幂等守卫，防重入请求）
  // 会话切换在途：从「开始切/建会话」到「新会话已提交渲染」之间为真。
  //
  // 为什么必须有它：`currentIdRef` 在**渲染期**才更新（见其声明处），而切会话要等
  // `await createSession/openSession` 完成才提交渲染。这段窗口里会话代际
  // （`sessionEpochRef`）**已经**递增，而 `currentIdRef` 还指着上一个会话 —— 于是所有
  // 「代际一致 + 这个 id 就是当前会话」的守卫都会误判成『这些还在飞的回调仍然代表当前视图』，
  // 把上一个会话的运行中任务/历史/事件写进刚建好的新会话视图。
  // 窗口内一律不动作即可根治（窗口通常只有几十毫秒，等下一轮轮询就补上了）。
  const sessionSwitchRef = useRef(false)
  // 失联横幅的转移规则只有一份实现（`connectivity.js`），端到端测试 import 的是同一个它。
  // `setError` 是 React 状态 setter，跨渲染稳定，故依赖数组留空。
  const bannerMachine = useMemo(() => createBannerMachine(setError), [])
  const everConnectedRef = useRef(false)               // 是否成功访问过后端：用于区分「首次进不去」与「重启后回来」

  // ---- 共享打字机队列（提交/恢复共用；tool_start/done 边界等队列排空保持事件顺序） ----
  const TYPEWRITER_INTERVAL = 16
  const TYPEWRITER_STEP = 3
  // 事件流静默多久后，开始用权威 status+seq 核对（见下方心跳 effect 的注释）。
  // 长任务（如 wait_task 数分钟）期间事件日志本就不增长，静默条件会一直成立，
  // 因此核对后把时钟推到现在，实际频率即「每 REVISIT_INTERVAL_MS 一次」。
  // 不限频会导致每秒一次请求，长任务下累积成上万次（违反 7x24 有界性要求）。
  const REVISIT_INTERVAL_MS = 15000
  const twRef = useRef({ queuedText: '', timer: null, stopped: false, waiters: [] })
  const typewriterTick = () => {
    const tw = twRef.current
    if (tw.stopped) { tw.queuedText = ''; tw.timer = null; tw.waiters.splice(0).forEach((r) => r()); return }
    if (!tw.queuedText) { tw.timer = null; tw.waiters.splice(0).forEach((r) => r()); return }
    // 按 Unicode code point 切分，避免 emoji/扩展字符被 UTF-16 slice 拆坏
    const points = Array.from(tw.queuedText)
    const chunk = points.slice(0, TYPEWRITER_STEP).join('')
    tw.queuedText = tw.queuedText.slice(chunk.length)
    setMessages((prev) => {
      const idx = findAssistantTargetIndex(prev, turnRef.current.assistantId)
      if (idx < 0) return prev
      const copy = [...prev]
      copy[idx] = { ...copy[idx], content: (copy[idx].content || '') + chunk }
      return copy
    })
    tw.timer = setTimeout(typewriterTick, TYPEWRITER_INTERVAL)
  }
  const enqueueText = (text) => {
    const tw = twRef.current
    if (!text || tw.stopped) return
    tw.queuedText = (tw.queuedText || '') + text
    if (tw.timer === null) tw.timer = setTimeout(typewriterTick, 0)
  }
  const drainText = () => {
    const tw = twRef.current
    if (!tw.queuedText) return Promise.resolve()
    return new Promise((resolve) => {
      tw.waiters.push(resolve)
      if (tw.timer === null) tw.timer = setTimeout(typewriterTick, 0)
    })
  }
  // 终态事件已经证明不会再有后续 delta；直接提交剩余队列，避免长回复按打字机速度
  // 排空后才执行 onEnd（旧逻辑 3 字符/16ms，几千字回复会让状态条和停止按钮卡住数秒）。
  //
  // 目标气泡用 `findAssistantTargetIndex` 解析（指针命中 → 兜底末条 assistant），
  // 不依赖 `turnRef.current.assistantId` 在终态时刻仍然有效——指针失效时旧实现会
  // `findIndex` 返回 -1 并**静默丢弃**剩余文本，正是「输出展示不全、F5 才完整」的成因。
  const flushTypewriter = () => {
    const tw = twRef.current
    if (tw.timer !== null) clearTimeout(tw.timer)
    tw.timer = null
    const rest = tw.queuedText
    tw.queuedText = ''
    if (rest) {
      setMessages((prev) => {
        const idx = findAssistantTargetIndex(prev, turnRef.current.assistantId)
        if (idx < 0) return prev
        const copy = [...prev]
        copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}${rest}` }
        return copy
      })
    }
    tw.waiters.splice(0).forEach((resolve) => resolve())
  }
  const resetTypewriter = () => { twRef.current = { queuedText: '', timer: null, stopped: false, waiters: [] } }
  const stopTypewriter = () => {
    const tw = twRef.current
    tw.stopped = true
    if (tw.timer !== null) clearTimeout(tw.timer)
    tw.timer = null
    tw.queuedText = ''
    tw.waiters.splice(0).forEach((r) => r())
  }

  // busy 期间兜底驱动 runPhase，并周期校正状态：网络断线、空 EOF、浏览器睡眠/隐藏节流
  // 都不能让输入框永久卡在「执行中」，也不能让已过期的内容一直显示旧进度。
  //
  // 三条探测路径（都只在**页面可见**时执行——隐藏页的定时器会被浏览器压到约 1 次/分钟，
  // 空转只徒增唤醒开销，而重新可见时 watchVisibility 会立刻补一次）：
  // - 本地事件流 3s 无事件：兜底驱动 runPhase（阶段条不能停在旧相位）；
  // - 事件流已判定不可信（EventSource 进 CLOSED）：立即拉 `/api/runs/:id/status` 重对齐；
  // - 静默超过 REVISIT_IDLE_MS：拉 `/api/runs/:id/status` 做权威核对——它同时给出 status
  //   与 seq，既能发现「任务已结束但本端没收到终态」，也能发现「任务还在跑但事件流已静默失效」。
  //
  // ⚠️ 为什么不能用 `/api/active-run` 做这一步（已实测复现的反例）：
  // 移动端切到别的 App / 锁屏时，系统会掐断 TCP，而浏览器**未必**触发 EventSource 的
  // `onerror`（表现为静默挂起，readyState 长期停在 CONNECTING），于是 `streamClosedRef`
  // 始终为 null。此时 `/api/active-run` 只会如实回答「run 还在跑」，代码据此什么都不做
  // → 界面永远停在旧进度（工具卡计时器还在自增，看起来"活着"），必须 F5 才恢复。
  // 只有比对 seq 才能发现「本地视图已落后于事件日志」，这是唯一能察觉静默失效的判据。
  //
  // ⚠️ 核对必须**节流**（REVISIT_INTERVAL_MS）：silence 条件一旦成立就会持续成立
  // （长 wait_task 期间事件日志本来就不增长），若每拍都发就是每秒一次无谓请求，
  // 长任务下会累积成上万次。每次核对后把时钟推到现在，即「至多每 N 秒一次」。
  useEffect(() => {
    if (!busy) { setRunPhase(null); return }
    const tick = () => {
      if (!busyRef.current) return
      if (turnSessionIdRef.current !== currentIdRef.current) return
      if (pageHiddenRef.current) return   // 页面隐藏：不空转，重新可见时由 watchVisibility 一次性补齐
      const idleMs = Date.now() - lastEventAtRef.current
      if (idleMs > 3000) {
        // 仅在真正变化时 setState：`setRunPhase` 传同值虽会被 React 短路，
        // 但取决于调用时机，显式比对能让「长 wait_task 每秒一拍」不再触碰渲染路径。
        const next = runningToolsRef.current > 0 ? 'tool' : 'thinking'
        setRunPhase((prev) => (prev === next ? prev : next))
      }
      // 事件流已不可信 → 立即以后端为准重对齐（不依赖「静默多久」的启发式）
      if (streamClosedRef.current !== null) { resyncFromServer(); return }
      // 静默较久 → 用权威 status+seq 核对一次。resyncFromServer 内部按 seq 判定陈旧
      // 并重建流，等价于一次「局部 F5」。核对后把时钟推到现在，即「每
      // REVISIT_INTERVAL_MS 一次」——持续静默（长 wait_task）不会被放大成每秒一请求。
      if (idleMs > REVISIT_INTERVAL_MS) {
        lastEventAtRef.current = Date.now()
        resyncFromServer()
      }
    }
    const timer = setInterval(tick, 1000)
    return () => clearInterval(timer)
  }, [busy])

  // 页面可见性 / 窗口激活（核心修复）：浏览器只会节流**隐藏**标签页的定时器、掐断其 SSE
  // 连接与自动重连。判据因此只取 `document.hidden`（`isPageHidden`），**不取窗口焦点**：
  // 「可见但未聚焦」（同屏切到别的窗口）不会被节流，若也跳过轮询就会表现为
  // 「明明看着窗口却不同步、任务跑完了还显示执行中」——这是已实测复现的缺陷，勿回退。
  //
  // 两条**互补**的「重新对齐」触发路径（口径 A），共用同一个补齐动作，避免漂移：
  // - `watchVisibility`：页面 hidden → visible（切标签页 / 最小化恢复 / bfcache）。
  // - `watchActivation`：窗口「未激活 → 激活」，即**可见但失焦 → 重新取得焦点**的跳变
  //   （同屏切到别的应用再切回来）。这一档可见性始终 visible，只有本路径能覆盖。
  // 两者都会听 focus/visibilitychange 并被去重，因此同时到达也只补一次。
  //
  // 补齐动作分两步：① `resyncFromServer()` 以后端权威状态决定要不要重建流/收尾/重载消息
  // （「是否重刷」由后端事实决定，不无条件重载整段历史）；② 补刷侧栏与工具列表。
  // 初值在挂载时同步进 ref，不触发回调（避免页面加载时白打一轮请求）。
  useEffect(() => {
    pageHiddenRef.current = isPageHidden()
    const alignWithServer = () => {
      resyncFromServer()
      refreshSessions(); refreshPins(); refreshWsNames(); refreshTools()
    }
    const stopVisible = watchVisibility(() => {
      pageHiddenRef.current = false
      alignWithServer()
    })
    // 激活跳变（含「可见但失焦 → 得焦」）同样以后端为准对齐一次
    const stopActivation = watchActivation(alignWithServer)
    // 对称地记录「变为隐藏」：从这一刻起事件流与视图都可能变陈旧，重新可见时要重新对齐。
    // 不在此处 close 连接——由浏览器自行决定节流/掐断，我们只负责回来后能自愈。
    const onVis = () => { pageHiddenRef.current = isPageHidden() }
    document.addEventListener('visibilitychange', onVis)
    return () => {
      stopVisible()
      stopActivation()
      document.removeEventListener('visibilitychange', onVis)
    }
  }, [])

  /// 拉一次体检读数。失败**不清空**上一次的成功值，也不显示 0：
  /// 卡片保留旧读数并单独显示一行「拉取失败」——把故障显示成「一切为 0」是最坏的降级。
  async function refreshHealth() {
    setHealthBusy(true)
    setHealthErr('')
    try {
      setHealth(await getHealth())
    } catch (e) {
      setHealthErr(String(e?.message || e))
    } finally {
      setHealthBusy(false)
    }
  }

  // 进入「存储」分区就取一次（打开设置面板落在别的页时不白拉）。
  // 不做全局轮询：这是容量趋势读数，不是需要秒级新鲜度的运行状态。
  useEffect(() => {
    if (showSettings && settingsTab === 'storage') refreshHealth()
  }, [showSettings, settingsTab])

  // 进入「工具与能力」分区就取一次（工作区级数据：工具清单 / 项目规则 / 子代理类型）。
  // 与「项目工具开关」分区同一理由：这三项都按 cwd 取值，而 cwd 可以随会话切换而变，
  // 少这个依赖会出现「面板还列着上一个项目的规则」——它与开关分区是同一屏上的结论与依据，
  // 两者对不上比不显示更容易误导。
  useEffect(() => {
    if (!showSettings) return
    if (settingsTab === 'catalog') refreshCatalogScope()
    else if (settingsTab === 'tools') loadToolPolicy(current?.cwd || '')
  }, [showSettings, settingsTab, current?.cwd, wsMissing])

  // 标题徽标：baseTitle 先把上一次的徽标剥掉再重新派生，所以别的代码写 document.title
  // 也不会叠成 "(1) (2) x"；计数归零时**必须**回到原始标题（不留 "(0)"）。
  useEffect(() => {
    document.title = titleWithBadge(baseTitle(document.title), unseen)
  }, [unseen])

  // 回到前台（可见且有焦点）即清零：人已经看到界面了，徽标就该消失。
  useEffect(() => {
    const clear = () => { if (isForeground()) setUnseen(0) }
    document.addEventListener('visibilitychange', clear)
    window.addEventListener('focus', clear)
    const stop = watchActivation(clear)
    return () => {
      document.removeEventListener('visibilitychange', clear)
      window.removeEventListener('focus', clear)
      stop()
    }
  }, [])

  /// 打开桌面通知时才申请权限；三种结果都如实回显，不静默重试。
  /// 关掉时同时清掉 localStorage，避免「显示关着、下次开机又偷偷开着」。
  async function toggleDesktopNotify(e) {
    if (!e.target.checked) {
      setDesktopNotify(false)
      localStorage.removeItem('coder:notifyDesktop')
      return
    }
    if (typeof Notification === 'undefined') {
      setNotifyPerm('unsupported')
      setDesktopNotify(false)
      return
    }
    let perm = Notification.permission
    if (perm !== 'granted') {
      try {
        perm = await Notification.requestPermission()
      } catch {
        /* 非安全上下文（http://局域网IP）或被策略拦截：拿不到权限就走「未授权」 */
      }
    }
    setNotifyPerm(perm)
    const on = perm === 'granted'
    setDesktopNotify(on)
    if (on) localStorage.setItem('coder:notifyDesktop', '1')
    else localStorage.removeItem('coder:notifyDesktop')
  }

  // 侧栏会话列表刷新：运行标记（s-run）与「运行中」分组由后端 active_run 提供权威事实，
  // 但列表不会自己更新 —— 必须由「发送时立即刷 + 后台轮询」两条路径驱动，否则标记滞后。
  // 置顶乐观更新期间（pinPendingRef）跳过覆盖，避免轮询把刚翻转的 pinned 拉回旧值造成闪烁。
  const refreshSessions = () => getSessions()
    .then((ss) => {
      if (!pinPendingRef.current) setSessions(ss)
      // 会话列表拉取成功 = 后端可达；若之前处于「失联」（看门狗重启窗口），此处自动收起横幅
      if (clearOffline()) {
        ensureBaseData()
        restoreSavedSession()   // 重启窗口内加载的页面此时才能恢复上次打开的会话
      }
      // 同步会话级模型映射（session_id → model；无 model 字段的会话不写键 = 跟随全局）。
      // 模型切换请求在途时让位（保乐观更新不闪回），完成后由请求回调 + 下一次轮询对齐。
      if (!modelPendingRef.current) {
        const map = {}
        for (const s of ss) if (s.model) map[s.id] = s.model
        setSessionModels(map)
      }
      // 自动接管「排队任务被提升后新开的那条 run」。
      //
      // 为什么需要：任务结束时后端先 `finalize_run`（旧 run 标 done）再 `promote_queued_run`
      // （创建新 run），**不广播任何「新 run 已开始」事件**。此时前端 `handleRunEnd` 已把
      // busy 复位为 false → 心跳/重对齐 effect 全部早退（它们都以 busy 为前提）→
      // 当前视图不会订阅新 run，表现为「队列里的下一个任务在后台跑完了，界面却停在上一轮」。
      // 这里用**已经拿到的**会话摘要顺手补齐：当前会话出现了不同的活跃 run 而本端空闲，
      // 就把它接过来（订阅事件流），与在别处发起的任务走同一条恢复路径。
      adoptRunningRunForCurrentSession(ss)
      checkCurrentSessionGone(ss)
    })
    .catch(handleErr)

  /// 当前会话是否已被「别处」删除。多设备/多标签是本项目的正式场景（局域网 + 口令）。
  ///
  /// 为什么必须逐个再问一次，而不是「本轮列表里没有 = 已删除」：缺席有三种可能
  /// ① 确实在别处删了；② 刚 `createSession`，这一轮列表请求比它先发出去；
  /// ③ 会话数超过后端 500 行上限，它被截断在列表外。只有 ① 该复位视图，
  /// 而区分 ① 与 ②③ 的唯一凭据是后端对 `GET /api/sessions/:id` 回 404 还是 200。
  ///
  /// 第三种答案同样重要：探针本身失败（看门狗重启窗口、口令过期）返回 `null`，
  /// 此时**不做任何破坏性动作** —— 把「问不到」当成「已删除」会在用户毫不知情时吃掉他的视图。
  function checkCurrentSessionGone(list) {
    // 切换在途：此刻 `currentIdRef` 还是上一个会话的 id，而它很可能不在这一轮列表里
    // （刚建的会话要等下一轮才会出现）→ 会通过探针把**新会话的视图**当成「已删除」清掉。
    if (sessionSwitchRef.current) return
    const sid = currentIdRef.current
    const absent = !!sid && !list.some((s) => s.id === sid)
    // 会话在列表里 = 确认还活着：放开闸门，否则它下次真被删除时会被「只问一次」挡掉。
    if (!absent) { probedSessionRef.current = null; return }
    if (!shouldProbe({ currentId: sid, absent, probedId: probedSessionRef.current })) return
    probedSessionRef.current = sid
    sessionExists(sid).then((r) => {
      // 两种「不是已删除」都要放开闸门，否则检测会被永久性地卡死：
      //  - true：刚创建赶不上这一轮列表，或被后端 500 行上限截断在列表外；
      //  - null：失联 / 5xx / 口令过期 —— 只是这一回问不到，下一轮还得再问。
      //    不放开的话，看门狗重启过一次之后，真被删除的会话就再也发现不了了。
      if (r !== false) { probedSessionRef.current = null; return }
      if (probeAction({ probe: r, stillCurrent: currentIdRef.current === sid }) !== 'drop') return
      dropCurrentView(sid)
      setError('当前会话已在其它设备或标签页中被删除')
    })
  }

  // 置顶工作区列表：与 sessions 分开拉（置顶工作区可能没有会话，sessions 里根本看不到）。
  // 置顶请求在途时让位（保乐观更新不闪回）。拉取成功同样证明后端可达，故顺带清「失联」。
  const refreshPins = () => getPins()
    .then((r) => { if (!pinPendingRef.current) setPins(r.pins || []); clearOffline() })
    .catch(() => {})

  // 工作区别名列表（侧栏显示名）：与 pins 同样单独拉取，工作区无会话时也要显示其别名。
  const refreshWsNames = () => getWorkspaceNames()
    .then((r) => setWsNames(r.names || []))
    .catch(() => {})

  // ---- 会话级草稿（输入框隔离）----
  /// 把「当前会话」的输入区草稿（文本/图片/大文本附件）存回 draftsRef。
  /// 切会话之前调用；无当前会话则空操作。
  function saveDraft(sessionId) {
    if (!sessionId) return
    draftsRef.current[sessionId] = { input, images, pastes }
  }
  /// 从 draftsRef 恢复指定会话的草稿到当前输入区（无草稿则清空）。
  function restoreDraft(sessionId) {
    const d = sessionId ? draftsRef.current[sessionId] : null
    setInput(d?.input || '')
    setImages(d?.images || [])
    setPastes(d?.pastes || [])
    setMention(null)
  }
  /// 侧栏一个工作区块（标题行 + 其会话行）。
  ///
  /// 「置顶」与「工作区」两个分组逐字段渲染同一结构，只差 `pinned` 标记与
  /// 「无会话」占位文案。此前两份手写拷贝必须同步维护（增删一个回调	tab 就漏一处），
  /// 收敛为一个局部渲染函数。
  function renderWsBlock({ cwd }, { pinned = false } = {}) {
    const open = wsOpen[cwd] !== false
    const list = pinned
      ? (pinnedWorkspaces.find((w) => w.cwd === cwd)?.list ?? [])
      : (wsList.find((w) => w.cwd === cwd)?.list ?? [])
    return (
      <div key={cwd} className="ws-block">
        <WsRow
          cwd={cwd} name={wsDisplayName(cwd)} pinned={pinned} open={open}
          editing={samePath(editingWs, cwd)} editingName={editingName}
          onToggle={() => setWsOpen((m) => ({ ...m, [cwd]: !open }))}
          onStart={() => startSession(cwd)}
          onPin={(e) => handleTogglePin(cwd, e)}
          onBeginRename={(e) => beginRenameWs(cwd, e)}
          onEditingName={setEditingName}
          onCommitRename={(opts) => commitRenameWs(cwd, opts)}
        />
        {open && list.map((s) => (
          <SessionRow key={s.id} s={s} current={current}
            editing={editingSess?.id === s.id && editingSess.from === 'side'}
            editingName={editingSessName}
            onOpen={openSession} onDelete={handleDelete}
            onBeginRename={beginRenameSess}
            onEditingName={setEditingSessName}
            onCommitRename={(opts) => commitRenameSess(s, opts)} />
        ))}
        {open && pinned && list.length === 0 && <div className="ws-empty">暂无会话</div>}
      </div>
    )
  }

  const refreshTools = () => getTools(currentCwdRef.current || '').then((r) => {
    // 内置工具 + MCP 外部工具（`mcp__<server>__<tool>`）+ 插件工具（`ex__<plugin>__<tool>`）合并展示
    setTools([...(r.tools || []), ...(r.mcp_tools || []), ...(r.plugin_tools || [])])
    // 带 cwd 时后端逐工具标注 enabled/gated，并给出 policy_source；没带就是 null（弹窗不出标记）
    setToolsPolicySource(r.policy_source || null)
  }).catch(() => {
    // 拉不到就退回「未标注」而不是留着上一次的标注：挂着一个别的工作区（或已过期）的
    // 「可用」标记，比什么都不标更容易让人做错判断。
    setToolsPolicySource(null)
  })
  const refreshSkills = () => getSkills().then((r) => setSkills(r.skills || [])).catch(() => {})
  const refreshMcp = () => getMcpServers().then((r) => setMcpServers(r.servers || [])).catch(() => {})
  const refreshPlugins = () => getPlugins().then((r) => setPluginServers(r.servers || [])).catch(() => {})

  // ---------------- 设置页「工具」分区：项目级白名单 ----------------
  // 一句话语义：`<工作区根>/.coder/tools.json` 里的数组 = 该项目启用的内置工具全集。
  //
  // 目标工作区**恒为当前会话的工作区**，没有选择器：开关回答的是「我**现在这个**项目能不能
  // 跑命令」，而选择器让「改哪个项目」变成一个可以忘记的状态——实测把它留在别的项目上时，
  // 用户以为在改当前项目，实际写进了别人的 `.coder/tools.json`。「选哪个项目」这件事现在由
  // 切会话表达（那本来就是用户的动作），后端对应的聚合端点也已删除。

  /// 读**该 cwd** 的白名单（内置 + MCP）。**切换会话时草稿作废**：勾选集合必须跟着正在
  /// 编辑的项目走，残留上一个项目的勾选会把改动写进别人的 `.coder/tools.json`。
  const loadToolPolicy = async (cwd) => {
    if (!cwd) { setToolPolicy(null); setToolChecked([]); setMcpChecked([]); setToolCwd(''); return }
    setToolBusy(true)
    setToolErr('')
    setToolCwd(cwd)
    try {
      const r = await getToolPolicy(cwd)
      setToolPolicy(r)
      setToolChecked(checkedFromPolicy(r))
      // MCP 草稿 = 已启用清单（**含**当前不可用的名字）。少带它们，保存就会把
      // 断连 server 的勾选抹掉——那是本功能最隐蔽的数据丢失路径。
      setMcpChecked(normalizeNames(r?.mcp_enabled))
      // 缺字段按**默认值（不裁剪）**处理：与后端 `DEFAULT_MCP_STATIC = false` 同口径。
      // 反过来把缺失当成「静态」会造成自相矛盾的一屏：界面显示全禁，模型实际全可用。
      setMcpStatic(r?.mcp_static === true)
      setToolSaved('')
    } catch (e) {
      // 读失败就清空：宁可面板空着，也不要把上一次的成功读数当成「这个项目的现状」。
      // 最常见的一种失败正是工作区目录已被删除（后端 400），文案里会带上原因。
      setToolPolicy(null)
      setToolChecked([])
      setMcpChecked([])
      setToolErr(errorMessage(e, '工具开关读取失败'))
    } finally {
      setToolBusy(false)
    }
  }

  /// 进入分区 / 点「刷新」：重读当前会话那个项目的白名单。
  /// 每次进入都重读 —— `tools.json` 是用户可以手改的文件，沿用上一次的读数会把手改后的
  /// 真实状态显示成界面里那几个勾。
  const reloadToolPanel = async () => { await loadToolPolicy(currentCwdRef.current || '') }

  const toggleToolChecked = (name, on) => {
    setToolChecked((cur) => (on ? [...new Set([...cur, name])] : cur.filter((n) => n !== name)))
    setToolSaved('')
  }

  /// MCP 勾选：单个 / 整个 server / 全部可用。
  /// `available` 为「当前已连接」的工具名——全选只覆盖它们，已在清单里但当前不可用的名字
  /// 原样保留（它们只有用户显式点 × 才会消失）。
  const toggleMcpChecked = (name, on) => {
    setMcpChecked((cur) => (on ? [...new Set([...cur, name])] : cur.filter((n) => n !== name)))
    setToolSaved('')
  }
  const toggleMcpServer = (names, on) => {
    setMcpChecked((cur) => toggleServerChecked(cur, names, on))
    setToolSaved('')
  }
  const setAllMcpChecked = (on) => {
    const avail = (toolPolicy?.mcp_available || []).map((t) => t.name)
    setMcpChecked((cur) => (on ? [...new Set([...cur, ...avail])] : []))
    setToolSaved('')
  }
  const toggleMcpStatic = (on) => {
    setMcpStatic(on)
    setToolSaved('')
  }

  /// 快捷按钮：全部启用 / 全部取消。写的是**勾选集合**，仍需保存才落盘——
  /// 一键改配置文件的语义要让「保存」这一步可见。
  const applyToolPreset = (names) => {
    setToolChecked(buildPayload(names))
    setToolSaved('')
  }

  async function saveToolPolicy() {
    if (!toolCwd) return
    setToolBusy(true)
    setToolErr('')
    try {
      const r = await putToolPolicy(
        toolCwd,
        buildPayload(toolChecked),
        mcpPayload(mcpChecked, mcpStatic),
      )
      // 用**响应**回填而不是回显本地草稿：后端会去空白/去重/排序，界面显示的必须是落盘那一份
      setToolChecked(Array.isArray(r?.enabled) ? r.enabled : [])
      setMcpChecked(normalizeNames(r?.mcp_enabled))
      setMcpStatic(r?.mcp_static === true)
      setToolPolicy((p) => (p ? {
        ...p,
        source: 'project',
        has_config: true,
        config_path: r?.config_path || p.config_path,
        enabled: Array.isArray(r?.enabled) ? r.enabled : [],
        mcp_static: r?.mcp_static === true,
        mcp_enabled: normalizeNames(r?.mcp_enabled),
        // 「已保存但当前不可用」不必在这里重算：展示模型由**草稿** + 当前可用清单推导
        // （草稿就是刚落盘那一份），多算一处就会多一处能对不上的地方。
      } : p))
      setToolSaved('已写入该项目的 .coder/tools.json，正在运行的任务从下一轮工具调用起立即生效（无需重启）')
      // 弹窗里的「可用 / 未启用」标注跟着这次改动走，顺手重拉
      refreshTools()
    } catch (e) {
      // 后端在校验阶段就拒绝（未知/外部工具名/目录已不存在），**没有写坏文件**——这句话必须说清，
      // 否则用户会以为清单被改成了一半的样子。
      setToolErr(`${errorMessage(e, '保存失败')}（配置文件未被改动）`)
    } finally {
      setToolBusy(false)
    }
  }
  // 模型切换（评分会话级隔离）：有当前会话 → 只改该会话的模型（POST /api/sessions/:id/model）；
  // 无会话 → 回退全局 llm_active（用户未进入任何会话时的默认）。
  // 落点：sessionModels[sessionId] = name（当前会话生效）；其它会话不受影响。
  async function switchModel(name) {
    if (!name) { setModelPickerOpen(false); return }
    const sid = current?.id
    if (sid) {
      const prev = sessionModels[sid]
      if (name === effectiveModelName) { setModelPickerOpen(false); return }
      modelPendingRef.current = true
      setSessionModels((m) => ({ ...m, [sid]: name })) // 乐观更新
      setModelPickerOpen(false)
      try {
        const r = await setSessionModel(sid, name)
        // 后端返回最终值（None = 已清除回退全局）
        setSessionModels((m) => {
          const next = { ...m }
          if (r && r.model) next[sid] = r.model
          else delete next[sid]
          return next
        })
        modelPendingRef.current = false
        refreshSessions()
      } catch (e) {
        modelPendingRef.current = false
        setSessionModels((m) => {
          const next = { ...m }
          if (prev) next[sid] = prev
          else delete next[sid]
          return next
        })
        handleErr(e)
      }
      return
    }
    // 无会话：改全局默认模型（持久化 llm_active）
    if (name === settings?.llm_active) { setModelPickerOpen(false); return }
    const prev = settings.llm_active
    setSettings((s) => ({ ...s, llm_active: name })) // 乐观更新
    setModelPickerOpen(false)
    try {
      await putSettings({ llm_active: name })
    } catch (e) {
      setSettings((s) => ({ ...s, llm_active: prev })) // 失败回滚
      handleErr(e)
    }
  }

  // MCP 管理操作（设置页 MCP 分区）；完成后刷新状态与工具列表
  async function mcpOp(name, op) {
    setMcpBusy(name)
    try {
      if (op === 'reconnect') await mcpAction(name, 'reconnect')
      else if (op === 'stop') await mcpAction(name, 'stop')
      await refreshMcp(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setMcpBusy('') }
  }
  async function toggleMcpEnabled(name, enabled) {
    setMcpBusy(name)
    try {
      await mcpSetEnabled(name, enabled)
      await refreshMcp(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setMcpBusy('') }
  }

  // 插件管理操作（设置页 插件 分区）；完成后刷新状态与工具列表
  async function pluginOp(name, op) {
    setPluginBusy(name)
    try {
      if (op === 'reconnect') await pluginAction(name, 'reconnect')
      else if (op === 'stop') await pluginAction(name, 'stop')
      await refreshPlugins(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }
  async function togglePluginEnabled(name, enabled) {
    setPluginBusy(name)
    try {
      await pluginSetEnabled(name, enabled)
      await refreshPlugins(); await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }
  // 新增/编辑插件（写回 plugins.json）：editor 为 null 时不显示表单。
  // 保存成功用后端返回的 servers 刷新列表，并重拉工具列表。
  async function savePlugin(cfg) {
    setPluginBusy(cfg.original_name || cfg.name)
    try {
      const r = await pluginUpsert(cfg)
      setPluginServers(r.servers || [])
      setPluginEditor(null)
      await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }
  // 删除插件（写回 plugins.json + 内存移除）：确认后调用，刷新列表与工具。
  async function deletePlugin(s) {
    if (!window.confirm(`确定删除插件「${s.name}」？（会从 plugins.json 移除）`)) return
    setPluginBusy(s.name)
    try {
      const r = await pluginDelete(s.name)
      setPluginServers(r.servers || [])
      if (pluginEditor?.originalName === s.name) setPluginEditor(null)
      await refreshTools()
    } catch (e) { handleErr(e) }
    finally { setPluginBusy('') }
  }

  // 回合结束 / 切会话：清理全部子代理订阅与窗口
  function applyBlockEvent(ev) {
    if (!ev || !String(ev.type || '').startsWith('block_')) return
    setBlocks((prev) => {
      if (ev.type === 'block_start') {
        if (prev.some((b) => b.id === ev.block_id)) return prev
        return [...prev, { id: ev.block_id, type: ev.block_type, parentId: ev.parent_id || null, status: ev.status || 'pending', data: ev.data || {}, seq: ev.seq || ++blockSeqRef.current }]
      }
      const index = prev.findIndex((b) => b.id === ev.block_id)
      if (index < 0) return prev
      const copy = [...prev]
      const current = copy[index]
      if (ev.seq != null && current.seq != null && Number(ev.seq) <= Number(current.seq)) return prev
      if (ev.type === 'block_delta') {
        const text = ev.data?.text || ''
        copy[index] = { ...current, data: { ...current.data, content: `${current.data.content || ''}${text}` }, seq: ev.seq || current.seq }
      } else if (ev.type === 'block_update') {
        copy[index] = { ...current, ...(ev.status ? { status: ev.status } : {}), data: { ...current.data, ...(ev.data || {}) }, seq: ev.seq || current.seq }
      } else if (ev.type === 'block_done') {
        copy[index] = { ...current, status: ev.status || 'done', data: { ...current.data, ...(ev.data || {}) }, error: ev.error || null, seq: ev.seq || current.seq }
      }
      return copy
    })
  }

  function resetBlocks() {
    setBlocks([])
    blockSeqRef.current = 0
  }

  /// 是否为服务端注入的「非用户主动输入」的 user 消息（⟦ctx⟧ 工作区上下文）。
  /// 这类消息在 messages 中 role 也是 "user"，定位「本轮用户输入」时必须跳过它们。
  function isInjectedUserMessage(m) {
    if (!m || m.role !== 'user') return false
    return parseContextNotice(m.content) != null
  }

  // ---------------- 网页内置文件夹选择器（替换系统对话框） ----------------
  // 路径归一比较 samePath 与工作区显示名逻辑统一在 `wsName.js`（同一份实现，避免规则漂移）。
  /** 拼接当前目录与子目录名（兼容 Windows 反斜杠与已带尾斜杠的路径） */
  function joinPath(base, name) {
    const b = String(base || '').replace(/[\\/]+$/, '')
    return b ? `${b}\\${name}` : name
  }
  async function loadDirs(path) {
    setDirPicker((d) => ({ ...d, loading: true, error: '' }))
    try {
      const r = await listDirs(path)
      setDirPicker({
        path: r.path, dirs: r.dirs || [], files: r.files || [], parent: r.parent, is_root: r.is_root,
        base: r.base || '', drives: r.drives || [], bookmarks: r.bookmarks || [],
        loading: false, error: '',
      })
    } catch (e) {
      setDirPicker((d) => ({ ...d, loading: false, error: String(e.message || e) }))
    }
  }
  function openDirPicker() {
    // 空路径交给后端解析为默认基础路径（文档目录）
    setDirPicker({ path: '', dirs: [], files: [], parent: null, is_root: false, base: '', drives: [], bookmarks: [], loading: true, error: '' })
    loadDirs('')
  }

  /// 首屏基础数据（工具/技能/MCP/插件/设置/工作区名）。
  ///
  /// 抽出来是为了让「服务器重启后回来」能重新拉一次：重启前拉取失败的数据不能一直空着，
  /// 而重启后仅仅收起「失联」横幅并不等于数据已就位。
  function ensureBaseData() {
    refreshWsNames()
    refreshTools()
    refreshSkills()
    refreshMcp()
    refreshPlugins()
    getSettings(currentCwdRef.current || '')
      .then((s) => { setSettings(s); syncSubDraft(s) })
      .catch(() => {})
  }

  /// 首屏/恢复时根据会话列表决定当前会话。
  ///
  /// 必须独立于「只跑一次的 bootstrap effect」：若页面在**服务器重启窗口**内加载，
  /// 首次 `getSessions()` 会失败（会话列表为空），`coder:session` 里记的会话就没人恢复，
  /// 界面会停在没有选中任何会话的空态——用户只能再按一次 F5。
  /// 因此后端可达后（首轮或失联恢复）都要再对一次。
  function restoreSavedSession() {
    if (currentIdRef.current) return   // 已有当前会话（用户可能已手动切走）→ 不打扰
    const saved = localStorage.getItem('coder:session')
    if (!saved) return
    getSessions()
      .then((ss) => {
        if (currentIdRef.current) return
        setSessions(ss)
        const session = ss.find((x) => x.id === saved)
        if (session) openSession(session)
      })
      .catch(() => { /* 仍不可达：下次恢复时再试 */ })
  }

  useEffect(() => {
    getSessions().then((ss) => {
      setSessions(ss)
      const saved = localStorage.getItem('coder:session')
      const session = ss.find((x) => x.id === saved)
      if (session) openSession(session)
    }).catch(handleErr)
    refreshPins()
    ensureBaseData()
    const t = setInterval(() => {
      // 页面隐藏时跳过：浏览器会把隐藏页的定时器压到约 1 次/分钟，插件的热替换状态晚一点
      // 看到没有影响；重新可见时由 watchVisibility 统一补刷（含 refreshTools）。
      // 注意判据是「隐藏」而非「未聚焦」——可见但未聚焦时照常轮询。
      if (!pageHiddenRef.current) refreshTools()
    }, 8000) // 插件热替换后自动刷新状态
    const onDocClick = (e) => {
      if (pickerRef.current && !pickerRef.current.contains(e.target)) setModelPickerOpen(false)
    }
    document.addEventListener('mousedown', onDocClick)
    return () => { clearInterval(t); document.removeEventListener('mousedown', onDocClick) }
  }, [])

  // 会话列表（侧栏「运行中」标记）轮询：会话列表不会自身推送，必须轮询才能「及时」。
  // 自适应节奏：有任一会话在跑 → 2s（尽快反映 phase 变化与结束）；全空闲 → 6s（补捉其它
  // 窗口/进程发起的任务）。自调度 setTimeout（非 setInterval）：每轮重新读取 anyRunningRef
  // 决定下一次间隔，无需因 sessions 变化重建定时器，也不会因列表引用变化而抖动。
  // 页面**隐藏**时跳过本轮：隐藏页的定时器本就被浏览器压到约 1 次/分钟，而重新可见时
  // watchVisibility 会立刻补刷，因此「跳过」不会造成标记滞后。
  // 判据只取 hidden，**不要**引入 hasFocus：可见但未聚焦（同屏切窗口）不被节流，
  // 若也跳过就会「看着窗口却不同步」。
  useEffect(() => {
    let stopped = false
    let timer = null
    const loop = () => {
      if (stopped) return
      if (!pageHiddenRef.current) { refreshSessions(); refreshPins(); refreshWsNames() }
      const delay = anyRunningRef.current ? 2000 : 6000
      timer = setTimeout(loop, delay)
    }
    timer = setTimeout(loop, 2000)   // 首轮稍等，避免与首屏 getSessions 抢；之后长期节流
    return () => {
      stopped = true
      clearTimeout(timer)
    }
  }, [])

  // 切/建会话完成（新会话已提交渲染）→ 撒掉「切换在途」闸门。
  // 依赖 `current?.id`：只有真正换了会话才会跑到这里；effect 在提交之后执行，
  // 因此此刻 `currentIdRef` 已与新会话一致，闸门内的那些回调可以正常开工。
  useEffect(() => { sessionSwitchRef.current = false }, [current?.id])

  // 从 sessions 派生「是否有任一会话在跑」写入 ref：轮询循环每轮读取它决定间隔（快 2s / 慢 6s）。
  // 判据与 SessionRow 的标记共用 `hasAnyRunningSession`：否则「队列待执行」的会话会被
  // 降到 6s 慢节奏，标记与真实状态的收敛变慢。
  useEffect(() => {
    anyRunningRef.current = hasAnyRunningSession(sessions)
  }, [sessions])

  // 滚动到底：session 切换/历史整体替换时用**瞬时**滚动并在布局稳定前多次校正，
  // 因为历史里的 Markdown 会在挂载后（MarkdownBody 的 useEffect 包 pre/table、KaTeX、图片加载）
  // 继续撑高内容，smooth 动画会停在「旧的底部」→ 表现为「底部 + 向上一段距离」。
  //
  // ⚠️ **流式追加也必须瞬时**（`instant`），不能沿用 smooth：流式期间打字机每 16ms
  // 追加一次内容，而 smooth 滚动动画需要数百毫秒才走完。动画还没结束就被下一次
  // 「重新设定目标位置」打断，于是每帧都在重启动画 → 视觉上就是**滚动条来回抖动**，
  // 并伴随消息区整体晃动（这是「输出时闪屏」中最显眼的一环）。
  // 瞬时贴底则每帧只做一次 `scrollTop = scrollHeight`，位置单调、无动画竞争。
  //
  // ⚠️ **自动滚动只在「用户本来就在底部」时才允许发生**（用户反馈：往上翻看历史
  // 会被强行拽回底部）。判据见 `scrollStick.js`（纯函数、有 19 条单测）。
  //
  // 为什么必须**在内容增长之前**量出「是否贴底」：内容一长，`scrollHeight` 立刻变大，
  // 事后计算的「距底部距离」会人为变大 → 本该跟随的贴底状态被误判成「用户滚上去了」
  // → 自动滚动失效（主路径坏掉）。因此这里用 scroll 事件维护一个**持续更新的**
  // `atBottomRef`：每次用户滚动（或程序性滚动结束）都把当时的贴底状态记录下来，
  // 追加内容时读它、而不是事后补算。
  const scrollRafRef = useRef(0)
  const jumpToBottomRef = useRef(false)   // 下一次 messages 变化是否为「整体替换」（切换会话/首屏恢复）→ 需多次校正
  // 用户是否贴底。初值 true：会话刚打开时总是贴底（随后 openSession 会强制到底）。
  const atBottomRef = useRef(true)
  /// 读取 .messages 容器的滚动度量（无容器时返回 null）。
  const readScrollMetrics = () => {
    const container = bottomRef.current?.closest('.messages')
    if (!container) return null
    return {
      scrollTop: container.scrollTop,
      scrollHeight: container.scrollHeight,
      clientHeight: container.clientHeight,
    }
  }
  /// 重新测量并更新「是否贴底」。任何滚动（用户滚动 / 程序性滚动）后都应调用。
  const refreshAtBottom = () => {
    const m = readScrollMetrics()
    if (m) atBottomRef.current = isAtBottom(m)
  }
  const scrollToBottom = (instant) => {
    const el = bottomRef.current
    const container = el?.closest('.messages')
    if (!el || !container) return
    cancelAnimationFrame(scrollRafRef.current)
    // 直接控制消息滚动容器。scrollIntoView 会沿祖先链滚动，在终态重渲染/输入框
    // 高度变化时可能把视口再次推回上一段；尤其 smooth 动画被新布局打断时会出现
    // 「任务结束后向上回滚一段」的现象。
    const run = () => {
      container.scrollTo({ top: container.scrollHeight, behavior: 'auto' })
      // 程序性贴底后，用户显然处于「贴底」状态：立刻固化，供下一次追加判断使用。
      atBottomRef.current = true
    }
    run()
    if (instant) {
      // 整体替换（切换会话/压缩落地）：布局可能仍在增长（图片/字体/KaTeX 异步撑高），
      // 连打两帧 + ResizeObserver 观察内容高度，稳定前持续校正到底部。
      const inner = el.parentElement
      let observer = null
      const fix = () => run()
      requestAnimationFrame(() => { fix(); requestAnimationFrame(fix) })
      if (inner && typeof ResizeObserver !== 'undefined') {
        observer = new ResizeObserver(() => fix())
        observer.observe(inner)
        setTimeout(() => { observer.disconnect() }, 600)   // 图片/字体等异步撑高兜底窗口
      }
    }
  }
  // 监听消息区滚动：持续维护 atBottomRef。
  //
  // 处理分两条**不同时机**的路径（这是本 effect 的关键设计，勿合并成一条）：
  // 1) **同步**判定「用户已经贴底」→ 立刻置 `atBottomRef = true`。
  //    必须同步：内容随时可能在下一帧增长（流式 delta），若把这一步也丢进 rAF，
  //    就会出现「用户刚滚到底、新内容就到了」时读到**过期**的 false → 不跟随（主路径坏掉）。
  //    已实测：把置位放到 rAF 里，会让「滚到底后立刻增长」被判定为不跟随。
  // 2) **异步**（rAF 合并）判定「用户离开底部」→ 置 false。
  //    这一步只依赖用户主动滚动，晚一帧无害，且能避免每帧多次读 scrollHeight 触发重排。
  // 注意异步那条必须重新测量而不是无条件置 false：同步那条已把「仍贴底」置为 true，
  // 异步回调若无条件覆盖，就会把合法贴底状态又打回 false。
  useEffect(() => {
    const container = bottomRef.current?.closest('.messages')
    if (!container) return undefined
    let raf = 0
    const onScroll = () => {
      // ① 同步：贴底即刻生效（保证「滚到底 + 紧接内容增长」能正确跟随）
      const m = readScrollMetrics()
      if (m && isAtBottom(m)) atBottomRef.current = true
      // ② 异步：离开底部延后确认
      if (raf) return
      raf = requestAnimationFrame(() => { raf = 0; refreshAtBottom() })
    }
    container.addEventListener('scroll', onScroll, { passive: true })
    // 容器尺寸变化（窗口缩放/侧栏折叠/输入框变高）会改变 clientHeight，
    // 贴底状态随之改变，必须重测一次。
    let ro = null
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(() => refreshAtBottom())
      ro.observe(container)
    }
    // 初始同步一次：会话历史可能一挂载就不满一屏（此时必然贴底）。
    refreshAtBottom()
    return () => {
      if (raf) cancelAnimationFrame(raf)
      container.removeEventListener('scroll', onScroll)
      if (ro) ro.disconnect()
    }
  }, [current?.id])
  // 内容高度增长的**唯一跟随入口**。
  //
  // 为什么用 ResizeObserver 而不是依赖 [messages]/[blocks] 的 effect：
  // 内容增长不止这两条来路（图片/字体加载、KaTeX 渲染、代码块包装、MarkdownBody 的
  // 命令式 DOM 改写都会撑高），而且 effect 在 DOM 提交**之后**运行，
  // 一次 React 批次里插入多行时可能只跟随到「上一帧的底部」。
  // 实测证据：只挂 [messages]/[blocks] 的版本在流式期间出现过
  // `距底部 52px`（> 24px 阈值）——跟随被内容增长甩开了。
  // 观察内容元素本身的高度，则**任何**增长都会触发同一次跟随，与增长来自哪个 state 无关。
  //
  // 判据仍是 `shouldFollow(atBottomRef)`：用户在看历史时绝不跟随。
  useEffect(() => {
    const inner = bottomRef.current?.parentElement
    if (!inner || typeof ResizeObserver === 'undefined') return undefined
    const ro = new ResizeObserver(() => {
      if (shouldFollow(atBottomRef.current)) scrollToBottom(false)
    })
    ro.observe(inner)
    return () => ro.disconnect()
    // 依赖 current?.id：切换/新建会话后 .messages-inner 会被重建，必须重新观察新节点。
  }, [current?.id])
  useEffect(() => {
    const replaceAll = jumpToBottomRef.current
    jumpToBottomRef.current = false
    // 整体替换（切会话/首屏恢复/压缩落地/终态收尾）→ 无条件贴底。
    // 追加（流式 delta / 工具插入 / 新消息）→ 只在用户此前就贴底时才跟随。
    if (replaceAll || shouldFollow(atBottomRef.current)) {
      scrollToBottom(replaceAll)
    }
  }, [messages])
  // `blocks`（本轮实时渲染投影）也会在 `messages` 不变的情况下增长内容；
  // 上面的 ResizeObserver 已能覆盖它的高度变化，这里保留一次显式跟随是为了
  // 让「本轮新 block 出现」这类语义事件也有确定性的一跳（不依赖 RO 的调度时机）。
  // 复用同一条判据，所以往上看时同样不会被拽下来。
  useEffect(() => {
    if (shouldFollow(atBottomRef.current)) scrollToBottom(false)
  }, [blocks])

  // ---------------- @ 引用文件 / / 调用技能 补全 ----------------
    /// 补全态识别与候选构造是纯逻辑，见 `mention.js`（有单测）；此处只保留 DOM 交互与 state。
    const detectMention = detectMentionImpl

    async function ensureFiles() {
      if (allFilesRef.current || !current) return
      try { allFilesRef.current = await getFiles(current.id, '') } catch { allFilesRef.current = [] }
    }

    useEffect(() => {
      if (!mention) { setMentionItems([]); return }
      let alive = true
      if (mention.type === '/') {
        setMentionItems(buildSlashItems(mention.query, skills))
      } else {
        ensureFiles().then(() => {
          if (!alive) return
          setMentionItems(buildAtItems(mention.query, allFilesRef.current))
        })
      }
      return () => { alive = false }
    }, [mention, skills])

  function applyMention(item) {
    const ta = taRef.current
    if (!ta || !mention) return
    const pos = ta.selectionStart
    const m = detectMention(input, pos)
    const start = m ? m.start : mention.start
    const insert = mention.type === '@' ? `@${item.key} ` : `/${item.key} `
    const next = input.slice(0, start) + insert + input.slice(pos)
    setInput(next)
    setMention(null)
    const caret = start + insert.length
    requestAnimationFrame(() => { ta.focus(); ta.setSelectionRange(caret, caret) })
  }

  function insertTrigger(ch) {
    const ta = taRef.current
    const next = input + ch
    setInput(next)
    setMention(detectMention(next, next.length))
    setMentionIdx(0)
    ta?.focus()
  }

  function removeImage(i) {
    setImages((prev) => prev.filter((_, j) => j !== i))
  }

  function removePaste(i) {
    setPastes((prev) => prev.filter((_, j) => j !== i))
  }

  /// 剪贴板大文本落盘阈值（字符数）：超过则写入 .coder/tmp 临时文件并显示为「文本附件」，
  /// 避免长文本（日志/代码/文档）把输入框撑满。
  const PASTE_TO_FILE_CHARS = 1200

  /// 把超长粘贴文本写入工作区临时文件（后端 /api/paste），成功后作为附件显示在输入框上方。
  /// 返回是否有内容被落盘（true 时调用方应阻止默认粘贴）。
  async function maybeSaveLargePaste(text) {
    if (!current || !text || text.length <= PASTE_TO_FILE_CHARS) return false
    try {
      const r = await savePaste(current.id, text)
      setPastes((prev) => [...prev, { path: r.path, bytes: r.bytes, preview: text.slice(0, 200) }])
      return true
    } catch (e) {
      handleErr(e)
      return false   // 落盘失败 → 回退默认粘贴（内容进输入框）
    }
  }

  /// 把 File 列表（来自粘贴/拖拽）转为图片项追加到待发送列表；非图片忽略，超限报错。
  async function addImageFiles(files) {
    const list = Array.from(files || [])
    if (!list.length) return
    const results = await Promise.all(list.map(fileToImage))
    const err = results.find((r) => r && r.error)
    if (err) setError(err.error)
    const ok = results.filter((r) => r && r.data)
    if (ok.length) setImages((prev) => [...prev, ...ok])
  }

  useEffect(() => {
    const ta = taRef.current
    if (!ta) return
    ta.style.height = 'auto'
    ta.style.height = `${Math.min(ta.scrollHeight, 168)}px`
  }, [input])

  /// 统一的错误横幅入口：把「后端暂时不可达」与真实业务错误分开。
  ///
  /// 为什么必须分开：coder 服务器会被 `build.ps1` + 外部看门狗 `RoboTask.exe` 自动重启。重启窗口内
  /// 前端的轮询/心跳必然全部失败，而浏览器对 fetch 失败只给出 `TypeError: Failed to fetch`
  /// 这种原始文案。若原样弹成「请求失败」横幅，用户看到的就是一条过期且不会自愈的报错——
  /// 服务其实几秒后就回来了。传输层失败因此改走「失联」状态：文案说明会自动重连，
  /// 且在后端恢复时由 `clearOffline` 自动收起横幅。
  ///
  /// 真实业务错误（后端返回了 4xx/5xx 与 error 正文）语义不明，不自动消失，仍由用户点击关闭。
  function handleErr(e) {
    bannerMachine.onError(e)
  }

  /// 后端恢复可达：收起「失联」横幅，并在下次需要时重新拉取首屏数据（不弹真实错误）。
  /// 返回本次是否从「失联」恢复（调用方可据此决定要不要重载界面数据）。
  function clearOffline() {
    everConnectedRef.current = true
    return bannerMachine.onRecover()
  }

  // 关闭当前会话的 run 订阅（切换/删除/新建会话时调用；后台任务不受影响，回来重新订阅即恢复）
  function closeRunSub() {
    if (runSubRef.current) {
      const es = runSubRef.current
      runSubRef.current = null
      streamClosedRef.current = null   // 主动关闭不算「流不可信」
      es.close()
    }
  }

  /// 打开（或重建）当前回合的事件订阅。
  ///
  /// **必须从 since=0 重放**：重订阅时浏览器可能已经丢掉了 `last-event-id`（后台标签页
  /// 被浏览器回收、EventSource 被掐断后重建），从 0 重放才能让界面从事件日志完整重建；
  /// 若从「本地记的 seq」续传，服务端会补发一条终态摘要，前端会误判「任务已结束」。
  /// 详情见 docs/DESIGN-frontend-foreground.md。
  function subscribeActiveRun(runId, turnNo, turnId, sid, epoch) {
    if (resubscribingRef.current) return
    resubscribingRef.current = true
    try {
      if (runSubRef.current) runSubRef.current.close()
      lastSeqRef.current = 0
      streamClosedRef.current = null
      runSubRef.current = subscribeRun(
        runId,
        (ev) => {
          // 记录已消费游标：仅用于判断「本地视图是否落后于服务端」，不作为重放起点
          if (Number.isFinite(ev?.seq)) lastSeqRef.current = Math.max(lastSeqRef.current, ev.seq)
          return handleRunEvent(ev, turnNo, turnId, epoch)
        },
        () => handleRunEnd(turnNo, turnId, sid, epoch),
        { since: 0, onClose: (reason) => { if (reason !== 'terminal') streamClosedRef.current = reason } },
      )
    } finally {
      resubscribingRef.current = false
    }
  }

  /// 当前会话若出现了**本端尚未订阅**的活跃 run，且本端当前空闲 → 接过来订阅。
  ///
  /// 触发场景（本函数存在的唯一理由）：会话队列里的下一条任务被后端自动提升时**不广播事件**，
  /// 前端 `handleRunEnd` 已把 busy 置 false，所有以 busy 为前提的轮询/心跳都会早退，
  /// 于是新 run 在后台跑、界面纹丝不动。这里由会话列表轮询顺手补齐。
  ///
  /// 守卫（缺一不可）：
  /// - 本端**必须空闲**（`busyRef` 为假）：正在跑自己的回合时绝不抢占，否则会打断流式渲染。
  /// - `activeRunRef` 与目标 run 不同：同一 run 不重复订阅（重复订阅会双份渲染）。
  /// - 目标 run 确实处于活跃态：避免把已终态的历史 run 接管进来。
  ///
  /// 接管走 [`restoreRun`]——与「切到运行中会话」完全同一条路径，原因是它需要 run 的
  /// 完整对象（`user_content`/`images`/`phase`），而会话列表里的 `active_run` 只是摘要，
  /// 必须再拉一次 `/api/active-run` 与完整历史。复用同一条路径可避免第二套恢复逻辑漂移。
  function adoptRunningRunForCurrentSession(list) {
    // 切换在途：`currentIdRef` 还指着上一个会话，而它可能正有任务在跑 —— 接管下去就是把
    // 别的会话（乃至别的工作区）的运行内容写进新会话视图。等切换完成后下一轮轮询再接管。
    if (sessionSwitchRef.current) return
    if (busyRef.current) return
    const sid = currentIdRef.current
    if (!sid) return
    const row = list.find((s) => s.id === sid)
    const brief = row?.active_run
    if (!brief || (brief.status !== 'pending' && brief.status !== 'running')) return
    if (activeRunRef.current === brief.id) return
    const epoch = sessionEpochRef.current
    console.info('[session] 接管自动开始的排队任务', brief.id)
    Promise.all([
      getActiveRun(sid),
      // 只拉可见上下文：正常视图从不渲染被取代行，全量回调是 10MB 级无益负载。
      // 工具行的 `tool_args` 自带于行内，回填不依赖被取代的 assistant 行（已实测验证）。
      getMessages(sid),
    ])
      .then(([ar, page]) => {
        // await 期间用户切走/换了回合/又忙起来了 → 本结果已过期，整体丢弃
        if (sessionEpochRef.current !== epoch || currentIdRef.current !== sid) return
        if (busyRef.current || activeRunRef.current === brief.id) return
        if (!ar?.run || (ar.run.status !== 'pending' && ar.run.status !== 'running')) return
        restoreRun(row, ar.run, historyWithPending(page))
      })
      .catch(() => { /* 拉取失败：下一轮轮询会重试，不打扰用户 */ })
  }

  /// 历史页 → 消息列表：回填工具参数 + 补上「待生效补入输入」气泡。
  ///
  /// 为什么必须补：`POST /api/runs/:id/input` 只把输入写进 `run_inputs`，真正的 messages 行
  /// 要等 agent 走到轮边界才插入。这段窗口里刷新页面，历史重建拿不到任何痕迹 ——
  /// 用户刚敲进去的纠偏内容凭空消失，也看不出「是没提交成功还是还没生效」。
  ///
  /// 待生效气泡用**负 id**（后端以 `-run_inputs.id` 下发，天然不与任何真实消息 id 相撞，
  /// 避免 React key 冲突导致的 DOM 迁移闪屏），并带 `pending: true`；
  /// 它们的正文**已落库**，因此前端不做任何乐观清除——真消息落地后本条自然消失。
  function historyWithPending(page) {
    return mergePendingInputs(backfillToolArgs(page?.messages || []), page?.pendingInputs)
  }

  /// 与后端**重对齐**：回到前台 / 事件流已失效时调用。
  ///
  /// 取值来源是后端权威状态（普通 HTTP 短请求，不受后台标签页节流影响）：
  /// - 任务仍在跑且本地视图落后（streamClosed 或 seq 落后）→ 重建事件流，从事件日志补齐；
  /// - 任务已终态 → 统一收尾（复位 busy/停止按钮，刷新侧栏与 token）；
  /// - 任务已终态但本端从未建过回合（`busy=false`，例如在后台期间任务跑完了）→ 重新加载
  ///   该会话消息，把结果呈现出来。
  async function resyncFromServer() {
    if (resyncBusyRef.current) return
    // 切换在途：sid/runId 都还指向上一个会话，此刻重建流就是把旧会话的事件灌进新视图。
    if (sessionSwitchRef.current) return
    const sid = currentIdRef.current
    const runId = activeRunRef.current
    if (!sid || !runId) return
    resyncBusyRef.current = true
    const epoch = sessionEpochRef.current
    const turnNo = turnNoRef.current
    const turnId = turnRef.current.assistantId
    try {
      const latest = await getRunStatus(runId)
      // 在途期间又切了会话 / 换了回合 → 本次结果已过期，丢弃
      if (sessionEpochRef.current !== epoch || sid !== currentIdRef.current) return
      if (latest?.id !== activeRunRef.current) return
      const running = isRunActive(latest.status)
      if (running) {
        if (!busyRef.current || turnSessionIdRef.current !== sid) return   // 不接管当前视图
        // 落后判定见 connectivity.js::isViewStale —— 必须比对 seq，不能只看 streamClosed
        // （移动端掐断 TCP 时浏览器可能不触发 onerror，流会静默挂起）
        const stale = isViewStale({
          streamClosed: streamClosedRef.current !== null,
          serverSeq: latest.seq,
          localSeq: lastSeqRef.current,
        })
        if (stale) {
          subscribeActiveRun(latest.id, turnNo, turnId, sid, epoch)
          refreshSessions()
        }
        return
      }
      // 任务已终态。两种成因必须分开处理（详见 connectivity.js::classifyRunStatus）：
      // - streamKnown：本端曾订阅过这条流（对话是自己发起的）→ 服务重启会把该 run 条目从
      //   进程内存里清掉，恢复时标为 interrupted，界面停在中途 → 必须提示「该重发」；
      //   若是 done/error/cancelled，则只是本端漏收了终态事件 → 静默统一收尾即可。
      // - !streamKnown：这条 run 从未被本端订阅（另一窗口/重启前的历史）→ 不该弹任何错误，
      //   直接把结果呈现出来。
      const streamKnown = busyRef.current && turnSessionIdRef.current === sid
      switch (classifyRunStatus(latest.status, streamKnown)) {
        case 'interrupted':
          // 强调：这是**业务状态**（任务真的没做完），不是失联，不自动消失
          terminalStatusRef.current = latest.status || 'interrupted'
          handleRunEnd(turnNo, turnId, sid, epoch)
          setError(latest.error
            ? `上次任务已中断：${latest.error}`
            : '上次任务已中断（可能因进程重启或长时间无进展被回收）；可直接重新发送该消息继续')
          break
        case 'finished':
          // 本端曾订阅该流但漏收了终态事件（后台被节流/流被掐断）：本地视图可能停在
          // 打字机中途，且此刻已无从取回 done 的权威全文（finalTextRef 为空）。
          // 先按终态收尾清标记，再从 DB 重载消息，用持久化的完整正文覆盖本地残缺视图。
          // 这就是「F5 后完整」的原因——本地重建等价于一次 F5，但不必让用户手动按。
          terminalStatusRef.current = latest.status || 'done'
          handleRunEnd(turnNo, turnId, sid, epoch)
          reloadSessionMessages(sid, epoch, latest)
          break
        default:   // 'reload'：本端从未建过回合 → 重载消息呈现结果
          reloadSessionMessages(sid, epoch, latest)
          break
      }
      refreshSessions()
    } catch { /* 探测失败：下一轮心跳/前台恢复会重试，不打扰用户 */ } finally {
      resyncBusyRef.current = false
    }
  }

  /// 重新拉取某会话的消息列表（不切视图、不动草稿）：
  /// 用于「本端没订阅到任何事件，但后端已经有结果」的场景（后台期间任务跑完、另一窗口发起）。
  ///
  /// `terminalRun`（可选）：本次重载对应的终态 run（`getRunStatus` 的返回值）。
  /// 终态失败的 run 在 DB 里没有任何 assistant 行，只重建历史会让界面看上去
  /// 「只发了消息、模型没有响应」，所以要把失败原因补在末尾；非 error 状态原样返回
  /// （见 streamFinalize.js::withFailureNotice）。
  function reloadSessionMessages(sid, epoch, terminalRun) {
    if (sid !== currentIdRef.current || sessionEpochRef.current !== epoch) return
    getMessages(sid)
      .then((page) => {
        if (sid !== currentIdRef.current || sessionEpochRef.current !== epoch) return
        jumpToBottomRef.current = true   // 整体替换 → 瞬时到底
        setMessages(withFailureNotice(historyWithPending(page), terminalRun))
        getSessionTokens(sid).then((t) => {
          if (sid === currentIdRef.current) setSessionTokens(tokensFromApi(t))
        }).catch(() => {})
      })
      .catch(() => { /* 拉取失败：保留当前视图，下轮心跳重试 */ })
  }

  /// 空 token 面板（切会话/新建/删除时的复位值）。含 subagent 子段，保证结构一致。
  const emptyTokens = () => ({
    prompt_tokens_billed: 0, completion_tokens: 0, current_prompt_tokens: 0,
    cache_read_tokens: 0, cache_write_tokens: 0,
    subagent: { prompt_tokens_billed: 0, completion_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 },
  })

  /// 把 GET /api/sessions/:id/tokens 的响应映射为面板状态。
  /// 顶层三段 = 主会话（流式期间在其上累加），subagent 段单独存放（仅 DB 权威值）。
  const tokensFromApi = (t) => ({
    prompt_tokens_billed: t?.prompt_tokens_billed || 0,
    completion_tokens: t?.completion_tokens || 0,
    current_prompt_tokens: t?.current_prompt_tokens || 0,
    cache_read_tokens: t?.cache_read_tokens || 0,
    cache_write_tokens: t?.cache_write_tokens || 0,
    subagent: t?.subagent || {
      prompt_tokens_billed: 0, completion_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0,
    },
  })

  // 恢复运行中任务：user 行 + 空 assistant，后续由事件重放（seq 0 起）逐步重建工具卡/文本/usage。
  // 重放完整覆盖 run 已产生的事件（delta 中间文本、进行中工具卡等都在事件日志里），因此视图可精确还原。
  function restoreRun(s, run, history = []) {
    closeRunSub()
    const turnId = Date.now()
    const turnNo = ++turnNoRef.current
    const myEpoch = sessionEpochRef.current   // 会话代际：恢复过程中若又切走会话，过期事件不得再触碰视图
    turnSessionIdRef.current = s.id
    const initialAssistantId = `r-${turnId}-init`
    turnRef.current = { assistantId: initialAssistantId }
    turnKeySeqRef.current = 0     // 恢复运行中任务：key 序号归零（重放会重建本轮工具行）
    activeRunRef.current = run.id
    // 刷新/切回会话时按 run.mode 复原只读标记（标记的权威来源始终是后端，不是本地开关）。
    setActivePlan(run.mode === 'plan')
    lastEventAtRef.current = Date.now()
    runningToolsRef.current = 0
    finalTextRef.current = null   // 恢复运行中任务：等 done 事件重新登记权威全文
    resetTypewriter()
    resetBlocks()   // 恢复运行中任务：清掉遗留 blocks，随后由事件重放（seq 0 起）重建本轮 blocks
    replayingRunRef.current = true
    setRunPhase(run.phase === 'tool' || run.phase === 'subagent' ? run.phase : 'thinking')
    setBusy(true)
    // 先一次性显示已落库历史，再把当前运行回合的输出接在末尾。
    // 不重复插入 user：任务提交时用户消息通常已经落库。
    const hasRunUser = history.some((m) => m.role === 'user' && m.content === run.user_content)
    jumpToBottomRef.current = true   // 恢复运行中任务：整体重建视图 → 瞬时到底
    setMessages([
      ...history,
      ...(hasRunUser ? [] : [{ id: turnId, role: 'user', content: run.user_content, images: run.images }]),
      { id: initialAssistantId, role: 'assistant', content: '', streaming: true },
    ])
    runSubRef.current = subscribeRun(run.id,
      (ev) => {
        if (Number.isFinite(ev?.seq)) lastSeqRef.current = Math.max(lastSeqRef.current, ev.seq)
        return handleRunEvent(ev, turnNo, turnId, myEpoch)
      },
      () => handleRunEnd(turnNo, turnId, s.id, myEpoch),
      { since: 0, onClose: (reason) => { if (reason !== 'terminal') streamClosedRef.current = reason } })
  }

  /// 按**目标会话**的 cwd 重刷工具清单与「可用 / 未启用」标注来源。
  ///
  /// 必须显式传 `session.cwd`，不能读 `currentCwdRef`：`setCurrent(s)` 要等一次渲染，
  /// 此刻 ref 里还是上一个项目，标注就会挂错工作区（用户看到的「可用」是别的项目的白名单）。
  /// 拉不到时**撤掉标注**（`policy_source = null`）而不是保留旧标注：宁可不标注，
  /// 也不能把上一个项目的结论留在新会话里。
  function refreshToolsForSession(session, epoch) {
    getTools(session.cwd).then((r) => {
      // 切走两次以上（代际变了）时丢弃过期响应，否则上一个会话的标注会盖掉当前会话的
      if (sessionEpochRef.current !== epoch) return
      setTools([...(r.tools || []), ...(r.mcp_tools || []), ...(r.plugin_tools || [])])
      setToolsPolicySource(r.policy_source || null)
    }).catch(() => {
      if (sessionEpochRef.current === epoch) setToolsPolicySource(null)
    })
    // 模式清单：按 cwd 取值（工作区可自定义模式、也可用 `.coder/system.md` 禁用模式系统）。
    // 与工具清单同一个代际判据：过期响应必须丢弃，否则上一个工作区的模式会盖掉当前会话的。
    getModes(session.cwd).then((r) => {
      if (sessionEpochRef.current !== epoch) return
      setModes(Array.isArray(r?.modes) ? r.modes : [])
      setModesDisabled(r?.disabled_reason || null)
    }).catch(() => {
      if (sessionEpochRef.current === epoch) { setModes([]); setModesDisabled(null) }
    })
  }

  /// 会话切换时的**工作区级**展示状态复位。
  ///
  /// 这三项都在设置页「工具与能力」分区里展示，且都按 `cwd` 取值（与会话是两码事）：
  /// 工具白名单标注、项目规则（AGENTS.md + .coder/rules）、可用子代理类型。
  /// 不复位就会出现最坏形态：分区开着时切了会话 → 里写的是**上一个项目**的规则与子代理，
  /// 用户据此判断「这个项目能用什么」。置空是显式的「未知」，不是「没有」（分区文案已区分）。
  /// 它们会在进入该分区时重新拉取（见 `refreshCatalogScope`），所以这里只需置空。
  function resetWorkspaceScopedView() {
    setToolsPolicySource(null)
    setWsRules(null)
    setWsAgents(null)
    // 模式选择复位到「未选」：新会话默认全能力；若已存在会话锁定值，
    // 由 `modeSelectorState` 在渲染时以后端 DTO 为准（不在这里猜）。
    setModeSel('')
    setMention(null)
    setMentionItems([])
    // 错误条：上一个会话的业务错误（如「上次任务已中断」）不属于新会话；
    // 但**失联横幅不能清**（状态机只在首次失败时写文案，外部清掉就再也不会回来）。
    if (shouldClearSessionError({ offline: bannerMachine.isOffline() })) setError('')
  }

  async function openSession(s) {
    // 会话代际：并发切换时后到响应必须丢弃，否则旧会话内容会覆盖新会话视图
    const myEpoch = ++sessionEpochRef.current
    // 切换在途闸门：闸门内 `currentIdRef` 还指着上一个会话，所有以它为前掉的异步回调
    // （列表轮询接管运行中任务、心跳重对齐、已删除探针）必须让位。见 `sessionSwitchRef` 声明。
    sessionSwitchRef.current = true
    // 保存当前会话草稿、恢复目标会话草稿（输入框按会话隔离）
    saveDraft(current?.id)
    restoreDraft(s.id)
    setCurrent(s)
    // 工作区级展示状态（工具标注 / 项目规则 / 子代理清单）先按新会话复位，再按新工作区重拉
    resetWorkspaceScopedView()
    refreshToolsForSession(s, myEpoch)
    allFilesRef.current = null
    closeRunSub() // 切走旧会话订阅；后台任务不受影响
    resetBlocks()
    turnRef.current = { assistantId: null }
    localStorage.setItem('coder:session', s.id) // 记住当前会话：F5 后自动回来并恢复运行中任务
    // 切会话先清 token 面板，再从后端拉历史汇总（含最近一次 prompt_tokens 作为"当前上下文占用"）
    setSessionTokens(emptyTokens())
    // 切走后旧回合不再影响新会话视图；新会话自身无在途回合 → 复位 busy/反馈
    setRunPhase(null)
    setActivePlan(false)   // 切会话：只读标记属于「这一条在跑的回合」，不跟随到新会话
    setUndoInfo(null)      // 撤销入口同理：它绑定的是上一个 run，跨会话留着等于挂错目标
    setUndoNote('')
    setUndoOpen(false)
    setBusy(false)
    setQueue(EMPTY_QUEUE)   // 切会话先清空队列面板，随后按**目标会话**拉取
    setQueueEdit(null)      // 行内编辑态属于刚离开的那条条目，随队列一并收起
    refreshQueue(s.id)   // 必须显式传 s.id：此刻 currentIdRef 还是上一个会话的 id
    // 撤销入口必须能跨刷新/重开会话恢复：任务结束那一刻没盯着看的人，回来也该能撤销
    // 上一条改动（后端只挑「已结束」的最近一次改动，运行中的任务不会从这里冒出来）。
    getSessionLastChanges(s.id)
      .then((r) => {
        // 已切走会话 → 丢弃，否则会把别的会话的撤销入口挂到当前会话上（那是会真改文件的按钮）。
        if (sessionEpochRef.current !== myEpoch) return
        if (!r?.run_id || !r.undoable) return
        const sum = summarizeChanges(r.changes)
        if (!sum.undoable) return
        // 带上会话归属：渲染处据此强制「只在本会话显示」。光靠切换时清空不够 ——
        // 新建会话那条路径就漏过一次（实测：空会话里挂着上一个会话的撤销条）。
        setUndoInfo({ sessionId: s.id, runId: r.run_id, ...sum })
      })
      .catch(() => { /* 拿不到清单就不显示入口：宁缺勿骗 */ })
    try {
      // 三个独立请求并行，且历史默认包含被压缩取代的消息，保证 UI 不丢旧记录。
      // 历史只取可见上下文（被压缩取代的行不渲染）：实测 4571 行 / 10MB → 568 行 / 1MB。
      const [tokens, ar, page] = await Promise.all([
        getSessionTokens(s.id),
        getActiveRun(s.id),
        getMessages(s.id),
      ])
      // 会话代际守卫：await 期间用户已切到别的会话/新建会话 → 本响应已过期，整体丢弃（不覆盖新视图）
      if (sessionEpochRef.current !== myEpoch) return
      setSessionTokens(tokensFromApi(tokens))
      const history = historyWithPending(page)
      if (ar?.run && (ar.run.status === 'pending' || ar.run.status === 'running')) {
        restoreRun(s, ar.run, history)
      } else {
        replayingRunRef.current = false
        jumpToBottomRef.current = true   // 切换会话加载历史：整体替换 → 瞬时到底（避免 smooth 停在旧底部）
        // 终态失败的 run 在 DB 里没有任何 assistant 行 → 历史末尾补一条失败提示，
        // 否则会话看上去只是「发了消息、模型没响应」（原因见 streamFinalize.js::withFailureNotice）。
        setMessages(withFailureNotice(history, ar?.run))
        // 最近一次任务被中断：历史里不会带任何提示（事件已回收），会话看上去只是
        // 「说到一半就没了」。这里显式告知，让用户知道该重发而不是以为模型就答完了。
        if (ar?.run?.status === 'interrupted') {
          setError(`上次任务已中断：${ar.run.error || '可能因进程重启或长时间无进展被回收'}；可直接重新发送该消息继续`)
        }
      }
    } catch (e) { if (sessionEpochRef.current === myEpoch) handleErr(e) }
  }

  async function startSession(cwd) {
    if (!cwd) return
    // 新建会话：先存回旧会话草稿；新会话从空白输入区开始。
    saveDraft(current?.id)
    // 新建会话：递增会话代际使在途的旧会话响应/事件全部过期；并完整复位回合状态，
    // 否则旧回合的 blocks/子代理窗口/busy/打字机队列会泄漏到新会话视图（"新会话附加在老会话上"）
    const myEpoch = ++sessionEpochRef.current
    // 切换在途闸门：从此刻到新会话提交渲染之间，`currentIdRef` 还指着上一个会话而代际
    // 已经递增 —— 轮询/心跳若在这段窗口里动作，会把上一个会话的运行中任务接管进新会话视图。
    sessionSwitchRef.current = true
    try {
      const s = await createSession(cwd)
      setShowNew(false)
      closeRunSub()
      await refreshSessions()
      allFilesRef.current = null
      localStorage.setItem('coder:session', s.id)
      // 递增回合代际：旧回合的 SSE 回调（已入 promise 链）此后一律被 handleRunEvent 丢弃
      turnNoRef.current += 1
      turnSessionIdRef.current = null
      turnRef.current = { assistantId: null }
      activeRunRef.current = null
      cancelRequestedRef.current = false
      replayingRunRef.current = false
      runningToolsRef.current = 0
      resetTypewriter()
      resetBlocks()
      setCurrent(s); setMessages([])
      // 新会话：输入区清空（草稿隔离——不继承上一个会话的未发送内容）
      restoreDraft(s.id)
      // 工作区级展示状态（工具白名单标注 / 项目规则 / 子代理清单）按**新会话的工作区**重建：
      // 否则新会话里会留着刚离开的那个项目的「可用」结论（用户报的「新对话里有其他工作区的残留信息」）。
      resetWorkspaceScopedView()
      refreshToolsForSession(s, myEpoch)
      setBusy(false); setRunPhase(null)
      setSessionTokens(emptyTokens())
      // 撤销条 / 撤销结果说明 / 排队面板都是**会话级**的：新建会话必须复位，
      // 否则空会话里会挂着上一个会话的撤销入口（按下覆盖的是别人任务改过的文件）。
      setUndoInfo(null); setUndoNote(''); setUndoOpen(false)
      setQueue(EMPTY_QUEUE)
      setQueueEdit(null)
    } catch (e) { handleErr(e) }
  }

  async function handlePickWorkspace() {
    try {
      const r = await pickWorkspace()
      if (!r.cwd) return // 用户取消
      await startSession(r.cwd)
    } catch (e) { handleErr(e) }
  }

  async function handleNewWorkspace() {
    try {
      const r = await newWorkspace()
      if (!r.cwd) return
      await startSession(r.cwd)
    } catch (e) { handleErr(e) }
  }

  /// 彻底放弃当前会话视图：会话已经不存在时（本端删除 / 别处删除）走这一条。
  ///
  /// 两处必须共用一份：本端删除后残留的撤销条会指向一个已不存在的 run（点下去必失败），
  /// 别处删除后继续渲染则是把幽灵会话当成用户当前的工作。所以撤销状态一并清掉。
  function dropCurrentView(sessionId) {
    sessionEpochRef.current += 1 // 在途响应与旧回合事件全部作废
    // 与切会话同理：从此刻到 `current` 置空提交渲染之间，refs 还指着刚被丢弃的会话。
    sessionSwitchRef.current = true
    closeRunSub()
    delete draftsRef.current[sessionId]  // 会话没了，草稿不再有归属
    turnNoRef.current += 1               // 回合代际递增：旧回合收尾不得再触碰视图
    turnSessionIdRef.current = null
    resetTypewriter(); resetBlocks()
    setCurrent(null); setMessages([]); setBusy(false); setRunPhase(null)
    restoreDraft(null)                   // 输入区清空（当前已无会话）
    setUndoInfo(null); setUndoNote(''); setUndoOpen(false)
    setQueueEdit(null)                   // 会话没了：行内编辑态失去归属
    localStorage.removeItem('coder:session')
  }

  async function handleDelete(s, ev) {
    ev.stopPropagation()
    try {
      const isCurrent = current?.id === s.id
      if (isCurrent) {
        sessionEpochRef.current += 1 // 删除当前会话：先让在途响应作废，再发请求
        sessionSwitchRef.current = true   // 删库期间不得被轮询接管该会话的运行中任务
        closeRunSub()
      }
      await deleteSession(s.id)
      if (isCurrent) dropCurrentView(s.id)
      refreshSessions()
    } catch (e) { handleErr(e) }
  }

  /// 切换工作区置顶：乐观更新本地 pins 列表，请求失败则回滚并提示。
  /// 置顶是**工作区级**（按 cwd）：置顶的工作区即使没有任何会话也常驻侧栏。
  async function handleTogglePin(cwd, ev) {
    ev?.stopPropagation()
    const next = !pins.some((p) => samePath(p, cwd))
    pinPendingRef.current = true   // 在途期间让轮询让位，避免覆盖乐观值造成闪回
    setPins((prev) => (next ? [...prev, cwd] : prev.filter((p) => !samePath(p, cwd))))
    try {
      const r = await togglePin(cwd)
      if (Array.isArray(r?.pins)) setPins(r.pins)
    } catch (e) {
      setPins((prev) => (next ? prev.filter((p) => !samePath(p, cwd)) : [...prev, cwd]))
      handleErr(e)
    } finally {
      pinPendingRef.current = false
      refreshPins()   // 写完后对齐服务端权威置顶集合
    }
  }

  /// 工作区显示名：别名优先，无别名时用「目录名消歧」结果（同名目录自动补父目录）。
  /// 消歧集合与 map 由 render 作用域的 `wsLabelOf` 提供（见其定义处）。
  function wsDisplayName(cwd) {
    const hit = wsNames.find((a) => samePath(a.cwd, cwd))
    return hit?.name || wsLabelOf(cwd) || wsBasename(cwd)
  }

  /// 打开某工作区的重命名输入框（预填当前别名/目录名）。
  function beginRenameWs(cwd, ev) {
    ev?.stopPropagation()
    setEditingWs(cwd)
    setEditingName(wsNames.find((a) => samePath(a.cwd, cwd))?.name || wsBasename(cwd))
  }

  /// 提交重命名：空名字 = 清除别名（回落目录名）。乐观更新本地列表，失败回滚。
  /// `opts.cancel` 表示用户按 Esc 放弃修改（直接收起输入框，不提交）。
  async function commitRenameWs(cwd, opts) {
    setEditingWs(null)
    if (opts?.cancel) return
    const name = editingName.trim()
    const prev = wsNames
    const kept = prev.filter((a) => !samePath(a.cwd, cwd))
    setWsNames(name ? [...kept, { cwd, name }] : kept)
    try {
      const r = await renameWorkspace(cwd, name)
      if (Array.isArray(r?.names)) setWsNames(r.names)
    } catch (e) {
      setWsNames(prev)
      handleErr(e)
    }
  }

  // 会话重命名：与工作区别名是两套独立的东西（别名按 cwd 共享，标题属于单条会话）。
  /// 打开某会话的重命名输入框（预填当前标题）。
  ///
  /// `from` 记住**是谁发起的**：当前会话的标题同时出现在侧栏行与聊天顶栏两处，
  /// 不按发起方 gate，两处会各自渲染出一个输入框（各自 autoFocus，焦点最后落点随机）。
  function beginRenameSess(s, ev, from = 'side') {
    ev?.stopPropagation()
    setEditingSess({ id: s.id, from })
    setEditingSessName(s.title || '')
  }

  /// 提交会话重命名。`opts.cancel` = 用户按 Esc 放弃。
  ///
  /// 用**服务端回显**的 title 落库并刷新界面：归一化（折叠换行、按字符截断）发生在后端，
  /// 回显用户输入的那一份会让界面与库里不一致（看起来改成了长标题，刷新后变短）。
  async function commitRenameSess(s, opts) {
    setEditingSess(null)
    if (opts?.cancel) return
    const title = editingSessName.trim()
    // 空标题后端一律 400，未改动则无必要发请求 —— 两种情况都静默收起、保留原标题。
    if (!title || title === (s.title || '').trim()) return
    const prev = sessions
    setSessions((list) => list.map((x) => (x.id === s.id ? { ...x, title } : x)))
    try {
      const r = await renameSession(s.id, title)
      const applied = typeof r?.title === 'string' && r.title ? r.title : title
      setSessions((list) => list.map((x) => (x.id === s.id ? { ...x, title: applied } : x)))
      // 顶栏标题、桌面通知文案都读 current.title，不同步就会继续显示/通知旧名字。
      if (current?.id === s.id) setCurrent((c) => (c && c.id === s.id ? { ...c, title: applied } : c))
    } catch (e) {
      setSessions(prev)
      handleErr(e)
    }
  }

  // 事件分发（提交与恢复共用）：返回 Promise（subscribeRun 内部 promise 链保证串行处理）
  async function handleRunEvent(ev, turnNo, turnId, epoch) {
    // 会话代际守卫（第一道）：切换/新建/删除会话后，旧会话订阅的滞留在途事件一律丢弃，
    // 不得触碰 blocks / 消息列表 / token 面板 —— 这是"新开会话附加在老会话上"的直接成因之一。
    if (epoch != null && sessionEpochRef.current !== epoch) return
    // 回合代际守卫（第二道）：若期间又发起了新回合（切到别的会话发送），本回合事件不再触碰视图
    if (turnNoRef.current !== turnNo) return
    // blocks 属于当前会话视图，必须在两道守卫之后应用，否则旧会话 block 事件会污染 blocks 状态
    if (ev.type === 'done' || ev.type === 'error' || ev.type === 'cancelled') {
      // 后端把「中断」也发成 type=error，真实状态在 ev.status 里（见 terminalNotice）。
      terminalStatusRef.current = ev.type === 'done' ? 'done' : (ev.status || ev.type)
    }
    applyBlockEvent(ev)
    // delta 只进队列；新的工具调用必须等前置文字排空，保持事件与文字顺序。
    // done 不再等待打字机逐字排空：终态已经证明不会再有 delta，handleRunEnd
    // 会立即 flushTypewriter。若在这里 await drainText，长回复会让「完成」状态
    // 被人为延迟数秒（约 3 字符/16ms），表现为前端仍显示处理中。
    if (ev.type === 'tool_start') await drainText()
    if (ev.type === 'delta') {
      lastEventAtRef.current = Date.now()
      if (replayingRunRef.current) {
        // SSE 首次连接会重放已落库事件；恢复时直接更新，不让旧内容逐字播放。
        setMessages((prev) => {
          const idx = prev.findIndex((m) => m.id === turnRef.current.assistantId)
          if (idx < 0) return prev
          const copy = [...prev]
          copy[idx] = { ...copy[idx], content: `${copy[idx].content || ''}${ev.text || ''}` }
          return copy
        })
      } else {
        enqueueText(ev.text)
      }
      return
    }
    // usage 事件：本轮 LLM 调用真实用量（后端已从 provider 响应提取，不手动计算）。
    // 一轮对话可能触发多次 LLM 调用（工具回合），对每个 usage 增量累加；
    // 恢复重放时同样从 usage 累加（done 后由 handleRunEnd 以 DB 汇总统一刷新，不会重复）。
    if (ev.type === 'usage') {
      lastEventAtRef.current = Date.now()
      setSessionTokens((t) => ({
        ...t,
        prompt_tokens_billed: (t.prompt_tokens_billed || 0) + (ev.prompt_tokens_billed || 0),
        completion_tokens: (t.completion_tokens || 0) + (ev.completion_tokens || 0),
        current_prompt_tokens: ev.current_prompt_tokens || (ev.prompt_tokens || 0),
        cache_read_tokens: (t.cache_read_tokens || 0) + (ev.cache_read_tokens || 0),
        cache_write_tokens: (t.cache_write_tokens || 0) + (ev.cache_write_tokens || 0),
      }))
      return
    }
    // 会话标题自动生成完成：后端已写入 sessions.title → 刷新侧栏即时显示（不改消息视图）。
    if (ev.type === 'session_title') {
      refreshSessions()
      return
    }
    // 运行中插入的消息已并入上下文：把乐观气泡对齐到真实 message id（避免重放时重复渲染）。
    // 若本端没有同名乐观气泡（例如另一台设备插入的），直接追加一条。
    if (ev.type === 'input_inserted') {
      lastEventAtRef.current = Date.now()
      setMessages((prev) => {
        const optimistic = prev.findIndex(
          (m) => m.role === 'user' && (m.inserted || m.pending) && m.content === ev.content,
        )
        if (optimistic >= 0) {
          const copy = [...prev]
          copy[optimistic] = { ...copy[optimistic], id: ev.message_id, kind: 'input', inserted: false, mid_turn: true }
          return copy
        }
        if (prev.some((m) => m.id === ev.message_id && m.kind === 'input')) return prev
        const idx = prev.findIndex((m) => m.role === 'assistant' && m.streaming)
        const item = { id: ev.message_id, role: 'user', content: ev.content, kind: 'input',
          mid_turn: true, images: ev.images || undefined }
        if (idx < 0) return [...prev, item]
        const copy = [...prev]
        copy.splice(idx, 0, item)
        return copy
      })
      return
    }
    // 队列中的下一个任务已自动开始：由 handleRunEnd 的队列刷新覆盖（无需专用事件）
    // 压缩落地：被压缩的历史行已在 DB 标记 superseded，界面必须重新拉取，
    // 否则仍显示已被折叠掉的旧消息。合并策略：保留在飞的 streaming/running 气泡
    // （它们尚未入库，refetch 拿不到），新列表打头。
    if (ev.type === 'compacted') {
      lastEventAtRef.current = Date.now()
      const sid = turnSessionIdRef.current
      if (sid) {
        // 压缩落地后重拉：同样只取可见上下文（默认 false），被取代行不进入列表。
        getMessages(sid).then((page) => {
          if (sessionEpochRef.current !== epoch || turnNoRef.current !== turnNo) return
          jumpToBottomRef.current = true   // 压缩落地：整体重建列表 → 瞬时到底
          setMessages((prev) => {
            const inflight = prev.filter((m) => m.streaming || m.running)
            const body = historyWithPending(page)
            return inflight.length ? [...body, ...inflight] : body
          })
        }).catch(() => { /* 拉取失败：保持当前视图，下轮事件会再次触发 */ })
      }
      return
    }
    // 服务端刚注入「工作区上下文」段（kind='context' 的 user 消息）并落库：
    // 必须像 `compacted` 那样重拉列表——那一行是 agent 在本次任务开头才插进 DB 的，
    // 而消息列表是**提交任务之前**拿的快照。少了这个处理，卡片只能在用户 F5 后才出现
    // （实测：「工作区上下文」这部分 UI 从不主动出现）。
    if (ev.type === 'context_injected') {
      lastEventAtRef.current = Date.now()
      const sid = turnSessionIdRef.current
      if (sid) {
        getMessages(sid).then((page) => {
          if (sessionEpochRef.current !== epoch || turnNoRef.current !== turnNo) return
          jumpToBottomRef.current = true   // 整体重建列表 → 瞬时到底
          // 合并必须去重：refetch 回来的列表**已经**含本轮那条 user（它在 run 创建前就入库），
          // 而本地那份是乐观气泡（id 不同）→ 一律拼末尾就是把用户输入显示两遍。
          // 判据唯一实现在 `contextHistory.js`（有单测），不在此内联。
          setMessages((prev) => mergeServerHistoryWithInflight(historyWithPending(page), prev))
        }).catch(() => { /* 拉取失败：保持当前视图，任务收尾时还会重拉一次 */ })
      }
      return
    }
    // 阶段反馈（在消息更新外设置，避免 updater 副作用）
    if (ev.type === 'tool_start') {
      runningToolsRef.current += 1
      lastEventAtRef.current = Date.now()
      setRunPhase(ev.tool === 'spawn_subagent' ? 'subagent' : 'tool')
    } else if (ev.type === 'tool_result') {
      runningToolsRef.current = Math.max(0, runningToolsRef.current - 1)
      lastEventAtRef.current = Date.now()
      // 工具结束 → 回到思考；若同轮还有并行工具在跑则保持 tool
      setRunPhase(runningToolsRef.current > 0 ? 'tool' : 'thinking')
    } else if (ev.type === 'subagent_start' || ev.type === 'subagent_done') {
      lastEventAtRef.current = Date.now()
      if (ev.type === 'subagent_start' || runningToolsRef.current > 0) setRunPhase('subagent')
    }
    setMessages((prev) => {
      const copy = [...prev]
      if (ev.type === 'tool_start') {
        // 工具调用插在「当前正在流式的 assistant 气泡」前面；若该气泡已有正文，
        // 先把它「冻结」(streaming=false) 再新建一个空 assistant 放在工具之后，
        // 让 post-tool 文本自然出现在工具卡片下方（与对话流对齐，避免工具永远置顶）。
        //
        // 抽成 `turnMessages.js::beginToolRound` 的理由：这里曾有一个**下标陷阱**——
        // `splice(idx, 0, tool)` 之后 `copy[idx]` 已经是刚插入的工具行（没有 content），
        // 于是「有正文→冻结并新建」的分支恒不成立，本轮与后续每一轮的正文被连续追加进
        // 同一个气泡，表现为 `AAA 第一段BBB 第二段` 这样无分隔的长文（实测复现）。
        // DB 里本是两条独立行，刷新后反而正常——纯渲染侧缺陷，故必须有单测钉住时序。
        const keySeq = ++turnKeySeqRef.current
        const res = beginToolRound(copy, turnRef.current.assistantId, {
          turnId,
          callId: ev.call_id,
          toolName: ev.tool,
          toolArgs: JSON.stringify(ev.args),
          keySeq,
          hasStartedAt: true,
          startedAt: toolStartedAt(ev.call_id),
          // 本回合所属 run：交互式工具（ask_user_question）要拿它去 POST 回答。
          // 取 `activeRunRef`（本端正在订阅的 run），不是从事件里猜——后端也会随工具块
          // 下发同一个值（见 `messages.jsx::BlockRenderer`），两条渲染路径都有它。
          runId: activeRunRef.current,
        })
        if (!res.applied) return prev
        turnRef.current = { assistantId: res.assistantId }
        return res.messages
      } else if (ev.type === 'tool_result') {
        let ti = copy.findIndex((m) => m.role === 'tool' && m.call_id && m.call_id === ev.call_id)
        if (ti < 0) ti = copy.findIndex((m) => m.role === 'tool' && m.tool_name === ev.tool && m.tool_result === undefined)
        if (ti >= 0) copy[ti] = { ...copy[ti], tool_result: ev.result, running: false, elapsed_ms: ev.elapsed_ms }
      } else if (ev.type === 'error') {
        // 必须走 appendAssistantNotice（内部退化为末条 assistant 气泡）而不是裸 findIndex：
        // 本 updater 与紧随其后的 handleRunEnd 在同一批 microtask 入队，React 渲染时
        // turnRef.current 已被清成 null → 裸 findIndex 返回 -1，失败原因被静默丢弃。
        // 实测就是「上游 400 时界面毫无反应」（原因见 streamFinalize.js::appendAssistantNotice）。
        return appendAssistantNotice(copy, turnRef.current.assistantId, `[${terminalNotice(ev)}]`)
      } else if (ev.type === 'cancelled') {
        return appendAssistantNotice(copy, turnRef.current.assistantId, '[已取消]')
      } else if (ev.type === 'done') {
        // done 事件携带本轮**权威全文**（后端 run_exec 返回值）。这里只登记，不写消息：
        // 真正落地由 handleRunEnd 的收尾统一完成（同一处写入 + 清 streaming 标记），
        // 避免「done 命中不到指针就静默丢全文」。
        if (typeof ev.text === 'string' && ev.text.length > 0) finalTextRef.current = ev.text
      }
      return copy
    })
  }

  // 终态事件的展示文案：把「中断」与普通「错误」区分开。
  //
  // 后端在 run 终态且事件日志已被回收时，会合成一条 terminal 事件（刷新/切会话/重连后
  // 只能靠它收尾）。其中 `status === 'interrupted'` 表示任务被中断（进程重启后清理
  // 僵尸 run），与「模型报错」是两回事——若都渲染成 [错误]，用户就无法判断
  // 该重发还是该改配置。未知 status 保留旧行为（[错误]）以免改变既有语义。
  function terminalNotice(ev) {
    if (ev.status === 'interrupted') return `已中断：${ev.message || '任务已中断'}`
    return `错误：${ev.message || '任务已结束'}`
  }

  // 回合收尾（终态事件后触发）：代际守卫 + 复位视图 + 以 DB 权威汇总刷新 token 面板 + 刷新侧栏
  function handleRunEnd(turnNo, turnId, sid, epoch) {
    // 会话代际守卫：已切到别的会话/新建会话 → 本回合的收尾清理绝不可触碰共享状态。
    // （stopTypewriter 会提前抬断新会话正在进行的流式输出，setBusy(false) 会误灭新会话的"停止"按钮）
    if (epoch != null && sessionEpochRef.current !== epoch) return
    replayingRunRef.current = false
    const isLastTurn = turnNoRef.current === turnNo
    const wasCurrentSession = turnSessionIdRef.current === sid
    // done/error/cancelled 是事件流终点：先立即提交打字机剩余文本，再复位执行状态。
    // 不要调用 stopTypewriter 丢弃队列，也不要让它按逐字速度继续拖延收尾。
    flushTypewriter()
    runningToolsRef.current = 0
    if (isLastTurn) turnSessionIdRef.current = null
    if (isLastTurn && wasCurrentSession) {
      // 本回合仍是当前会话 → 复位视图并以后端 DB 权威汇总刷新 token 面板
      setRunPhase(null)
      setBusy(false)
      const assistantId = turnRef.current.assistantId
      turnRef.current = { assistantId: null }
      // 快照入口要在 activeRunRef 被清空**之前**取走 run id：终态之后才谈得上撤销，
      // 而这里是全流程里唯一同时知道「哪条 run 刚结束」与「视图属于哪个会话」的地方。
      const endedStatus = terminalStatusRef.current
      terminalStatusRef.current = null
      // 判据是 isForeground（没在看）而不是 isPageHidden（会被节流）：
      // 用户在另一个窗口操作时确实没看到我们，但页面并没有被节流，两件事不能混。
      if (shouldCountUnseen({ foreground: isForeground(), ended: true })) {
        setUnseen((n) => n + 1)
        if (canNotify({ enabled: desktopNotify, permission: notifyPerm })) {
          try {
            new Notification('Coder', {
              body: notificationBody({ status: endedStatus, detail: current?.title }),
              tag: 'coder-run-end',
            })
          } catch {
            /* 无 ServiceWorker/权限被回收时抛错：标题徽标已经计上了，不再打扰 */
          }
        }
      }
      const endedRunId = activeRunRef.current
      activeRunRef.current = null
      setUndoInfo(null)
      setUndoOpen(false)   // 新的 run：清单回到收起状态
      if (endedRunId) {
        getRunChanges(endedRunId)
          .then((r) => {
            // 拉回来时可能已切走会话 / 又开了一轮 → 丢弃，否则会把上一条任务的撤销
            // 入口错挂到当前会话上（那是会真的改文件的按钮，不能挂错）。
            if (sessionEpochRef.current !== epoch || activeRunRef.current) return
            if (!r?.undoable) return
            const sum = summarizeChanges(r.changes)
            // 后端与本地判据必须一致才显示（不一致说明数据形状超出预期，宁可少给入口）。
            if (!sum.undoable) return
            setUndoInfo({ sessionId: sid, runId: endedRunId, ...sum })
          })
          .catch(() => { /* 没有快照信息就不显示入口 */ })
      }
      cancelRequestedRef.current = false
      // 终态收尾会触发一次整体消息更新；必须瞬时回到底部，不能启动 smooth 动画。
      // 否则布局在最后一次渲染后变化时，平滑动画可能被打断并停在上一段位置。
      jumpToBottomRef.current = true
      // 终态收尾：把目标 assistant 气泡收敛到权威全文并清全部运行标记。
      //
      // 为什么集中在这一处：内容写入必须**确定性**发生，不能依赖 done 分支当时
      // `findIndex` 是否命中指针（指针失效 → 静默丢弃全文 → 输出展示不全，F5 才恢复）。
      // 目标下标用 `findAssistantTargetIndex`（指针命中 → 兜底末条 assistant），
      // 内容用 `finalizeAssistantContent`（权威全文优先，缺失时回退 已渲染+队列剩余）。
      // 注意 flushTypewriter 的 setMessages 已在本函数**之前**入队，React 会先应用它，
      // 故此处 updater 里读到的 `content` 已含队尾文本，作为无权威全文时的兜底值。
      const authText = finalTextRef.current
      finalTextRef.current = null
      // 必须在 authText 清空**之前**取判据：清空后就无从区分“本端收到过权威全文”与
      // “从未收到”（两者都是 null）。见 streamFinalize.js::needsAuthoritativeReload。
      const shouldReloadAfterEnd = needsAuthoritativeReload(endedStatus, authText)
      setMessages((prev) => {
        const idx = findAssistantTargetIndex(prev, assistantId)
        const merged = idx >= 0
          ? finalizeAssistantContent(prev[idx].content, '', authText)
          : null
        return applyFinalize(prev, idx, merged)
      })
      // 终态却是 done、但本端没拿到权威全文 ⇒ 答案只存在 DB 里（典型：
      // “跑到一半断流，重连时 run 已终态”，此时的终态帧是 outcome 摘要，不带 text）。
      // 不回拉的话最终答复永不显示，用户看到的就是“叙述停在一半、像没做完”——
      // 而这恰恰是不可接受的“F5 才能看到结果”。
      // 注意：本函数的 flushTypewriter/setMessages 已在前几步入队，React 会先把它们
      // 应用完再跑本次重拉的回调，所以重拉结果不会把已渲染内容又盖回残缺版本。
      if (shouldReloadAfterEnd) reloadSessionMessages(sid, epoch, null)
      refreshSessions()
      // 回合结束 → 队列可能已被后端自动推进（下一个任务开始 / 剩余数变化），刷新队列面板。
      // 显式传 sid：不读此刻可能已被切走的 currentIdRef。
      refreshQueue(sid)
      if (sid) {
        // 回合结束 → 重新拉取权威汇总（含子代理子会话消耗，流式期间不可见）
        getSessionTokens(sid).then((t) => {
          setSessionTokens(tokensFromApi(t))
        }).catch(() => {})
      }
    } else if (isLastTurn) {
      // 回合结束但用户已切到别的会话：只刷新侧栏，不触碰新会话视图
      finalTextRef.current = null
      refreshSessions()
    }
  }

  /// 组装待发送内容：正文 + 文本附件的 `@路径` 引用（发送/插入/排队三处共用）。
  /// 抽成公共 helper 而非各写一遍——三处的 @引用 拼接规则必须逐字一致
  /// （否则插入的消息与普通消息的 agent 侧 @文件 展开行为不一致）。
  function composeContent() {
    const pasteRefs = pastes.map((p) => `@${p.path}`).join(' ')
    const baseContent = input.trim()
    const content = baseContent || (pasteRefs ? '请阅读以下附件' : '')
    return {
      contentWithRefs: pasteRefs ? `${content}\n${pasteRefs}` : content,
      images: images.map(({ mime, data }) => ({ mime, data })),
    }
  }

  /// 输入区是否有内容（含图片与文本附件）——决定「发送/插入/排队」是否可用。
  const hasInput = !!input.trim() || images.length > 0 || pastes.length > 0

  async function handleSend() {
    if (!current || !hasInput || busy) return
    const command = input.trim()
    cancelRequestedRef.current = false
    replayingRunRef.current = false
    const { contentWithRefs, images: pendingImages } = composeContent()
    setInput(''); setImages([]); setPastes([]); setBusy(true); setError(''); setMention(null)
    // 同步清空当前会话草稿（发送后输入区状态即草稿状态，避免切走再回来又冒出已发送内容）
    if (current.id) delete draftsRef.current[current.id]
    lastEventAtRef.current = Date.now()
    runningToolsRef.current = 0
    resetBlocks()   // 新回合：清掉上一回合遗留的 UI blocks，避免旧输出被重复渲染并挤占当前视图
    const turnId = Date.now()
    const turnNo = ++turnNoRef.current
    const myEpoch = sessionEpochRef.current   // 会话代际：提交期间切走会话即丢弃后续事件
    turnSessionIdRef.current = current.id
    const initialAssistantId = `a-${turnId}-init`
    turnRef.current = { assistantId: initialAssistantId }
    finalTextRef.current = null   // 新回合：清掉上一轮遗留的权威全文，避免误用
    turnKeySeqRef.current = 0     // 新回合：key 序号归零（本回合内唯一即可）
    setRunPhase('thinking')
    // 标记先按开关点亮，run 到手后用 `run.mode` 校正（权威来源始终是后端）。
    setActivePlan(planMode)
    setUndoInfo(null)
    setUndoNote('')
    setUndoOpen(false)
    // 压缩反馈同理：上一轮的「已折叠 N 条」挂在新任务头上会误导，
    // 预览估算值也不再代表现在（刚被这条新输入撑大）。保留 owner，清其余。
    setCompact((st) => compactResetForTurn(st))
    resetTypewriter()
    setMessages((m) => [...m,
      { id: turnId, role: 'user', content: contentWithRefs, images: JSON.stringify(pendingImages.map(({ mime, data }) => ({ mime, data }))) },
      { id: initialAssistantId, role: 'assistant', content: '', streaming: true },
    ])
    // 提交任务：后端立即返回 run（后台执行，与前端连接解耦——刷新/切走均不影响）
    let run
    try {
      run = await startChat(current.id, contentWithRefs, pendingImages, modePayloadValue)
    } catch (e) {
      // 会话正忙（409）：不丢用户输入——自动改为**排队**（当前任务完成后自动执行）。
      // 这正是「依次提交多个任务」的主路径：用户在任务跑着时按 Enter，任务自然接在后面。
      const msg = String(e.message || e)
      if (msg.includes('已有任务在运行')) {
        try {
          await queueChat(current.id, contentWithRefs, pendingImages, modePayloadValue)
          setRunPhase(null); setBusy(true)   // 本会话仍在跑（当前任务），只是新增了一条排队任务
          turnRef.current = { assistantId: null }
          // 乐观气泡撤下（排队的任务尚未开始，开始时会由 SSE/恢复流程重建）；
          // 反馈由下方队列面板给出（条目立刻出现），不再另设提示条。
          setMessages((m) => m.filter((x) => x.id !== turnId && x.id !== initialAssistantId))
          refreshQueue(current.id)   // 这条队列属于本回合提交进去的那个会话
          return
        } catch (e2) {
          handleErr(e2)
        }
      } else {
        // 会话正忙以外的失败：可能是后端不可达（重启窗口）也可能是真错误，交给统一入口区分。
        // 注意：失联时用户输入已从输入框清空，下面会把内容回填回去，避免白打一行字。
        handleErr(e)
      }
      setRunPhase(null); setBusy(false)
      turnRef.current = { assistantId: null }
      setMessages((m) => m.map((x) => ({ ...x, streaming: false })))
      if (!current.id) return
      // 提交未成功 → 把内容交回输入框（草稿也要回填，否则切走再回来内容就没了）
      setInput((prev) => (prev ? prev : contentWithRefs))
      setImages(pendingImages)
      draftsRef.current[current.id] = { input: contentWithRefs, images: pendingImages, pastes: [] }
      return
    }
    // 提交期间用户已切走会话/新建会话：任务仍然后台执行（与连接解耦），但不再订阅，
    // 避免旧会话事件污染新会话视图；回来时会由 openSession 的 active-run 分支恢复订阅。
    if (sessionEpochRef.current !== myEpoch) { refreshSessions(); return }
    activeRunRef.current = run.id
    // run.mode 是**后端**认定的模式（400 已在 `startChat` 的 catch 里走统一错误路径）。
    // 用它而不是 `planMode` 来点亮标记：开关只代表「我提交了什么」，标记要代表「正在跑什么」。
    setActivePlan(run.mode === 'plan')
    const sid = current.id
    // 停止按钮可能在 POST /api/chat 返回前被点击；run id 到手后补发取消，避免竞态漏取消。
    if (cancelRequestedRef.current) {
      cancelRun(run.id).catch(() => {})
    }
    // 订阅事件流：EventSource 自动重连 + Last-Event-ID 断点续传。
    // since=0：本次订阅从事件日志起点重放，保证「本端从未消费过这条流」时视图完整。
    subscribeActiveRun(run.id, turnNo, turnId, sid, myEpoch)
    // 任务已创建（后端 run 落库为 pending）→ 立即刷新侧栏，「运行中」标记同步出现，
    // 不必等到首个 SSE 事件或回合结束（这是标记「不即时」的直接成因之一）。
    refreshSessions()
  }

  // 撤销上一条已结束任务的文件改动。`onlyUnchanged` = 只撤「此后没被人改过」的那些。
  //
  // 必须二次确认：这是**覆盖用户磁盘**的动作，而且撤销不了人工改动——
  // 任务结束后用户自己又编辑过同一个文件时，点撤销会把他的修改冲掉。
  // 这句话必须写在确认框里，而不是等用户发现。
  //
  // 为什么要有子集入口：光说「N 个文件又被改过，撤销会吃掉那些改动」而没有出路，
  // 用户就只能在「全撤（连带吃掉手工编辑）」和「什么都不撤」之间二选一。
  async function handleUndoChanges(onlyUnchanged = false) {
    if (!undoInfo) return
    const { runId, mirrored, unmirrored, files, drifted, unchanged } = undoInfo
    // 只认 `willChange` 明确的行：判不了（null）的既不撤也不留作「安全」，
    // 后果不明时不给一个看起来像安全出口的按钮。
    const { ok: pick, keep } = splitByDrift(files)
    const extra = unmirrored ? `；另有 ${unmirrored} 处当初未镜像（超限或失败），撤销对它们无效` : ''
    const listed = files.slice(0, 8).map((f) => f.name).join('、') + (files.length > 8 ? '…' : '')
    // 警告要具体到「哪几个文件真的会被覆盖」。原来一律写「你手工改过的内容也会被覆盖」，
    // 可当所有文件都与镜像一致时，撤销其实什么都不会改动 —— 虚假警告会让用户不相信真警告。
    const risk = onlyUnchanged
      ? `只撤销与任务开始前一致的文件，${drifted} 个此后被人改过的文件原样保留，且这一步无法再撤销。`
      : (drifted > 0
        ? `注意：其中 ${drifted} 个文件在任务之后又被改过，撤销会覆盖掉那些改动，且这一步无法再撤销。`
        : (unchanged === mirrored && mirrored > 0
          ? '这些文件当前内容与任务开始前一致，撤销不会改动任何内容。'
          : '注意：任务结束后你手工改过的内容也会被覆盖，且这一步无法再撤销。'))
    const head = onlyUnchanged
      ? `只撤销上一条任务里 ${unchanged} 个未被改过的文件？\n`
      : `撤销上一条任务对 ${mirrored} 个文件的改动？（${listed}）\n`
    if (!window.confirm(head + `文件会回到任务开始前的样子${extra}。\n` + risk)) return
    setUndoInfo(null)
    try {
      const r = await undoRun(runId, onlyUnchanged ? pick : undefined)
      const rows = r.results || []
      const n = (k) => rows.filter((x) => x.status === k).length
      const parts = []
      if (n('restored')) parts.push(`恢复 ${n('restored')} 个文件`)
      if (n('deleted')) parts.push(`删除 ${n('deleted')} 个新建文件`)
      if (n('untouched')) parts.push(`${n('untouched')} 处未镜像、无法撤销`)
      if (n('errored')) parts.push(`${n('errored')} 处恢复失败`)
      // 后端回显作用范围，界面照着说 —— 不从条数反推「到底撤了全部还是只撤了一部分」。
      const keptNote = r.scope === 'selected' && keep.length
        ? `（${keep.length} 个此后被改过的文件未撤销）`
        : ''
      setUndoNote(parts.length ? `已撤销：${parts.join('、')}${keptNote}` : '本次任务没有可撤销的改动')
      const failed = rows.filter((x) => x.status === 'errored')
      if (failed.length) setError(`撤销未全部完成：${failed[0].error || ''}（点击关闭）`)
    } catch (e) {
      setError(`撤销失败：${String(e.message || e)}`)
    }
  }

  // 进入/切换会话时拉一次压缩预览（估算占用、是否已到自动阈值）。
  //
  // 它是**可选信息**：拉不到就只是按钮提示少一行，绝不能因此把按钮藏掉或禁用
  // （用户照样能压）。所以失败静默、不 setError——那会把一个装饰性失败说成故障。
  // 归属由 `compactPreviewSet` 判：正在跑压缩动作且预览不属于那个会话时丢弃。
  useEffect(() => {
    const sid = current?.id
    if (!sid) return
    let alive = true
    getCompactPreview(sid)
      .then((p) => { if (alive) setCompact((st) => compactPreviewSet(st, sid, p)) })
      .catch(() => { /* 预览失败：保持无预览状态，按钮仍可点 */ })
    return () => { alive = false }
  }, [current?.id])

  /// 手动压缩当前会话的上下文（`POST /api/sessions/:id/compact`）。
  ///
  /// 与自动压缩同一条后端链路（摘要 + 落库共用 `agent::compaction`），所以这里只负责
  /// 「什么时候允许按」与「按完说什么话」——判据与文案都在 `compactContext.js`（有单测）。
  ///
  /// 三条硬要求：
  /// - **连点不发第二个请求**：后端是同步的（要等一次摘要 LLM 调用），并发两次会白烧
  ///   一轮 token 并多出一条检查点。`compactBegin` 在 running 时原样返回即为此。
  /// - **归属核对**：`owner` 记下发起方会话，切走会话后回来的结果整个丢弃——
  ///   否则会把「上一个会话折叠了 37 条」显示在当前会话上。
  /// - **成功也要重拉列表**：被折叠的行不再可见、多出一条检查点卡，
  ///   不重拉界面就会继续显示已被取代的历史（与 `compacted` 事件同理）。
  async function handleCompact() {
    const sid = current?.id
    if (!sid) return
    setCompact((st) => compactBegin(st, sid))
    try {
      const r = await compactSession(sid)
      setCompact((st) => compactSettled(st, sid, r))
      // 只有真的写了检查点才需要重拉（未压缩时库里没动，重拉是白请求）
      if (r?.compacted) reloadSessionMessages(sid, sessionEpochRef.current, null)
    } catch (e) {
      setCompact((st) => compactRejected(st, sid, e?.message || e))
    }
  }

  async function handleStop() {
    // 先记录意图，再发送协作式取消；覆盖 POST /api/chat 尚未返回的竞态窗口。
    cancelRequestedRef.current = true
    const sid = current.id || turnSessionIdRef.current
    let runId = activeRunRef.current
    // 兜底解析：`activeRunRef` 为空（openSession 恢复窗口 / 409 排队分支 / run 已被清理）
    // 时不能静默什么都不做——那正是「点了停止没反应」的成因之一。改向后端要权威 run id。
    if (!runId && sid) {
      try {
        const ar = await getActiveRun(sid)
        const st = ar?.run?.status
        if (ar?.run && (st === 'pending' || st === 'running')) {
          runId = ar.run.id
          activeRunRef.current = runId
        }
      } catch { /* 后端不可达：下面的分支统一提示 */ }
    }
    if (!runId) {
      // 后端确认没有活跃 run：本端 busy 是陈旧状态 → 立刻按终态收尾，并如实告知。
      handleRunEnd(turnNoRef.current, Date.now(), sid, sessionEpochRef.current)
      setError('当前没有正在运行的任务（状态已刷新）')
      return
    }
    try {
      await cancelRun(runId)
      setError('已发送停止请求，正在终止任务…')
    } catch (e) {
      // 取消请求失败：不得乐观复位（否则用户以为停了、实际还在跑）。如实报错并保留停止按钮。
      cancelRequestedRef.current = false
      setError(`停止请求发送失败：${String(e.message || e)}`)
      return
    }
    setBusy(false) // 协作式取消已送达；最终由 handleRunEnd 确认
  }

  /// 运行中插入消息（任务纠偏/补充）：把输入并入当前任务，不打断正在生成的一轮。
  /// 服务端在「一轮 LLM 请求完成后的边界」注入，因此本轮输出仍会完整呈现，
  /// 新消息从下一轮起出现在上下文里。
  ///
  /// `insertAnchor` 记录**插入那一刻已产生的 block 数**：实时渲染时这条消息被钉在
  /// 第 anchor 个 block 之后（见渲染分支），此后本轮新产生的 block 接在它**下面** ——
  /// 于是它像一条普通历史消息一样落位在对话流中，而不是随 blocks 增长一直漂在底部。
  async function handleInsert() {
    if (!current || !hasInput || !busy) return
    const runId = activeRunRef.current
    if (!runId) return
    const { contentWithRefs, images: pendingImages } = composeContent()
    const localId = `i-${Date.now()}`
    // 乐观插入：立刻在对话流里显示这条消息（marked inserted），SSE 的 input_inserted
    // 事件到达后替换为真实 message id，避免重放时重复渲染两条。
    // `mid_turn` 标记它属于本轮之后：真实历史里排在 blocks 之后，不被当成「本轮输入」。
    const anchor = blocks.length
    setMessages((m) => [...m, {
      id: localId, role: 'user', content: contentWithRefs, inserted: true, mid_turn: true,
      insertAnchor: anchor,
      images: pendingImages.length ? JSON.stringify(pendingImages) : undefined,
    }])
    setInput(''); setImages([]); setPastes([]); setMention(null); setError('')
    if (current.id) delete draftsRef.current[current.id]
    jumpToBottomRef.current = true
    try {
      const input = await insertRunInput(runId, contentWithRefs, pendingImages)
      setMessages((m) => m.map((x) => (x.id === localId ? {
        ...x, id: input.message_id || localId, kind: 'input',
      } : x)))
    } catch (e) {
      // 失败（如任务刚结束 → 409）：撤回乐观气泡并提示改用普通发送
      setMessages((m) => m.filter((x) => x.id !== localId))
      setInput(contentWithRefs)
      setError(`${String(e.message || e)}（任务可能已结束，请用发送按钮提交）`)
    }
  }

  /// 排队提交任务：当前任务完成后自动执行（FIFO）。用于「依次提交多个任务」。
  async function handleQueue() {
    if (!current || !hasInput) return
    const { contentWithRefs, images: pendingImages } = composeContent()
    setInput(''); setImages([]); setPastes([]); setMention(null); setError('')
    if (current.id) delete draftsRef.current[current.id]
    try {
      await queueChat(current.id, contentWithRefs, pendingImages, modePayloadValue)
      refreshQueue(current.id)
    } catch (e) {
      setInput(contentWithRefs)
      handleErr(e)
    }
  }

  /// 撤销一条排队中的任务。
  async function handleUnqueue(queueId) {
    if (!current) return
    try {
      await removeQueuedChat(current.id, queueId)
      refreshQueue(current.id)
    } catch (e) {
      handleErr(e)
    }
  }

  /// 打开待执行条目的**行内编辑**（预填当前正文）。
  ///
  /// 只改正文：图片与只读标记由后端原样保留（见 `api.js::updateQueuedChat`），
  /// 所以这里既不高亮、也不触碰那两项 —— 编辑正文不该顺带改变权限语义。
  function beginQueueEdit(q) {
    setQueueEdit({ id: q.id, text: q.content })
  }

  /// 提交行内编辑：写回服务端后按**该会话**重拉队列。
  ///
  /// 不做乐观本地改写：编辑期间后端完全可能把这条出队开始执行（前一条任务刚结束），
  /// 本地数组此刻已不是事实。重拉回来的那一份才是权威 —— 条目如果已经开跑，
  /// 它会从队列里消失，界面自然就说清了「改不上了」。
  async function saveQueueEdit() {
    const edit = queueEdit
    if (!current || !edit) return
    const text = edit.text.trim()
    // 空正文没有意义（后端也会 400）：保持编辑态，等用户继续输入或按 Esc 取消。
    if (!text) return
    setQueueEdit(null)
    try {
      await updateQueuedChat(current.id, edit.id, text)
      refreshQueue(current.id)
    } catch (e) {
      // 最常见的原因是这条已经被出队开始执行（404）。如实报错并刷新队列；
      // 保留编辑态：条目若还在（例如只是网络抖动），用户敲的内容不丢。
      setQueueEdit(edit)
      refreshQueue(current.id)
      handleErr(e)
    }
  }

  /// 拉取排队任务列表。
  ///
  /// `sid` **必须由调用方显式传入目标会话**（缺省才回落 `currentIdRef`）：
  /// - 切会话路径下 `currentIdRef` 还没跟上（`setCurrent` 要等一次渲染），读它拿到的是
  ///   **上一个**会话的 id → 拉回旧会话的队列并渲染在当前会话上（跨会话显示）；
  /// - 首次加载（F5 恢复会话）时它甚至是 `null` → `refreshQueue` 直接早退，
  ///   队列**从来没被拉过**，于是「待执行」提示条在刷新后消失（而队列其实还在）。
  /// 与 `getTools(s.cwd)` / `getSessionLastChanges(s.id)` 同一个理由：切换路径上必须显式传目标。
  async function refreshQueue(sid) {
    const target = sid || currentIdRef.current
    if (!target) { setQueue(EMPTY_QUEUE); return }
    const myEpoch = sessionEpochRef.current
    try {
      const r = await getQueue(target)
      // 会话代际守卫：await 期间又切走了就丢弃（否则旧响应会盖到新会话上）
      if (sessionEpochRef.current !== myEpoch) return
      setQueue(queueFor(target, r.queue))
    } catch { /* 忽略：队列面板非关键路径 */ }
  }

  async function openSettings() {
    // 带上当前工作区：后端才能列出该工作区的**自定义**子代理类型供绑定模型
    //（自定义类型定义在 `<工作区>/.coder/agents/*.md`，不带 cwd 就看不到它们）。
    try {
      const s = await getSettings(currentCwdRef.current || '')
      setSettings(s)
      setSettingsSaved(s)
      syncSubDraft(s)
    } catch (e) {
      // 读失败时**没有基线**（置 null）：页面会如实说明「无法判断是否有未保存的改动」，
      // 而不是拿一个不知来自哪个工作区的旧基线去下结论。
      setSettingsSaved(null)
      handleErr(e)
    }
    setExpandedModels({}) // 重置模型卡展开状态（回落到默认折叠）
    setSettingsQuery('') // 清空上次的搜索词（带过来会让人以为设置项少了）
    setLeaveConfirm(false) // 上次留下的确认条不得带进这一次
    clearSaveNote()
    setShowSettings(true)
  }

  /// 「工具与能力」分区要显示的三项都是**工作区级**数据，都按当前会话的 cwd 取值：
  /// 工具清单（含逐条的可用标注）、项目规则（AGENTS.md + .coder/rules/）、可用子代理类型。
  ///
  /// 进入该分区时重拉一次：`tools.json` 与规则文件都是用户可以手改的，沿用上一次的读数会把手改
  /// 后的真实状态显示成界面里那几条。标注错项目比不标注更容易误导 —— 它与同一屏上
  /// 「项目工具开关」的结论必须同源。
  function refreshCatalogScope() {
    refreshTools()
    if (current?.cwd) {
      getRules(current.cwd).then((r) => setWsRules(r.rules || [])).catch(() => setWsRules(null))
    } else {
      setWsRules(null)
    }
    if (current?.id) {
      getAgents(current.id).then((r) => setWsAgents(r.agents || [])).catch(() => setWsAgents(null))
    } else {
      setWsAgents(null)
    }
  }

  /// 后端设置的**已保存值** → 用途草稿。
  ///
  /// 每次拉到设置后都调一次：草稿是「用户正在编辑但还没保存」的意图，
  /// 而重拉意味着服务端状态才是基线（如轮换口令、在别处改了配置）。
  /// 只在**拉取时**重置，不放 `useEffect` 跟着 `settings` 变——那会让用户的下拉选择被自己的编辑冲掉。
  function syncSubDraft(s) {
    setSubDraft(draftFromSettings(s))
  }

  /// 保存成功后的短暂回执（2.5s 后自行消失）。重设前先清掉上一个定时器：连点保存
  /// 不得留下多个定时器叠加（它们会互相踩"何时收起回执"）。
  function flashSavedNote() {
    if (saveNoteTimerRef.current) clearTimeout(saveNoteTimerRef.current)
    setSaveNote(true)
    saveNoteTimerRef.current = setTimeout(() => {
      saveNoteTimerRef.current = null
      setSaveNote(false)
    }, 2500)
  }

  /// 收起回执并取消它的定时器（关闭 / 放弃改动 / 重开设置页时都要走到，
  /// 否则会留下一个空转到超时的定时任务）。
  function clearSaveNote() {
    if (saveNoteTimerRef.current) {
      clearTimeout(saveNoteTimerRef.current)
      saveNoteTimerRef.current = null
    }
    setSaveNote(false)
  }

  /// 放弃未保存的改动：草稿回到基线（打开设置页时 / 上次保存成功后从服务端读到的值）。
  ///
  /// 用「放弃改动」而不是「取消」：后者同时可以指「关掉页面」和「丢掉编辑」，
  /// 而两者后果完全不同（一个只是离开，另一个丢掉输入）——一个按钮只能有一个含义。
  function discardDrafts() {
    if (!settingsSaved) return
    setSettings(settingsSaved)
    syncSubDraft(settingsSaved)
    clearSaveNote()
    setLeaveConfirm(false)
  }

  /// 真正关闭设置页：**同时把草稿恢复到基线**。
  ///
  /// 旧实现只 `setShowSettings(false)`，草稿留在 state 里：聊天界面会拿这份没保存的
  /// `llm_active` / `llm_models` 当已保存值用（模型标签、上下文窗口都跟着变），直到下次
  /// 打开设置页才被服务端值悄悄冲掉——界面显示了一个「其实没保存」的配置。
  function closeSettings() {
    setShowSettings(false)
    setLeaveConfirm(false)
    clearSaveNote()
    if (settingsSaved) {
      setSettings(settingsSaved)
      syncSubDraft(settingsSaved)
    }
  }

  /// 「返回应用」：有未保存改动时先问一句，不静默丢弃（离开就失去这些编辑）。
  function requestCloseSettings() {
    if (draftsDirty) { setLeaveConfirm(true); return }
    closeSettings()
  }

  /// 保存：写完**留在页面上**（不关页）。
  ///
  /// 关页的旧行为让「保存成功」只能靠「页面关了」来推断，而保存失败与保存成功看起来
  /// 完全一样（都关不了页就看不到），因此现在明确不改页：脏→净的转变就在保存条上发生。
  async function saveSettings() {
    if (!draftsDirty || settingsBusy) return
    // 保存前后的草稿快照：await 期间用户可能又改了东西，回来时只覆盖**没被再改过**的
    // 那些字段（引用比较即「期间无人编辑」）——否则会把他等待期间敲进去的内容一并抹掉。
    const draftAtSave = settings
    const subAtSave = subDraft
    setSettingsBusy(true)
    try {
      // lan_token 是服务端凭据，只读展示用，不回传（PUT 里没有这个字段）。
      // `model_purposes` / `model_references` / `thinking` 是后端下发的**只读派生视图**，
      // 回传会让 PUT 多出一批无意义字段（且它们的语义是“算出来的”，不是“存起来的”）。
      const { lan_token, model_purposes, model_references, thinking, ...rest } = settings
      // 用途绑定改名了两个字段（`llm_active` 沿用、子代理模型是新字段），一并写回。
      const bindings = bindingsPayload(subDraft)
      // 思考两字段也从模型卡草稿写回（缺字段会让后端按默认处理 = 静默重置用户的配置）。
      // 注意这里用 `Object.assign` 而不是对象展开：静态检查把 `...thinkingPayload(m)` 里的
      // 展开号当成成员访问，会误报「导入了没用」——用显式变量还顺带可读性好一点。
      const modelsWithThinking = (rest.llm_models || []).map((m) =>
        Object.assign({}, m, thinkingPayload(m)),
      )
      await putSettings({
        ...rest,
        ...bindings,
        // `llm_active` 必须跟用途草稿走（用户可能只在用途区改了下拉，模型卡里没动任何东西）。
        llm_active: bindings.llm_active,
        llm_models: modelsWithThinking,
      })
      // 保存后**重读**服务端当新基线：后端会归一化（思考声明、模型字段），而用途绑定、
      // 引用计数这些派生视图也是它算出来的。拿自己的 payload 当基线会让界面上的
      // 「已保存」与服务的真实状态产生偏差，而这个偏差自己不会消失。
      const s = await getSettings(currentCwdRef.current || '')
      setSettingsSaved(s)
      setSettings((cur) => (cur === draftAtSave ? s : cur))
      setSubDraft((cur) => (cur === subAtSave ? draftFromSettings(s) : cur))
      flashSavedNote()
    } catch (e) { handleErr(e) } finally { setSettingsBusy(false) }
  }

  /// 重新生成长期访问口令。成功后立即把新值写回本地 settings —— 旧口令此刻在服务端
  /// 已失效，界面上若还留着旧值，用户会拿一个作废的口令去配设备。
  /// 响应里没有可用口令时**保留原值**并报错（`tokenFromRotateResponse` 负责抛）。
  async function rotateLanTokenAndShow() {
    const next = tokenFromRotateResponse(await rotateLanToken())
    setSettings((s) => ({ ...s, lan_token: next }))
  }

  // 侧边栏数据（Qoder 式分组：置顶 / 工作区）。
  // 过滤掉子代理子会话：子代理执行子任务时会各建一个真实会话，标题前缀为「[子代理]」，
  // 它们不属于用户任务，不应混进侧栏列表（其进度走右侧「子代理执行」面板）。
  const byUpdatedDesc = (a, b) =>
    (b.updated_at || b.created_at || '').localeCompare(a.updated_at || a.created_at || '')
  const userSessions = sessions
    .filter((s) => !String(s.title || '').startsWith('[子代理]'))
    .sort(byUpdatedDesc)
  // 搜索过滤：标题 / 工作区名（含完整 cwd）子串命中（忽略大小写）。
  const q = searchQ.trim().toLowerCase()
  const visibleSessions = q
    ? userSessions.filter(
        (s) =>
          String(s.title || '').toLowerCase().includes(q) ||
          String(s.cwd || '').toLowerCase().includes(q) ||
          wsBasename(s.cwd).toLowerCase().includes(q) ||
          wsDisplayName(s.cwd).toLowerCase().includes(q),
      )
    : userSessions
  // 置顶工作区（按 cwd）：置顶项即使**无任何会话**也常驻侧栏（这是「固定工作区」的核心）。
  // 每个置顶项带上其（已过滤/搜索命中的）会话列表，无会话时 rendering 一行空占位。
  const pinnedWorkspaces = pins.map((cwd) => ({
    cwd,
    list: visibleSessions.filter((s) => samePath(s.cwd, cwd)).sort(byUpdatedDesc),
  }))
  // 工作区分组（未置顶的会话按 cwd 归类；置顶工作区的会话归入「置顶」组，避免重复）。
  const groups = {}
  for (const s of visibleSessions) {
    if (pins.some((p) => samePath(p, s.cwd))) continue
    ;(groups[s.cwd] = groups[s.cwd] || []).push(s)
  }
  const wsList = Object.entries(groups)
    .map(([cwd, list]) => ({ cwd, list: [...list].sort(byUpdatedDesc) }))
    .sort((a, b) => (b.list[0]?.updated_at || '').localeCompare(a.list[0]?.updated_at || ''))
  // 工作区显示名消歧：对「全部出现的工作区 cwd」（置顶 ∪ 会话分组）计算——同名目录自动补父目录，
  // 使 `...\rust\coder` 与 `...\go\coder` 显示为 `rust / coder` / `go / coder` 而非都叫 `coder`。
  // 已起别名的工作区从消歧集合中排除（别名优先，不占「目录名唯一性」判定，也不会被补前缀）。
  const wsNameMap = disambiguateNames(
    [...pinnedWorkspaces.map((w) => w.cwd), ...wsList.map((w) => w.cwd)]
      .filter((c) => !wsNames.some((a) => samePath(a.cwd, c))),
  )
  const wsLabelOf = (cwd) => {
    for (const [k, v] of wsNameMap) if (samePath(k, cwd)) return v
    return null
  }
  // 当前会话生效的模型名：会话级指定优先（sessionModels[sid]），否则全局 llm_active。
  const effectiveModelName = (current?.id && sessionModels[current.id]) || settings?.llm_active || ''
  const activeModel = settings?.llm_models?.find((m) => m.name === effectiveModelName) || settings?.llm_models?.[0]
  // 会话是否使用了独立于全局的模型（用于标签上给出提示）
  const sessionModelOverride = !!(current?.id && sessionModels[current.id] && sessionModels[current.id] !== settings?.llm_active)
  const modelLabel = activeModel ? (activeModel.name || activeModel.model || '未命名模型') : '内置 mock'
  // 上下文窗口：从当前激活模型取；0 表示未配置（不显示 /context_window）
  const contextWindow = Number(activeModel?.context_window) || 0

  // ---- 设置页左栏与右栏标题（都从 `settingsModel::SETTINGS_GROUPS` 派生，**两处同源**）----
  // 两处各写一份时必然出现「侧栏叫 A、内容区标题叫 B」，而搜索又是按同一份数据筛的。
  const navGroups = filterSettingsGroups(settingsQuery)
  const tabInfo = settingsItem(settingsTab) || { label: '', desc: '' }

  /// 导航徽标：只在**有意义的计数**上显示；`null` = 不占位。
  /// 与各分区卡片同一份判据（存储用 `warnCount`），否则会出现「侧栏有红点、进去无异常」。
  /// 不列 `catalog`：它是一份只读清单，条数多且不表达「需要你处理什么」——
  /// 徽标一多，真正该看的红色警告就被淹没了。
  function navBadge(key) {
    if (key === 'model') return (settings?.llm_models || []).length
    if (key === 'mcp') return mcpServers.length
    if (key === 'plugin') return pluginServers.length
    if (key === 'tools') return toolPolicy ? (toolPolicy.enabled || []).length : null
    if (key === 'storage') {
      const n = warnCount(storageRows(health))
      return n > 0 ? n : null
    }
    return null
  }

  // 「有未保存的改动」：整页共用一个草稿，因此也共用一个基线（`settingsSaved`），
  // 两块草稿都要算（模型分区的用途绑定 + 模型库，通用分区的技能目录 + 局域网）。
  const dirtyScopes = settingsDirtyScopes(settingsSaved, settings, subDraft)
  const draftsDirty = dirtyScopes.length > 0
  // 带上分区名：草稿是整页共用的，站在别的分区时看不见模型分区里改了什么。
  const dirtyText = dirtyScopes.map((k) => (settingsItem(k) || {}).label).filter(Boolean).join('、')
  // 只有这两个分区的字段是「改完要点保存」的（其余分区改一下即时生效）。
  const draftTab = settingsTab === 'model' || settingsTab === 'general'
  // 保存条的左半边文案：全页唯一一处回答「现在到底有没有没保存的东西」。
  // 分支顺序就是优先级——读不到基线时**不能说「没有改动」**，那是在拿猜测报告事实。
  const draftStatus = !settingsSaved
    ? '未读到服务端设置，无法判断是否有未保存的改动'
    : draftsDirty
      ? `● 有未保存的改动（${dirtyText}）`
      : draftTab ? '没有未保存的改动' : '本页改动即时生效，无需保存'
  const draftStatusWarn = !settingsSaved || draftsDirty

  function updateModel(i, patch) {
    setSettings((s) => ({ ...s, llm_models: s.llm_models.map((m, j) => (j === i ? { ...m, ...patch } : m)) }))
  }
  function removeModel(i) {
    setSettings((s) => {
      const models = s.llm_models.filter((_, j) => j !== i)
      const active = models.some((m) => m.name === s.llm_active) ? s.llm_active : (models[0]?.name || '')
      return { ...s, llm_models: models, llm_active: active }
    })
    // 删了模型后，子代理草稿里可能留下指向它的绑定：不回滚（用户可能只是改名/重建），
    // 但工具区与用途区会把它归入「失效引用」并给出逐条清除按钮——不静默抹掉用户输入，
    // 也不让它无声留在那里。
  }
  function setActiveModel(name) { setSubDraft((d) => ({ ...d, llm_active: name })) }

  // ---- 添加模型向导（两步）----
  //
  // 为什么用向导而不是往列表里插一张空卡：新建卡一铺开就是 11 个输入框，其中
  // 「思考强度」「发送格式」在填完 Model ID 之前没有意义（还被能力开关决定可不可用）。
  // 两步把「连哪个上游」与「这个模型能做什么」分开，第二步才需要做判断。
  function startAddModel() {
    setAddWizard({ step: 1, draft: emptyModel() })
  }
  function patchWizardDraft(p) {
    setAddWizard((w) => (w ? { ...w, draft: { ...w.draft, ...p } } : w))
  }
  /// 进第 2 步时把显示名称补上（留空则用 Model ID）——用途绑定按名称引用模型，
  /// 第 1 步不问名字，但不能因此出现一个没有名字的模型。
  function goWizardStep(step) {
    setAddWizard((w) => (w ? { step, draft: step === 2 ? advanceFromStep1(w.draft) : w.draft } : w))
  }
  function submitWizard() {
    const w = addWizard
    if (!w) return
    const at = (settings?.llm_models || []).length
    setSettings((s) => ({ ...s, llm_models: [...(s.llm_models || []), w.draft] }))
    // 新加的模型展开着交付：用户刚填完这些字段，多半还要复核一眼。
    setExpandedModels((m) => ({ ...m, [at]: true }))
    setAddWizard(null)
  }
  function startAddPlugin() {
    setPluginEditor({ name: '', url: '', enabled: true, varsKeys: [], vars: [] })
  }

  /// 用途绑定：从下拉选一个模型写进草稿。
  ///
  /// `row` 是 `settingsModel::purposeRows` 造出的展示行，因此只需要认 `key`：
  /// - `chat` → 默认模型（`llm_active`，仍存在既有字段里，存储不变）
  /// - `subagent` → 子代理默认
  /// - `type:<名称>` → 该类型的专属绑定
  const pickPurposeModel = (row, value) => {
    const v = String(value || '')
    if (row.key === 'chat') {
      setSubDraft((d) => ({ ...d, llm_active: v }))
      return
    }
    if (row.key === 'subagent') {
      setSubDraft((d) => ({ ...d, subagentDefault: v }))
      return
    }
    const t = String(row.key).replace(/^type:/, '')
    setSubDraft((d) => ({ ...d, subagentTypes: { ...d.subagentTypes, [t]: v } }))
  }

  /// 清除一条失效绑定（只清那一条，不动其它用途）。
  const clearPurposeBinding = (bad) => {
    if (bad.key === 'chat') {
      setSubDraft((d) => ({ ...d, llm_active: '' }))
    } else if (bad.key === 'subagent') {
      setSubDraft((d) => ({ ...d, subagentDefault: '' }))
    } else {
      const t = String(bad.key).replace(/^type:/, '')
      setSubDraft((d) => ({
        ...d,
        subagentTypes: { ...d.subagentTypes, [t]: '' },
      }))
    }
  }

  // 窄屏判据（手机）：只服务于**换文案**这类 CSS 管不到的地方（输入区占位提示）。
  const narrowScreen = useNarrowScreen()

  // 当前回合活跃气泡是否为空（无文字在流）：状态条仅在此情况下显示
  // busy 与 runPhase 均对应当前会话（回合已切走则清零）
  const phaseActive = busy && turnSessionIdRef.current === currentIdRef.current ? runPhase : null
  // 只读标记同样要「只对应当前会话」：切走会话后 busy 会复位，但标记若残留
  // 就等于对另一个会话谎称「这条不会改文件」。
  const planActive = !!(busy && activePlan && turnSessionIdRef.current === currentIdRef.current)
  const activeEmpty = !!(turnRef.current.assistantId &&
    !(messages.find((m) => m.id === turnRef.current.assistantId)?.content || '').trim())

  // 历史消息装饰结果缓存。
  //
  // 为什么必须缓存：`decorateMessages` 返回**新数组**（这是 memo 正确性所需），
  // 若不缓存，每次 `App` 重渲染（打字机每 16ms 一次 `setMessages`、每次键入 `setInput`、
  // 每秒的 `setRunPhase`…）都会重建整个数组 + 逐条重跑 `parseJson(tool_args/tool_result)`，
  // 对实测 4527 条消息的会话就是每帧数千次无谓解析。
  //
  // 依赖 `messages`（而非 `messages.length`）：`setMessages` 在真正变更时会换数组引用，
  // 未变更时保持原引用，因此缓存既不会漏更新，也不会在无关 state 变化时失效。
  const decorated = useMemo(() => decorateMessages(messages), [messages])

  return (
    <div className="layout">
      {/* 扫码登录在途：先别弹口令门，否则会「先要求输入口令、一秒后自己进去」 */}
      {scanPending && (
        <div className="token-gate">
          <form className="token-card" onSubmit={(e) => e.preventDefault()}>
            <h2>正在用扫码口令登录…</h2>
            <p>二维码里带着访问口令，正在校验；通过后会自动进入，无需手输。</p>
          </form>
        </div>
      )}
      {/* 局域网鉴权门：任一 API 返回 401 即盖住整个界面，只留口令输入。
          输入成功后整页重载——首屏那批请求全部失败过，不重新拉一遍会是空界面。 */}
      {needsToken && !scanPending && <TokenGate onPass={() => window.location.reload()} initialError={scanErr} />}
      {/* 移动端抽屉遮罩：侧栏展开时点击关闭 */}
      {!sidebarHidden && <div className="sidebar-mask" onClick={() => setSidebarHidden(true)} />}
      <aside
        className={`sidebar ${sidebarHidden ? '' : 'open'}`}
        onClickCapture={(e) => {
          // 移动端抽屉：点击会话/动作/底部按钮即收起（输入框与滚动条区域除外）
          if (window.matchMedia('(max-width: 700px)').matches && !e.defaultPrevented) {
            setSidebarHidden(true)
          }
        }}
      >
        {/* 品牌行：折叠按钮（宽屏收起侧栏） */}
        <div className="brand">
          <span className="logo">C</span>
          <span className="brand-name">Coder</span>
          <button className="brand-collapse" title="收起侧栏" onClick={() => setSidebarHidden(true)}>
            <IcoSidebar size={15} />
          </button>
        </div>

        {/* 顶部动作区：新建任务 / 搜索（Qoder 式扁平行） */}
        <div className="side-actions">
          <button className="side-action" onClick={() => setShowNew(true)}>
            <span className="sa-ico"><IcoPlus size={15} /></span>
            <span className="sa-label">新的任务</span>
          </button>
          <button
            className={`side-action ${searchOpen ? 'on' : ''}`}
            onClick={() => { setSearchOpen((v) => !v); if (searchOpen) setSearchQ('') }}
          >
            <span className="sa-ico"><IcoSearch size={15} /></span>
            <span className="sa-label">搜索</span>
          </button>
          {searchOpen && (
            <div className="side-search">
              <IcoSearch size={13} />
              <input
                autoFocus
                value={searchQ}
                placeholder="搜索会话…"
                onChange={(e) => setSearchQ(e.target.value)}
                onKeyDown={(e) => { if (e.key === 'Escape') { setSearchQ(''); setSearchOpen(false) } }}
              />
              {searchQ && <span className="ss-clear" title="清除" onClick={() => setSearchQ('')}>×</span>}
            </div>
          )}
        </div>

        <div className="session-list">
          {/* 置顶：仅在有置顶工作区时出现；工作区级置顶，无会话也保留 */}
          {pinnedWorkspaces.length > 0 && (
            <div className="side-section">
              <div className="side-head" onClick={() => setPinnedOpen(!pinnedOpen)}>
                <span className={`chev ${pinnedOpen ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
                <span className="side-head-title">置顶</span>
                <span className="badge">{pinnedWorkspaces.length}</span>
              </div>
              {pinnedOpen && pinnedWorkspaces.map((w) => renderWsBlock(w, { pinned: true }))}
            </div>
          )}

          {/* 工作区：按 cwd 分组，展开显示各会话，右侧 + 直接开新会话、图钉固定工作区 */}
          <div className="side-section">
            <div className="side-head" onClick={() => setShowTasks(!showTasks)}>
              <span className={`chev ${showTasks ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
              <span className="side-head-title">工作区</span>
              <span className="badge">{wsList.length}</span>
            </div>
            {showTasks && wsList.map((w) => renderWsBlock(w))}
            {userSessions.length === 0 && pinnedWorkspaces.length === 0 && <div className="empty">暂无会话</div>}
            {userSessions.length > 0 && visibleSessions.length === 0 && <div className="empty">无匹配会话</div>}
          </div>
        </div>

        <div className="sidebar-footer">
          <button className="footer-btn" onClick={openSettings}>
            <span className="fb-ico">⚙</span>
            <span className="fb-label">设置</span>
          </button>
        </div>
      </aside>


      <main className="main">
        {sidebarHidden && (
          <button className="sidebar-show" title="展开侧栏" onClick={() => setSidebarHidden(false)}>
            <IcoSidebar size={16} />
          </button>
        )}
        {current ? (
          <>
            <div className="chat-head">
              {/* 会话标题：改名后唯一的「我现在在哪条任务上」的凭据。侧栏可折叠、窄屏还会
                  整列隐藏，所以顶栏必须自己说得出这条会话叫什么。 */}
              {editingSess?.id === current.id && editingSess.from === 'head' ? (
                <input
                  className="s-name-input chat-title-input"
                  autoFocus
                  value={editingSessName}
                  placeholder="会话标题"
                  onChange={(e) => setEditingSessName(e.target.value)}
                  onKeyDown={(e) => {
                    e.stopPropagation()
                    if (e.key === 'Enter') commitRenameSess(current)
                    else if (e.key === 'Escape') commitRenameSess(current, { cancel: true })
                  }}
                  onBlur={() => commitRenameSess(current)}
                />
              ) : (
                <span className="chat-title" title={`${current.title || '任务'}\n点铅笔图标重命名会话`}>
                  {current.title || '任务'}
                </span>
              )}
              {!(editingSess?.id === current.id && editingSess.from === 'head') && (
                <span className="s-rename chat-rename" title="重命名会话"
                  onClick={(e) => beginRenameSess(current, e, 'head')}>
                  <IcoEdit size={12} />
                </span>
              )}
              <span className="chat-cwd-label">工作目录</span>
              <span className="chip">{current.cwd}</span>
              <span className="spacer" />
              {/* Token 面板：输入总（实收，扣除缓存读写）· 输出总 · 缓存命中率 · 当前上下文占用/context_window。
                  数据源：切会话时从 GET /api/sessions/:id/tokens 读历史汇总（含子代理子会话消耗），
                  流式期间由 SSE usage 事件（后端从 provider 响应提取）逐次累加（仅主会话）。
                  子代理消耗来自 DB，仅在加载/回合结束时刷新（其用量不经主会话 SSE 下发）。 */}
              {(() => {
                const sa = sessionTokens.subagent || {}
                const billed = (sessionTokens.prompt_tokens_billed || 0) + (sa.prompt_tokens_billed || 0)
                const completion = (sessionTokens.completion_tokens || 0) + (sa.completion_tokens || 0)
                const cacheRead = (sessionTokens.cache_read_tokens || 0) + (sa.cache_read_tokens || 0)
                const cacheWrite = (sessionTokens.cache_write_tokens || 0) + (sa.cache_write_tokens || 0)
                const hasSub = (sa.prompt_tokens_billed || 0) + (sa.completion_tokens || 0) > 0
                if (billed === 0 && completion === 0 && (sessionTokens.current_prompt_tokens || 0) === 0) return null
                const hit = cacheHitRate(cacheRead, billed, cacheWrite)
                return (
                  <span className="tokens-chip" title={[
                    `输入总（实收，已扣除缓存读写）: ${fmtToken(billed)} tokens${hasSub ? '（含子代理）' : ''}`,
                    `输出总: ${fmtToken(completion)} tokens${hasSub ? '（含子代理）' : ''}`,
                    `缓存命中率: ${hit}`,
                    `缓存: 命中 ${fmtToken(cacheRead)} · 新写 ${fmtToken(cacheWrite)}`,
                    contextWindow > 0
                      ? `当前上下文占用 / 上下文窗口: ${fmtToken(sessionTokens.current_prompt_tokens || 0)}/${fmtToken(contextWindow)}`
                      : `当前上下文占用: ${fmtToken(sessionTokens.current_prompt_tokens || 0)} tokens（未配置上下文窗口）`,
                    hasSub
                      ? `子代理消耗: 输入 ${fmtToken(sa.prompt_tokens_billed || 0)} · 输出 ${fmtToken(sa.completion_tokens || 0)}`
                      : '',
                  ].filter(Boolean).join('\n')}>
                    <span className="tk up" title="输入（实收，已扣除缓存读写，含子代理）"><b>↑ {fmtToken(billed)}</b></span>
                    <span className="tk down" title="输出（含子代理）"><b>↓ {fmtToken(completion)}</b></span>
                    <span className="tk cache" title="缓存命中率 = 缓存命中 / 全部输入"><b>⚡ {hit}</b></span>
                    {contextWindow > 0
                      ? <span className="tk"><b>{fmtToken(sessionTokens.current_prompt_tokens || 0)}</b>/{fmtToken(contextWindow)}</span>
                      : <span className="tk"><b>{fmtToken(sessionTokens.current_prompt_tokens || 0)}</b></span>}
                    {hasSub && <span className="tk sub" title="含子代理消耗">♙</span>}
                  </span>
                )
              })()}

            </div>
            {/* 消息区容器带**会话级 key**（见 `sessionScope.js::messagesPaneKey`）：
                换会话（含新建）时 React 会卸载旧容器并挂载新容器，而不是就地 diff。
                这是「新会话里不能出现上一个会话的残留内容」的结构保证：残留节点无论什么
                来历（React 自己的、或外部脚本/浏览器扩展插进去的），都随子树一起被摘掉。
                key 只在会话 id 变化时变，所以同一会话内的流式重渲染不受影响。 */}
            <div className="messages" key={messagesPaneKey(current?.id)}>
              <div className="messages-inner">
                {busy && blocks.length > 0 ? (() => {
                  // 只保留到「本轮用户输入」为止的历史，其后由 blocks（本轮实时渲染）接续。
                  // 关键：必须跳过服务端注入的 ⟦ctx⟧ / ⟦mode:…⟧ 等 user 角色的通知消息，
                  // 否则「最后一条 user」会落在通知上，导致真正的用户输入被截断在视图之外（任务结束后才出现）。
                  // 同样跳过「本轮中途插入」的消息（mid_turn）：它属于**本轮之后**的上下文，
                  // 若被当成 lastUser，插入的气泡会出现在本轮输出之前，看起来像是它的结果。
                  let lastUser = -1
                  for (let i = messages.length - 1; i >= 0; i--) {
                    const m = messages[i]
                    if (m.role === 'user' && !isInjectedUserMessage(m) && !m.mid_turn) { lastUser = i; break }
                  }
                  let end = lastUser >= 0 ? lastUser + 1 : messages.length
                  // 顺带带上紧随本轮用户输入之后、首条 assistant/tool 之前注入的通知消息（保持卡片可见）
                  while (end < messages.length) {
                    const m = messages[end]
                    if (m.role === 'user' && isInjectedUserMessage(m)) { end++; continue }
                    break
                  }
                  // 直接用 `decorated`（= decorateMessages(messages) 的缓存结果）切片，
                  // 不再重新跑一次 decorateMessages，去掉每次重渲染的重复解析。
                  // 本轮中途插入的消息：按 insertAnchor（插入时刻已产生的 block 数）钉在对应
                  // block 之后渲染 —— 这样它像普通历史消息一样落位在对话流里，本轮其后新产生的
                  // block 接在它下面，不再一直挂在底部。anchor 缺失（旧记录/恢复重放）回退到末尾。
                  const mids = messages.filter((m) => m.mid_turn)
                  // 锚点有效区间 [0, blocks.length]：超界（恢复重放后 block 变少）或无锚点的
                  // 消息归入 tail 兜底渲染，避免因 clamp 导致重复或丢失。
                  const anchorValid = (m) => typeof m.insertAnchor === 'number'
                    && m.insertAnchor >= 0 && m.insertAnchor <= blocks.length
                  const midsAfter = (n) => mids.filter((m) => anchorValid(m) && m.insertAnchor === n)
                  const midsTail = mids.filter((m) => !anchorValid(m))
                  const renderMid = (m) => <MessageView key={m.id} msg={m} />
                  return <>
                    {decorated.slice(0, end).map((m) => <MessageView key={m.id} msg={m} />)}
                    {midsAfter(0).map(renderMid)}
                    {blocks.map((block, i) => (
                      <React.Fragment key={block.id}>
                        <BlockRenderer block={block} blocks={blocks} />
                        {midsAfter(i + 1).map(renderMid)}
                      </React.Fragment>
                    ))}
                    {/* 无法定位锚点的插入消息：兜底排在实时 blocks 之后 */}
                    {midsTail.map(renderMid)}
                  </>
                })() : decorated.map((m) => (
                  <MessageView key={m.id} msg={m} />
                ))}
                {messages.length === 0 && blocks.length === 0 && <div className="empty">开始你的第一个任务 →</div>}
                <div ref={bottomRef} />
              </div>

            </div>
            {/* 底部固定阶段状态条：仅当活跃气泡为空时显示（有文字流出自动隐去） */}
            <WorkChip phase={phaseActive} visible={activeEmpty} />
            {/* 只读回合的常驻标记：与 WorkChip 不同，它在整段回合里都在（文字流出后仍需
                让人确认「这一条不会改我的文件」）。来源是 run.mode，不是输入框开关。 */}
            {planActive && (
              <div className="plan-flag">🔒 只读模式 — 本任务只查证、给方案，不写文件也不执行命令</div>
            )}
            {/* 工作区目录已不存在：这条比只读标记更基础——它解释**为什么**只读，
                并且是会话级事实（不随回合开始/结束变化），所以放在只读标记之外单独常驻。
                单独说一句「只读」不够：用户会去设置里找那个开关，而这件事他关不掉。 */}
            {wsMissing && (
              <div className="ws-missing-flag" title={current?.cwd}>
                <span className="wm-ico">🗂</span>
                <span>{wsMissingNote(current.cwd)}</span>
              </div>
            )}
            {/* 上一条任务的文件改动 → 撤销入口。只有后端确认「有可恢复项」时才出现，
                并且只属于刚刚那一条 run（切会话 / 开新回合即清空）。 */}
            {isUndoForSession(undoInfo, current?.id) && !busy && (
              <div className="undo-bar">
                <div className="ub-row">
                  <span className="ub-text">
                    {undoSummaryText(undoInfo)}
                  </span>
                  <button
                    type="button"
                    className="ub-toggle"
                    onClick={() => setUndoOpen((v) => !v)}
                  >
                    {undoOpen ? '收起' : '查看文件'}
                  </button>
                  <button type="button" className="ub-btn" onClick={() => handleUndoChanges()}>
                    ↩ 撤销改动
                  </button>
                  {/* 有文件此后又被改过时，必须给一条「不吃掉那些改动」的出路；
                      只报后果而不给选项，等于把人逼回「要么全撤、要么手工拷」。 */}
                  {undoInfo.drifted > 0 && undoInfo.unchanged > 0 && (
                    <button
                      type="button"
                      className="ub-btn alt"
                      title={`只撤销这 ${undoInfo.unchanged} 个此后没被人改过的文件，另外 ${undoInfo.drifted} 个原样保留`}
                      onClick={() => handleUndoChanges(true)}
                    >
                      ↩ 只撤未变的 {undoInfo.unchanged} 个
                    </button>
                  )}
                  <button
                    type="button"
                    className="ub-dismiss"
                    title="留着改动，关闭这条提示"
                    onClick={() => setUndoInfo(null)}
                  >
                    ✕
                  </button>
                </div>
                {/* 点撤销=覆盖磁盘，所以清单必须在**按下之前**就能看到，而不是事后解释。 */}
                {undoOpen && (
                  <ul className="ub-files">
                    {undoInfo.files.map((f) => (
                      <li key={f.path} className={f.recoverable ? '' : 'skip'} title={f.path}>
                        <span className="uf-name">{f.name || f.path}</span>
                        {!!f.dir && <span className="uf-dir">{f.dir}</span>}
                        {/* 三态各有说法：`被改过` 是必须按下之前就看到的后果，`未变` 说明撤销
                            对它无效（空操作），而 null（后端判不了/没镜像）什么都不标——不猜。 */}
                        {f.willChange === true && (
                          <span className="uf-drift" title="任务之后这个文件又被改过，撤销会覆盖掉那些改动">被改过</span>
                        )}
                        {f.willChange === false && (
                          <span className="uf-same" title="当前内容与任务开始前一致，撤销对它是什么都不会做的事">未变</span>
                        )}
                        <span className="uf-kind">{f.label}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}
            {undoNote && !busy && (
              <div className="undo-note">{undoNote}</div>
            )}
            {/* 上下文压缩的一行说明：折叠了几条 / 为什么没压成 / 为什么失败。
                **不按 busy 隐藏**（与撤销说明相反）：压缩是会话级的一次性事实，
                新任务开始不会让它变成假话——上下文确实已经变小了；而失败原因更该一直
                留到用户看见为止（他得据此判断「是有任务在跑」还是「模型没配好」）。
                文字走 `compactNoteText`：失败信息住在 `error` 字段里，只读 `note`
                就会让失败变成静默失败（点完按钮界面毫无反应，只有 title 里有原因）。
                可点掉。归属仍按会话判定，不跨会话残留。 */}
            {isCompactNoteForSession(compact, current?.id) && (
              <div
                className={`undo-note compact-note ${compact.error ? 'is-error' : ''}`}
                title="点击关闭这条说明"
                onClick={() => setCompact((st) => ({ ...st, note: '', error: '' }))}
              >
                {compactNoteText(compact)}
              </div>
            )}
            {/* 待执行队列：当前任务完成后自动依次执行（FIFO）。可撤销尚未开始的任务。
                **只在它自己那条会话里显示**：队列是会话级的，而拉取是异步的，旧会话的响应
                可能晚于切会话那一刻到达（切换时清空发生在请求之前，挡不住）。归属判据由渲染处
                自己验，与撤销条（isUndoForSession）同一手法。 */}
            {isQueueForSession(queue, current?.id) && queue.items.length > 0 && (
              <div className="queue-bar">
                <span className="qb-label">待执行 {queue.items.length}</span>
                <div className="qb-list">
                  {queue.items.map((q, i) => (
                    <div className="qb-item" key={q.id}>
                      <span className="qb-idx">{i + 1}</span>
                      {q.mode === 'plan' && (
                        <span className="qb-mode" title="该任务以只读模式执行：只查不改">只读</span>
                      )}
                      {queueEdit?.id === q.id ? (
                        /* 行内编辑：Enter 保存 · Shift+Enter 换行 · Esc 取消。
                           用 textarea 而不是 input —— 任务正文常常是多行的（列表、代码片段），
                           单行框会把换行悄悄吃掉，而换行对模型是有意义的。
                           编辑期间不渲染 ✎/✕：同一行里三个按钮在手机上必然点错。 */
                        <>
                          <textarea
                            className="qb-edit"
                            autoFocus
                            rows={2}
                            value={queueEdit.text}
                            placeholder="修改这条待执行任务（Enter 保存 · Shift+Enter 换行）"
                            onChange={(e) => setQueueEdit({ id: q.id, text: e.target.value })}
                            onKeyDown={(e) => {
                              if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); saveQueueEdit() }
                              else if (e.key === 'Escape') { e.preventDefault(); setQueueEdit(null) }
                            }}
                          />
                          <button type="button" className="qb-act edit" title="保存修改（Enter）"
                            aria-label="保存待执行任务的修改"
                            disabled={!queueEdit.text.trim()} onClick={saveQueueEdit}>✓</button>
                          <button type="button" className="qb-act" title="取消修改（Esc）"
                            aria-label="取消修改待执行任务"
                            onClick={() => setQueueEdit(null)}>✕</button>
                        </>
                      ) : (
                        <>
                          <span className="qb-text" title={q.content}>{q.content}</span>
                          <button type="button" className="qb-act edit" title="修改这条待执行任务的内容"
                            aria-label="修改待执行任务" onClick={() => beginQueueEdit(q)}>✎</button>
                          <button type="button" className="qb-act del" title="撤销该任务"
                            aria-label="撤销待执行任务" onClick={() => handleUnqueue(q.id)}>✕</button>
                        </>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            )}
            <div className="composer-wrap">
              <div
                className={`composer ${dragOver ? 'drag-over' : ''}`}
                onDragOver={(e) => { e.preventDefault(); if (!dragOver) setDragOver(true) }}
                onDragLeave={(e) => {
                  // 仅当真正离开 composer（而非内部子元素间移动）时清除高亮
                  if (!e.currentTarget.contains(e.relatedTarget)) setDragOver(false)
                }}
                onDrop={(e) => {
                  e.preventDefault(); setDragOver(false)
                  addImageFiles(pickImageFiles(e.dataTransfer))
                }}
              >
                {images.length > 0 && (
                  <div className="composer-images">
                    {images.map((im, i) => (
                      <div key={i} className="ci-thumb" title="点击图片可放大预览">
                        <img src={im.url} alt="待发送图片" onClick={() => window.open(im.url, '_blank')} />
                        <span className="ci-del" title="移除" onClick={() => removeImage(i)}>×</span>
                      </div>
                    ))}
                  </div>
                )}
                {pastes.length > 0 && (
                  <div className="composer-pastes">
                    {pastes.map((p, i) => (
                      <div key={p.path + i} className="cp-chip" title={`${p.path}（${p.bytes} 字节）`}>
                        <span className="cp-ico">📄</span>
                        <span className="cp-name">{p.path.split('/').pop()}</span>
                        <span className="cp-size">{p.bytes > 1024 ? `${(p.bytes / 1024).toFixed(1)}KB` : `${p.bytes}B`}</span>
                        <span className="cp-del" title="移除" onClick={() => removePaste(i)}>×</span>
                      </div>
                    ))}
                  </div>
                )}
                {mention && mentionItems.length > 0 && (
                  <div className="mention-pop">
                    {mentionItems.map((it, i) => (
                      <div
                        key={it.key}
                        className={`mention-item ${i === mentionIdx ? 'active' : ''}`}
                        onMouseDown={(e) => { e.preventDefault(); applyMention(it) }}
                        onMouseEnter={() => setMentionIdx(i)}
                      >
                        <span className="mi-kind">{it.kind}</span>
                        <span className="mi-title">{it.hl && it.hl.length ? <Fuzzy text={it.title} idx={it.hl} /> : it.title}</span>
                        {it.sub && <span className="mi-sub">{it.sub}</span>}
                      </div>
                    ))}
                  </div>
                )}
                <textarea
                  ref={taRef}
                  value={input}
                  rows={2}
                  placeholder={composerHint({ busy, narrow: narrowScreen })}
                  onChange={(e) => {
                    setInput(e.target.value)
                    setMention(detectMention(e.target.value, e.target.selectionStart))
                    setMentionIdx(0)
                  }}
                  onKeyDown={(e) => {
                    if (mention && mentionItems.length > 0) {
                      if (e.key === 'ArrowDown') { e.preventDefault(); setMentionIdx((i) => (i + 1) % mentionItems.length); return }
                      if (e.key === 'ArrowUp') { e.preventDefault(); setMentionIdx((i) => (i - 1 + mentionItems.length) % mentionItems.length); return }
                      if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); applyMention(mentionItems[mentionIdx]); return }
                      if (e.key === 'Escape') { setMention(null); return }
                    }
                    if (e.key === 'Enter' && !e.shiftKey) {
                      e.preventDefault()
                      // 运行中：Enter = 排队（当前任务完成后自动开始下一个）；
                      //         Ctrl+Enter = 插入（把内容并入当前任务，纠偏/补充）。
                      // 空闲：Enter = 发送。
                      if (busy) {
                        if (e.ctrlKey || e.metaKey) handleInsert()
                        else handleQueue()
                      } else {
                        handleSend()
                      }
                    }
                  }}
                  onBlur={() => setTimeout(() => setMention(null), 150)}
                  onPaste={(e) => {
                    // 粘贴图片：剪贴板中截取的图/复制来的图片文件（PNG 等）。
                    // 用 pickImageFiles 兼容 File.type 为空（截图工具/Office 等来源）的形态。
                    const files = pickImageFiles(e.clipboardData)
                    if (files.length) {
                      e.preventDefault()   // 仅拦截图片粘贴；纯文本粘贴仍走默认行为
                      addImageFiles(files)
                      return
                    }
                    // 大文本粘贴：超过阈值 → 落盘为 .coder/tmp 临时文件并显示为文本附件，
                    // 不让长文本塞满输入框。落盘成功则阻止默认粘贴；失败回退默认行为。
                    const text = e.clipboardData?.getData('text/plain') || ''
                    if (text.length > PASTE_TO_FILE_CHARS) {
                      e.preventDefault()
                      maybeSaveLargePaste(text)
                    }
                  }}
                />
                <div className="composer-bar">
                  {/* 附件按钮（“+”）：移动端无法粘贴/拖拽图片，必须提供显式的点按入口。
                      桌面端同样可用（等价于「粘贴/拖拽图片」这条既有链路）。 */}
                  <input
                    ref={fileRef}
                    type="file"
                    accept={ACCEPT_IMAGE_ATTR}
                    multiple
                    className="attach-input"
                    onChange={(e) => {
                      addImageFiles(e.target.files)
                      e.target.value = ''   // 复位：同一文件可再次选择
                    }}
                  />
                  <button
                    type="button"
                    className="icon-btn attach-btn"
                    title="添加图片（从相册/文件选择）"
                    aria-label="添加图片"
                    onClick={() => fileRef.current?.click()}
                  >
                    <IcoPlus size={16} />
                  </button>
                  <span className="bar-hint">
                    <span className="hint-key" title="引用工作目录中的文件" onClick={() => insertTrigger('@')}>@ 引用文件</span>
                    {' · '}
                    <span className="hint-key" title="调用技能" onClick={() => insertTrigger('/')}>/ 调用技能</span>
                  </span>
                  <span className="spacer" />
                  {/* 手动压缩上下文：把早期对话折叠成摘要，腾出上下文。
                      与自动压缩同一条后端链路（同一摘要提示词、同一落库入口），
                      所以检查点形状与自动产生的逐字节同构，不额外发明第二套压缩。

                      运行中禁用不是「保守」，而是如实反映后端约束：agent 手里握着
                      一份内存消息表，此刻改库会让它和 DB 分叉（下一轮把已取代的行又发一遍）。
                      判据与文案的唯一实现见 `compactContext.js`。 */}
                  {(() => {
                    const cs = compactButtonState(compact, {
                      busy,
                      hasSession: !!current?.id,
                    })
                    return (
                      <button
                        type="button"
                        className={`mode-chip compact-chip ${compact.phase === 'running' ? 'on' : ''}`}
                        disabled={!cs.enabled}
                        title={compactTooltip(compact, { busy, hasSession: !!current?.id })}
                        onClick={() => { handleCompact() }}
                      >
                        <span className="mc-ico">{compact.phase === 'running' ? '⏳' : '🗜'}</span>
                        <span>{compact.phase === 'running' ? '压缩中' : '压缩上下文'}</span>
                      </button>
                    )
                  })()}
                  {/* 压缩结果的一行说明不放在这里（composer-bar 窄屏已经很挤），
                      它与撤销说明同类，渲染在消息区下方那一行（见 `compact-note`）。 */}
                  {/* 模式选择器（模式系统）——影响**下一条**提交/排队的任务。

                      语义（与后端一致）：
                      - **会话开始前**可选，**开始后锁定**（`modeState.selectable`）；
                      - 工作区存在 `.coder/system.md` 时**禁用并说明原因**（`modesDisabled`）。

                      为什么用原生 <select> 而不是自画下拉：选项由后端下发（`GET /api/modes`），
                      个数与文案会随工作区自定义模式变；原生控件在窄屏与键盘可达性上都不用另写。 */}
                  {modes.length > 0 && (
                    <label
                      className={`mode-select ${modeState.selectable ? '' : 'locked'}`}
                      title={modeState.selectable ? '选择本会话的工作模式（开始后锁定）' : modeReason}
                    >
                      <span className="ms-ico">{modeState.locked ? '🔒' : '⚙'}</span>
                      <select
                        value={modeCur}
                        disabled={!modeState.selectable}
                        onChange={(e) => {
                          const v = e.target.value === 'default' ? '' : e.target.value
                          setModeSel(v)
                          // 同步只读快捷开关：选到 plan 就点亮，选别的就熄灭。
                          setPlanMode(v === 'plan')
                        }}
                      >
                        {modeState.options.map((m) => (
                          <option key={m.name} value={m.name}>
                            {modeLabel(m.name)}{m.read_only ? '（只读）' : ''}
                          </option>
                        ))}
                      </select>
                    </label>
                  )}
                  {/* 只读（plan）模式快捷开关 —— 影响**下一条**提交/排队的任务。
                      与后端 `RunMode::Plan` 一一对应：写类工具既不下发给模型，
                      执行处还有一道兜底，所以「勾了就绝不会改文件」这句话是成立的。
                      运行中的任务另有 `activePlan` 标记（本开关随时可能被拨走，不能拿来当回显）。

                      工作区目录不存在时**常亮并禁用**：后端此时会无条件把任务判成只读
                      （见 `RunMode::effective`），开关若还能显示「关」就是在骗人。
                      会话已锁定时同样禁用：只读是最常切的一种模式，但不能绕过会话级锁定。 */}
                  <button
                    type="button"
                    className={`mode-chip ${planMode || wsMissing ? 'on' : ''}`}
                    aria-pressed={planMode || wsMissing}
                    disabled={wsMissing || !modeState.selectable}
                    title={wsMissing
                      ? '工作区目录不存在：本会话已被强制为只读，无法在此关闭'
                      : !modeState.selectable
                        ? modeReason
                        : planMode
                          ? '只读模式：只查不改（不写文件、不执行命令）。点击切回正常模式'
                          : '切为只读模式：让 AI 先读代码给方案，不改动本机任何文件'}
                    onClick={() => {
                      const next = !planMode
                      setPlanMode(next)
                      // 与模式选择器同步：只读开关就是选到/离开 'plan'。
                      setModeSel(next ? 'plan' : '')
                    }}
                  >
                    <span className="mc-ico">🔒</span>
                    <span>只读</span>
                  </button>
                  {/* 模型切换：独立下拉，直接切换并持久化，不打开设置页 */}
                  <div className="picker" ref={pickerRef}>
                    <button
                      type="button"
                      className={`picker-btn model ${modelPickerOpen ? 'open' : ''}`}
                      title={activeModel?.base_url || '切换模型'}
                      onClick={() => setModelPickerOpen((v) => !v)}
                    >
                      <span className="pk-ico">✦</span>
                      <span className="pk-text">{modelLabel}{sessionModelOverride ? ' *' : ''}</span>
                      <IcoChevron size={11} />
                    </button>
                    {modelPickerOpen && (
                      <div className="picker-pop model-pop">
                        <div className="pk-head">
                          <span className="pk-head-title">切换模型</span>
                          <span className="pk-count">{(settings?.llm_models || []).length}</span>
                        </div>
                        <div className="pk-sub" title="模型选择按会话隔离：此处只影响当前会话">
                          {current ? `仅作用于当前会话（${sessionModelOverride ? '已独立指定' : '跟随全局'}）` : '未进入会话：设置为全局默认'}
                        </div>
                        <div className="pk-list">
                          {(settings?.llm_models || []).map((m) => {
                            const enabled = !!m.base_url?.trim()
                            return (
                              <button
                                type="button"
                                key={m.name || m.model || m.base_url}
                                className={`pk-item ${effectiveModelName === m.name ? 'active' : ''}`}
                                title={m.base_url || ''}
                                onClick={() => switchModel(m.name)}
                              >
                                <span className={`pk-dot ${enabled ? 'ok' : ''}`}
                                  title={enabled ? '已启用' : '未启用（Base URL 为空）'} />
                                <span className="pk-item-main">
                                  <span className="pk-item-name">{m.name || '未命名模型'}</span>
                                  <span className="pk-item-desc">{m.model || m.base_url || '未配置模型 ID'}</span>
                                </span>
                                {effectiveModelName === m.name && <span className="active-tag">当前</span>}
                              </button>
                            )
                          })}
                          {(settings?.llm_models || []).length === 0 && (
                            <div className="pk-empty">未配置模型（当前为内置 mock，仅演示流程）</div>
                          )}
                        </div>
                        <button
                          type="button"
                          className="pk-foot"
                          onClick={() => { setModelPickerOpen(false); openSettings() }}
                        >
                          ⚙ 管理模型…
                        </button>
                      </div>
                    )}
                  </div>
                  {/* 按钮组：窄屏上它与「附件 / 只读 / 模型」不在同一行（.composer-bar 换行 +
                      margin-left:auto 靠右）。原先它们抢一行，360px 屏上最后一个按钮
                      （停止 / 发送）会被挤出屏幕 —— 看得见样式、点不到按钮。 */}
                  <div className="cb-actions">
                  {busy ? (
                    <>
                      <button className="send insert" title="插入到当前任务（Ctrl+Enter，下一轮生效）"
                        disabled={!hasInput} onClick={handleInsert}>
                        <span className="insert-ico">↩</span>
                      </button>
                      <button className="send queue" title="排队执行（Enter）：当前任务完成后自动开始"
                        disabled={!hasInput} onClick={handleQueue}>
                        <span className="queue-ico">≡</span>
                      </button>
                      <button className="send stop" title="停止" onClick={handleStop}><span className="stop-sq" /></button>
                    </>
                  ) : (
                    <>
                      <button className="send queue" title="排队执行：当前任务完成后自动开始"
                        disabled={!hasInput} onClick={handleQueue}>
                        <span className="queue-ico">≡</span>
                      </button>
                      <button className="send" title="发送" disabled={!hasInput} onClick={handleSend}><IcoUp /></button>
                    </>
                  )}
                  </div>
                </div>
              </div>
            </div>
          </>
        ) : (
          <div className="empty big">
            <h2>Coder — AI 编程服务器</h2>
            <p>网页即 GUI。选择或新建一个任务会话，工作目录决定相对路径与命令的起始位置。</p>
            <button className="btn primary" onClick={() => setShowNew(true)}>＋ 新建任务</button>
          </div>
        )}
        {error && <div className="error-bar" onClick={() => setError('')}>{error}（点击关闭）</div>}
      </main>

      {showNew && (
        <div className="modal-mask" onClick={() => setShowNew(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>新建任务</h3>
            {/* 这里必须说清工作区**不管什么**：界面原先写「即执行隔离边界」，
                而 `tools/fs` 明确「不做路径沙箱限制」、`run_command` 以服务器进程身份执行任意命令
                （文档 §1.5）。这句话会让人放心把服务开到局域网，所以按实际语义写。 */}
            <p className="hint" style={{ marginTop: 0 }}>
              选择任务的工作区：它是相对路径的基准与命令的起始目录，
              <strong>不是沙箱</strong> —— 绝对路径和 run_command 仍能读写该进程有权访问的任何位置。
            </p>
            <div className="new-actions">
              <button className="btn primary full" onClick={openDirPicker}>📂 打开已有工作区…</button>
              <button className="btn full" onClick={handleNewWorkspace}>
                ✨ 新建工作区
                <div className="sub">~/.coder/workspace/{fmtLocalDate(new Date())}/{fmtLocalTime(new Date())}</div>
              </button>
            </div>
            <div className="modal-actions">
              <button className="btn" onClick={() => setShowNew(false)}>取消</button>
            </div>
          </div>
        </div>
      )}

      {/* 网页内置文件夹选择器：盘符快捷条 + 书签 + 目录树逐层浏览，选中目录后创建会话 */}
      {dirPicker && (
        <div className="modal-mask" onClick={() => setDirPicker(null)}>
          <div className="modal dir-picker" onClick={(e) => e.stopPropagation()}>
            <h3>选择工作区目录</h3>

            {/* 常用位置：盘符 + 默认基础路径（文档目录） */}
            <div className="dp-quick">
              <button className="dp-chip" onClick={() => loadDirs(dirPicker.base)}
                title={dirPicker.base || ''}>📄 文档</button>
              {(dirPicker.drives || []).map((d) => (
                <button key={d.path} className="dp-chip" onClick={() => loadDirs(d.path)} title={d.path}>
                  💾 {d.label}
                </button>
              ))}
            </div>

            {/* 书签：点击跳转，⭐ 收藏当前目录，× 删除 */}
            <div className="dp-bm-head">
              <span>书签</span>
              <span className="spacer" />
              {dirPicker.bookmarks.some((b) => samePath(b.path, dirPicker.path))
                ? <button className="btn small" title="取消收藏当前目录"
                    onClick={() => removeBookmark(dirPicker.path).then((r) => setDirPicker((d) => ({ ...d, bookmarks: r.bookmarks || [] }))).catch((e) => setDirPicker((d) => ({ ...d, error: String(e.message || e) })))}>
                    ★ 已收藏
                  </button>
                : <button className="btn small" title="收藏当前目录"
                    onClick={() => addBookmark(dirPicker.path, '').then((r) => setDirPicker((d) => ({ ...d, bookmarks: r.bookmarks || [] }))).catch((e) => setDirPicker((d) => ({ ...d, error: String(e.message || e) })))}>
                    ☆ 收藏当前目录
                  </button>}
            </div>
            <div className="dp-bookmarks">
              {dirPicker.bookmarks.length === 0 && <span className="dp-bm-empty">（点击「☆ 收藏当前目录」把常用工作区钉在这里）</span>}
              {dirPicker.bookmarks.map((b) => (
                <span key={b.path} className="dp-bm">
                  <button className="dp-bm-name" title={b.path} onClick={() => loadDirs(b.path)}>⭐ {b.name}</button>
                  <button className="dp-bm-del" title="删除书签"
                    onClick={() => removeBookmark(b.path).then((r) => setDirPicker((d) => ({ ...d, bookmarks: r.bookmarks || [] }))).catch((e) => setDirPicker((d) => ({ ...d, error: String(e.message || e) })))}>×</button>
                </span>
              ))}
            </div>

            <div className="dp-pathbar">
              <button className="btn small" disabled={dirPicker.is_root} onClick={() => dirPicker.parent && loadDirs(dirPicker.parent)}
                title="上级目录">↑ 上级</button>
              <input
                value={dirPicker.path}
                placeholder="输入路径后回车（如 D:\workspace）"
                onChange={(e) => setDirPicker((d) => ({ ...d, path: e.target.value }))}
                onKeyDown={(e) => { if (e.key === 'Enter') loadDirs(dirPicker.path) }}
              />
              <button className="btn small" disabled={dirPicker.loading} onClick={() => loadDirs(dirPicker.path)}>跳转</button>
            </div>
            {dirPicker.error && <p className="dp-error">{dirPicker.error}</p>}
            <div className="dp-list">
              {dirPicker.loading && <div className="dp-empty">加载中…</div>}
              {!dirPicker.loading && dirPicker.dirs.length === 0 && dirPicker.files.length === 0 && (
                <div className="dp-empty">（空目录，可直接选择）</div>
              )}
              {!dirPicker.loading && dirPicker.dirs.map((d) => (
                <div key={d} className="dp-row dir" title="进入此目录" onClick={() => loadDirs(joinPath(dirPicker.path, d))}>
                  <span className="dp-ico">📁</span><span className="dp-name">{d}</span>
                </div>
              ))}
              {!dirPicker.loading && dirPicker.files.slice(0, 8).map((f) => (
                <div key={f} className="dp-row file" title="文件（不可选为工作区）">
                  <span className="dp-ico">📄</span><span className="dp-name">{f}</span>
                </div>
              ))}
              {!dirPicker.loading && dirPicker.files.length > 8 && (
                <div className="dp-empty">… 及另外 {dirPicker.files.length - 8} 个文件</div>
              )}
            </div>
            <div className="modal-actions">
              <button className="btn" onClick={() => setDirPicker(null)}>取消</button>
              <button className="btn primary" disabled={dirPicker.loading || !dirPicker.path}
                onClick={() => { const p = dirPicker.path; setDirPicker(null); setShowNew(false); startSession(p) }}>
                选择此目录
              </button>
            </div>
          </div>
        </div>
      )}

      {showSettings && settings && (
        <div className="settings-page">
          {/* 左栏：返回 + 搜索 + 分组导航。设置是**全屏一层**（不再是叠在半透明遮罩上的弹窗）：
              它有搜索与分组，本质是一个页面而不是一个对话框。 */}
          <aside className="settings-side">
            <button className="settings-back" onClick={requestCloseSettings}>
              <span className="sb-arrow">←</span> 返回应用
            </button>
            <div className="settings-search">
              <span className="ss-ico">🔍</span>
              <input
                className="ss-input"
                value={settingsQuery}
                placeholder="搜索设置…"
                onChange={(e) => setSettingsQuery(e.target.value)}
              />
              {settingsQuery && (
                <button className="ss-clear" title="清空搜索" onClick={() => setSettingsQuery('')}>
                  ✕
                </button>
              )}
            </div>
            <nav className="settings-nav">
              {navGroups.map((g) => (
                <div key={g.title} className="settings-group">
                  <div className="settings-group-title">{g.title}</div>
                  {g.items.map((it) => (
                    <button
                      key={it.key}
                      className={`settings-nav-item ${settingsTab === it.key ? 'active' : ''}`}
                      onClick={() => setSettingsTab(it.key)}
                    >
                      <span className="sni-ico">{it.ico}</span>
                      <span className="sni-label">{it.label}</span>
                      {navBadge(it.key) != null && <span className="badge">{navBadge(it.key)}</span>}
                    </button>
                  ))}
                </div>
              ))}
              {navGroups.length === 0 && (
                <p className="hint settings-nav-empty">没有匹配「{settingsQuery}」的设置项。</p>
              )}
            </nav>
          </aside>

          {/* 右栏：分区标题 + 内容 + 保存条。
              标题与说明都取自 `settingsModel::SETTINGS_GROUPS`（与侧栏同源），
              因此不会出现「侧栏叫 A、内容区标题叫 B」这种两处各写一份的漂移。 */}
          <section className="settings-main">
            <header className="settings-head">
              <div className="settings-head-text">
                <h2>{tabInfo.label}</h2>
                <p className="settings-head-desc">{tabInfo.desc}</p>
              </div>
              <span className="spacer" />
                      {/* 「未保存」不再挂在这里：它与底部的「保存」隔着一整屏，用户得在两处做关联，
                  而唯一的状态指示现在就在保存条里、与按钮同一行（见 .settings-foot）。 */}
              {settingsTab === 'model' && (
                <button className="btn primary" onClick={startAddModel}>＋ 添加模型</button>
              )}       {settingsTab === 'plugin' && (
                <>
                  <button className="btn small" onClick={refreshPlugins} title="重新读取连接状态">刷新</button>
                  <button className="btn primary" onClick={startAddPlugin}>＋ 添加插件</button>
                </>
              )}
              {settingsTab === 'mcp' && (
                <button className="btn small" onClick={refreshMcp} title="重新读取连接状态">刷新</button>
              )}
              {settingsTab === 'tools' && (
                <>
                  <button className="btn small" disabled={toolBusy || !current?.cwd} onClick={reloadToolPanel}
                    title="重新读取该工作区的 .coder/tools.json（若目录已恢复，点这里可立刻读到）">重新加载</button>
                  <button className="btn primary" disabled={toolBusy || !toolPolicy} onClick={saveToolPolicy}
                    title={toolDirty
                      ? '把当前勾选（内置 + MCP）写入该项目的 .coder/tools.json'
                      : '写入当前勾选（与配置文件一致时内容不变）'}>保存工具开关</button>
                </>
              )}
              {settingsTab === 'storage' && (
                <button className="btn small" onClick={refreshHealth}>刷新</button>
              )}
            </header>

            <div className="settings-panel">
            {/* ---- 模型分区：用途绑定 + 模型库 + 思考配置 ----
                目标不再是「一堆模型卡」，而是先回答「谁在用哪个模型」，再管模型本身。
                三块共用一个真值：`purposeRows(settings.model_purposes, settings.llm_models, subDraft)`
                ——用途区与模型卡上的「被 N 处引用」必须同源，否则会出现自相矛盾的一屏。 */}
            {settingsTab === 'model' && (() => {
              const rows = purposeRows(settings.model_purposes, settings.llm_models, subDraft)
              return (
                <>
                  {/* 标题与「+ 添加模型」已提到外层 header（与侧栏同源那个），
                      这里只剩本分区的草稿提示 —— 两处各写一份标题必然漂移。 */}

                  <PurposeSection
                    purposes={settings.model_purposes}
                    models={settings.llm_models}
                    draft={subDraft}
                    onPick={pickPurposeModel}
                  />

                  <ModelLibraryList
                    models={settings.llm_models}
                    rows={rows}
                    expanded={expandedModels}
                    thinking={settings.thinking}
                    onToggle={(i) => setExpandedModels((s) => ({ ...s, [i]: !(s[i] ?? false) }))}
                    onChange={updateModel}
                    onDelete={removeModel}
                    onSetDefault={setActiveModel}
                  />

                  <DanglingSection
                    rows={rows}
                    models={settings.llm_models}
                    onClear={clearPurposeBinding}
                  />

                  <p className="hint">
                    上下文窗口用于自动压缩/裁剪历史（0 = 不限制）；最大输出为 0 时使用上游默认；
                    Base URL 为空的模型不参与调用（但仍可留在列表里备用）。
                            子代理的模型在**每个子代理进程启动时**解析一次，改完对本任务内已派发的子代理不生效。
                    本页与「常规」的改动要在页面底部的保存条里点「保存」才生效（其余分区改一下即时生效）。           </p>
                </>
              )
            })()}

            {/* ---- MCP 分区：server 连接状态 + 重连/断开/启用开关 ---- */}
            {settingsTab === 'mcp' && <>
            <div className="mcp-list">
              <p className="hint" style={{ marginTop: 0 }}>外部 MCP server 工具以 <code>&lt;server&gt;__&lt;tool&gt;</code> 注入 agent 循环；禁用将断开连接并移除其工具（配置写回 <code>%APPDATA%\coder\mcp.json</code>）。</p>
              {mcpServers.length === 0 && <p className="hint">未配置 MCP server（<code>%APPDATA%\coder\mcp.json</code>）</p>}
              {mcpServers.map((s) => (
                <McpCard key={s.name} s={s} busy={!!mcpBusy}
                  onReconnect={() => mcpOp(s.name, 'reconnect')}
                  onStop={() => mcpOp(s.name, 'stop')}
                  onToggle={(en) => toggleMcpEnabled(s.name, en)} />
              ))}
            </div>
            </>}

            {/* ---- 插件分区：HTTP 工具插件连接状态 + 重连/断开/启用开关 ---- */}
            {settingsTab === 'plugin' && <>
            <div className="mcp-list">
              <p className="hint" style={{ marginTop: 0 }}>
                外部 HTTP 插件工具以 <code>&lt;plugin&gt;__&lt;tool&gt;</code> 注入 agent 循环；插件需实现三端点 REST 契约
                （<code>GET /manifest</code> + <code>POST /tools/&lt;tool&gt;/invoke</code>），配置写回 <code>%APPDATA%\coder\plugins.json</code>。
              </p>
              {pluginEditor && (
                <PluginEditor init={pluginEditor} busy={!!pluginBusy}
                  onSave={savePlugin} onCancel={() => setPluginEditor(null)} />
              )}
              {pluginServers.length === 0 && !pluginEditor && (
                <p className="hint">未配置插件（点「＋ 添加插件」新建，或编辑 <code>%APPDATA%\coder\plugins.json</code>）</p>
              )}
              {pluginServers.map((s) => (
                <PluginCard key={s.name} s={s} busy={!!pluginBusy}
                  onReconnect={() => pluginOp(s.name, 'reconnect')}
                  onStop={() => pluginOp(s.name, 'stop')}
                  onToggle={(en) => togglePluginEnabled(s.name, en)}
                  onEdit={() => setPluginEditor({ originalName: s.name, name: s.name, url: s.url, enabled: s.enabled !== false, varsKeys: s.vars_keys || [], vars: s.vars || [] })}
                  onDelete={() => deletePlugin(s)} />
              ))}
            </div>
            </>}

            {/* ---- 工具分区：项目级工具白名单（<工作区根>/.coder/tools.json） ----
                目标工作区**恒为当前会话的工作区**，没有选择器（见 loadToolPolicy 上方注释）。 */}
            {settingsTab === 'tools' && (
              <div className="settings-form tool-policy">
                {/* 顶部两盏操作按钮（重新加载 / 保存工具开关）已提到外层 header ——
                    那里是每个分区放主操作的地方，本分区不再自画一个标题栏。 */}

                {/* 读/写失败的原始报错。工作区失踪时**不显示**：那条 400 说的就是下一段
                    「工作区目录不存在」这同一件事，同一句话在一屏里说两遍会让人以为有两个问题
                    （而这里只有一个，且下面那段还多给了「接下来怎么办」）。 */}
                {toolErr && toolState !== 'missing' && <p className="hint tool-policy-err">⚠ {toolErr}</p>}
                {toolSaved && !toolErr && <p className="hint tool-policy-ok">✓ {toolSaved}</p>}

                {/* 目标工作区：只显示「是哪个项目」，不可切换 */}
                <div className="tool-policy-head">
                  <span className="tool-policy-ws-label">当前工作区</span>
                  <span className="tool-policy-name">{current ? wsDisplayName(current.cwd) : '（未打开任务）'}</span>
                  {/* 别名可能重名或取自目录名，真实路径要始终可见——改错项目的配置文件比改错工具更糟 */}
                  <span className="tool-policy-path" title={toolCwd || current?.cwd || ''}>{current?.cwd || '未打开任务'}</span>
                </div>

                {toolState === 'no-session' && (
                  <p className="hint">
                    还没有打开任务：工具开关是<strong>按工作区</strong>的，先打开（或新建）一个任务，
                    这里就会显示那个项目的开关。
                  </p>
                )}
                {toolState === 'missing' && (
                  <p className="hint tool-policy-err">
                    ⚠ {wsMissingNote(current.cwd)}
                  </p>
                )}

                {toolState === 'ok' && toolBusy && !toolPolicy && <p className="hint">读取该工作区的配置中…</p>}
                {toolState === 'ok' && !toolPolicy && !toolBusy && (
                  <p className="hint">
                    没有读到该工作区的配置{toolErr ? '（原因见上方错误条）' : ''}。
                  </p>
                )}

                {toolPolicy && (<>
                  <p className="hint tool-policy-source">{sourceNote(toolPolicy)}</p>

                  <div className="tool-policy-quick">
                    <button className="btn small" disabled={toolBusy}
                      onClick={() => applyToolPreset((toolPolicy.catalog || []).map((c) => c.name))}>全部启用</button>
                    <button className="btn small" disabled={toolBusy}
                      onClick={() => applyToolPreset([])}>全部取消</button>
                    <span className="spacer" />
                    <span className="tool-policy-count">
                      已启用 {toolChecked.length} / {(toolPolicy.catalog || []).length}
                      {toolDirty ? '（有未保存的改动）' : ''}
                    </span>
                  </div>

                  {groupCatalog(toolPolicy.catalog || []).map((g) => (
                    <div key={g.group} className="tool-policy-block">
                      <div className="mf-title">{g.group}</div>
                      <div className="tool-policy-list">
                        {g.items.map((t) => {
                          const on = toolChecked.includes(t.name)
                          return (
                            // 整行是 label：只有 12px 的方框可点时，长清单里每次点击都要瞄准。
                            // title 放完整描述（界面只铺第一句，细节留给悬停）。
                            <label key={t.name} className={`tool-policy-row ${on ? '' : 'off'}`}
                              title={t.description || t.name}>
                              <input type="checkbox" checked={on} disabled={toolBusy}
                                onChange={(e) => toggleToolChecked(t.name, e.target.checked)} />
                              <code>{t.name}</code>
                              <span className="tool-policy-desc">{briefDescription(t.description)}</span>
                              <span className={`tool-policy-flag ${on ? 'ok' : 'bad'}`}>{on ? '启用' : '未启用'}</span>
                            </label>
                          )
                        })}
                      </div>
                    </div>
                  ))}

                  {/* 取消勾选的影响必须在勾的那一瞬间说清：改动从正在跑的任务的下一轮起生效，
                      否则用户只能靠模型报「工具未启用」才知道自己关掉了什么。 */}
                  {removalWarnings(toolPolicy.enabled, toolChecked).map((w) => (
                    <p key={w} className="hint tool-policy-warn">{w}</p>
                  ))}

                  <p className="hint tool-policy-note">
                    这是<strong>可选收窄</strong>：没有这个文件（或文件里没写 tools 字段）时本工作区<strong>不限制</strong>，
                    全部内置工具都会下发；一旦保存，写出的就是一份<strong>显式清单</strong>——只有清单里的内置工具会下发，
                    其余<strong>既不下发也不能执行</strong>（模型凭空造出名字也会被宿主拒绝），
                    且将来新增的工具不会自动包含在内。
                    {(toolPolicy.protocol_always_on || []).join(' / ')} 是协议工具，恒开、不可配置。
                    {toolPolicy.external_note}
                  </p>

                  {/* 配置文件的问题：**必须显眼**。一个字段写错可能让整份清单或其中一条轴
                      回落默认，而用户只会看到「我改了却没生效」——实测过（MCP 段写成数组
                      `"mcp": []`，旧后端因此把写对的 tools 也一起丢掉）。这里原样列出后端
                      读到的问题，并说清「能读的部分照常生效」，免得用户以为全都白改了。 */}
                  {configProblemTitle(toolPolicy.problems) && (
                    <div className="tool-policy-problems">
                      <p className="hint tool-policy-warn">{configProblemTitle(toolPolicy.problems)}</p>
                      <ul className="hint">
                        {configProblemLines(toolPolicy.problems).map((line) => (
                          <li key={line}>{line}</li>
                        ))}
                      </ul>
                    </div>
                  )}

                  {/* ---- MCP 轴：独立于上面的内置清单 ----
                      为什么要单独一轴：MCP 工具由外部 server 实现，一个 server 能暴露上百个
                      工具（实测 browser 有 103 个），其中不少会改本机或远端状态。
                      默认**不裁剪**（已连接的 MCP 工具全部可用）；要收窄就勾上静态白名单。 */}
                  <div className="mcp-policy">
                    <label className="chk mcp-policy-toggle">
                      <input type="checkbox" checked={mcpStatic} disabled={toolBusy}
                        onChange={(e) => toggleMcpStatic(e.target.checked)} />
                      <span>
                        <b>静态 MCP 白名单</b>
                        <small>
                          勾选：只有下面勾上的 MCP 工具可用；
                          取消勾选（默认）：已连接 server 的 MCP 工具<strong>全部可用</strong>。
                        </small>
                      </span>
                    </label>

                    <p className="hint mcp-policy-summary">{mcpModel.summary}</p>

                    {mcpModel.availableCount === 0 && (
                      <p className="hint">
                        当前没有已连接的 MCP server，因此列不出可勾选的工具
                        （连接状态见「MCP 服务器」分区；断开时它的工具不在列表里）。
                      </p>
                    )}

                    {mcpModel.availableCount > 0 && (
                      <div className="mcp-policy-tools">
                        <div className="mcp-policy-bar">
                          <span className="mcp-policy-count">
                            已启用 {mcpModel.checkedCount} / 当前可用 {mcpModel.availableCount}
                          </span>
                          <span className="spacer" />
                          <button className="btn small" disabled={toolBusy || !mcpStatic}
                            onClick={() => setAllMcpChecked(true)}>全选可用</button>
                          <button className="btn small" disabled={toolBusy || !mcpStatic}
                            onClick={() => setAllMcpChecked(false)}>清空</button>
                        </div>
                        {mcpModel.groups.map((g) => {
                          const names = g.items.map((t) => t.name)
                          const onCount = g.items.filter((t) => t.enabled).length
                          return (
                            <div key={g.server} className="mcp-policy-group">
                              <div className="mcp-policy-group-head">
                                <code>{g.server}</code>
                                <span className="mcp-policy-count">{onCount} / {g.items.length}</span>
                                <span className="spacer" />
                                <button className="btn small" disabled={toolBusy || !mcpStatic}
                                  onClick={() => toggleMcpServer(names, true)}>全选</button>
                                <button className="btn small" disabled={toolBusy || !mcpStatic}
                                  onClick={() => toggleMcpServer(names, false)}>清空</button>
                              </div>
                              <div className="tool-policy-list">
                                {g.items.map((t) => (
                                  <label key={t.name}
                                    className={`tool-policy-row ${t.enabled ? '' : 'off'}`}
                                    title={`${t.name}${t.description ? `\n${t.description}` : ''}`}>
                                    <input type="checkbox" checked={t.enabled} disabled={toolBusy || !mcpStatic}
                                      onChange={(e) => toggleMcpChecked(t.name, e.target.checked)} />
                                    <code>{t.tool}</code>
                                    <span className="tool-policy-desc">{briefDescription(t.description)}</span>
                                    <span className={`tool-policy-flag ${t.enabled ? 'ok' : 'bad'}`}>
                                      {t.enabled ? '启用' : '未启用'}
                                    </span>
                                  </label>
                                ))}
                              </div>
                            </div>
                          )
                        })}
                      </div>
                    )}

                    {/* 已配置但当前不可用：必须显示、且**只能显式移除**。
                        保存是整份覆盖——若不把它们并回草稿，用户在这个状态下按一次保存
                        就会把断连 server 的勾选全部抹掉。 */}
                    {mcpModel.unavailable.length > 0 && (
                      <>
                        <p className="hint mcp-policy-warn">{mcpUnavailableNote(mcpModel.unavailable)}</p>
                        <div className="mcp-policy-missing">
                          {mcpModel.unavailable.map((u) => (
                            <span key={u.name} className="mcp-policy-missing-item" title={u.name}>
                              <code>{u.server ? `${u.server} / ${u.tool}` : u.name}</code>
                              <button className="btn small danger" disabled={toolBusy}
                                title="从白名单移除这个名字"
                                onClick={() => toggleMcpChecked(u.name, false)}>×</button>
                            </span>
                          ))}
                        </div>
                      </>
                    )}
                  </div>

                  <p className="hint tool-policy-note">
                    改动写入 <code>{toolPolicy.config_path}</code>，<strong>立即生效</strong>：
                    正在运行的任务从下一轮工具调用起就按新开关下发与拒绝，无需重启。
                    它是行为护栏而不是权限限制：放行 <code>write_file</code> 之后模型仍能在该项目之外读写文件，
                    真要限制范围得靠访问口令与部署边界。
                  </p>
                </>)}
              </div>
            )}

            {/* ---- 「工具与能力」分区：内置 / MCP / 插件工具、技能、子代理类型、项目规则的只读清单 ----
                这块内容原先是一个独立弹窗（挂在侧栏底部、与「设置」并列）。搬进来的理由：
                它展示的每一项都由本页管理（工具清单受左侧「项目工具开关」管辖、技能目录在
                「常规」、子代理类型与项目规则来自工作区文件），放在同一页里「改完开关往下核对
                清单」不必在两个界面之间来回；而一个只读清单本来也不该占一个一级入口。 */}
            {settingsTab === 'catalog' && (
              <CatalogSection
                tools={tools}
                skills={skills}
                wsAgents={wsAgents}
                wsRules={wsRules}
                current={current}
                policySource={toolsPolicySource}
              />
            )}

            {/* ---- 任务分区：任务历史 + 后台任务（可重试 / 可取消 / 可终止） ---- */}
            {settingsTab === 'tasks' && (
              <TaskPanel
                loadRuns={getRuns}
                loadBackgroundTasks={getBackgroundTasks}
                doRetry={retryRun}
                doCancelRun={cancelRun}
                doCancelTask={cancelBackgroundTask}
                onOpenSession={(sid) => {
                  const s = sessions.find((x) => x.id === sid)
                  if (!s) return
                  closeSettings()
                  openSession(s)
                }}
              />
            )}

            {/* ---- 存储分区：/api/health 的容量读数 ---- */}
            {settingsTab === 'storage' && (
              <div className="settings-form">
                <StorageCard
                  health={health}
                  error={healthErr}
                  busy={healthBusy}
                  onRefresh={refreshHealth}
                />
              </div>
            )}

            {/* ---- 通用分区 ---- */}
            {settingsTab === 'general' && (
              <div className="settings-form">
                <label>技能目录（Skills）</label>
                <input value={settings.skills_dir || ''} placeholder="%APPDATA%\coder\skills"
                  onChange={(e) => setSettings({ ...settings, skills_dir: e.target.value })} />

                {/* 局域网访问：绑定 0.0.0.0 供同网段手机/平板访问，保存后立即生效；
                    非本机来源还需出示访问口令（见 settingsCards::LanCard 与后端 auth::gate） */}
                {/* 桌面通知：默认关，且**只有用户主动打开时**才申请权限。
                    权限状态如实回显（被浏览器拒绝时界面无法绕过，得去站点设置放行）。 */}
                <label className="chk">
                  <input type="checkbox" checked={desktopNotify}
                    onChange={toggleDesktopNotify} />
                  <span>
                    <b>任务在后台完成时发桌面通知</b>
                    <small>不勾选时只在浏览器标签页标题上显示未看条数（(N) 前缀），不弹系统通知。</small>
                  </span>
                </label>
                <p className="hint">通知权限：{permissionText(notifyPerm)}</p>

                <LanCard
                  settings={settings}
                  onPatch={(p) => setSettings({ ...settings, ...p })}
                  onRotate={rotateLanTokenAndShow}
                />
              </div>
            )}
            </div>

            {/* 保存条：**唯一**的「未保存」指示位置，且只对草稿型分区（模型 / 常规）有意义
                ——其余分区改一下即时生效（那类分区也会在这里如实说明）。
                状态、放弃、保存同处一行，用户不必再去页面顶部找一个孤立的标记；
                草稿非空时「返回应用」会先确认一次，不静默丢掉编辑。 */}
            <footer className="settings-foot">
              {leaveConfirm ? (
                <>
                  <span className="settings-foot-status warn">
                    有未保存的改动（{dirtyText}），返回将丢弃它们。
                  </span>
                  <span className="spacer" />
                  <button className="btn" onClick={() => setLeaveConfirm(false)}>继续编辑</button>
                  <button className="btn danger" onClick={closeSettings}>丢弃并返回</button>
                </>
              ) : (
                <>
                  <span className={`settings-foot-status ${draftStatusWarn ? 'warn' : ''}`}>
                    {draftStatus}
                  </span>
                  {/* 草稿按钮只在「本分区是草稿型」或「确实有草稿待处理」时出现。
                      否则一页上会同时站着两个保存按钮（本分区头部的主操作 + 这里这个），
                      而这里那个在非草稿分区点了什么也不会发生 —— 用户只能问「两个都要点吗」。 */}
                  {(draftTab || draftsDirty) && (
                    <>
                      {saveNote && <span className="settings-foot-status ok">✓ 已保存</span>}
                      <span className="spacer" />
                      <button className="btn" disabled={!draftsDirty || settingsBusy}
                        onClick={discardDrafts} title="把草稿恢复到上次保存的状态（不关闭设置页）">放弃改动</button>
                      <button className="btn primary" disabled={!draftsDirty || settingsBusy}
                        onClick={saveSettings} title="写入配置并留在本页（保存成功后状态会变成「没有未保存的改动」）">
                        {settingsBusy ? '保存中…' : (draftTab ? '保存' : `保存（${dirtyText}）`)}
                      </button>
                    </>
                  )}
                </>
              )}
            </footer>
          </section>
        </div>
      )}

      {/* 添加模型向导（两步）。渲染在设置页**之上**，因此整页替换时它仍然可见。 */}
      {addWizard && (
        <ModelWizard
          draft={addWizard.draft}
          step={addWizard.step}
          index={-1}
          models={settings?.llm_models || []}
          options={settings?.thinking}
          onChange={patchWizardDraft}
          onStep={goWizardStep}
          onCancel={() => setAddWizard(null)}
          onSubmit={submitWizard}
        />
      )}

    </div>
  )
}
