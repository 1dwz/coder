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
  briefDescription, splitTools,
} from './toolsCatalog.js'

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

/// 单条清单条目：来源标记 + 名字 + 说明行 + 附加行。
///
/// `desc` 只铺第一句（`briefDescription`）：完整描述是给模型读的长文，整段铺在清单里
/// 会把内容挤出视野；全文留在 `title`。
/// `spread` 用于规则预览这类**预览本身就是全部信息**的内容——此时不省略（单行省略号会让它
/// 几乎无用），整段换行铺开。
function CatalogItem({ tag, name, desc, title, spread = false, children }) {
  return (
    <div className="catalog-item">
      <div className="catalog-item-head">
        {tag && <span className="catalog-item-tag">{tag}</span>}
        <b><code>{name}</code></b>
      </div>
      {desc && (
        <div className={`catalog-item-desc ${spread ? 'spread' : ''}`} title={title}>{desc}</div>
      )}
      {children}
    </div>
  )
}

/// 工具条目：名字 + 一句描述（内置与插件两类来源共用）。
function ToolItem({ t }) {
  return (
    <CatalogItem
      name={t.name}
      desc={briefDescription(t.description) || '（无描述）'}
      title={t.description || t.name}
    />
  )
}

/// 分组徽标里的计数（**唯一实现**）：读不到时是 `—`，不是 `0`。
///
/// 为什么值得一个函数：`（无）` / 「暂无可加载技能」是**事实陈述**，而一次请求失败
/// 并不等于这个事实成立。2026-10-21 实测：拦住 `/api/skills` 一次后，本节的徽标是
/// `0`、正文是「技能目录下暂无可加载技能」，而同一时刻后端返回 **10** 个技能；
/// 拦住 `/api/tools` 时「内置工具」写 `（无）`，实际有 17 个内置工具。
/// 判据与 `storageStats.js` 的「读不到显示 —」、`taskPanel.jsx::statText` 同源。
/// `unknown` = 来源整体没读到（此时 `list` 可能只是 `splitTools` 派生的空数组，
/// 拿它判「有没有」会把「读不到」显示成 0）。
const countOf = (list, unknown = false) =>
  (unknown || !Array.isArray(list) ? '—' : list.length)

