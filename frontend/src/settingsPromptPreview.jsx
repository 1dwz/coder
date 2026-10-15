// 指令预览面板（**共享组件**）：设置页「模式」分区与「子代理」分区共用。
//
/// 展示该模式 / 子代理类型**最终下发给模型的 system 全文**（`{{env}}` 与 `{{project_context}}`
// 已由后端替换、模板没写的那段已补在正文之后），与真实运行**同源**——后端 `GET /api/prompt/preview` 直接调与运行相同的装配
// （`agent::build_system_prompt` / `_with_override`），因此预览 == 实际下发。
//
// 它修复了「切换模式看不出指令差异」的可见性缺口：现在每个模式的 system 不同、可逐字核对。
import React, { useState } from 'react'

export function PromptPreviewPanel({
  title = '指令预览',
  data,
  busy,
  dirty,
  onRefresh,
  onRefreshLabel = '刷新',
}) {
  // 默认折叠：system 全文可能很长，铺开会把整页撑高（与 EffectivePanel 同一取舍）。
  const [open, setOpen] = useState(false)
  const system = data?.system || ''
  const context = data?.context || ''

  return (
    <div className="modes-block modes-prompt-preview">
      <div className="mf-title">
        <button type="button" className="modes-effective-toggle" aria-expanded={open}
          onClick={() => setOpen((v) => !v)}>
          {open ? '▾' : '▸'} {title}
        </button>
        <button type="button" className="btn small" disabled={busy}
          onClick={() => onRefresh()}>{busy ? '读取中…' : onRefreshLabel}</button>
      </div>
      {data && !open && (
        <p className="hint" style={{ marginTop: 4 }}>
          system 全文 {system.length} 字符（点标题展开查看）
        </p>
      )}
      {!open ? null : !data ? (
        <p className="hint">
          尚未读取。点「刷新」看该模式 / 类型<strong>实际下发的 system 全文</strong>（按已保存的定义算）。
        </p>
      ) : (
        <>
          {dirty && (
            <p className="hint modes-warn">
              这里有未保存的改动，预览仍是<strong>已保存</strong>的那份定义：先保存再看预览。
            </p>
          )}
          <p className="hint" style={{ marginTop: 0 }}>system 全文（实际下发的 system 消息）：</p>
          <pre className="modes-prompt-preview-body">{system || '（空）'}</pre>
          {context ? (
            <>
              <p className="hint">首轮上下文（作为首条 user 消息注入）：</p>
              <pre className="modes-prompt-preview-body">{context}</pre>
            </>
          ) : null}
        </>
      )}
    </div>
  )
}
