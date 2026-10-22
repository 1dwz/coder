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
  // **默认折叠**（2026-10-10 改）：展开时它会列出每一个被放行的工具，而 MCP 一装就是几百条
  // ——实测「扩展能力（370）」一组单独占 11322px，把整个编辑页从 845px 撑到 12109px
  // （要看完整页得滚 14 屏）。而这块面板的**核心信息是数量**（放行几项 / 拦下几项），
  // 逐条清单只在核对具体某个工具名时才需要，那时再展开。
  const [open, setOpen] = useState(false)
  // 展开到哪一组（`null` = 全部收起）。逐组展开而不是一次铺开：即使展开，
  // 用户也只看到自己要看的那一组，不会重新掉回一万像素的清单里。
  const [openGroup, setOpenGroup] = useState(null)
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
  const layerLabel = (layer) => (layer === 'workspace' ? '工作区只读' : layer === 'agent_type' ? '子代理类型' : '未知层')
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
      {/* 折叠时也要能回答「总共放行多少」——只留一个开关而没有数字等于把面板变成摆设。 */}
      {effective && !open && (
        <p className="hint modes-effective-summary" style={{ marginTop: 4 }}>
          {effectiveSummary(effective)}
        </p>
      )}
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
                  {/* 逐组展开：一组可能几百条（MCP），全铺开就把页面撑成万像素。
                      组头本身就是那个「要不要看」的开关，数字常显。 */}
                  <button type="button" className="mf-title modes-effective-grouphead"
                    aria-expanded={openGroup === g.group}
                    onClick={() => setOpenGroup((cur) => (cur === g.group ? null : g.group))}>
                    {openGroup === g.group ? '▾' : '▸'} {g.group}（{g.items.length}）
                  </button>
                  {openGroup === g.group && (
                    <div className="tool-policy-list">
                      {g.items.map((t) => (
                        <span key={t.name} className="modes-effective-chip"
                          title={SOURCE_LABEL[t.source] || t.source}>
                          {t.name}
                        </span>
                      ))}
                    </div>
                  )}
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
