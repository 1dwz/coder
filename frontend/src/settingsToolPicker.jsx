// 工具白名单选择器（**共享组件**）：设置页「模式」分区与「子代理」分区共用。
//
// 为什么必须共享：两处的语义完全相同（「这条工具名有没有被字面写进白名单」「被哪条通配覆盖」
// 「整组启用 / 整组通配」「通配项单独可见可删」），各写一份必然漂移。本文件就是从那次漂移里
// 长出来的：模式侧后来补的两句说明（「内置工具是固定集合，请逐项勾选」「需要写死一批具体工具
// 时用整组启用」）没有同步到子代理侧的副本，于是同一个非法输入在两个分区得到不同提示。
//
// 契约与 `settingsEffective.jsx`（生效预览面板）一致：受控组件，数据与回调全部由调用方注入，
// 本模块只持有「手工添加通配」那个输入框的一次性局部状态。
import React, { useState } from 'react'
import { normalizeNames, briefDescription, groupToolNames, wildcardForGroup } from './toolsCatalog.js'
import { entryCovers, toggleAll, wildcardEntries, isWildcardEntry } from './toolEntries.js'

/// 白名单里的一行工具（内置 / MCP / 插件共用同一行形态）。
///
/// 两个状态**必须分开表达**，否则会出现「勾了却关不掉」的控件：
/// - `listed`（复选框）：这条工具名**被字面写进**白名单——勾/取消都直接改名单，效果明确；
/// - `covered`（`通配` 标记）：它没被字面写入，但被白名单里的某条通配规则（`mcp__github__*`）覆盖，
///   因此**实际可用**。
///
/// 旧实现把复选框绑在「是否被覆盖」上：写着通配时整列都是勾着的，用户点一下取消，
/// 名字被移除但通配仍在 → 它依然可用 → 界面毫无变化。一个按了没反应的控件比没有更糟。
export function ToolRow({ name, description, listed, covered, onToggle }) {
  const on = listed || covered
  return (
    <label className={`tool-policy-row ${on ? '' : 'off'}`} title={description || name}>
      <input type="checkbox" checked={listed} onChange={(e) => onToggle(e.target.checked)} />
      <code>{name}</code>
      <span className="tool-policy-desc">{briefDescription(description)}</span>
      {covered
        ? <span className="tool-policy-flag ok" title="由白名单里的通配规则覆盖（要关掉请移除那条通配）">通配</span>
        : <span className={`tool-policy-flag ${listed ? 'ok' : 'bad'}`}>{listed ? '启用' : '未启用'}</span>}
    </label>
  )
}

/// 外部来源（MCP server / 插件）的工具分组，组头带「整组」与「通配」两个动作。
///
/// 两个动作分工不同，**不得合并**：
/// - **整组**把当前清单里的工具逐条写入白名单——用户在编辑器里看得见每一条，
///   且对端以后新增的工具**不会**自动获得权限（这是更保守的一侧）；
/// - **通配**写入一条 `mcp__<server>__*`——对端增删工具都自动覆盖，
///   适合「这个 server 就是我信任的能力来源」；代价是白名单里看不见具体有哪些工具。
export function ExternalGroup({ group, draft, onPatch }) {
  const names = groupToolNames(group)
  const entries = draft.tools
  const allOn = names.length > 0 && names.every((n) => entries.includes(n))
  const wild = wildcardForGroup(group)
  const wildOn = !!wild && entries.includes(wild)
  return (
    <div className="modes-tools-group">
      <div className="modes-tools-group-head">
        <div className="mf-title">
          {group.kind === 'mcp' ? 'MCP' : '插件'}：{group.provider}
          <span className="hint"> （{names.length}）</span>
        </div>
        <div className="modes-tools-group-actions">
          <button type="button" className="btn small"
            onClick={() => onPatch({ tools: toggleAll(entries, names, !allOn) })}>
            {allOn ? '整组取消' : '整组启用'}
          </button>
          {wild && (
            <button type="button" className={`btn small ${wildOn ? 'primary' : ''}`}
              title={`写入一条 ${wild} 前缀规则：本 server 以后新增的工具也自动放行`}
              onClick={() => onPatch({
                tools: wildOn
                  ? normalizeNames(entries.filter((n) => n !== wild))
                  : normalizeNames([...entries, wild]),
              })}>
              {wildOn ? '取消通配' : '整组通配'}
            </button>
          )}
        </div>
      </div>
      <div className="tool-policy-list">
        {group.items.map((t) => (
          <ToolRow key={t.name} name={t.name} description={t.description}
            listed={entries.includes(t.name)}
            covered={entryCovers(t.name, entries) && !entries.includes(t.name)}
            onToggle={(checked) => onPatch({
              tools: checked
                ? normalizeNames([...entries, t.name])
                : normalizeNames(entries.filter((n) => n !== t.name)),
            })} />
        ))}
      </div>
    </div>
  )
}

