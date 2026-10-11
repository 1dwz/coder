// 网页内置文件夹选择器（替换系统对话框）的状态机：拉目录 / 跳转 / 书签 / 选定。
//
// 为什么从 App.jsx 抽出（自 App 抽出，行为逐条对应）：这套逻辑与主界面的会话/流式状态
// **完全无关**——它只依赖三个 API 与一份自洽的状态对象 `{ path, dirs, files, parent,
// is_root, base, drives, bookmarks, loading, error }`。对话框的 JSX 在 `dialogs.jsx`。
//
// 列表数据一律来自后端 `GET /api/dirs`：不在这里做路径归一等推断，否则前端会与
// 后端对「上级目录/根目录/基础路径」的理解分叉。

import { useRef, useState } from 'react'
import { listDirs, addBookmark, removeBookmark } from './api.js'
import { samePath } from './wsName.js'

/// 空路径交给后端解析为默认基础路径（文档目录），因此初值里 path 为空串。
const EMPTY_PICKER = {
  path: '', dirs: [], files: [], parent: null, is_root: false,
  base: '', drives: [], bookmarks: [], loading: true, error: '',
}

/// `onPick(path)` = 宿主选定了目录后要做什么（建会话、关掉新建任务弹窗…）。
export function useDirPicker({ onPick }) {
  const [state, setState] = useState(null)   // null = 关闭
  // 请求代际：快速连点子目录时旧响应必须作废，否则先点的后返回会覆盖新列表；
  // close/open 也推进代际，使关闭后才在途返回的响应不会把选择器重新打开。
  const reqSeqRef = useRef(0)

  function open() {
    reqSeqRef.current++
    setState({ ...EMPTY_PICKER })
    navigate('')
  }

  function close() {
    reqSeqRef.current++
    setState(null)
  }

  function setPath(path) {
    setState((d) => (d ? { ...d, path } : d))
  }

  async function navigate(path) {
    const seq = ++reqSeqRef.current
    setState((d) => (d ? { ...d, loading: true, error: '' } : d))
    try {
      const r = await listDirs(path)
      if (seq !== reqSeqRef.current) return   // 更新的导航/关闭已发生 → 本响应作废
      setState({
        path: r.path, dirs: r.dirs || [], files: r.files || [], parent: r.parent, is_root: r.is_root,
        base: r.base || '', drives: r.drives || [], bookmarks: r.bookmarks || [],
        loading: false, error: '',
      })
    } catch (e) {
      // 保留上一份列表：切到一个读不了的目录时，用户还能退回上一个目录，而不是面对空屏。
      if (seq !== reqSeqRef.current) return
      setState((d) => (d ? { ...d, loading: false, error: String(e.message || e) } : d))
    }
  }

  /// 拼接当前目录与子目录名（兼容 Windows 反斜杠与已带尾斜杠的路径）。
  /// 归一比较（samePath）与工作区显示名统一在 `wsName.js`，这里不重复实现。
  function joinPath(base, name) {
    const b = String(base || '').replace(/[\\/]+$/, '')
    return b ? `${b}\\${name}` : name
  }

  /// 收藏 / 取消收藏**当前目录**。书签列表以服务端返回为准（本地不自行拼装）。
  async function toggleBookmark() {
    const p = state?.path
    if (!p) return
    const has = (state.bookmarks || []).some((b) => samePath(b.path, p))
    await applyBookmark(async () => (has ? removeBookmark(p) : addBookmark(p, '')))
  }

  /// 删除某个书签（书签条上的 ×）。
  async function removeBookmarkAt(path) {
    await applyBookmark(() => removeBookmark(path))
  }

  async function applyBookmark(fn) {
    try {
      const r = await fn()
      setState((d) => (d ? { ...d, bookmarks: r.bookmarks || [] } : d))
    } catch (e) {
      setState((d) => (d ? { ...d, error: String(e.message || e) } : d))
    }
  }

  /// 选定当前目录：先关对话框，再交给宿主（关掉的顺序保证宿主里抛错也不会留下半开的面板）。
  function pick() {
    const p = state?.path
    if (!p) return
    setState(null)
    onPick?.(p)
  }

  return { state, open, close, setPath, navigate, joinPath, toggleBookmark, removeBookmarkAt, pick }
}
