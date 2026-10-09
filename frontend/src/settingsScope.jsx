// 设置页「作用域切换」控件 —— 「模式」与「子代理」两个分区**共用同一个组件**。
//
// 为什么必须共用：两处的作用域语义完全一致（决定新建 / 保存 / 删除写哪一层，两层文件互不自动
// 迁移），而各写一份的既成事实已经漂移（两处的按钮文案与提示行写法不同），漂移的症状是
// 「同一件事在两个分区长得不一样」——用户在一页学会的操作搬到另一页就不认得了。
//
// 为什么形态要这么重：旧实现是两个同色的 `.btn small` 并排，选中态只差一层渐变背景
// （`.btn.primary`），实测用户看不出当前是哪个作用域，也看不出列表里哪条属于哪一层。
// 现在把两件事摆在明面上：
//   ① 每个选项自带一句「它是哪一层」（本工作区 / 所有工作区），不必去猜「项目级」是什么范围；
//   ② 选中态有边框 + 底色 + 彩色标题，并在上面一行写出「新建 / 保存 / 删除都作用在：X」，
//      下面一行给出**真实落点目录**（全局层由服务端下发，不硬编码数据目录）。
import React from 'react'

/// 两个作用域选项。`key` 就是写侧接口的 `scope` 参数（`project` 缺省 / `global`）。
export const SCOPE_OPTIONS = [
  { key: 'project', label: '项目级', note: '本工作区' },
  { key: 'global', label: '全局', note: '所有工作区' },
]

/// 作用域切换控件。`hint` 由调用方给（两层的落点目录不同，只有调用方知道）。
export function ScopeSwitch({ scope, onChange, hint }) {
  const current = SCOPE_OPTIONS.find((o) => o.key === scope) || SCOPE_OPTIONS[0]
  return (
    <div className="modes-scope">
      <div className="modes-scope-cap">
        <span>作用域</span>
        <span className="modes-scope-now">
          新建 / 保存 / 删除都作用在：{current.label}（{current.note}）
        </span>
      </div>
      <div className="modes-scope-switch" role="group" aria-label="作用域">
        {SCOPE_OPTIONS.map((o) => (
          <button
            key={o.key}
            type="button"
            className={`modes-scope-btn ${o.key === scope ? 'on' : ''}`}
            aria-pressed={o.key === scope}
            onClick={() => onChange(o.key)}
          >
            <b>{o.label}</b>
            <small>{o.note}</small>
          </button>
        ))}
      </div>
      {hint && <p className="hint modes-scope-hint">{hint}</p>}
    </div>
  )
}

/// 当前作用域与**详情所在层不一致**时的提示块 —— 「模式」与「子代理」两个分区共用。
///
/// 为什么值得单独抽出来：这段文案同时要回答三件事（它在哪一层 / 你现在在哪一层 / 下一步点哪里），
/// 而它此前在两个分区里各写了一份、措辞已经不同。切层按钮切到的恒是**定义自己所在的那一层**，
/// 因此「切过去」永远不会把定义写到别处；切层会清空选中，所以按钮刻意做成事后可恢复的一步。
export function ScopeMismatchNotice({ layerName, scope, onJump }) {
  const now = scope === 'global' ? '全局' : '项目级'
  return (
    <span className="hint modes-warn">
      这条定义在<strong>{layerName}</strong>层，当前作用域是<strong>{now}</strong>：
      写回它必须切到它自己那一层（不会替你把定义搬到另一层）。
      {onJump && (
        <button type="button" className="btn small" onClick={onJump}>切到{layerName}编辑</button>
      )}
    </span>
  )
}
