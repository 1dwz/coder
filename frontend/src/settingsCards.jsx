// 设置页卡片：阶段指示、MCP server 卡片、插件卡片与插件编辑器。
//
// 从 App.jsx 抽出：这是「设置/MCP/插件」这一层的展示组件，自成一组——
// 它们与消息渲染管线、任务状态机都无关，只依赖 icons。
//
// 契约：这些组件是**受控展示组件**（busy/回调都由外部传入），
// 自身只管理「展开/收起」这类局部 UI 状态，便于单独演进。

import React, { useState } from 'react'
import { IcoChevron } from './icons.jsx'
const PHASE_LABEL = { thinking: '正在思考…', tool: '工具执行中…', subagent: '子代理执行中…' }
export function WorkChip({ phase, visible }) {
  if (!phase || !visible) return null
  return (
    <div className="work-chip">
      <span className="work-dots"><i /><i /><i /></span>
      <span>{PHASE_LABEL[phase] || '工作中…'}</span>
    </div>
  )
}

/// MCP server 卡片（设置页）：连接状态 + 工具清单（可展开）+ 重连/断开/启用。
/// 状态语义：connected 正常 / failed 连接失败（红色，展示原因）/ idle 未连接（灰，lazy 未触发）/
/// connecting 连接中（脉冲）。未连接时高亮「重连」以引导操作。
export function McpCard({ s, busy, onReconnect, onStop, onToggle }) {
  const [toolsOpen, setToolsOpen] = useState(false)
  const connected = s.status === 'connected'
  const tools = Array.isArray(s.tools) ? s.tools : []
  const statusText = { connected: '已连接', connecting: '连接中', failed: '失败', idle: '未连接' }[s.status] || s.status
  return (
    <div className={`mcp-card ${connected ? 'ok' : ''} ${s.status === 'failed' ? 'bad' : ''}`}>
      <div className="mcp-head">
        <span className={`mcp-dot ${s.status}`} title={s.status} />
        <b className="mcp-name" title={s.name}>{s.name}</b>
        <span className="mcp-meta" title={`传输：${s.transport}；生命周期：${s.lifecycle}`}>{s.transport} · {s.lifecycle}</span>
        <span className={`mcp-status ${s.status}`}>{statusText}</span>
        {s.enabled === false && <span className="mcp-off">已禁用</span>}
      </div>
      {s.error && <div className="mcp-error" title={s.error}>{s.error}</div>}
      <div className="mcp-tools">
        {connected
          ? (tools.length
            ? <>
                <span className="mcp-tools-sum" onClick={() => setToolsOpen(!toolsOpen)}>
                  共 {tools.length} 个工具 {tools.length > 6 && <span className={`chev ${toolsOpen ? 'open' : ''}`}><IcoChevron size={11} /></span>}
                </span>
                <span className="mcp-tools-names">
                  <code>{toolsOpen ? tools.join('</code> <code>') : tools.slice(0, 6).join('</code> <code>')}{!toolsOpen && tools.length > 6 ? ' …' : ''}</code>
                </span>
              </>
            : '0 个工具')
          : (s.enabled === false ? '已禁用' : '未连接，无工具')}
      </div>
      <div className="mcp-actions">
        <label className="chk" title="启用/禁用该 server（禁用立即断开并移除工具）">
          <input type="checkbox" checked={s.enabled !== false} disabled={busy}
            onChange={(e) => onToggle(e.target.checked)} /> 启用
        </label>
        <span className="spacer" />
        <button className="btn small" disabled={busy || s.status === 'connecting'}
          onClick={onReconnect}>重连</button>
        <button className="btn small" disabled={busy || !connected}
          onClick={onStop}>断开</button>
      </div>
    </div>
  )
}

