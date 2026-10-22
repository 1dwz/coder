// 极简 API 封装 + 任务事件 SSE 订阅

/// 局域网鉴权失败（401）时派发的全局事件名。
export const AUTH_REQUIRED_EVENT = 'coder:auth-required'

export async function api(path, opts) {
  const res = await fetch(path, {
    headers: { 'Content-Type': 'application/json' },
    ...opts,
  })
  if (!res.ok) {
    let msg = `${res.status}`
    try {
      const body = await res.json()
      msg = body.error || msg
    } catch { /* ignore */ }
    if (res.status === 401) {
      // 用全局事件而不是抛特殊错误类型：API 调用点有十几处（含启动时并行加载的
      // 会话/设置/工具列表），逐处分支必然漏一处——漏掉的那处只会显示「加载失败」，
      // 用户看不到其实只是没输口令。一处订阅即可覆盖全部入口。
      window.dispatchEvent(new Event(AUTH_REQUIRED_EVENT))
    }
    throw new Error(msg)
  }
  if (res.status === 204) return null
  return res.json()
}

/// 用访问口令换取会话 Cookie（后端 Set-Cookie，之后同浏览器内自动携带）。
/// 不走 `api()`：它会对 401 广播「需要口令」，而这里正是处理该状态的地方。
export async function submitLanToken(token) {
  const res = await fetch('/api/auth', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ token }),
  })
  if (!res.ok) throw new Error(res.status === 401 ? '口令不正确' : `${res.status}`)
  return res.json()
}

/// 重新生成访问口令（会把其它已登录设备下线）。返回 `{ token }`。
export const rotateLanToken = () => api('/api/auth/rotate', { method: 'POST' })

export const getSessions = () => api('/api/sessions')
/// 拉取会话消息。**返回 `{ messages, pendingInputs }`**（不再是裸数组）。
///
/// `includeSuperseded` **默认 false**（只看可见上下文）：压缩采用**替换语义**，
/// 被取代的行只是标上 `superseded_by`，并未删除。实测单会话 4527 条中 4003 条是被取代行，
/// 全量拉回是 10 MB / 4531 行，而 UI 一条都不渲染——却要花几百毫秒下载 + 在 JS 里驻留。
/// 后端过滤已实测有效（`include_superseded=false`：40ms / 1.06MB / 528 行，
/// 对比 `=true`：467ms / 10.04MB / 4531 行）。
///
/// 需要完整历史（审计/排查）时显式传 `{ includeSuperseded: true }`。
///
/// ⚠️ 不要用「不传参数」当作 false：后端 `include_superseded` 的默认值是 **true**，
/// 二者等价于全量拉取。本函数因此显式写出 `true`/`false` 两端。
///
/// `pendingInputs` 是「已提交但 agent 还没走到轮边界、因而尚未落成 messages 行」的补入输入。
/// 不带回来的话，用户在这段窗口里 F5 就会看到刚敲的纠偏内容凭空消失（真实缺陷）。
/// 调用方**必须**把它们渲染成待生效气泡（见 `App.jsx::historyWithPending`）。
export const getMessages = async (id, options = {}) => {
  const params = new URLSearchParams()
  params.set('include_superseded', options.includeSuperseded ? 'true' : 'false')
  const r = await api(`/api/sessions/${id}/messages?${params.toString()}`)
  // 兼容旧响应（裸数组）：升级窗口内可能出现「新前端 + 旧后端」，不能因此整块空白。
  if (Array.isArray(r)) return { messages: r, pendingInputs: [] }
  return { messages: r?.messages || [], pendingInputs: r?.pending_inputs || [] }
}
export const createSession = (cwd) => api('/api/session', { method: 'POST', body: JSON.stringify({ cwd }) })
export const deleteSession = (id) => api(`/api/sessions/${id}`, { method: 'DELETE' })
/**
 * 会话存在性探针。三态，**不得**塌成布尔：
 *  - `true`  后端确认还在；
 *  - `false` 后端明确回答 404 = 已被删除；
 *  - `null`  问不到（失联 / 5xx / 口令过期）。
 *
 * `null` 与 `false` 的区别就是本函数存在的理由：调用方据此决定要不要清掉用户正在看的
 * 视图，把「不知道」当成「已删除」会在后端重启的那几秒里凭空吃掉一条会话界面。
 * 因此这里不走 `api()`（它按「非 2xx 即抛」处理，正好会抹掉这个区分）。
 */
export async function sessionExists(id) {
  let res
  try {
    res = await fetch(`/api/sessions/${encodeURIComponent(id)}`, { method: 'GET' })
  } catch {
    return null
  }
  if (res.status === 401) {
    window.dispatchEvent(new Event(AUTH_REQUIRED_EVENT))
    return null
  }
  if (res.status === 404) return false
  if (res.ok) return true
  return null
}
// 设置某会话使用的模型（会话级隔离；空 model = 清除该会话指定，回退全局）。返回 { ok, model }
export const setSessionModel = (sessionId, model) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/model`, { method: 'POST', body: JSON.stringify({ model }) })
// 手动重命名会话。返回 { ok, title } —— title 是**服务端归一化后实际入库**的值
// （折叠换行/多余空白、按字符截断），必须用它更新界面，不能回显用户输入的那一份。
export const renameSession = (sessionId, title) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/rename`, { method: 'POST', body: JSON.stringify({ title }) })
// 置顶/取消置顶某工作区（按 cwd；侧栏「置顶」分组）；返回 { pinned, pins }
export const togglePin = (cwd) =>
  api('/api/pins/toggle', { method: 'POST', body: JSON.stringify({ cwd }) })