/// 分区正文。
///
/// 本分区是纯只读清单：只展示存在什么工具，不再标注启用/未启用状态。
export function CatalogSection({ tools, skills, wsAgents, wsRules, builtinRules, current }) {
  // `null` = 还没读到（含失败）。工具与技能都要**先判这个**，否则会把「读不到」
  // 渲染成「没有」——本节存在的意义正是回答「模型此刻能用什么」。
  const toolsUnknown = !Array.isArray(tools)
  const skillsUnknown = !Array.isArray(skills)
  const { builtin, plugin } = splitTools(tools)
  // 注入档位徽标：按 Cursor 的四档语义展示（always / glob / description / manual）。
  const applyLabel = (v) =>
    ({ always: '恒生效', glob: '按文件匹配', description: '按需读取', manual: '需显式提及' })[v] || '按需读取'
  return (
    <div className="settings-form catalog">
      <p className="hint" style={{ marginTop: 0 }}>
        本分区是<strong>只读清单</strong>：展示当前环境下所有可用的内置工具与插件工具。
        技能与子代理类型由数据目录 / 工作区下的文件决定（各节都注明了来源）。
        MCP 工具不逐个列出——按 server 的启用开关见「MCP」分区；
        插件工具命名空间是 <code>ex__&lt;plugin&gt;__&lt;tool&gt;</code>。
      </p>

      <CatalogGroup title="内置工具" count={countOf(builtin, toolsUnknown)} defaultOpen>
        <p className="hint" style={{ marginTop: 0 }}>
          全部内置工具清单，按 group（文件/命令/交互/扩展能力）分组展示。
        </p>
        {toolsUnknown && <p className="hint">工具清单读取失败（见浏览器控制台），并非「这个环境没有工具」。</p>}
        {!toolsUnknown && builtin.length === 0 && <p className="hint">（无）</p>}
        {builtin.map((t) => <ToolItem key={t.name} t={t} />)}
      </CatalogGroup>

      <CatalogGroup title="插件工具" count={countOf(plugin, toolsUnknown)}>
        <p className="hint" style={{ marginTop: 0 }}>
          来自外部 HTTP 插件（配置于 <code>%APPDATA%/coder/plugins.json</code>）。
        </p>
        {toolsUnknown && <p className="hint">工具清单读取失败（见浏览器控制台），并非「没有插件工具」。</p>}
        {!toolsUnknown && plugin.length === 0 && <p className="hint">（无已连接插件工具）</p>}
        {plugin.map((t) => (
          <CatalogItem
            key={t.name}
            tag="插件"
            name={t.name}
            desc={briefDescription(t.description) || '（无描述）'}
            title={t.description || t.name}
          />
        ))}
      </CatalogGroup>

      <CatalogGroup title="技能" count={countOf(skills)}>
        <p className="hint" style={{ marginTop: 0 }}>
          来自技能目录（每个技能 = 一个含 <code>SKILL.md</code> 的子目录，路径见「常规」分区）。
          <code>use_skill</code> 被关掉时技能类工作流不可用。
        </p>
        {skillsUnknown && <p className="hint">技能清单读取失败（见浏览器控制台），并非「没有技能」。</p>}
        {!skillsUnknown && skills.length === 0 && <p className="hint">技能目录下暂无可加载技能</p>}
        {(skills || []).map((s) => (
          <CatalogItem key={s.name} name={s.name} desc={s.description || '（无描述）'} title={s.description} />
        ))}
      </CatalogGroup>

      <CatalogGroup title="子代理类型" count={(wsAgents || []).length}>
        <p className="hint" style={{ marginTop: 0 }}>
          主 agent 用 <code>spawn_subagent</code> 派发子任务时的可选类型：内置两类——<code>general</code>
          （通用，能读写与跑命令）、<code>explore</code>（只读快速定位）——或工作区 <code>.coder/agents/*.md</code> / 全局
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

      <CatalogGroup title="内置规则（宿主随附）" count={(builtinRules || []).length}>
        <p className="hint" style={{ marginTop: 0 }}>
          由宿主随版本发布、编译期内嵌，<strong>不可修改</strong>；按各条 frontmatter 决定生效方式
          （与 Cursor 同一套字段：<code>alwaysApply</code> / <code>globs</code> / <code>description</code>）：
          标「恒生效」的正文每轮进系统提示词，「按文件匹配」的在本轮上下文有文件命中 globs 时进，
          其余只给一行介绍（正文按路径读取，副本落盘在数据目录 <code>builtin-rules/</code>）。
        </p>
        {(builtinRules || []).map((r) => (
          <CatalogItem
            key={r.name}
            name={r.name}
            desc={r.description}
            title={`${r.name}（${applyLabel(r.apply)}，${r.bytes} 字节）`}
            spread
          >
            <div className="catalog-item-meta">{applyLabel(r.apply)} · {r.bytes} 字节</div>
            {Array.isArray(r.globs) && r.globs.length > 0 && (
              <div className="catalog-item-desc spread">globs：{r.globs.join(', ')}</div>
            )}
            {r.path && <div className="catalog-item-desc" title={r.path}>{r.path}</div>}
          </CatalogItem>
        ))}
      </CatalogGroup>

      <CatalogGroup title="项目规则（当前工作区）" count={(wsRules || []).length}>
        <p className="hint" style={{ marginTop: 0 }}>
          工作区根目录 <code>AGENTS.md</code>（恒全量）与 <code>.coder/rules/</code>（递归收 <code>*.md</code>）
          会自动载入并注入系统提示词（含无人值守与子代理）。生效方式由 frontmatter 决定：
          <code>alwaysApply: true</code> 恒生效；写 <code>globs</code> 则按本轮工具读写过的文件匹配；
          只写 <code>description</code> 时模型按需 <code>read_file</code> 取正文。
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
            desc={r.description || r.preview}
            title={`${r.name}（${r.bytes} 字节${r.truncated ? ' · 已截断' : ''}）`}
            spread
          >
            <div className="catalog-item-meta">
              {r.name === 'AGENTS.md' ? '恒全量' : applyLabel(r.apply)} · {r.bytes} 字节{r.truncated ? ' · 已截断' : ''}
            </div>
            {Array.isArray(r.globs) && r.globs.length > 0 && (
              <div className="catalog-item-desc spread">globs：{r.globs.join(', ')}</div>
            )}
          </CatalogItem>
        ))}
      </CatalogGroup>
    </div>
  )
}
