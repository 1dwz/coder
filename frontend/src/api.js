// 极简 API 封装 + 任务事件 SSE 订阅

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
    throw new Error(msg)
  }
  if (res.status === 204) return null
  return res.json()
}

export const getSessions = () => api('/api/sessions')
export const getMessages = (id, options = {}) => {
  const params = new URLSearchParams()
  if (options.includeSuperseded) params.set('include_superseded', 'true')
  const query = params.toString()
  return api(`/api/sessions/${id}/messages${query ? `?${query}` : ''}`)
}
export const createSession = (cwd) => api('/api/session', { method: 'POST', body: JSON.stringify({ cwd }) })
export const deleteSession = (id) => api(`/api/sessions/${id}`, { method: 'DELETE' })
// 设置某会话使用的模型（会话级隔离；空 model = 清除该会话指定，回退全局）。返回 { ok, model }
export const setSessionModel = (sessionId, model) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/model`, { method: 'POST', body: JSON.stringify({ model }) })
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
export const getSettings = () => api('/api/settings')
export const putSettings = (s) => api('/api/settings', { method: 'PUT', body: JSON.stringify(s) })
export const getTools = () => api('/api/tools')
export const getSkills = () => api('/api/skills')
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
// 子代理类型清单（内置 general/research + .coder/agents/ 自定义）；返回元数据，无指令正文
export const getAgents = (sessionId) =>
  api(`/api/agents?session_id=${encodeURIComponent(sessionId || '')}`)
export const getSessionTokens = (id) => api(`/api/sessions/${id}/tokens`)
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
export const startChat = (sessionId, content, images) =>
  api('/api/chat', {
    method: 'POST',
    body: JSON.stringify({ session_id: sessionId, content, images: images || [] }),
  })
export const getActiveRun = (sessionId) => api(`/api/sessions/${sessionId}/active-run`)
export const cancelRun = (runId) => api(`/api/runs/${runId}/cancel`, { method: 'POST', body: '{}' })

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
 * 排队提交任务：当前任务完成后自动执行（FIFO）。
 * 与 startChat 的区别：会话忙时 startChat 返回 409，本接口入队等待。
 * 返回 202 { id, session_id, content, images, created_at }
 */
export const queueChat = (sessionId, content, images) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/queue`, {
    method: 'POST',
    body: JSON.stringify({ content, images: images || [] }),
  })

/** 会话待执行队列（顺序即执行顺序）。返回 { queue: [...] } */
export const getQueue = (sessionId) => api(`/api/sessions/${encodeURIComponent(sessionId)}/queue`)

/** 撤销一条排队任务（尚未开始）。返回 204 */
export const removeQueuedChat = (sessionId, queueId) =>
  api(`/api/sessions/${encodeURIComponent(sessionId)}/queue/${queueId}`, { method: 'DELETE' })

/**
 * 订阅任务事件流（SSE，EventSource）。
 * - 服务端先重放 DB（事件日志，含刷新前已产生的事件），再发实时增量；
 * - EventSource 断线自动重连 + Last-Event-ID 断点续传（网络抖动/睡眠免费恢复）；
 * - 收到终态事件（done/error/cancelled）后调用方主动 close，避免无谓重连。
 *
 * @param {string} runId 任务 id
 * @param {(ev: object) => void} onEvent 事件回调（type: delta/tool_start/tool_result/subagent_* 、usage/error/done/cancelled）
 * @param {() => void} [onEnd] 终态收尾（复位 busy/刷新侧栏）
 * @returns {EventSource} 调用方负责 close 的订阅句柄
 */
export function subscribeRun(runId, onEvent, onEnd, options = {}) {
  const since = Number.isFinite(options.since) ? options.since : 0
  const es = new EventSource(`/api/runs/${runId}/events?since=${since}`)
  let ended = false
  // 事件必须按到达顺序串行处理（打字机队列排空等语义依赖顺序），用 promise 链模拟背压
  let chain = Promise.resolve()
  es.onmessage = (ev) => {
    let event
    try { event = JSON.parse(ev.data) } catch { return }
    const terminal = event.type === 'done' || event.type === 'error' || event.type === 'cancelled'
    // 即使渲染回调因单条异常事件抛错，终态也必须复位 busy；否则输入框会永久显示
    // 「Agent 执行中」并保留停止按钮。把 onEnd 接到同一条 promise 链的 catch 之后，
    // 同时确保它最多执行一次。
    chain = chain
      .then(() => onEvent(event))
      .catch((error) => {
        console.error('[coder] run event handling failed', error)
      })
    if (terminal) {
      ended = true
      es.close()
      if (onEnd) {
        chain = chain.then(() => {
          if (onEnd) {
            const finish = onEnd
            onEnd = null
            finish()
          }
        })
      }
    }
  }
  es.onerror = () => {
    // 服务端已收尾（重放完且任务终态）：EventSource 进入 CLOSED，通知收尾防卡。
    // 终态事件路径已排队 onEnd；这里仅处理没有收到终态事件的异常收尾。
    if (es.readyState === EventSource.CLOSED && !ended) {
      ended = true
      if (onEnd) {
        const finish = onEnd
        onEnd = null
        finish()
      }
    }
  }
  return es
}