// 置顶工作区列表（侧栏「置顶」分组）：置顶工作区即使无会话也常驻 list；返回 { pins: [cwd] }
export const getPins = () => api('/api/pins')
// 工作区别名（侧栏显示名，按 cwd）；返回 { names: [{cwd, name}] }
export const getWorkspaceNames = () => api('/api/workspaces/names')
// 重命名工作区（只改显示名，不动真实路径）；name 为空 = 清除别名回落目录名。返回 { names }
export const renameWorkspace = (cwd, name) =>
  api('/api/workspaces/rename', { method: 'POST', body: JSON.stringify({ cwd, name: name || '' }) })
export const getSettings = (cwd) =>
  api(`/api/settings${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ''}`)
export const putSettings = (s) => api('/api/settings', { method: 'PUT', body: JSON.stringify(s) })
/**
 * 模型目录候选查询（models.dev 的本地缓存）。
 *
 * 返回 `{ ready, updated_at, age_secs, results[] }`。`ready: false` = 缓存还没就绪
 * （首次启动且尚未拉取成功），调用方**必须**与「查不到这个模型」区分开：
 * 前者该显示「目录还没就绪，可手动刷新」，后者才是「目录里没有它」。
 * 空 `q` 返回空表（不是全量）。
 */
export const getModelCatalog = (q, limit) => {
  const params = new URLSearchParams()
  params.set('q', String(q || ''))
  if (limit) params.set('limit', String(limit))
  return api(`/api/model-catalog?${params.toString()}`)
}
/** 手动刷新模型目录（不必等下一轮维护）；失败时后端保留现有缓存。 */
export const reloadModelCatalog = () => api('/api/model-catalog/reload', { method: 'POST' })
/**
 * 全部工具清单。
 *
 * 传 `cwd` 时后端返回按 group 分组的内置工具清单；
 * 去掉旧的 policy_source / enabled / gated 标注字段，只保留「存在什么工具」的只读清单。
 * 内置 tools[] 每项新增 group 字段（值域：文件/命令/交互/扩展能力）。
 * `mcp_tools`/`plugin_tools`/`dynamic_tools` 不变。
 */
export const getTools = (cwd) => api(`/api/tools${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ''}`)
/**
 * 体检读数（容量 / 任务 / 外部工具）。判读规则都在 `storageStats.js`。
 *
 * **故意不走 `api()`**：`/api/health` 在降级时返回 **503**，而响应体恰恰是「为什么降级」
 * 的完整读数。按「非 2xx 即失败」处理，等于服务器最不正常的时候界面上什么都看不到
 * （实测正是这样：MCP 有一个连接失败 → 卡片整表 `—`）。所以：能解析出 JSON 就算取到了，
 * 状态本身由 `status` 字段表达；只有拿不到可读响应体才算失败。
 */
export async function getHealth() {
  const res = await fetch('/api/health')
  if (res.status === 401) window.dispatchEvent(new Event(AUTH_REQUIRED_EVENT))
  const body = await res.json().catch(() => null)
  if (!body || typeof body !== 'object') throw new Error(`读数不可用（HTTP ${res.status}）`)
  return body
}
export const getSkills = () => api('/api/skills')
/// 可用命令（内置 + 全局 + 项目级三层层叠）。`cwd` 决定项目级那一层。
export const getCommands = (cwd = '') =>
  api(`/api/commands${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ''}`)
export const getFiles = (sessionId, q) => api(`/api/files?session_id=${encodeURIComponent(sessionId)}&q=${encodeURIComponent(q || '')}`)
export const pickWorkspace = () => api('/api/pick-workspace', { method: 'POST', body: '{}' })
export const newWorkspace = () => api('/api/new-workspace', { method: 'POST', body: '{}' })
// 网页内置文件夹选择器：列出 path 下子目录/文件与父目录（每次一层）+ 基础路径/盘符/书签
// path 省略时后端回落默认基础路径（文档目录）
export const listDirs = (path) => api(`/api/dirs?path=${encodeURIComponent(path || '')}`)
// 目录书签：快速跳转常用工作区
export const addBookmark = (path, name) => api('/api/bookmarks', { method: 'POST', body: JSON.stringify({ path, name: name || '' }) })
export const removeBookmark = (path) => api('/api/bookmarks/remove', { method: 'POST', body: JSON.stringify({ path }) })
export const getRules = (cwd) => api(`/api/rules?cwd=${encodeURIComponent(cwd || '')}`)
// 子代理类型清单 + 增删改（`GET/PUT/DELETE /api/agents`）。
// 与 `/api/modes` 同一套契约：`source` 为 `"builtin"` | `"global"` | `"workspace"`，
// `file` 是该层定义文件绝对路径（内置无文件 = null）；PUT/DELETE 的成功回执带最新清单。
export const getAgents = (cwdOrSessionId) =>
  api(`/api/agents?session_id=${encodeURIComponent(cwdOrSessionId || '')}`)