/// HTTP 工具插件卡片（设置页 插件 分区）：连接状态 + 指令/工具清单（可展开）+ 重连/断开/启用。
/// 状态语义与 MCP 一致：connected / failed（红，展示原因）/ idle（灰，未连接）/ connecting（脉冲）。
export function PluginCard({ s, busy, onReconnect, onStop, onToggle, onEdit, onDelete }) {
  const [open, setOpen] = useState(false)
  const connected = s.status === 'connected'
  const tools = Array.isArray(s.tools) ? s.tools : []
  const varsKeys = Array.isArray(s.vars_keys) ? s.vars_keys : []
  const vars = Array.isArray(s.vars) ? s.vars : []
  const statusText = { connected: '已连接', connecting: '连接中', failed: '失败', idle: '未连接' }[s.status] || s.status
  return (
    <div className={`mcp-card ${connected ? 'ok' : ''} ${s.status === 'failed' ? 'bad' : ''}`}>
      <div className="mcp-head">
        <span className={`mcp-dot ${s.status}`} title={s.status} />
        <b className="mcp-name" title={s.name}>{s.name}</b>
        <span className="mcp-meta" title={s.url}>{s.url}</span>
        <span className={`mcp-status ${s.status}`}>{statusText}</span>
        {s.enabled === false && <span className="mcp-off">已禁用</span>}
      </div>
      {s.error && <div className="mcp-error" title={s.error}>{s.error}</div>}
      <div className="mcp-tools">
        {connected
          ? (tools.length
            ? <span className="mcp-tools-sum" onClick={() => setOpen(!open)}>
                共 {tools.length} 个工具 <span className={`chev ${open ? 'open' : ''}`}><IcoChevron size={11} /></span>
              </span>
            : '0 个工具')
          : (s.enabled === false ? '已禁用' : '未连接，无工具')}
        {varsKeys.length > 0 && (
          <span className="mcp-tools-names plugin-vars-summary" title="变量值不会回显；编辑插件可查看插件声明的变量名称">
            {vars.length > 0 ? <>变量：<code>{vars.map((v) => v.label || v.name).join(' · ')}</code></> : varsKeys.length > 0 ? <>变量：<code>{varsKeys.join(', ')}</code></> : '未声明变量'}
          </span>
        )}
        {connected && s.has_instructions && (
          <span className="mcp-tools-names dim-text" title="该插件提供了系统指令片段，注入 system prompt 的「工具插件」段">
            含系统指令
          </span>
        )}
      </div>
      {connected && open && tools.length > 0 && (
        <div className="mcp-tools-names" style={{ marginTop: 6 }}>
          <code>{tools.join('</code> <code>')}</code>
        </div>
      )}
      <div className="mcp-actions">
        <label className="chk" title="启用/禁用该插件（禁用立即断开并移除工具；enabled 会写回 plugins.json）">
          <input type="checkbox" checked={s.enabled !== false} disabled={busy}
            onChange={(e) => onToggle(e.target.checked)} /> 启用
        </label>
        <span className="spacer" />
        <button className="btn small" disabled={busy} onClick={onEdit}>编辑</button>
        <button className="btn small" disabled={busy || s.status === 'connecting'}
          onClick={onReconnect}>重连</button>
        <button className="btn small" disabled={busy || !connected}
          onClick={onStop}>断开</button>
        <button className="btn small danger" disabled={busy} onClick={onDelete}>删除</button>
      </div>
    </div>
  )
}

