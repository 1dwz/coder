// 设置页卡片：阶段指示、MCP server 卡片、插件卡片与插件编辑器。
//
// 从 App.jsx 抽出：这是「设置/MCP/插件」这一层的展示组件，自成一组——
// 它们与消息渲染管线、任务状态机都无关，只依赖 icons。
//
// 契约：这些组件是**受控展示组件**（busy/回调都由外部传入），
// 自身只管理「展开/收起」这类局部 UI 状态，便于单独演进。

import React, { useEffect, useMemo, useState } from 'react'
import { IcoChevron } from './icons.jsx'
import { hasToken, loginUrl } from './lanSettings.js'
import { qrMatrix, qrPathData } from './qr.js'
import { storageRows, warnCount } from './storageStats.js'
import { retryChipText } from './retryStatus.js'
const PHASE_LABEL = {
  thinking: '正在思考…',
  tool: '工具执行中…',
  subagent: '子代理执行中…',
  // 重试等待：没有新事件、没有工具在跑，不单独成档时界面与「卡死」无法区分。
  // 具体是第几次、还要等多久由 `retry` 事件给出（见 `retryStatus.js`），
  // 这里只兜底一行可读的阶段名。
  retrying: '正在等待重试…',
}

export function WorkChip({ phase, visible, retry }) {
  const retrying = phase === 'retrying' && !!retry
  // 倒计时要**每秒自己推**：重试等待期没有事件、也没有其它 state 变化，
  // 文案若只在渲染时算一次，就会永远停在收到事件那一刻的「5s 后重试」
  // ——过几分钟还这么写就是一句假话（用户会去按停止）。
  //
  // 放在这个叶组件里而不是宿主：宿主里有几千行与消息流共用渲染路径，
  // 每秒 setState 会白跑装饰缓存之外的一大片；这里只重画这一行。
  const [nowMs, setNowMs] = useState(() => Date.now())
  useEffect(() => {
    if (!retrying) return undefined
    const t = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(t)
  }, [retrying])
  if (!phase || !visible) return null
  // 重试时优先显示带次数的完整文案（`retryStatus.js::retryChipText`）：
  // 只说「正在等待重试…」用户不知道要等到什么时候，会去按停止。
  const text = (retrying && retryChipText(retry, nowMs)) || PHASE_LABEL[phase] || '工作中…'
  return (
    <div className={`work-chip ${phase === 'retrying' ? 'retrying' : ''}`}>
      <span className="work-dots"><i /><i /><i /></span>
      <span>{text}</span>
    </div>
  )
}

