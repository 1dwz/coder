// 设置页「模式 / 子代理」两个分区的**共享界面骨架**。
//
// 形态（2026-10-11 第四次重写：扁平两节 + 单栏紧凑编辑页）：
//   列表 = 「自定义 / 内置」两节，层（项目级 / 全局）降级为行内小徽标；
//   编辑页 = 单栏：描述置顶 → 行为开关一行一个 → 技能下拉 → 工具白名单收成摘要条
//   （点开才展开）→ 指令正文全宽 → 页底默认折叠的生效预览。
//
// 为什么必须共用：两个分区的交互模型完全一致（列表 → 编辑页 → 返回），各写一份的
// 既成事实已经漂移出「同一件事在两页长得不一样」。骨架收敛成一份之后，分区文件里
// 只剩「这一页特有的字段与文案」。
//
// 两级视图由 App 已有的 `showSettings`（主界面 ↔ 设置页）与本文件的分区内视图态
// （列表 ↔ 编辑页）承担：不引入路由库，与本仓既有做法一致。
import React from 'react'

/// 设置页外壳：列表视图 或 编辑页视图（二选一，编辑页占满分区）。
export function SectionShell({ view, list, editor }) {
  return view === 'editor' ? editor : <div className="modes-listview">{list}</div>
}

/// 列表工具条：筛选框（纯前端，清单本来就在内存里）+ 右侧主操作（新建）。
export function ListToolbar({ filter, onFilter, placeholder, action }) {
  return (
    <div className="modes-listbar">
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
  )
}

/// 列表里的一节（自定义 / 内置）：节头 = 名字 + 计数 + 右侧可选补充（如「只读」）。
/// 节空时的内容由调用方给：自定义节空是**正常态**（给一句引导），内置节空是异常态
/// （整页清单为空时先给总说明，不该走到这里）。
export function ListGroup({ label, count, note, children }) {
  return (
    <div className="modes-group">
      <div className="modes-group-head">
        <span>{label}</span>
        <span className="mg-count">{count}</span>
        {note && <span className="mg-note">{note}</span>}
      </div>
      {children}
    </div>
  )
}

/// 筛选后一条也不剩时的提示（两个分区共用）：说明筛的是什么、以及怎么退回去。
///
/// 与「整页清单为空」是**两回事**：那个由调用方先判（给一句总说明），
/// 走到这里一定是「筛掉了」。
///
/// 两处原先各写一份（只差「类型 / 模式」一个词）——抽出的理由是那枚「清除筛选」
/// 按钮的 class 与行为必须一致：它是用户唯一能从这个状态里走出来的入口，
/// 而分叉的表现是「某一页的按钮点了没反应」，不会报错。
export function NoMatchHint({ filter, what, onClear }) {
  return (
    <p className="hint">
      没有匹配「<b>{filter}</b>」的{what}。
      <button type="button" className="btn small modes-filter-clear"
        onClick={onClear}>清除筛选</button>
    </p>
  )
}

/// 行内删除确认条（两个分区共用）：一句后果说明 + 「确认删除 / 取消」。
///
/// 抽出的理由同上且更硬：删除不可逆，而这条的两个要点（`disabled={deleting}` 防重复提交、
/// 「取消」必须回落到同一条状态）在两处各写一份时最容易只有一边改到——
/// 「点了没反应」与「连点两次发两遍请求」都不会报错。
/// `scopeLabel` 由调用方给（层名在两个分区里的取法不同：`scopeOfSource` / `scopeOfAgentSource`）。
export function ConfirmDeleteRow({ scopeLabel, name, deleting, onConfirm, onCancel }) {
  return (
    <div className="modes-row-confirm">
      <span className="hint modes-warn">
        确认删除{scopeLabel}层的「{name}」定义文件？不可撤销。
      </span>
      <button type="button" className="btn danger small" disabled={deleting}
        onClick={onConfirm}>{deleting ? '删除中…' : '确认删除'}</button>
      <button type="button" className="btn small"
        onClick={onCancel}>取消</button>
    </div>
  )
}

/// 列表里的一行：名字 + 徽标 + 副标题，右侧「编辑 / 删除」两个按钮。
/// 行本身不是按钮：行里有两个真实动作，整行可点会让「点行」与「点删除」的语义打架
/// （误点的后果不对称：编辑可逆、删除不可逆）。
export function ListRow({ name, subtitle, badges, actions }) {
  return (
    <div className="modes-row">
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

/// 编辑页顶栏：左上角「← 返回」+ 定义名 + 右侧徽标槽（层标签 / 「未保存」）。
/// 全屏页必须有明确的退出口且位置固定——这是「编辑页」得以成立的那一步。
export function EditorTopBar({ onBack, name, badges }) {
  return (
    <div className="modes-editorbar">
      <button type="button" className="modes-back" onClick={onBack}>
        <span aria-hidden="true">←</span> 返回
      </button>
      <span className="modes-editorbar-name">{name}</span>
      <span className="spacer" />
      {badges}
    </div>
  )
}

/// 编辑页里一个轻量分节：小节标题 + 一行说明 + 内容。
/// 不做卡片边框：单栏紧凑形态下分节靠标题与间距区分；一屏六个带边框的卡片只会把
/// 「有哪些可改的东西」淹没在容器装饰里。
export function EditorBlock({ title, hint, children }) {
  return (
    <section className="modes-field">
      <div className="modes-field-title">{title}</div>
      {hint && <p className="hint modes-field-hint">{hint}</p>}
      {children}
    </section>
  )
}

/// 编辑页底部动作条：主按钮（保存）在左，破坏性动作（删除）在右。
/// 仍在正常文档流内（不是 position:fixed）：父容器 `.settings-panel` 负责滚动，
/// fixed 会盖住内容并在窄屏与输入区打架。
export function EditorActions({ children }) {
  return <div className="modes-actions">{children}</div>
}