/** 按工作目录读子代理清单（设置页「子代理」分区用；与按会话读等价，只是寻址方式不同）。
 *  `cwd` 可空：空 = 没有工作区，返回内置 + 全局两层（与 `/api/modes` 同口径）。 */
export const getAgentsByCwd = (cwd) =>
  api(`/api/agents${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ''}`)
/** 读单个类型的完整定义（含 instructions 正文）。
 *  `scope` 给定即**精确读该层**（`project` / `global`）：两层同名时按名读只能拿到
 *  生效的那一份，点全局那行的编辑会加载到项目级的内容——编辑器必须按定义自己所在的层寻址。 */
export const getAgent = (cwd, name, scope) =>
  api(`/api/agents/${encodeURIComponent(name)}?cwd=${encodeURIComponent(cwd || '')}${scope ? `&scope=${encodeURIComponent(scope)}` : ''}`)

/**
 * 子代理类型的**生效工具预览**（只读）：派给它一个任务时它实际能调用哪些工具。
 *
 * 与 `/api/modes/:name/effective` **响应同形**（`allowed` / `blocked` / `external_sources` /
 * `counts`），但**入参判据不同**——这正是它单独存在的原因：
 * 子代理跑在 `default` 模式（**父模式不传染**）、限深 1（不再派生子代理），
 * 因此它看到的清单可能比父任务更宽或更窄。额外的字段：
 * - `declared_tools`：该类型自己声明的白名单；`unrestricted: true` 表示空 = **不限制**
 *   （与模式的三态不同，见 `Agent::tools`）；
 * - `agent` / `builtin` / `source` / `mode` / `read_only`。
 */
export const getAgentEffective = (cwd, name, opts = {}) => {
  const q = new URLSearchParams()
  if (cwd) q.set('cwd', cwd)
  else if (opts.sessionId) q.set('session_id', opts.sessionId)
  const qs = q.toString()
  return api(`/api/agents/${encodeURIComponent(name)}/effective${qs ? `?${qs}` : ''}`)
}
/** 新建/编辑子代理类型：写 `<scope>/<name>.md`（`scope` 缺省 `project`）。
 *  成功返回 `{ ok, name, file, source, agents:[...] }`。 */
export const putAgent = (cwd, name, payload, scope) =>
  api(`/api/agents/${encodeURIComponent(name)}`, {
    method: 'PUT',
    body: JSON.stringify({ cwd: cwd || '', scope: scope || 'project', ...payload }),
  })
/** 删除子代理类型：删该层级 `.md`（`scope` 缺省 `project`）。 */
export const deleteAgent = (cwd, name, scope) =>
  api(`/api/agents/${encodeURIComponent(name)}?cwd=${encodeURIComponent(cwd || '')}${scope ? `&scope=${encodeURIComponent(scope)}` : ''}`, { method: 'DELETE' })
export const getSessionTokens = (id) => api(`/api/sessions/${id}/tokens`)
/**
 * 上下文压缩预览（`GET /api/sessions/:id/compact`）：只估算、不写库。
 * 返回 `{ est_tokens, context_window, auto_threshold_reached, message_count, active_run }`。
 */
export const getCompactPreview = (id) => api(`/api/sessions/${encodeURIComponent(id)}/compact`)
/**
 * 手动压缩上下文（`POST /api/sessions/:id/compact`）。
 *
 * 返回 `{ compacted, dropped_count, tokens_before, tokens_after, summary_id, reason }`。
 * 三种结局必须分开处理（界面上说错一句就是骗人）：
 *  - `compacted=true`  真的写了检查点，前端应重拉消息列表；
 *  - `compacted=false` 库里什么都没改，`reason` 是人话原因（内容太少 / 压不动）；
 *  - HTTP 错误         有任务在跑、未配置模型、摘要或落库失败（历史未被改动）。
 *
 * 4xx 的 `error` 字段就是一句人话（后端刻意不抹成「服务端内部错误」），`api()` 已把它
 * 放进 `Error.message`，调用方直接显示即可。后端是同步的（要等一次摘要 LLM 调用），
 * 因此**不能并发点**：调用方自己置 in-flight 标志禁用按钮，不要指望服务端排队。
 */
export const compactSession = (id) =>
  api(`/api/sessions/${encodeURIComponent(id)}/compact`, { method: 'POST' })
// 大剪贴板文本落盘：把超长粘贴内容写入 <cwd>/.coder/tmp/paste<ts>.txt，返回 {path, abs_path, bytes}
export const savePaste = (sessionId, content) =>
  api('/api/paste', { method: 'POST', body: JSON.stringify({ session_id: sessionId, content }) })

