// 提示/错误条的展示层：图标 + 文案 + 关闭按钮。
//
// 与旧实现的差别（用户实测反馈「错误展示体验不好」）：
//   - 旧条子整条 `onClick={关闭}`，想选中复制错误文案时一按就把它关掉 —— 现在只有 ✕ 关闭，
//     文案可自由选中/复制（错误文案常常是要拿去找原因的）。
//   - 旧条子 `position:absolute; bottom:0; left:0; right:0` 铺满底部、盖住输入区，
//     长错误文案能把半个屏幕吃掉 —— 现在宽度与位置跟邻居（撤销条/队列条）同一口径：
//     输入区正上方、限宽 900px、超高自己滚动（CSS 里 `.nb-text` 的 max-height）。
//   - 两级配色：`info` 中性、`error` 红。旧实现把所有文案都涂成红色，于是「状态已刷新」
//     看着跟「请求失败」一样严重。
import React from 'react'
import { NOTICE_KIND, noticeRole } from './notice.js'

export function NoticeBar({ notice, onClose }) {
  if (!notice) return null
  const isError = notice.kind !== NOTICE_KIND.INFO
  return (
    <div className={`notice-bar ${isError ? 'error' : 'info'}`} role={noticeRole(notice.kind)}>
      <span className="nb-ico" aria-hidden="true">{isError ? '⚠' : 'ℹ'}</span>
      <span className="nb-text">{notice.text}</span>
      <button
        type="button"
        className="nb-close"
        title="关闭这条提示"
        aria-label="关闭提示"
        onClick={onClose}
      >
        ✕
      </button>
    </div>
  )
}
