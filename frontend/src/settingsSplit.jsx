// 设置页「模式 / 子代理」两个分区的**共享界面骨架**。
//
// 为什么必须共用：两个分区的交互模型完全一致（列表 → 编辑页 → 返回），而各写一份的
// 既成事实已经漂移出「同一件事在两页长得不一样」。把骨架收敛成一份之后，分区文件里
// 只剩「这一页特有的字段与文案」。
//
// 形态（2026-10-10 二次重做，按用户确认的三层导航）：
//   主界面 → 设置页（本文件 `.modes-*` 外壳）→ **编辑页（全屏、左上角返回）**
// 设置页里是**一个扁平列表**：每行右边两个按钮「编辑 / 删除」（与「模型」分区同形），
// 点「编辑」把分区内容整体切到全屏编辑页——不再有「左选右改」的并排两栏。
//
// 三层各自的全屏由 App 已有的 `showSettings`（主界面 ↔ 设置页）与本文件的分区内视图态
// （列表 ↔ 编辑页）承担：**不引入路由库**，与本仓既有做法一致。
import React from 'react'

/// 设置页外壳：列表视图 或 编辑页视图（二选一，编辑页全屏）。
/// `view` 为 `'list'` 时渲染 `list`，否则渲染 `editor`（编辑页自带顶栏与动作条）。
export function SectionShell({ view, list, editor }) {
  return view === 'editor' ? editor : <div className="modes-listview">{list}</div>
}

/// 列表工具条：筛选框 + 「共 N 条」+ 右侧主操作（新建）。
///
/// 筛选是**纯前端**的：清单本来就在内存里（后端一次给全），再发一次请求只会让输入框卡顿。
/// `filter` 由调用方持有（受控），因为它还要决定「筛完为空」时显示哪句话。
export function ListToolbar({ count, filter, onFilter, placeholder, action }) {
  return (
    <div className="modes-listbar">
      <div className="modes-listbar-row">
        <input
          className="modes-filter"
          type="search"
          value={filter}
          placeholder={placeholder || '筛选…'}
          autoComplete="off"
          onChange={(e) => onFilter(e.target.value)}
        />
        {action}
      </div>
      <div className="modes-listbar-meta">
        <span className="mf-title">共 {count} 条</span>
        {filter && <span className="modes-filter-on">已筛选</span>}
      </div>
    </div>
  )
}

/// 列表里的一层分组头（层名 + 计数 + 「写入此层」）。
/// 空组也渲染（「本层还没有条目」是「新建会写到哪一层」在界面上的唯一落脚点）。
export function ListGroup({ label, count, writing, empty, children }) {
  return (
    <div className="modes-group">
      <div className="modes-group-head">
        <span>{label}</span>
        <span className="mg-count">{count}</span>
        {writing && <span className="mg-write">写入此层</span>}
      </div>
      {count === 0 ? <p className="hint modes-group-empty">{empty}</p> : children}
    </div>
  )
}

/// 列表里的一行：名字 + 副标题 + 徽标，**右侧「编辑 / 删除」两个按钮**（与「模型」分区同形）。
///
/// 与旧的 `ListItem`（整行可点、右选左改）的差别：这里行本身不是按钮——行里有两个真实动作，
/// 把整行做成按钮会让「点行」与「点删除」的语义打架（误点的后果不对称）。
/// 删除前由调用方给二次确认，因此这里只负责触发 `onDelete`。
export function ListRow({ name, subtitle, badges, actions, dim }) {
  return (
    <div className={`modes-row ${dim ? 'off-scope' : ''}`}>
      <div className="modes-row-main">
        <div className="modes-row-name">
          <span className="modes-row-title">{name}</span>
          {badges}
        </div>
        {subtitle && <div className="modes-row-sub">{subtitle}</div>}
      </div>
      <div className="modes-row-actions">{actions}</div>
    </div>
  )
}

/// 编辑页顶栏：左上角「← 返回」+ 面包屑（主界面 › 设置 › 名字）+ 右侧徽标槽。
/// 全屏页必须有明确的**退出口**且位置固定——这正是「三层导航」得以成立的那一步。
export function EditorTopBar({ onBack, name, badges }) {
  return (
    <div className="modes-editorbar">
      <button type="button" className="modes-back" onClick={onBack}>
        <span aria-hidden="true">←</span> 返回
      </button>
      <nav className="modes-crumbs" aria-label="位置">
        <span>主界面</span>
        <span className="sep">›</span>
        <span>设置</span>
        <span className="sep">›</span>
        <b>{name}</b>
      </nav>
      <span className="spacer" />
      {badges}
    </div>
  )
}

/// 编辑页里一个带标题的字段组（卡片）。
///
/// 为什么不做成折叠面板：这些字段是用户进来就要改的东西，默认折叠等于每次都多点一下；
/// 视觉分组（标题 + 说明 + 卡片边框）已经足够把「身份 / 能力 / 指令」三类分开。
export function EditorBlock({ title, hint, actions, children }) {
  return (
    <section className="modes-card">
      <header className="modes-card-head">
        <span className="modes-card-title">{title}</span>
        {actions}
      </header>
      {hint && <p className="hint modes-card-hint">{hint}</p>}
      {children}
    </section>
  )
}

/// 编辑页底部动作条：主按钮（保存）在左，破坏性动作（删除）在右。
/// 固定在视口底部——编辑页很长（多个字段卡片），保存入口不能要求用户滚到最底才找到。
export function EditorActions({ children }) {
  return <div className="modes-actions">{children}</div>
}