// MCP server 管理（设置页 MCP 分区）
export const getMcpServers = () => api('/api/mcp/servers')
export const mcpAction = (name, action) =>
  api(`/api/mcp/servers/${encodeURIComponent(name)}/${action}`, { method: 'POST', body: '{}' })
export const mcpSetEnabled = (name, enabled) =>
  api(`/api/mcp/servers/${encodeURIComponent(name)}/enabled`, { method: 'POST', body: JSON.stringify({ enabled }) })

// HTTP 工具插件管理（设置页 插件 分区）
// 插件三端点 REST 契约：GET /manifest、POST /tools/<tool>/invoke；配置于 %APPDATA%\coder\plugins.json
export const getPlugins = () => api('/api/plugins/servers')
export const pluginAction = (name, action) =>
  api(`/api/plugins/servers/${encodeURIComponent(name)}/${action}`, { method: 'POST', body: '{}' })
// 注意：插件的 enabled 会写回 plugins.json（持久化）
export const pluginSetEnabled = (name, enabled) =>
  api(`/api/plugins/servers/${encodeURIComponent(name)}/enabled`, { method: 'POST', body: JSON.stringify({ enabled }) })
// 新增/编辑插件（写回 plugins.json）：original_name 存在则为编辑（允许改名），否则新增。
// 返回 { ok, servers }
export const pluginUpsert = (cfg) =>
  api('/api/plugins/servers', { method: 'POST', body: JSON.stringify(cfg) })
// 删除插件（内存 + 写回 plugins.json）；返回 { ok, servers }
export const pluginDelete = (name) =>
  api(`/api/plugins/servers/${encodeURIComponent(name)}`, { method: 'DELETE' })

/**
 * 任务模型（前后端彻底分离）：
 * - POST /api/chat 只「提交」——立即返回 run（后端后台执行，与连接无关）
 * - GET  /api/runs/:id/events 为唯一事件订阅口（SSE，先重放 DB 后实时）
 * - F5 刷新 / 切换会话 / 断网均不影响后台任务；回来重新订阅即恢复
 */
/**
 * 提交任务。
 * @param {string} sessionId
 * @param {string} content
 * @param {Array<{mime:string,data:string}>} [images]
 * @param {string} [mode] 运行模式（模式系统）。取值与后端 `RunMode::parse_requested` 一致：
 *   模式名（如 `'minimal'` 极简）= 该模式的能力与专属指令；
 *   省略 = 默认全能力。取值清单由 `GET /api/modes?cwd=` 给出（不在此硬编码，否则新增模式要改两处）。
 *   非法值与内部回退模式（`'plan'`，由宿主自动套用、不由人选）后端返回 400 而不是降级成默认模式
 *   ——「以为选了受限模式，实际却直接改文件」是最坏的失败。
 */
export const startChat = (sessionId, content, images, mode) =>
  api('/api/chat', {
    method: 'POST',
    body: JSON.stringify({
      session_id: sessionId,
      content,
      images: images || [],
      ...(mode ? { mode } : {}),
    }),
  })
/** 模式清单（模式系统）。只列对外提供的模式（内部回退 `plan` 不在其中）；
 *  每项带 `external`（false = 该模式不加载 MCP / 插件 / 技能），
 *  新增 source（"builtin" | "global" | "workspace"）与 file（该层定义文件绝对路径，无则 null）字段。
 *  响应另带 `dir`（项目级相对目录）与 `global_dir`（全局层绝对目录）。 */
export const getModes = (cwd) =>
  api(`/api/modes${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ''}`)
/** 读取单个模式详情：返回完整字段 + internal + prompt 正文 + dir + global_dir + origin。
 *  `scope` 给定即**精确读该层**（`project` / `global`）：两层同名时按名读只能拿到生效的
 *  那一份，点全局那行的编辑会加载到项目级的内容——编辑器必须按定义自己所在的层寻址。 */
export const getMode = (cwd, name, scope) =>
  api(`/api/modes/${encodeURIComponent(name)}?cwd=${encodeURIComponent(cwd || '')}${scope ? `&scope=${encodeURIComponent(scope)}` : ''}`)
/** 新建/编辑模式：写 `<scope>/<name>.md`（`scope` 缺省 `project`）。
 *  成功返回 { ok:true, name, file, source, modes:[...] }，
 *  modes 是更新后的完整对外清单，与 GET /api/modes 的 modes 数组同形。
 *  `scope='global'` 时后端的 cwd 可空（全局层不依赖工作区）。 */
export const putMode = (cwd, name, payload, scope) =>
  api(`/api/modes/${encodeURIComponent(name)}`, {
    method: 'PUT',
    body: JSON.stringify({ cwd: cwd || '', scope: scope || 'project', ...payload }),
  })
/** 删除模式：删该层级的 `.md` 文件（`scope` 缺省 `project`）。
 *  成功返回 { ok:true, name, file, modes:[...] }。 */
export const deleteMode = (cwd, name, scope) =>
  api(`/api/modes/${encodeURIComponent(name)}?cwd=${encodeURIComponent(cwd || '')}${scope ? `&scope=${encodeURIComponent(scope)}` : ''}`, { method: 'DELETE' })