/// 白名单里**通配项**的清单与手工添加。
///
/// 通配项必须单独可见：它们在工具清单里没有对应条目（`mcp__github__*` 不是一个工具），
/// 若只在保存后的文件里存在，用户就无从知道「我什么时候放行了一整个来源」，
/// 也无从取消——「看不见的权限」正是最该避免的一类界面。
export function WildcardList({ draft, onPatch }) {
  const wild = wildcardEntries(draft.tools)
  const [manual, setManual] = useState('')
  const add = () => {
    const v = manual.trim()
    if (!isWildcardEntry(v)) return
    onPatch({ tools: normalizeNames([...draft.tools, v]) })
    setManual('')
  }
  return (
    <div className="modes-wildcards">
      <div className="mf-title">外部来源通配</div>
      <p className="hint">
        一条通配覆盖整个 MCP server 或插件的<strong>全部工具</strong>（含对端以后新增的），
        写法为 <code>mcp__&lt;server&gt;__*</code> 或 <code>ex__&lt;插件&gt;__*</code>。
        需要「写死一批具体工具」时用上面各组的「整组启用」，不要用通配。
      </p>
      {wild.length === 0 && <p className="hint">（没有通配项）</p>}
      {wild.map((w) => (
        <div key={w} className="modes-wildcard-row">
          <code>{w}</code>
          <button type="button" className="btn small"
            onClick={() => onPatch({ tools: normalizeNames(draft.tools.filter((n) => n !== w)) })}>
            移除
          </button>
        </div>
      ))}
      <div className="modes-wildcard-add">
        <input value={manual} placeholder="mcp__github__*"
          onChange={(e) => setManual(e.target.value)}
          onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); add() } }} />
        <button type="button" className="btn small"
          disabled={!isWildcardEntry(manual)} onClick={add}>添加通配</button>
      </div>
      {!!manual.trim() && !isWildcardEntry(manual) && (
        <p className="hint modes-err">
          只接受外部来源前缀通配（末尾一个 <code>*</code>，前缀以 <code>mcp__</code> 或
          <code>ex__</code> 开头）。内置工具是固定集合，请在上面的分组里逐项勾选；
          「不限制」请选上面的单选项。
        </p>
      )}
    </div>
  )
}

/// 白名单展开后的正文：内置分组 → 外部来源分组 → 通配项清单。
///
/// `intro` / `outro` 留给调用方：两个分区在**这一段之外**要说的话不同（模式侧要提醒
/// 「不加载外部资源是另一条开关」，子代理侧要提醒「这份名单与运行模式无关」）。
/// 分组结构、空清单提示与通配区一律共用，两个分区不得再自带一份。
export function ToolPickerBody({ draft, onPatch, groups, extGroups, emptyBuiltinHint, intro, outro }) {
  const entries = draft.tools
  return (
    <div className="modes-tools">
      {intro}
      {groups.length === 0 && (
        <p className="hint">{emptyBuiltinHint}</p>
      )}
      {groups.map((g) => (
        <div key={g.group} className="modes-tools-group">
          <div className="mf-title">{g.group}</div>
          <div className="tool-policy-list">
            {g.items.map((t) => (
              <ToolRow key={t.name} name={t.name} description={t.description}
                listed={entries.includes(t.name)}
                covered={entryCovers(t.name, entries) && !entries.includes(t.name)}
                onToggle={(checked) => onPatch({
                  tools: checked
                    ? normalizeNames([...entries, t.name])
                    : entries.filter((n) => n !== t.name),
                })} />
            ))}
          </div>
        </div>
      ))}
      {extGroups.length === 0 && (
        <p className="hint">
          （当前没有已连接的 MCP / 插件工具可勾；白名单里仍可手工写通配项——
          在下方「外部来源通配」里添加，或先到「MCP 服务器 / 工具插件」分区把服务接上。）
        </p>
      )}
      {extGroups.map((g) => (
        <ExternalGroup key={`${g.kind}:${g.provider}`} group={g}
          draft={draft} onPatch={onPatch} />
      ))}
      <WildcardList draft={draft} onPatch={onPatch} />
      {outro}
    </div>
  )
}
