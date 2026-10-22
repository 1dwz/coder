// 两个模态对话框：新建任务（选工作区）+ 网页内置文件夹选择器。
//
// 为什么从 App.jsx 抽出（自 App 抽出，DOM 与文案逐字保持）：两者都是**纯展示层**——
// 数据与动作全部由 `useDirPicker`（选择器状态机）与宿主回调提供，组件本身不持有状态。
// 它们渲染在最外层（`<main>` 之外），与消息区/输入区互不影响，正是最适合抽出的边界。

import React from 'react'
import { samePath } from './wsName.js'

/// 本地时区日期，紧凑 `YYYYMMDD`（toISOString 是 UTC，UTC+8 早上 8 点前会显示前一天）
const fmtLocalDate = (d) =>
  `${d.getFullYear()}${String(d.getMonth() + 1).padStart(2, '0')}${String(d.getDate()).padStart(2, '0')}`

/// 目录名随机后缀：6 位小写字母与数字，与服务端 `files.rs::workspace_suffix` 同字符集
/// （36 进制）。这里生成的只是**展示样例**，真实目录名以 `POST /api/new-workspace`
/// 的返回值为准（服务端用系统 CSPRNG，客户端无法预知）。两侧字符集改一处即要同步另一处。
const RANDOM_SUFFIX_ALPHABET = 'abcdefghijklmnopqrstuvwxyz0123456789'
const randomSuffix = () =>
  Array.from({ length: 6 }, () =>
    RANDOM_SUFFIX_ALPHABET[Math.floor(Math.random() * RANDOM_SUFFIX_ALPHABET.length)]
  ).join('')

/// 模态框的 Esc 关闭——两个模态的唯一实现。
///
/// 为什么不能用 `onKeyDown` 挂在遮罩上：遮罩自身不可聚焦，打开后焦点仍在 `BODY`
/// （实测：点侧栏「新的任务」后 `document.activeElement === body`），键盘事件根本不会
/// 冒泡到遮罩，挂在遮罩上的处理器永远收不到 Esc。
/// 为什么在 document 的**捕获**阶段并 `stopPropagation`：输入区也在 document 上听 Esc
/// （关 `@`/`/` 补全、退出目标模式），模态在场时那两件事不该同时发生。
/// 为什么要一个栈：目录选择器叠在「新建任务」之上（取消目录选择会回到「新建任务」），
/// 一次 Esc 只该关掉栈顶那一层，否则一按就退到底。
const escStack = []
function useEscapeToClose(open, onClose) {
  const latest = React.useRef(onClose)
  latest.current = onClose
  React.useEffect(() => {
    if (!open) return undefined
    const token = {}
    escStack.push(token)
    const onKey = (e) => {
      if (e.key !== 'Escape') return
      if (escStack[escStack.length - 1] !== token) return
      e.stopPropagation()
      latest.current()
    }
    document.addEventListener('keydown', onKey, true)
    return () => {
      const i = escStack.indexOf(token)
      if (i >= 0) escStack.splice(i, 1)
      document.removeEventListener('keydown', onKey, true)
    }
  }, [open])
}

/// 新建任务：选工作区（打开已有目录 / 新建工作区）。
export function NewSessionModal({ open, onClose, onOpenDirPicker, onNewWorkspace }) {
  // 示例目录名只在挂载时生成一次：App 的 2s 轮询会带着本组件一起重渲染，
  // 写在 render 里会让随机后缀（和跨午夜的日期）不断跳动。
  const sampleName = React.useState(() =>
    `${fmtLocalDate(new Date())}-${randomSuffix()}`)[0]
  useEscapeToClose(open, onClose)
  if (!open) return null
  return (
    <div className="modal-mask" onClick={onClose}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <h3>新建任务</h3>
        {/* 这里必须说清工作区**不管什么**：界面原先写「即执行隔离边界」，
            而 `tools/fs` 的 `resolve_path` 从不做越界判定、`run_command` 以服务器进程身份执行
            任意命令（文档 §1.5）。可选的写路径限制（`write_sandbox`）只管两个内置写工具、
            缺省关闭，不足以让这句话变成真的。 */}
        <p className="hint" style={{ marginTop: 0 }}>
          选择任务的工作区：它是相对路径的基准与命令的起始目录，
          <strong>不是沙箱</strong> —— 绝对路径和 run_command 仍能读写该进程有权访问的任何位置。
        </p>
        <div className="new-actions">
          <button className="btn primary full" onClick={onOpenDirPicker}>📂 打开已有工作区…</button>
          <button className="btn full" onClick={onNewWorkspace}>
            ✨ 新建工作区
            <div className="sub">
              %APPDATA%/coder/workspace/{sampleName}
            </div>
          </button>
        </div>
        <div className="modal-actions">
          <button className="btn" onClick={onClose}>取消</button>
        </div>
      </div>
    </div>
  )
}