/**
 * 生效工具预览（**只读**）：该模式下实际会下发哪些工具、被哪一层拦下。
 *
 * 判据与真实下发完全同源（后端 `agent::assemble_tool_defs` + `Pipeline::check`），
 * 因此它不会与真实行为分叉。响应字段：
 * - `mode`（请求的名字）/ `effective_mode`（真正生效的；工作区目录不存在时是 `plan`）
 * - `workspace_missing` / `read_only` / `external` / `roster`（null = 不裁剪）
 * - `allowed[{name,group,source}]` / `blocked[{name,layer,reason}]`，`layer` ∈ `mode`|`agent_type`
 * - `external_sources{mcp[],plugins[]}`：**只读**状态，未连接的来源列不出具体工具名
 * - `counts{candidates,allowed,blocked}`
 *
 * @param {object} [opts] `{ sessionId, agent, goal }`：
 *   `agent` 叠上某个子代理类型的 `tools`（第二条轴，看子代理实际能拿到什么）；
 *   `goal` 按「活跃长期目标的当前轮」算（决定 `finish_goal` 是否进候选集）。
 */
export const getModeEffective = (cwd, name, opts = {}) => {
  const q = new URLSearchParams()
  if (cwd) q.set('cwd', cwd)
  else if (opts.sessionId) q.set('session_id', opts.sessionId)
  if (opts.agent) q.set('agent', opts.agent)
  if (opts.goal) q.set('goal', 'true')
  const qs = q.toString()
  return api(`/api/modes/${encodeURIComponent(name)}/effective${qs ? `?${qs}` : ''}`)
}
export const getActiveRun = (sessionId) => api(`/api/sessions/${sessionId}/active-run`)

/**
 * 指令预览（只读）：返回该模式 / 子代理类型**最终下发给模型的 system 全文**
 * （环境与项目上下文占位符已替换），与真实运行同源。
 *
 * @param {'mode'|'agent'} kind
 * @param {string} name 模式名（空 = 默认模式）或子代理类型名
 * @param {string} cwd 工作区；缺省用 `opts.sessionId` 反查
 */
export const getPromptPreview = (kind, name, cwd, opts = {}) => {
  const q = new URLSearchParams()
  if (cwd) q.set('cwd', cwd)
  else if (opts.sessionId) q.set('session_id', opts.sessionId)
  if (kind) q.set('kind', kind)
  if (name) q.set('name', name)
  return api(`/api/prompt/preview?${q.toString()}`)
}

/// 开启长期目标（goal）：后端创建 goal + 首轮 run 并立即后台执行。
/// `{ objective, mode?, images? }`。返回 goal 记录（含 id/status/turns/max_turns/token_budget）。
///
/// **`mode` 必须传**（2026-10-15 修，用户报的缺陷）：goal 首轮也是一次任务提交，
/// 与会话锁定同一口径——未锁定的会话用它锁成用户选的那个模式。
/// 旧实现不传（后端回落 `None` = 默认全能力），于是「用 /goal 会强制切换成默认 mode，
/// 用户想用的自定义 mode 被丢弃」：首轮 run 的 system 是默认模式的、并把会话锁死为它。
/// 会话已有锁定值时后端一律用锁定值（传不同值会 409，与 `POST /api/chat` 同口径）。
/// 会话已有进行中的目标 / 会话忙 / 会话不存在 → 抛错（原文可显示）。
///
/// 完成标准（`done_when`）已于 2026-10-18 整体移除：界面上从来没有输入入口，
/// 留着只会让每一轮提示词都多出一句不携带任何用户信息的固定说明。
export const startGoal = (sessionId, objective, mode, images) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/goal`, {
    method: 'POST',
    body: JSON.stringify({
      objective,
      ...(mode ? { mode } : {}),
      // 图片只在真有图时发：空数组会让请求体无谓变大，也与其它三个入口的形态不一致。
      ...(images && images.length ? { images } : {}),
    }),
  })

/// 会话最近一条长期目标（任意状态）；无则 null。前端卡片据此显示进度/报告。
export const getGoal = (sessionId) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/goal`)

/// 停止长期目标：goal → cancelled 并取消当前轮 run。返回更新后的 goal。
export const cancelGoal = (goalId) =>
  api(`/api/goals/${encodeURIComponent(goalId)}/cancel`, { method: 'POST', body: '{}' })

/// 修改进行中目标的描述（目标条「修改目标」）。当前轮不受影响，下一轮续跑读新描述。
/// 终态目标 → 409；空/超长 → 400。
export const editGoal = (goalId, objective) =>
  api(`/api/goals/${encodeURIComponent(goalId)}`, {
    method: 'PATCH',
    body: JSON.stringify({ objective }),
  })

/// 删除目标：活跃目标先停止当前轮再删行；终态目标直接删（关闭这条历史卡片）。
export const deleteGoal = (goalId) =>
  api(`/api/goals/${encodeURIComponent(goalId)}`, { method: 'DELETE' })

