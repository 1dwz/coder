import React, { useEffect, useRef, useState } from 'react'
import {
  getSessions, getMessages, createSession, deleteSession,
  getSettings, putSettings, getTools, streamChat, pickWorkspace, newWorkspace,
} from './api.js'

// ---------- 极简 markdown：段落 + ``` 代码块 ----------
function renderContent(text) {
  if (!text) return null
  const parts = text.split(/```/)
  return parts.map((part, i) => {
    if (i % 2 === 1) {
      // 代码块：首行可能是语言名
      const nl = part.indexOf('\n')
      const code = nl === -1 ? part : part.slice(nl + 1)
      return <pre key={i} className="code-block"><code>{code.replace(/\n$/, '')}</code></pre>
    }
    return <span key={i} className="whitespace-pre-wrap">{part}</span>
  })
}

function ToolCard({ ev }) {
  const isResult = ev.type === 'tool_result'
  return (
    <div className={`tool-card ${isResult ? 'tool-result' : 'tool-start'}`}>
      <div className="tool-card-head">
        <span className={isResult ? 'dot ok' : 'dot run'} />
        {isResult ? '工具执行完成' : '正在运行工具'}
        <code className="tool-name">{ev.tool}</code>
      </div>
      {ev.args && (
        <details>
          <summary>参数</summary>
          <pre>{JSON.stringify({ ...ev.args, cwd: undefined }, null, 2)}</pre>
        </details>
      )}
      {ev.result && (
        <details open>
          <summary>结果</summary>
          <pre>{ev.result}</pre>
        </details>
      )}
    </div>
  )
}

function MessageView({ msg }) {
  if (msg.role === 'user') {
    return <div className="msg user"><div className="bubble">{renderContent(msg.content)}</div></div>
  }
  if (msg.role === 'assistant') {
    return <div className="msg assistant"><div className="bubble">{renderContent(msg.content)}</div></div>
  }
  // tool
  return (
    <div className="msg tool">
      <div className="tool-card tool-result">
        <div className="tool-card-head"><span className="dot ok" />工具执行完成<code className="tool-name">{msg.tool_name}</code></div>
        {msg.tool_args && (
          <details><summary>参数</summary><pre>{msg.tool_args}</pre></details>
        )}
        {msg.tool_result && (
          <details open><summary>结果</summary><pre>{msg.tool_result}</pre></details>
        )}
      </div>
    </div>
  )
}

export default function App() {
  const [sessions, setSessions] = useState([])
  const [tools, setTools] = useState([])
  const [current, setCurrent] = useState(null)   // session 对象
  const [messages, setMessages] = useState([])
  const [input, setInput] = useState('')
  const [busy, setBusy] = useState(false)
  const [showNew, setShowNew] = useState(false)
  const [settings, setSettings] = useState(null)
  const [showSettings, setShowSettings] = useState(false)
  const [showTools, setShowTools] = useState(false)
  const [error, setError] = useState('')
  const bottomRef = useRef(null)
  const abortRef = useRef(null)

  const refreshSessions = () => getSessions().then(setSessions).catch((e) => setError(String(e)))
  const refreshTools = () => getTools().then(setTools).catch(() => {})

  useEffect(() => {
    refreshSessions()
    refreshTools()
    const t = setInterval(refreshTools, 8000) // 插件热替换后自动刷新状态
    return () => clearInterval(t)
  }, [])

  useEffect(() => { bottomRef.current?.scrollIntoView({ behavior: 'smooth' }) }, [messages])

  async function openSession(s) {
    setCurrent(s)
    try { setMessages(await getMessages(s.id)) } catch (e) { setError(String(e)) }
  }

  async function startSession(cwd) {
    if (!cwd) return
    try {
      const s = await createSession(cwd)
      setShowNew(false)
      await refreshSessions()
      setCurrent(s); setMessages([])
    } catch (e) { setError(String(e.message || e)) }
  }

  // 弹出原生文件夹选择对话框
  async function handlePickWorkspace() {
    try {
      const r = await pickWorkspace()
      if (!r.cwd) return // 用户取消
      await startSession(r.cwd)
    } catch (e) { setError(String(e.message || e)) }
  }

  // 使用默认工作区 ~/.coder/workspace/日期
  async function handleNewWorkspace() {
    try {
      const r = await newWorkspace()
      await startSession(r.cwd)
    } catch (e) { setError(String(e.message || e)) }
  }

  async function handleDelete(s, ev) {
    ev.stopPropagation()
    try {
      await deleteSession(s.id)
      if (current?.id === s.id) { setCurrent(null); setMessages([]) }
      refreshSessions()
    } catch (e) { setError(String(e)) }
  }

  async function handleSend() {
    if (!current || !input.trim() || busy) return
    const content = input.trim()
    setInput(''); setBusy(true); setError('')
    setMessages((m) => [...m, { id: Date.now(), role: 'user', content },
      { id: Date.now() + 1, role: 'assistant', content: '', streaming: true }])
    const ctrl = new AbortController()
    abortRef.current = ctrl
    const idx = (i) => i
    try {
      await streamChat(current.id, content, (ev) => {
        setMessages((prev) => {
          const copy = [...prev]
          const last = copy[copy.length - 1]
          if (ev.type === 'delta') {
            copy[idx(copy.length - 1)] = { ...last, content: (last.content || '') + ev.text }
          } else if (ev.type === 'tool_start') {
            copy.splice(copy.length - 1, 0, { id: `t-${ev.call_id}-${Date.now()}`, role: 'tool', tool_name: ev.tool, tool_args: JSON.stringify(ev.args) })
          } else if (ev.type === 'tool_result') {
            const ti = copy.findIndex((m) => m.role === 'tool' && m.tool_name === ev.tool && m.tool_result === undefined)
            if (ti >= 0) copy[ti] = { ...copy[ti], tool_result: ev.result }
          } else if (ev.type === 'error') {
            copy[idx(copy.length - 1)] = { ...last, content: (last.content || '') + `\n\n[错误] ${ev.message}` }
          } else if (ev.type === 'done') {
            if (ev.text && last.content !== ev.text) {
              copy[idx(copy.length - 1)] = { ...last, content: ev.text }
            }
          }
          return copy
        })
      }, ctrl.signal)
    } catch (e) {
      if (e.name !== 'AbortError') setError(String(e.message || e))
    } finally {
      setBusy(false)
      setMessages((prev) => prev.map((m) => (m.streaming ? { ...m, streaming: false } : m)))
      refreshSessions()
    }
  }

  async function openSettings() {
    setSettings(await getSettings())
    setShowSettings(true)
  }

  async function saveSettings() {
    try {
      await putSettings(settings)
      setShowSettings(false)
    } catch (e) { setError(String(e.message || e)) }
  }

  // 侧边栏按工作目录分组
  const groups = {}
  for (const s of sessions) (groups[s.cwd] = groups[s.cwd] || []).push(s)

  return (
    <div className="layout">
      <aside className="sidebar">
        <div className="brand">⚙ Coder</div>
        <button className="btn primary full" onClick={() => setShowNew(true)}>＋ 新建任务</button>
        <div className="session-list">
          {Object.entries(groups).map(([cwd, list]) => (
            <div key={cwd} className="group">
              <div className="group-title" title={cwd}>📁 {list[0].title}</div>
              {list.map((s) => (
                <div key={s.id}
                  className={`session ${current?.id === s.id ? 'active' : ''}`}
                  onClick={() => openSession(s)}>
                  <span className="s-time">{s.created_at.slice(5, 16).replace('T', ' ')}</span>
                  <span className="s-del" onClick={(e) => handleDelete(s, e)}>✕</span>
                </div>
              ))}
            </div>
          ))}
          {sessions.length === 0 && <div className="empty">暂无会话</div>}
        </div>
        <div className="sidebar-footer">
          <button className="btn full" onClick={() => setShowTools(true)}>🔌 插件 ({tools.length})</button>
          <button className="btn full" onClick={openSettings}>⚙ 设置</button>
        </div>
      </aside>

      <main className="main">
        {current ? (
          <>
            <div className="chat-head">
              <span>工作目录</span>
              <code>{current.cwd}</code>
            </div>
            <div className="messages">
              {messages.map((m) => <MessageView key={m.id} msg={m} />)}
              {messages.length === 0 && <div className="empty">开始你的第一个任务 →</div>}
              <div ref={bottomRef} />
            </div>
            <div className="composer">
              <textarea
                value={input}
                placeholder={busy ? 'Agent 执行中…' : '输入任务，例如：列出这个目录的文件'}
                disabled={busy}
                onChange={(e) => setInput(e.target.value)}
                onKeyDown={(e) => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); handleSend() } }}
              />
              <button className="btn primary" disabled={busy || !input.trim()} onClick={handleSend}>
                {busy ? '…' : '发送'}
              </button>
            </div>
          </>
        ) : (
          <div className="empty big">
            <h2>Coder — AI 编程服务器</h2>
            <p>网页即 GUI。选择或新建一个任务会话，工作目录即执行隔离边界。</p>
            <button className="btn primary" onClick={() => setShowNew(true)}>＋ 新建任务</button>
          </div>
        )}
        {error && <div className="error-bar" onClick={() => setError('')}>{error}（点击关闭）</div>}
      </main>

      {showNew && (
        <div className="modal-mask" onClick={() => setShowNew(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>新建任务</h3>
            <p className="hint" style={{ marginTop: 0 }}>选择任务的工作区（即执行隔离边界），无需手动输入路径。</p>
            <div className="new-actions">
              <button className="btn primary full" onClick={handlePickWorkspace}>📂 打开已有工作区…</button>
              <button className="btn full" onClick={handleNewWorkspace}>
                ✨ 新建工作区
                <div className="sub">~/.coder/workspace/{new Date().toISOString().slice(0, 10)}</div>
              </button>
            </div>
            <div className="modal-actions">
              <button className="btn" onClick={() => setShowNew(false)}>取消</button>
            </div>
          </div>
        </div>
      )}

      {showSettings && settings && (
        <div className="modal-mask" onClick={() => setShowSettings(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>LLM 设置（OpenAI 兼容）</h3>
            <label>Base URL</label>
            <input value={settings.llm_base_url} placeholder="https://api.example.com/v1 或 http://127.0.0.1:8317/v1"
              onChange={(e) => setSettings({ ...settings, llm_base_url: e.target.value })} />
            <label>API Key</label>
            <input type="password" value={settings.llm_api_key}
              onChange={(e) => setSettings({ ...settings, llm_api_key: e.target.value })} />
            <label>模型</label>
            <input value={settings.llm_model} placeholder="如 gpt-4o / claude-opus-4-6-thinking"
              onChange={(e) => setSettings({ ...settings, llm_model: e.target.value })} />
            <label>系统附加指令</label>
            <textarea rows={3} value={settings.system_prompt}
              onChange={(e) => setSettings({ ...settings, system_prompt: e.target.value })} />
            <p className="hint">留空 Base URL 时使用内置 mock 模式（不调用真实 LLM）。</p>
            <div className="modal-actions">
              <button className="btn" onClick={() => setShowSettings(false)}>取消</button>
              <button className="btn primary" onClick={saveSettings}>保存</button>
            </div>
          </div>
        </div>
      )}

      {showTools && (
        <div className="modal-mask" onClick={() => setShowTools(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>已注册插件</h3>
            {tools.length === 0 && <p className="hint">addon/ 目录下暂无在线插件</p>}
            {tools.map((p) => (
              <div key={p.name} className="plugin-card">
                <div className="plugin-head">
                  <span className="dot ok" /><b>{p.name}</b>
                  <span className="hint">v{p.version} · {p.base_url}</span>
                </div>
                <ul>
                  {p.tools.map((t) => <li key={t.name}><code>{t.name}</code> — {t.description}</li>)}
                </ul>
              </div>
            ))}
            <p className="hint">热替换：把新编译的 xxx-tool.exe 复制为 addon/xxx-tool.exe.new，主程序自动完成换装。</p>
            <div className="modal-actions"><button className="btn" onClick={() => setShowTools(false)}>关闭</button></div>
          </div>
        </div>
      )}
    </div>
  )
}
