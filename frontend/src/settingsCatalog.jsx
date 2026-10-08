// 设置页「工具与能力」分区的正文（原「🧰 工具」弹窗的内容）。
//
// 为什么搬进设置页：这份清单回答的是「模型此刻能用什么」，属于**配置面**；
// 而它此前是一个挂在侧栏底部、与「设置」并列的独立弹窗 —— 一个只读清单占掉一个一级入口，
// 而它展示的每一项（项目工具开关的生效结果、项目规则、子代理类型）都由设置页管理。
// 放在同一页里，「改完开关往下核对清单」不必在两个界面之间来回。
//
// 契约与 `settingsCards.jsx` 一致：**受控展示组件**——数据与回调都由 App 注入，
// 本模块只持有「哪一节展开」这类局部 UI 状态。

import React, { useState } from 'react'
import { IcoChevronRight } from './icons.jsx'
import {
  briefDescription, gateDotClass, gateMarkText, splitTools, toolGateMark,
} from './toolPolicy.js'

/// 一个可折叠节（默认折叠）：标题 + 计数 + 展开箭头。
///
/// 用 `<button>` 而不是 `<div onClick>`：折叠是导航级交互，键盘用户必须能到达它
/// （原弹窗用 div，Tab 走不过去）。`aria-expanded` 如实反映状态。
/// 默认折叠的理由：五节全铺开时页面会超过十屏，最常看的「内置工具」反而被压在最下面。
function CatalogGroup({ title, count, defaultOpen = false, children }) {
  const [open, setOpen] = useState(defaultOpen)
  return (
    <section className={`catalog-group ${open ? 'open' : ''}`}>
      <button
        type="button"
        className="catalog-group-head"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <span className={`chev ${open ? 'open' : ''}`}><IcoChevronRight size={12} /></span>
        <span className="catalog-group-title">{title}</span>
        <span className="badge">{count}</span>
      </button>
      {open && <div className="catalog-group-body">{children}</div>}
    </section>
  )
}

/// 单条清单条目：可选圆点 + 来源标记 + 名字 + 可用标注 + 说明行 + 附加行。
///
/// 圆点由 `dotClass` 决定，**只在真的比对过开关时才给 `dot ok`**（判据见
/// `toolPolicy.js::gateDotClass`）——把「没标注」画成「可用」等于宣称工具全开，
/// 而未标注时根本没人比对过开关。
/// `desc` 只铺第一句（`briefDescription`，与「项目工具开关」分区同一口径）：完整描述是给
/// 模型读的长文，整段铺在清单里会把「这个工具到底启没启用」挤出视野；全文留在 `title`。
/// `spread` 用于规则预览这类**预览本身就是全部信息**的内容——此时不省略（单行省略号会让它
/// 几乎无用），整段换行铺开。
function CatalogItem({ dotClass, tag, name, mark, desc, title, spread = false, children }) {
  return (
    <div className={`catalog-item ${mark === 'off' ? 'gated-off' : ''}`}>
      <div className="catalog-item-head">
        {dotClass && <span className={dotClass} />}
        {tag && <span className="catalog-item-tag">{tag}</span>}
        <b><code>{name}</code></b>
        {mark && (
          <span className={`tool-policy-flag ${mark === 'on' ? 'ok' : 'bad'}`}>{gateMarkText(mark)}</span>
        )}
      </div>
      {desc && (
        <div className={`catalog-item-desc ${spread ? 'spread' : ''}`} title={title}>{desc}</div>
      )}
      {children}
    </div>
  )
}

/// 工具条目：可用性标记 + 来源标记 + 名字 + 一句描述。
/// 三种来源（内置 / MCP / 插件）共用同一个条目组件，差异只有来源标记与圆点。
function ToolItem({ t, tag, policySource }) {
  const mark = toolGateMark(t, policySource)
  return (
    <CatalogItem
      dotClass={gateDotClass(mark)}
      tag={tag}
      name={t.name}
      mark={mark}
      desc={briefDescription(t.description) || '（无描述）'}
      title={t.description || t.name}
    />
  )
}