/// 局域网访问卡片：开关 + 设备地址 + 访问口令。
///
/// 口令为什么必须显示出来：非本机来源一律要出示它（见后端 `auth::gate`），而口令存在
/// 服务端的库里，设备上没有任何办法「猜出来」。不给复制入口，开启局域网就等于把自己锁在外面。
export function LanCard({ settings, onPatch, onRotate }) {
  const [copied, setCopied] = useState(false)
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')
  // 二维码编码哪一个地址：本机可能同时有多张网卡（有线 + 无线 + 虚拟网卡的残留），
  // 手机能访问到的通常只有其中一个，所以把选择权交给用户而不是替它猜。
  const [qrUrl, setQrUrl] = useState('')
  const token = settings.lan_token || ''
  const urls = Array.isArray(settings.lan_urls) ? settings.lan_urls : []
  // 选中的地址若已不在列表里（关掉又打开局域网会重算地址）就回落第一个，
  // 这样不必为「列表变化」再写一个同步 effect。
  const target = urls.includes(qrUrl) ? qrUrl : (urls[0] || '')
  const qrText = hasToken(settings) ? loginUrl(target, token) : ''

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(token)
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
    } catch {
      // 非安全上下文（http://192.168.x.x 从另一台设备访问）没有 clipboard API；
      // 此时用户可手动选中复制，不当作错误弹出。
      setCopied(false)
    }
  }

  const rotate = async () => {
    if (busy) return
    setBusy(true)
    setErr('')
    try {
      await onRotate()
    } catch (e) {
      setErr(e.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="lan-card">
      <label className="chk lan-toggle">
        <input type="checkbox" checked={!!settings.lan_enabled}
          onChange={(e) => onPatch({ lan_enabled: e.target.checked })} />
        <span>
          <b>启用局域网访问</b>
          <small>监听 0.0.0.0，同局域网内的手机 / 平板等设备可通过本机 IP 访问</small>
        </span>
      </label>
      {urls.length > 0 ? (
        <p className="hint lan-url">设备访问地址：{urls.map((u) => <code key={u}>{u}</code>)}</p>
      ) : (
        <p className="hint lan-url">开启后这里会列出设备可访问的地址（如 <code>http://192.168.1.5:7610</code>）</p>
      )}

      <div className="lan-token">
        <label>访问口令（非本机设备必须出示）</label>
        {hasToken(settings) ? (
          <div className="token-row">
            <code className="token-value" onDoubleClick={copy}>{token}</code>
            <button className="btn small" onClick={copy}>{copied ? '已复制' : '复制'}</button>
            <button className="btn small" disabled={busy} onClick={rotate}>
              {busy ? '生成中…' : '重新生成'}
            </button>
          </div>
        ) : (
          <p className="hint">未读到口令：重启 coder 会自动生成一个。</p>
        )}
        {err && <p className="hint token-err">{err}</p>}
        <p className="hint">口令即凭据：拿到它的设备可以驱动本机 agent 执行命令。泄露时点「重新生成」，
          旧口令立即失效（其它设备需重新输入）。</p>
      </div>

      {/* 扫码入口：手机扫一下即带着口令打开，省掉在手机键盘上敲 32 位十六进制。
          只在「局域网已开 + 有设备地址 + 口令就绪」时出现——三者缺一时二维码指向的
          地址要么连不上、要么注定登录失败，显示它只会制造一次失败尝试。 */}
      {urls.length > 0 && hasToken(settings) && (
        <div className="lan-qr">
          <QrCode text={qrText} />
          <div className="lan-qr-side">
            <b>手机扫码直接进</b>
            <p className="hint">
              用手机相机扫这个码：链接里带着访问口令，打开即自动登录，不用在手机上手输。
            </p>
            {urls.length > 1 && (
              <div className="lan-qr-pick">
                <span className="hint">本机有多个地址，选手机能访问到的那个：</span>
                {urls.map((u) => (
                  <button key={u} type="button" className={`btn small ${u === target ? 'primary' : ''}`}
                    onClick={() => setQrUrl(u)}>{u}</button>
                ))}
              </div>
            )}
            <p className="hint">口令轮换后，之前截图的二维码立即失效。</p>
          </div>
        </div>
      )}

      <p className="hint lan-warn">保存后<strong>立即生效</strong>（无需重启，最迟 2 秒内完成切换）。开启时会自动放行防火墙入站（需管理员权限运行 coder，否则请在系统防火墙手动放行该端口）；手机需与电脑在同一局域网。</p>
    </div>
  )
}

/// 扫码登录二维码。
///
/// 白底与静默区都画在图内（`<rect>` + `qrPathData` 的 margin），不依赖容器留白：
/// 深色主题下容器留白仍是深色，缺了白边界的二维码手机很难定位。
function QrCode({ text, size = 148 }) {
  const qr = useMemo(() => {
    try {
      return qrMatrix(text)
    } catch {
      // 位置不够（口令与地址拼出来超出本编码器支持的版本上限）时显式说清，
      // 而不是渲染一个扫不出来的方块。
      return null
    }
  }, [text])
  if (!qr) return <div className="lan-qr-fail">地址过长，无法生成二维码</div>
  const margin = 4
  const extent = qr.size + margin * 2
  return (
    <svg width={size} height={size} viewBox={`0 0 ${extent} ${extent}`} role="img"
      aria-label="扫码登录二维码（含访问口令）">
      <rect width={extent} height={extent} fill="#ffffff" />
      <path d={qrPathData(qr.modules, margin)} fill="#000000" shapeRendering="crispEdges" />
    </svg>
  )
}

/// MCP server 卡片（设置页）：连接状态 + 工具数 + 重连/断开/启用。
/// 状态语义：connected 正常 / failed 连接失败（红色，展示原因）/ idle 未连接（灰；lazy 是按需的，
/// 未连接是常态，重连后其工具才下发）/ connecting 连接中（脉冲）。未连接时高亮「重连」以引导操作。
///
/// **不列出工具名**：一个 server 动辄几百个工具，逐个铺开是该分区最大的噪音；
/// 「共 N 个工具」一个数就够（0 个工具是真实故障信号），逐条核对由模型侧的工具清单负责。
export function McpCard({ s, busy, onReconnect, onStop, onToggle }) {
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
      {/* whenUse：配置里手写的适用场景。为什么要在界面上露出来——字段闭集对多写的键
          是**静默忽略**，名字拼错（whenuse / whenToUse）时只有这里不显示，别处都不报错。 */}
      {s.whenUse && <div className="mcp-when" title={s.whenUse}>{s.whenUse}</div>}
      {s.error && <div className="mcp-error" title={s.error}>{s.error}</div>}
      <div className="mcp-tools">
        {connected
          ? (tools.length ? `共 ${tools.length} 个工具` : '0 个工具')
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
          {tools.map((t, i) => (
            <React.Fragment key={t}>
              {i > 0 && ' '}
              <code>{t}</code>
            </React.Fragment>
          ))}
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


/// 存储与运行状态卡片：把 `GET /api/health` 的容量读数摊平成一张带判读的表。
///
/// 为什么值得摆在界面上：这台服务器是 7x24 跑的，「磁盘/队列/快照还有多少余量」是它自己的
/// 硬要求（容量必须可观测），但此前**只能靠 curl**——判据在 `.coder/memory` 里写着，
/// 读数却不在界面上。
///
/// 受控展示组件（与 LanCard / McpCard 同一契约）：`health` 由 App 侧拉取后注入，
/// 这里不碰网络，所以投影逻辑（`storageStats.js`）能被纯函数单测覆盖。
export function StorageCard({ health, error, busy, onRefresh }) {
  const rows = storageRows(health)
  const warns = warnCount(rows)
  return (
    <div className="storage-card">
      <div className="sc-head">
        <span className="sc-title">存储与运行状态</span>
        {warns > 0 && <span className="sc-badge">{warns} 项需留意</span>}
        <span className="spacer" />
        <button className="btn small" disabled={busy} onClick={onRefresh}>
          {busy ? '读取中…' : '刷新'}
        </button>
      </div>
      {/* 拉取失败时**保留**上一次的成功读数，只在上方单独报一行：
          把故障降级成「全是 0」比不显示更坏。 */}
      {!!error && <p className="sc-error">读数拉取失败：{error}</p>}
      {!health && !error && <p className="hint">尚未取到读数，点「刷新」。</p>}
      <table className="sc-table">
        <tbody>
          {rows.map((r) => (
            <tr key={r.label} className={r.warn ? 'sc-warn' : ''}>
              <td className="sc-label">{r.label}</td>
              <td className="sc-value">{r.value}</td>
              <td className="sc-hint">{r.hint}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {/* 路径写成字符串表达式：裸 JSX 文本里的 `api` 会被 `check-imports.mjs` 当成
          「用了 api.js 的导出却没导入」——它剥字符串但不剥 JSX 文本。 */}
      <p className="hint">
        完整字段（含每一项的原始值）见 <code>{'GET /api/health'}</code>；
        图片与快照的回收上界见文档 §6.3 与 §2.10。
      </p>
    </div>
  )
}