/// 文件夹选择器：盘符快捷条 + 书签 + 目录树逐层浏览，选中目录后交给宿主建会话。
/// `picker` 是 `useDirPicker` 的返回值（状态 + 动作），本组件只负责画出来。
export function DirPickerModal({ picker }) {
  const st = picker.state
  useEscapeToClose(!!st, picker.close)
  if (!st) return null
  return (
    <div className="modal-mask" onClick={picker.close}>
      <div className="modal dir-picker" onClick={(e) => e.stopPropagation()}>
        <h3>选择工作区目录</h3>

        {/* 常用位置：盘符 + 默认基础路径（文档目录） */}
        <div className="dp-quick">
          <button className="dp-chip" onClick={() => picker.navigate(st.base)}
            title={st.base || ''}>📄 文档</button>
          {(st.drives || []).map((d) => (
            <button key={d.path} className="dp-chip" onClick={() => picker.navigate(d.path)} title={d.path}>
              💾 {d.label}
            </button>
          ))}
        </div>

        {/* 书签：点击跳转，⭐ 收藏当前目录，× 删除 */}
        <div className="dp-bm-head">
          <span>书签</span>
          <span className="spacer" />
          {st.bookmarks.some((b) => samePath(b.path, st.path))
            ? <button className="btn small" title="取消收藏当前目录" onClick={picker.toggleBookmark}>
                ★ 已收藏
              </button>
            : <button className="btn small" title="收藏当前目录" onClick={picker.toggleBookmark}>
                ☆ 收藏当前目录
              </button>}
        </div>
        <div className="dp-bookmarks">
          {st.bookmarks.length === 0 && <span className="dp-bm-empty">（点击「☆ 收藏当前目录」把常用工作区钉在这里）</span>}
          {st.bookmarks.map((b) => (
            <span key={b.path} className="dp-bm">
              <button className="dp-bm-name" title={b.path} onClick={() => picker.navigate(b.path)}>⭐ {b.name}</button>
              <button className="dp-bm-del" title="删除书签" onClick={() => picker.removeBookmarkAt(b.path)}>×</button>
            </span>
          ))}
        </div>

        <div className="dp-pathbar">
          <button className="btn small" disabled={st.is_root} onClick={() => st.parent && picker.navigate(st.parent)}
            title="上级目录">↑ 上级</button>
          <input
            value={st.path}
            placeholder="输入路径后回车（如 D:\workspace）"
            onChange={(e) => picker.setPath(e.target.value)}
            onKeyDown={(e) => { if (e.key === 'Enter') picker.navigate(st.path) }}
          />
          <button className="btn small" disabled={st.loading} onClick={() => picker.navigate(st.path)}>跳转</button>
        </div>
        {st.error && <p className="dp-error">{st.error}</p>}
        <div className="dp-list">
          {st.loading && <div className="dp-empty">加载中…</div>}
          {!st.loading && st.dirs.length === 0 && st.files.length === 0 && (
            <div className="dp-empty">（空目录，可直接选择）</div>
          )}
          {!st.loading && st.dirs.map((d) => (
            <div key={d} className="dp-row dir" title="进入此目录" onClick={() => picker.navigate(picker.joinPath(st.path, d))}>
              <span className="dp-ico">📁</span><span className="dp-name">{d}</span>
            </div>
          ))}
          {!st.loading && st.files.slice(0, 8).map((f) => (
            <div key={f} className="dp-row file" title="文件（不可选为工作区）">
              <span className="dp-ico">📄</span><span className="dp-name">{f}</span>
            </div>
          ))}
          {!st.loading && st.files.length > 8 && (
            <div className="dp-empty">… 及另外 {st.files.length - 8} 个文件</div>
          )}
        </div>
        <div className="modal-actions">
          <button className="btn" onClick={picker.close}>取消</button>
          <button className="btn primary" disabled={st.loading || !st.path} onClick={picker.pick}>
            选择此目录
          </button>
        </div>
      </div>
    </div>
  )
}