/// 分区正文。
///
/// `policySource` 是 `GET /api/tools?cwd=` 回显的标注来源（project / default / null）：
/// 有它时逐条区分「可用 / 未启用」（判据与真实下发同源），没有它时**不出标记**且不画绿点。
export function CatalogSection({ tools, skills, wsAgents, wsRules, current, policySource }) {
  const { builtin, mcp, plugin } = splitTools(tools)
  const offCount = builtin.filter((t) => toolGateMark(t, policySource) === 'off').length
  const sourceText = policySource === 'project'
    ? '该项目的 .coder/tools.json'
    : '无配置文件（不限制）'
  return (
    <div className="settings-form catalog">
      <p className="hint" style={{ marginTop: 0 }}>
        本分区是<strong>只读清单</strong>：工具能不能调用由左侧「项目工具开关」决定，
        技能与子代理类型由数据目录 / 工作区下的文件决定（各节都注明了来源）。
        外部工具的命名空间：MCP 是 <code>mcp__&lt;server&gt;__&lt;tool&gt;</code>，
        插件是 <code>ex__&lt;plugin&gt;__&lt;tool&gt;</code>。
      </p>

      <CatalogGroup title="内置工具" count={builtin.length} defaultOpen>
        <p className="hint" style={{ marginTop: 0 }}>
          {policySource
            ? `按当前会话工作区的开关标注（来源：${sourceText}）：${offCount > 0
              ? `${offCount} 个未启用——不下发、调用也会被拒绝；`
              : '本工作区未收窄内置工具；'}`
            : '本次没有按工作区标注启用状态（尚未打开任务会话）：这里列出的是「存在的工具」，不代表模型当前能不能调用它。'}{' '}
          <strong>MCP 工具也在管辖范围内</strong>（该文件的 <code>mcp</code> 段：默认不收窄、
          已连接的 MCP 工具全部可用，勾上静态白名单后才只放行清单里的）；
          只有 <code>update_plan</code> / <code>finish_task</code> 与插件工具
          （<code>ex__</code> 前缀）不受该开关管辖。
        </p>
        {builtin.length === 0 && <p className="hint">（无）</p>}
        {builtin.map((t) => <ToolItem key={t.name} t={t} policySource={policySource} />)}
      </CatalogGroup>

      <CatalogGroup title="MCP 工具" count={mcp.length}>
        <p className="hint" style={{ marginTop: 0 }}>
          来自外部 MCP server（配置于 <code>%APPDATA%/coder/mcp.json</code>）。
          可用性同时受「项目工具开关 → 静态 MCP 白名单」约束（默认不收窄 = 全部可用）。
        </p>
        {mcp.length === 0 && <p className="hint">（无已连接 MCP 工具）</p>}
        {mcp.map((t) => <ToolItem key={t.name} t={t} tag="MCP" policySource={policySource} />)}
      </CatalogGroup>

      <CatalogGroup title="插件工具" count={plugin.length}>
        <p className="hint" style={{ marginTop: 0 }}>
          来自外部 HTTP 插件（配置于 <code>%APPDATA%/coder/plugins.json</code>），
          一律放行——开关在「工具插件」分区（写回同一份配置文件）。
        </p>
        {plugin.length === 0 && <p className="hint">（无已连接插件工具）</p>}
        {plugin.map((t) => (
          <CatalogItem
            key={t.name}
            dotClass="dot ok"
            tag="插件"
            name={t.name}
            desc={briefDescription(t.description) || '（无描述）'}
            title={t.description || t.name}
          />
        ))}
      </CatalogGroup>

      <CatalogGroup title="技能" count={skills.length}>
        <p className="hint" style={{ marginTop: 0 }}>
          来自技能目录（每个技能 = 一个含 <code>SKILL.md</code> 的子目录，路径见「常规」分区）。
          <code>use_skill</code> 被关掉时技能类工作流不可用。
        </p>
        {skills.length === 0 && <p className="hint">技能目录下暂无可加载技能</p>}
        {skills.map((s) => (
          <CatalogItem key={s.name} name={s.name} desc={s.description || '（无描述）'} title={s.description} />
        ))}
      </CatalogGroup>

      <CatalogGroup title="子代理类型" count={(wsAgents || []).length}>
        <p className="hint" style={{ marginTop: 0 }}>
          主 agent 用 <code>spawn_subagent</code> 派发子任务时的可选类型：内置四类——<code>general</code>
          （通用，能读写与跑命令）、<code>explore</code>（只读快速定位）、<code>research</code>（只读深度调研，
          带证据链）、<code>plan</code>（只读产出可执行方案）——或工作区 <code>.coder/agents/*.md</code> / 全局
          <code>%APPDATA%/coder/agents/*.md</code> 自定义。文件用 frontmatter 写
          <code>name</code> / <code>description</code> / <code>when_to_use</code> / <code>tools</code>，
          正文即子代理系统指令；每个类型用哪个模型见「模型 → 用途绑定」。
        </p>
        {!current && <p className="hint">打开一个任务会话后可查看该工作区的子代理类型。</p>}
        {current && !wsAgents && (
          <p className="hint">子代理清单读取失败（见浏览器控制台），并非「该工作区没有」。</p>
        )}
        {current && Array.isArray(wsAgents) && wsAgents.length === 0 && (
          <p className="hint">该工作区没有可用子代理类型。</p>
        )}
        {(wsAgents || []).map((a) => (
          <CatalogItem
            key={a.name}
            tag={a.builtin ? '内置' : ''}
            name={a.name}
            desc={a.description || '（无描述）'}
            title={a.description}
          >
            {a.when_to_use && <div className="catalog-item-desc">何时用：{a.when_to_use}</div>}
            {Array.isArray(a.tools) && a.tools.length > 0 && (
              <div className="catalog-item-desc spread">工具：{a.tools.join(', ')}</div>
            )}
          </CatalogItem>
        ))}
      </CatalogGroup>

      <CatalogGroup title="项目规则（当前工作区）" count={(wsRules || []).length}>
        <p className="hint" style={{ marginTop: 0 }}>
          工作区根目录 <code>AGENTS.md</code> 与 <code>.coder/rules/*.md</code> 会自动载入并注入
          系统提示词（含无人值守与子代理）。
        </p>
        {!current && <p className="hint">打开一个任务会话后可查看该工作区的规则。</p>}
        {current && !wsRules && <p className="hint">规则读取失败（见浏览器控制台），并非「该工作区没有」。</p>}
        {current && Array.isArray(wsRules) && wsRules.length === 0 && (
          <p className="hint">当前工作区暂无规则文件。</p>
        )}
        {(wsRules || []).map((r) => (
          <CatalogItem
            key={r.name}
            name={r.name}
            desc={r.preview}
            title={`${r.name}（${r.bytes} 字节${r.truncated ? ' · 已截断' : ''}）`}
            spread
          >
            <div className="catalog-item-meta">{r.bytes} 字节{r.truncated ? ' · 已截断' : ''}</div>
          </CatalogItem>
        ))}
      </CatalogGroup>
    </div>
  )
}