/// 恢复目标（目标条「恢复」）。两条分支**语义不同**（后端 `goal::resume` 一处判据）：
/// - `paused` → **原地续跑**：轮次、已用 token 与计量起点全部保留，从被中断的那一轮接着跑；
///   因配额耗尽而暂停的，先按 `goal_resume_turns` 续期。
/// - `cancelled` / `failed` / `blocked` → **新周期**：轮数从 1 起、已用 token 清零，
///   轮数上限与预算按恢复时刻的设置重新快照。
/// 历史消息与上一周期的结论卡都保留。
///
/// `note` = 恢复时塞给模型的一句话（后端以 `<user_note>` 块注入新一轮提示词，
/// 优先级高于续跑样板）。省略 = 不注入。
/// 进行中 / 草稿待审批 / 已达成 / 不存在 / 会话已有活跃目标 / 会话忙 → 抛错（原文可显示）。
export const resumeGoal = (goalId, note) =>
  api(`/api/goals/${encodeURIComponent(goalId)}/resume`, {
    method: 'POST',
    body: JSON.stringify(note && String(note).trim() ? { note: String(note).trim() } : {}),
  })

/// 暂停目标（目标条「暂停」）：`active` → `paused` 并取消当前轮 run。
/// 与 `cancelGoal`（放弃，不可恢复）的区别：暂停可随时恢复，且**轮次与用量保留**。
/// 只有进行中的目标能暂停（其余状态 → 409，原文可显示）。
export const pauseGoal = (goalId) =>
  api(`/api/goals/${encodeURIComponent(goalId)}/pause`, { method: 'POST', body: '{}' })

export const cancelRun = (runId) => api(`/api/runs/${runId}/cancel`, { method: 'POST', body: '{}' })

/// 提交对 `ask_user_question` 的回答（唤醒那个正在阻塞的工具调用）。
///
/// `payload` 与后端 `ask::Submission` 同形：`{ call_id, cancelled, note, answers }`
/// （构造见 `askCard.js::buildSubmission` / `buildDecline`，不要手写）。
///
/// 失败语义（后端状态码）：409 = 该提问已结束（已回答/已超时/服务重启过），
/// 400 = 载荷不合法（选项过期），404 = 任务不存在。三者都是**不可重试**的，
/// 调用方应刷新视图而不是重发。
export const answerAsk = (runId, payload) =>
  api(`/api/runs/${encodeURIComponent(runId)}/answer`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })

