// 设置页「左列表 + 右编辑器」两栏骨架 —— 「子代理」与「模式」两个分区**共用同一个组件**。
//
// 为什么必须共用：两个分区的交互模型完全一致（左选条目 / 右改定义 / 顶部切作用域），
// 而各写一份的既成事实已经漂移出「同一件事在两页长得不一样」。把骨架收敛成一份之后，
// 分区文件里只剩「这一页特有的字段与文案」。
//
// 本次重设计针对的三处旧形态问题（都是用户直接反馈的「交互不顺手 / 界面不好看」）：
//   ① 侧栏只有 220px，却塞着作用域切换 + 新建表单 + 分组清单，三件事挤在同一列里，
//      清单实际可用高度被前两者吃掉一半 ---- 现在作用域与新建移到**右栏编辑器顶部的主工具条**，
//      侧栏只留「筛选 + 分组清单」这一件事。
//   ② 清单行是单行「名字 + 一圈小徽标」，条目一多就只能靠读组头认层，长名字还会把徽标挤掉
//      ---- 现在每行是**两行**（名字 + 一行描述/落点），选中态用左侧竖条 + 底色同时表达。
//   ③ 一屏到底的纵向表单把「身份信息」「能力边界」「指令正文」三类字段混在一起，扫不出重点
//      ---- 现在编辑器分组为带标题的卡片（`EditorBlock`），保存/删除固定在底部动作条。
import React from 'react'

/// 分区根容器：两栏布局。
export function SplitLayout({ list, editor }) {
  return (
    <div className="modes-layout">
      <div className="modes-sidebar">{list}</div>
      <div className="modes-editor">{editor}</div>
    </div>
  )
}

/// 左栏：筛选框 + 「N 条」统计 + 新建入口。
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

/// 左栏的一条清单项：**两行**结构（名字 + 副标题），右侧只放少量关键徽标。
///
/// 两行的理由：单行时「名字 + 徽标」把宽度全占满，长名字会把徽标挤到省略号之外，
/// 于是「这一条属于哪一层」在扫列表时完全不可见；副标题给出描述片段（没有描述时
/// 由调用方给落点/工具条数这类确定信息），扫一眼就知道这条是干什么的。
export function ListItem({ name, subtitle, badges, selected, dim, onClick, title }) {
  return (
    <button
      type="button"
      className={`modes-list-item ${selected ? 'selected' : ''} ${dim ? 'off-scope' : ''}`}
      onClick={onClick}
      title={title || name}
    >
      <span className="modes-list-main">
        <span className="modes-list-name">{name}</span>
        {subtitle && <span className="modes-list-sub">{subtitle}</span>}
      </span>
      {badges && <span className="modes-list-badges">{badges}</span>}
    </button>
  )
}

/// 清单里的一层分组：组头（层名 + 计数 + 「写入此层」）+ 条目。
///
/// 空组也渲染（「本层还没有条目」是「新建会写到哪一层」这句话在界面上的唯一落脚点）；
/// 但**整份清单为空时调用方必须先接住**（那种情况下三句「本层还没有条目」等于同一件事说三遍）。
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

/// 编辑器里的一个带标题的字段组（卡片）。
///
/// 为什么不做成折叠面板：这些字段是用户进来就要改的东西，默认折叠等于每次都多点一下；
/// 视觉分组（标题 + 左侧竖线）已经足够把「身份 / 能力 / 指令」三类分开。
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

/// 编辑器顶部条：条目名 + 层徽标 + 「从左侧选一个…」的兜底。
/// 独立组件是为了让两个分区的标题形态（名字字号、徽标位置、未保存标记）保持一致。
export function EditorHead({ name, badges, note }) {
  return (
    <div className="modes-editor-head">
      <span className="modes-editor-title">{name}</span>
      {badges}
      {note && <span className="modes-editor-note">{note}</span>}
    </div>
  )
}