/// 插件编辑表单（新增/编辑共用）：名称 + url + 启用 + vars 键值行。
/// **值不回显**：编辑时后端只回 vars 键名，键值行以空值展示（占位提示），
/// 留空即不修改该键（提交时剔除空值行）；要清除某键则点行尾「×」。
export function PluginEditor({ init, busy, onSave, onCancel }) {
  const isEdit = !!init?.originalName
  const declared = Array.isArray(init?.vars) ? init.vars : []
  const legacyKeys = Array.isArray(init?.varsKeys) ? init.varsKeys : []
  const hasSchema = declared.length > 0
  const [name, setName] = useState(init?.name || '')
  const [url, setUrl] = useState(init?.url || '')
  const [enabled, setEnabled] = useState(init?.enabled !== false)
  const [showSecrets, setShowSecrets] = useState({})
  const [vars, setVars] = useState(() => {
    const rows = declared.map((v) => ({
      k: v.name || '',
      v: v.value || v.default || '',
      label: v.label || v.name || '',
      secret: !!v.secret,
      required: !!v.required,
      declared: true,
    }))
    if (rows.length) return rows
    return legacyKeys.map((k) => ({ k, v: '', label: k, secret: true, required: false, declared: false }))
  })
  const [customVars, setCustomVars] = useState([])
  const [removedVars, setRemovedVars] = useState([])
  const [showAdvanced, setShowAdvanced] = useState(!hasSchema && legacyKeys.length === 0)

  const updVar = (i, patch) => setVars((vs) => vs.map((x, j) => (j === i ? { ...x, ...patch } : x)))
  const configuredNames = new Set(vars.map((v) => (v.k || '').trim()).filter(Boolean))
  function submit() {
    const varsMap = {}
    for (const row of [...vars, ...customVars]) {
      const key = (row.k || '').trim()
      if (!key) continue
      if (row.required && !String(row.v || '').trim()) {
        window.alert(`变量「${row.label || key}」为必填项`)
        return
      }
      if (row.v !== '') varsMap[key] = row.v
    }
    onSave({
      name: name.trim(),
      url: url.trim(),
      enabled,
      vars: varsMap,
      // 后端契约字段为 snake_case（original_name / remove_vars）：
      // 曾发 camelCase originalName 被 serde 忽略 → 编辑保存误判为新增同名插件 → 400。
      original_name: init?.originalName || null,
      remove_vars: removedVars,
    })
  }
  return (
    <div className="plugin-editor">
      <div className="plugin-editor-head">
        <div>
          <div className="plugin-editor-title">{isEdit ? `编辑插件：${init.name}` : '添加工具插件'}</div>
          <div className="plugin-editor-sub">填写连接信息；变量名称由插件 manifest 自动提供，避免猜错键名。</div>
        </div>
        <span className="plugin-editor-badge">只读工具</span>
      </div>
      <div className="plugin-editor-body">
        <div className="plugin-basic-grid">
          <label><span>插件名 <b>*</b></span>
            <input value={name} placeholder="如 github" onChange={(e) => setName(e.target.value)} />
            <small>工具名前缀：{name.trim() || 'plugin'}__tool</small>
          </label>
          <label><span>插件地址 <b>*</b></span>
            <input value={url} placeholder="http://127.0.0.1:1234" onChange={(e) => setUrl(e.target.value)} />
            <small>coder 会访问此地址的 /manifest</small>
          </label>
        </div>
        <label className="plugin-enabled-row">
          <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
          <span><b>启用插件</b><small>保存后立即连接并加载工具</small></span>
        </label>

        <div className="plugin-vars-section">
          <div className="plugin-vars-head">
            <div>
              <div className="plugin-section-title">插件变量</div>
              <div className="plugin-section-help">值由 coder 注入每次工具调用的 JSON body，不再依赖自定义请求头。</div>
            </div>
            {hasSchema && <span className="plugin-schema-badge">manifest 已声明 {declared.length} 项</span>}
          </div>
          {hasSchema ? (
            <div className="plugin-vars-list">
              {vars.map((row, i) => {
                const visible = !!showSecrets[row.k]
                return (
                  <div key={row.k || i} className={`plugin-var-row ${row.required ? 'required' : ''}`}>
                    <div className="plugin-var-label">
                      <code>{row.k}</code>
                      <span>{row.label || row.k}</span>
                      {row.required && <em>必填</em>}
                    </div>
                    <div className="plugin-var-input-wrap">
                      <input
                        type={row.secret && !visible ? 'password' : 'text'}
                        value={row.v}
                        placeholder={row.default ? `默认：${row.default}` : (row.secret ? '输入后加密显示' : '输入值')}
                        onChange={(e) => updVar(i, { v: e.target.value })}
                      />
                      {row.secret && <button type="button" className="var-eye" title={visible ? '隐藏值' : '显示值'}
                        onClick={() => setShowSecrets((x) => ({ ...x, [row.k]: !visible }))}>{visible ? '隐藏' : '显示'}</button>}
                      {row.v && <button type="button" className="var-clear" title="清除值" onClick={() => { setRemovedVars((xs) => xs.includes(row.k) ? xs : [...xs, row.k]); updVar(i, { v: '' }) }}>×</button>}
                    </div>
                  </div>
                )
              })}
            </div>
          ) : (
            <div className="plugin-legacy-vars">
              <div className="plugin-legacy-tip">该插件尚未声明变量。你仍可以添加自定义变量；连接后如果插件提供 manifest 声明，会自动显示更清晰的表单。</div>
              {vars.map((row, i) => (
                <div key={i} className="plugin-var-row">
                  <div className="plugin-var-key"><input value={row.k} placeholder="变量名，如 token" onChange={(e) => updVar(i, { k: e.target.value })} /></div>
                  <div className="plugin-var-input-wrap"><input type="password" value={row.v} placeholder="变量值" onChange={(e) => updVar(i, { v: e.target.value })} />{row.v && <button type="button" className="var-clear" onClick={() => { setRemovedVars((xs) => xs.includes(row.k) ? xs : [...xs, row.k]); updVar(i, { v: '' }) }}>×</button>}</div>
                  <button type="button" className="btn small danger" title="移除变量" onClick={() => { setRemovedVars((xs) => row.k && !xs.includes(row.k) ? [...xs, row.k] : xs); setVars((vs) => vs.filter((_, j) => j !== i)) }}>删除</button>
                </div>
              ))}
              <button type="button" className="btn small" onClick={() => setVars((vs) => [...vs, { k: '', v: '', secret: true, required: false }])}>＋ 添加变量</button>
            </div>
          )}
          {hasSchema && <button type="button" className="plugin-advanced-toggle" onClick={() => setShowAdvanced((v) => !v)}>{showAdvanced ? '收起' : '展开'}高级变量选项</button>}
          {hasSchema && showAdvanced && (
            <div className="plugin-advanced-vars">
              {customVars.map((row, i) => (
                <div key={i} className="plugin-var-row">
                  <div className="plugin-var-key"><input value={row.k} placeholder="自定义变量名" onChange={(e) => setCustomVars((xs) => xs.map((x, j) => j === i ? { ...x, k: e.target.value } : x))} /></div>
                  <div className="plugin-var-input-wrap"><input type="password" value={row.v} placeholder="变量值" onChange={(e) => setCustomVars((xs) => xs.map((x, j) => j === i ? { ...x, v: e.target.value } : x))} /></div>
                  <button type="button" className="btn small danger" onClick={() => setCustomVars((xs) => xs.filter((_, j) => j !== i))}>删除</button>
                </div>
              ))}
              <button type="button" className="btn small" onClick={() => setCustomVars((xs) => [...xs, { k: '', v: '' }])}>＋ 添加自定义变量</button>
            </div>
          )}
        </div>
        <div className="plugin-editor-foot">
          <span className="plugin-save-hint">变量值只写入本机 plugins.json，不会出现在状态 API 或日志。</span>
          <span className="spacer" />
          <button className="btn small" disabled={busy} onClick={onCancel}>取消</button>
          <button className="btn small primary" disabled={busy || !name.trim() || !url.trim()} onClick={submit}>保存并连接</button>
        </div>
      </div>
    </div>
  )
}

