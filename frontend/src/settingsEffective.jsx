// 生效预览面板（**共享组件**）：设置页「模式」分区与「子代理」分区共用。
//
// 两处的数据形状与要回答的问题完全相同（「实际会下发哪些工具、被哪一层拦下、白名单里哪些项
// 命中不了」），差别只在标题与「按什么定义算」。因此做成一个受控组件，两个分区各传各的读数。
//
// 三条纪律（写在代码里，因为它们各自对应一类真实误解）：
// 1. **必须说清「按已保存的定义计算」**：草稿未保存时预览仍是旧定义，不说就会出现
//    「我改了但预览没变」这类误判（用户会据此认为改动没生效）。
// 2. **拦截项逐条给后端的原因**（`reason` 字段），界面不另写一版。
// 3. **空白名单 ≠ 配置错误**：名单为空时「未命中」必须为空（没有项可命中），
//    而不是把「全部工具都被拦」说成写错了。
import React, { useState, useMemo } from 'react'
import { groupCatalog } from './toolsCatalog.js'
import {
  flattenSources, unreachableEntries, effectiveSummary, universeOf,
} from './toolPreview.js'

/// 来源标记的人读名（与端点 `source` / `kind` 取值域一一对应）。
const SOURCE_LABEL = {
  mcp: 'MCP',
  plugin: '插件',
  dynamic: '运行期注册',
  builtin: '内置',
}

/// 某个可选行（`agent`）是否显示在面板头部。仅子代理分区用得上（那里「这个类型」是隐含的）。
export function EffectivePanel({
  title = '生效预览',
  hint = '',
  effective,
  busy,
  dirty,
  onRefresh,
  onRefreshLabel = '刷新',
}) {
  const [open, setOpen] = useState(true)
  const allowed = Array.isArray(effective?.allowed) ? effective.allowed : []
  const blocked = Array.isArray(effective?.blocked) ? effective.blocked : []
  const universe = useMemo(() => universeOf(effective), [effective])
  const sources = useMemo(() => flattenSources(effective), [effective])
  const unmatched = useMemo(
    () => unreachableEntries(effective?.roster ?? effective?.declared_tools, universe, sources),
    [effective, universe, sources],
  )
  const groups = useMemo(
    () => groupCatalog(allowed.map((a) => ({ name: a.name, group: a.group, source: a.source }))),
    [allowed],
  )
  const layerLabel = (layer) => (layer === 'agent_type' ? '子代理类型' : '模式')
  const offline = sources.filter((s) => s.status !== 'connected')

  return (
    <div className="modes-block modes-effective">
      <div className="mf-title">
        <button type="button" className="modes-effective-toggle" aria-expanded={open}
          onClick={() => setOpen((v) => !v)}>
          {open ? '▾' : '▸'} {title}
        </button>
        <button type="button" className="btn small" disabled={busy}
          onClick={() => onRefresh()}>{busy ? '读取中…' : onRefreshLabel}</button>
      </div>
      {!open ? null : !effective ? (
        <p className="hint">
          {hint || '尚未读取。点「刷新」按已保存的定义算一遍实际会下发哪些工具。'}
        </p>
      ) : (
        <>
          <p className="hint" style={{ marginTop: 0 }}>{effectiveSummary(effective)}</p>
          {dirty && (
            <p className="hint modes-warn">
              这里有未保存的改动，预览仍是<strong>已保存</strong>的那份定义：先保存再看预览。
            </p>
          )}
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
              {' '}<strong>预览不会去连接它们</strong>（只读，不拉起任何外部进程）。
            </p>
          )}
          {groups.length > 0 && (
            <div className="modes-effective-groups">
              {groups.map((g) => (
                <div key={g.group} className="modes-effective-group">
                  <div className="mf-title">{g.group}（{g.items.length}）</div>
                  <div className="tool-policy-list">
                    {g.items.map((t) => (
                      <span key={t.name} className="modes-effective-chip"
                        title={SOURCE_LABEL[t.source] || t.source}>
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