/// 审批 `submit_goal_draft` 提交的目标草稿（唤醒那个正在阻塞的工具调用）。
///
/// `payload` 与后端 `draft::ReviewReq` 同形：`{ call_id, approve, feedback }`
/// （构造见 `goalDraft.js::buildApprove` / `buildFeedback`，不要手写）。
///
/// 寻址用 **run id**（不是 goal id）：前端只有工具行上的 `run_id` 与 `call_id`，
/// 与 `answerAsk` 同一手法。批准后后端会自己把目标推进到执行轮，调用方**不需要**
/// 再发任何请求（但仍要 `goalCtl.refresh()` 更新目标条）。
///
/// 失败语义：404 = 该草稿审批已结束（已批准/已超时自动批准/任务已结束）；
/// 400 = 载荷不合法（反馈为空或超长）；409 = 该草稿属于别的任务（页面过期）。
/// 三者都**不可重试**，调用方应刷新视图。
export const reviewGoalDraft = (runId, payload) =>
  api(`/api/runs/${encodeURIComponent(runId)}/draft`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
/**
 * 任务轻量状态（**不建流**）：`{ id, status, phase, seq, terminal, error }`。
 *
 * 为什么不用 SSE 拿这个信息：浏览器对后台标签页会节流定时器并掐断/限制 EventSource
 * 及其自动重连，所以「界面已过期」这件事本身无法从事件流里察觉。这是一条普通短请求，
 * 由前台心跳与「回到前台」探测主动调用，用来判断事件流是否还跟得上。
 *
 * `seq` 即 `/api/runs/:id/events?since=` 的游标（同源 `run_events.id`）：
 * 据此可无缝重订阅，既不丢事件也不重复建流。
 */
export const getRunStatus = (runId) =>
  api(`/api/runs/${encodeURIComponent(runId)}/status`)

/**
 * 运行中插入消息（任务纠偏/信息补充）。
 * - 不在流式生成中途硬中断，而在**当前一轮 LLM 请求完成后的边界**注入；
 * - 任务已终态时后端返回 409（调用方应改用普通提交）。
 * 返回 202 { id, run_id, content, images, consumed, message_id, created_at }
 */
export const insertRunInput = (runId, content, images) =>
  api(`/api/runs/${encodeURIComponent(runId)}/input`, {
    method: 'POST',
    body: JSON.stringify({ content, images: images || [] }),
  })

/**
 * 任务列表（任务管理面板）：按创建时间倒序，可按会话/状态过滤。
 *
 * 返回 `{ runs: [...], limit, stats: { active, queued, active_entries } }`。
 * `stats` 是**全局计数**（不受 limit 与过滤影响），面板据此显示「正在跑/排队」总量。
 * 此前 run 只有「单条」与「会话最新一条」两个读取口，被中断/取消/失败的历史任务查不到，
 * 本函数打开的正是这块空白。
 *
 * @param {object} [opts] `{ sessionId, status, limit, includeSubagents }`
 */
export const getRuns = (opts = {}) => {
  const q = new URLSearchParams()
  if (opts.sessionId) q.set('session_id', opts.sessionId)
  if (opts.status) q.set('status', opts.status)
  if (opts.limit) q.set('limit', String(opts.limit))
  if (opts.includeSubagents) q.set('include_subagents', 'true')
  const s = q.toString()
  return api(`/api/runs${s ? `?${s}` : ''}`)
}

/** 重试一个终态任务（复制原始输入新建 run）。非终态返回 409。返回 202 Run */
export const retryRun = (runId) =>
  api(`/api/runs/${encodeURIComponent(runId)}/retry`, { method: 'POST', body: '{}' })

/**
 * 本任务改过哪些文件（快照清单）。返回 `{ run_id, changes: [...], undoable }`。
 *
 * `undoable=false` 时前端不显示撤销入口：没改过文件，或改动当初都没镜像成
 * （超限 / 失败）——显示一个点了什么都不会发生的按钮比不显示更糟。
 */
export const getRunChanges = (runId) => api(`/api/runs/${encodeURIComponent(runId)}/changes`)

/**
 * 本会话「最近一次动过文件、且已结束」的任务的改动清单。
 * 载荷与 `getRunChanges` **逐字同形**（`{ run_id, changes, undoable }`，无结果时
 * `run_id` 为 null、`undoable` 为 false），所以前端只需要一份判据。
 *
 * 为什么需要：撤销入口原先只在任务结束那一刻出现，刷新或切走再回来就没了——
 * 而那恰恰是最需要它的时刻（人往往过一阵才想起「刚才那次改动我不想要」）。
 */
export const getSessionLastChanges = (sessionId) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/last-changes`)

/**
 * 撤销本任务的文件改动（把文件恢复成任务开始前的样子）。仅终态任务，运行中返回 409。
 *
 * 返回 `{ run_id, did_something, scope: 'all'|'selected', results: [...] }`。
 * **逐文件**报告而不是一个整体成功标志：一处没撤回来也必须看得见。
 *
 * `paths` 省略 = 撤全部（旧行为）；给数组 = 只撤点选那几个，值必须是 `/changes` 里**原样**的
 * `path`（后端按登记键精确比对）。点错路径或点了未镜像的行一律 400 —— 静默忽略会让人以为已经撤了。
 * 后端回显 `scope`，界面据此说明撤了什么，而不是从条数反推。
 */
export const undoRun = (runId, paths) => {
  // 空数组**不能**退化成「撤全部」：那正好把用户点的安全子集操作变成最危险的那一种。
  // 后端也会以 400 拒绝空数组，但在这里就拦住，比发出去等一个错误更快也更容易定位。
  if (Array.isArray(paths) && paths.length === 0) {
    return Promise.reject(new Error('子集撤销的路径列表为空，已拒绝发送（空列表不等于撤全部）'))
  }
  return api(`/api/runs/${encodeURIComponent(runId)}/undo`, {
    method: 'POST',
    body: JSON.stringify(Array.isArray(paths) ? { paths } : {}),
  })
}

/**
 * 后台任务清单（`run_background` 启动的 shell 进程）。
 *
 * 返回 `{ tasks: [...], stats: { total, running }, durable: false }`。
 * `durable: false` 是**如实声明**：任务注册表仅存内存，进程重启即丢，
 * 空列表不等于「从未跑过任务」。
 */
export const getBackgroundTasks = (opts = {}) => {
  const q = new URLSearchParams()
  if (opts.status) q.set('status', opts.status)
  if (opts.limit) q.set('limit', String(opts.limit))
  const s = q.toString()
  return api(`/api/tasks${s ? `?${s}` : ''}`)
}

/** 终止一个后台任务（整个进程树）。不存在返回 404 */
export const cancelBackgroundTask = (taskId) =>
  api(`/api/tasks/${encodeURIComponent(taskId)}/cancel`, { method: 'POST', body: '{}' })

/**
 * 排队提交任务：当前任务完成后自动执行（FIFO）。
 * 与 startChat 的区别：会话忙时 startChat 返回 409，本接口入队等待。
 * `mode` 同 startChat（`'plan'` = 只读）：队列条目自带模式，出队时原样落成 run，
 * 否则「排队的只读任务」会在真正开始时悄悄变成全能力。
 * 返回 202 { id, session_id, content, images, mode?, created_at }
 */
export const queueChat = (sessionId, content, images, mode) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/queue`, {
    method: 'POST',
    body: JSON.stringify({ content, images: images || [], ...(mode ? { mode } : {}) }),
  })

/** 会话待执行队列（顺序即执行顺序）。返回 { queue: [...] } */
export const getQueue = (sessionId) => api(`/api/sessions/${encodeURIComponent(sessionId)}/queue`)

