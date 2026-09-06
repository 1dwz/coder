// 极简 API 封装 + SSE 流式解析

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
export const getMessages = (id) => api(`/api/sessions/${id}/messages`)
export const createSession = (cwd) => api('/api/session', { method: 'POST', body: JSON.stringify({ cwd }) })
export const deleteSession = (id) => api(`/api/sessions/${id}`, { method: 'DELETE' })
export const getSettings = () => api('/api/settings')
export const putSettings = (s) => api('/api/settings', { method: 'PUT', body: JSON.stringify(s) })
export const getTools = () => api('/api/tools')
export const getSkills = () => api('/api/skills')
export const getFiles = (sessionId, q) => api(`/api/files?session_id=${encodeURIComponent(sessionId)}&q=${encodeURIComponent(q || '')}`)
export const pickWorkspace = () => api('/api/pick-workspace', { method: 'POST', body: '{}' })
export const newWorkspace = () => api('/api/new-workspace', { method: 'POST', body: '{}' })

/**
 * POST /api/chat 并逐行解析 SSE data: 事件，回调 onEvent(obj)。
 * 返回 Promise<void>，流结束即 resolve。
 */
export async function streamChat(sessionId, content, onEvent, signal) {
  const res = await fetch('/api/chat', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ session_id: sessionId, content }),
    signal,
  })
  if (!res.ok) {
    let msg = `${res.status}`
    try { msg = (await res.json()).error || msg } catch { /* ignore */ }
    throw new Error(msg)
  }
  const reader = res.body.getReader()
  const decoder = new TextDecoder()
  let buf = ''
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    buf += decoder.decode(value, { stream: true })
    const lines = buf.split('\n')
    buf = lines.pop()
    for (const line of lines) {
      const trimmed = line.trim()
      if (trimmed.startsWith('data:')) {
        try { onEvent(JSON.parse(trimmed.slice(5).trim())) } catch { /* 跳过坏行 */ }
      }
    }
  }
}
