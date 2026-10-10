// 「层（项目级 / 全局）」在两个分区里的两种呈现 —— 设置页「模式」与「子代理」共用同一份。
//
// 层是**定义自己的属性**：已有定义只显示它属于哪一层（`LayerTag`，只读结论），
// 只有**新建**时它才是一个选择（`ScopePicker`，住在新建表单里）。
// 旧实现把它做成编辑器顶部常驻开关的教训见 scopeGroups.js 头部，此处不再重复。
//
// 为什么仍要共用：两个分区的层语义完全一致（项目级优先于全局、两层文件互不自动迁移），
// 各写一份的既成事实已经漂移过（两处按钮文案与提示行写法不同），症状是
// 「同一件事在两个分区长得不一样」——用户在一页学会的操作搬到另一页就不认得了。
import React, { useEffect, useRef, useState } from 'react'

/// 两个作用域选项。`key` 就是写侧接口的 `scope` 参数（`project` 缺省 / `global`）。
export const SCOPE_OPTIONS = [
  { key: 'project', label: '项目级', note: '只属于本工作区' },
  { key: 'global', label: '全局', note: '所有工作区共用' },
]

/// 只读的层标签：这条定义此刻住在哪一层（一行短文案，不是控件）。
/// 要改另一层的那一份，就去列表里点那一行（每行都标着自己是哪一层）。
export function LayerTag({ layer, file }) {
  const opt = SCOPE_OPTIONS.find((o) => o.key === layer)
  if (!opt) {
    return <span className="modes-layer-line-inner">内置定义 · 无文件</span>
  }
  return (
    <span className="modes-layer-line-inner">
      保存到<b>{opt.label}</b>（{opt.note}）{file ? <code>{file}</code> : null}
    </span>
  )
}

/// 新建时的层选择器。**只在新建时出现**——已有定义的那一层是既成事实，不是选项。
///
/// `canWriteProject` 为假（没有工作区）时把项目级选项**禁用并说明原因**：
/// 后端 `require_cwd` 会 400，界面先拦住并说清比让人填完整张表再吃 400 好。
export function ScopePicker({ scope, onChange, canWriteProject = true }) {
  return (
    <div className="modes-scope">
      <div className="modes-scope-head">
        <span className="modes-scope-cap">保存位置</span>
        <span className="modes-scope-current">{SCOPE_OPTIONS.find((o) => o.key === scope)?.note}</span>
      </div>
      <div className="modes-scope-switch" role="group" aria-label="保存位置">
        {SCOPE_OPTIONS.map((o) => {
          const blocked = o.key === 'project' && !canWriteProject
          return (
            <button
              key={o.key}
              type="button"
              className={`modes-scope-btn ${o.key === scope ? 'on' : ''}`}
              aria-pressed={o.key === scope}
              disabled={blocked}
              title={blocked ? '还没有打开任务，没有工作区可写（项目级定义落在 <工作区>/.coder/ 下）' : undefined}
              onClick={() => onChange(o.key)}
            >
              <span className="modes-scope-dot" aria-hidden="true" />
              <b>{o.label}</b>
              <small>{blocked ? '需打开工作区' : o.note}</small>
            </button>
          )
        })}
      </div>
    </div>
  )
}

/// 新建定义的模板选择器。浏览器原生 select 的菜单由系统绘制，在深色界面中会退回白底；
/// 这里用同一套深色弹层供「模式 / 子代理」复用，并让每项能同时呈现名字和来源/限制。
export function TemplatePicker({ value, onChange, items, itemKey, itemName, itemMeta, emptyLabel }) {
  const [open, setOpen] = useState(false)
  const ref = useRef(null)
  const selected = items.find((item) => itemKey(item) === value) || null

  useEffect(() => {
    if (!open) return undefined
    const onPointerDown = (event) => {
      if (ref.current && !ref.current.contains(event.target)) setOpen(false)
    }
    const onKeyDown = (event) => {
      if (event.key === 'Escape') setOpen(false)
    }
    document.addEventListener('mousedown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('mousedown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [open])

  return (
    <div className="definition-picker" ref={ref}>
      <button
        type="button"
        className={`definition-picker-btn ${open ? 'open' : ''}`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((shown) => !shown)}
      >
        <span className="definition-picker-value">{selected ? itemName(selected) : emptyLabel}</span>
        <span className="definition-picker-chevron" aria-hidden="true">⌄</span>
      </button>
      {open && (
        <div className="definition-picker-pop" role="menu" aria-label="选择复制模板">
          <div className="definition-picker-head">复制已有定义</div>
          <button
            type="button"
            role="menuitemradio"
            aria-checked={!selected}
            className={`definition-picker-item ${!selected ? 'active' : ''}`}
            onClick={() => { onChange(''); setOpen(false) }}
          >
            <span className="definition-picker-name">从零开始</span>
            <span className="definition-picker-meta">{emptyLabel}</span>
          </button>
          {items.map((item) => {
            const key = itemKey(item)
            const active = key === value
            return (
              <button
                type="button"
                key={key}
                role="menuitemradio"
                aria-checked={active}
                className={`definition-picker-item ${active ? 'active' : ''}`}
                onClick={() => { onChange(key); setOpen(false) }}
              >
                <span className="definition-picker-name">{itemName(item)}</span>
                <span className="definition-picker-meta">{itemMeta(item)}</span>
              </button>
            )
          })}
        </div>
      )}
    </div>
  )
}