/** 撤销一条排队任务（尚未开始）。返回 204 */
export const removeQueuedChat = (sessionId, queueId) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/queue/${queueId}`, { method: 'DELETE' })

/**
 * 修改一条排队中的任务（尚未开始执行）。
 *
 * **只改正文**：图片与只读标记（`mode`）由服务端原样保留 —— 编辑顺带改模式，
 * 就是「排队的只读任务在开始前被静默升级为全能力」的入口，所以请求体里刻意不带 mode。
 * 想换模式请撤销后重新排队。
 *
 * 返回 200 + 服务端落库后的条目（用**响应**回填列表，别回显自己提交的那一份）。
 * 条目已被出队开始执行 / 已被撤销 / 不属于该会话 → 404：调用方应刷新队列后如实告知，
 * 此时改这条任务要改用 `insertRunInput`（它已经在跑了）。
 */
export const updateQueuedChat = (sessionId, queueId, content) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/queue/${queueId}`, {
    method: 'PATCH',
    body: JSON.stringify({ content }),
  })

/**
 * 订阅任务事件流（SSE，EventSource）。
 * - 服务端先重放 DB（事件日志，含刷新前已产生的事件），再发实时增量；
 * - EventSource 断线自动重连 + Last-Event-ID 断点续传（网络抖动/睡眠免费恢复）；
 * - 收到终态事件（done/error/cancelled）后调用方主动 close，避免无谓重连。
 *
 * 浏览器限制（**这是「切后台再回来就卡住」的根因**）：后台标签页的 EventSource
 * 会被节流甚至掐断，自动重连同样受节流约束，因此事件流「静默失效」时前端无法自行察觉。
 * 两点让调用方重新掌握主动权：
 * - `since`：首次连接的重放起点。重订阅/从后台回来时传 **0**——浏览器可能已丢掉
 *   `last-event-id`，从 0 重放才能让界面完整重建；传别的值会被服务端补发终态摘要，
 *   前端会误判「任务已结束」。断线自动重连不受影响（仍走 Last-Event-ID）。
 * - `onClose(reason)`：只在订阅**因自身原因关闭**时回调，reason ∈
 *   `terminal`（收到终态事件，正常收尾）/ `source-closed`（EventSource 进入 CLOSED，
 *   无法自动恢复）。调用方据此把「流已不可信」暴露出来，进而用 `getRunStatus` 复核。
 *
 * @param {string} runId 任务 id
 * @param {(ev: object) => void} onEvent 事件回调（type: delta/tool_start/tool_result/subagent_* 、usage/error/done/cancelled）
 * @param {() => void} [onEnd] 终态收尾（复位 busy/刷新侧栏）
 * @param {{since?: number, onClose?: (reason: string) => void}} [options]
 * @returns {EventSource} 调用方负责 close 的订阅句柄
 */
export function subscribeRun(runId, onEvent, onEnd, options = {}) {
  // 首次连接的重放起点：调用方已知「我的 last-event-id 已被浏览器丢掉」时（重订阅、
  // 从后台回来重建流），从最初开始重放整个事件日志，保证界面能完整重建；
  // 否则服务端会补发一条终态摘要，前端会据此误判「任务已结束」。
  const replayFrom = Number.isFinite(options.since) ? options.since : 0
  const es = new EventSource(`/api/runs/${runId}/events?since=${replayFrom}`)
  let ended = false
  const closeOnce = (reason) => {
    if (ended) return
    ended = true
    options.onClose?.(reason)
  }
  const finishOnce = () => {
    if (!onEnd) return
    const finish = onEnd
    onEnd = null
    finish()
  }
  // 事件必须按到达顺序串行处理（打字机队列排空等语义依赖顺序），用 promise 链模拟背压。
  // 终态事件排到链尾收尾；source-closed 则立即收尾，保留原有时序。
  let chain = Promise.resolve()
  es.onmessage = (ev) => {
    let event
    try { event = JSON.parse(ev.data) } catch { return }
    // `error` 既可能是中途提示（例如 max_tokens 后仍会继续收尾），只有明确
    // terminal=true 的错误才表示任务终态；否则过早 close 会丢掉后续 done 事件。
    const terminal = event.type === 'done' || event.type === 'cancelled' || event.terminal === true
    // 即使渲染回调因单条异常事件抛错，终态也必须复位 busy；否则输入框会永久显示
    // 「Agent 执行中」并保留停止按钮。把 onEnd 接到同一条 promise 链的 catch 之后，
    // 同时确保它最多执行一次。
    chain = chain
      .then(() => onEvent(event))
      .catch((error) => {
        console.error('[coder] run event handling failed', error)
      })
    if (terminal) {
      closeOnce('terminal')
      es.close()
      chain = chain.then(finishOnce)
    }
  }
  es.onerror = () => {
    // 显式 close 后 readyState 为 CLOSED；网络抖动时 EventSource 会保持 CONNECTING
    // 并自动重连，不能在这里误收尾。服务端对「终态且事件已回收」会发送 terminal 事件，
    // 因此 CLOSED 仅作为没有任何可重放终态事件时的最后兜底。
    if (es.readyState === EventSource.CLOSED && !ended) {
      closeOnce('source-closed')
      finishOnce()
    }
  }
  return es
}