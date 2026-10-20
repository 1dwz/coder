// 任务面板：任务（run）历史 + 后台任务（shell 进程）的统一管理视图。
//
// 存在的理由：任务此前只有两个读取入口——「单条」与「会话最新一条」。于是
// 被中断 / 取消 / 失败的历史任务**写进去就查不到**；而后台任务更是完全没有 HTTP 面，
// UI 上不可见、也不可终止（点停止只取消了 run 的等待，后台进程仍在跑）。
// 本面板把这两类对象都变成可枚举、可干预的对象。
//
// 分层约定（与 sidebar.jsx / settingsCards.jsx 一致）：
//   - **纯逻辑**（状态映射、终态判定、相对时间、单行摘要）在 `taskStatus.js`，
//     以便无需 JSX 转译即可单测（见该文件说明）。
//   - 本文件只负责**渲染 + 交互**，且不发请求（请求函数由 App.jsx 以 props 传入），
//     这样组件可复用，也避免 API 层散落在 UI 里。

import { useCallback, useEffect, useRef, useState } from 'react'
import { fmtDuration } from './format.js'
import { RUN_STATUS, TASK_STATUS, statusMeta, isTerminalRun, agoText, oneLine, fileBadge } from './taskStatus.js'

function StatusChip({ map, status }) {
  const m = statusMeta(map, status)
  return <span className={`tp-chip tp-${m.tone}`}>{m.label}</span>
}

/// 每页拉取条数：面板是概览视图，不做分页浏览，取足够看清最近即可。
const FETCH_LIMIT = 100

/// 统计读数的展示口径（**唯一实现**）：非有限数字一律 `—`。
/// 为什么不能 `?? 0`：那会把「这一轮没读到」显示成「数量是 0」，是**编造事实**——
/// 面板存在的意义正是回答「我之前那几个失败的任务呢」，答案不能由一次请求失败决定。
const statText = (v) => (typeof v === 'number' && Number.isFinite(v) ? v : '—')

/// 任务面板。
///
/// props 命名刻意**不叫 `getRuns` / `retryRun`**（尽管默认实现就是 api.js 的同名函数）：
/// 一是明确“这是注入的能力”而非组件自己去发请求，二是避免与 `api.js` 的导出名
/// 同名而让静态检查（`check-imports.mjs`）误判为「用了但未导入」。
/// 调用方只需传入同名函数，如 `loadRuns={getRuns}`。
export default function TaskPanel({
  loadRuns,
  loadBackgroundTasks,
  doRetry,
  doCancelRun,
  doCancelTask,
  onOpenSession,
}) {
  const [runs, setRuns] = useState([])
  // 两个统计读数初值是 `null`（= 还没读到），不是 `{0, 0}`：
  // 「已知为 0」与「读不到」必须在界面上长得不一样，否则一次请求失败就等于
  // 用 0 冒充了一个事实（本仓既有口径见 `storageStats.js` 的「读不到显示 —」）。
  const [runStats, setRunStats] = useState(null)
  const [tasks, setTasks] = useState([])
  const [taskStats, setTaskStats] = useState(null)
  const [statusFilter, setStatusFilter] = useState('')
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')
  // 后台任务那半份的失败必须**单独**说：两路请求是 `Promise.allSettled` 并列的，
  // 共用 `err` 时后一路会覆盖前一路，且关闭其一会连带清掉另一路的提示。
  const [taskErr, setTaskErr] = useState('')
  const [notice, setNotice] = useState('')

  // 卸载守卫 + 请求代际：快速切筛选时旧响应可能晚到，不挡住就会覆盖新筛选的结果；
  // 面板卸载后在途响应也不得再 setState。
  const mountedRef = useRef(true)
  const reqSeqRef = useRef(0)
  useEffect(() => () => { mountedRef.current = false }, [])

  /// 一次刷新拉两份数据（任务历史 + 后台任务）。
  /// 两者互不依赖，用 `Promise.allSettled` 让单侧失败不影响另一侧——面板局部降级
  /// 远好过整块空白（例如旧库导致 /api/tasks 不可用时，任务历史仍应可见）。
  const refresh = useCallback(async () => {
    const seq = ++reqSeqRef.current
    setBusy(true)
    setErr('')
    setTaskErr('')
    const [r, t] = await Promise.allSettled([
      loadRuns({ status: statusFilter || undefined, limit: FETCH_LIMIT }),
      loadBackgroundTasks({ limit: FETCH_LIMIT }),
    ])
    if (!mountedRef.current || seq !== reqSeqRef.current) return
    if (r.status === 'fulfilled') {
      setRuns(r.value.runs || [])
      setRunStats(r.value.stats ?? null)
    } else {
      setRunStats(null)   // 读不到 ≠ 0 个在跑
      setErr(`读取任务列表失败：${r.reason?.message || r.reason}`)
    }
    if (t.status === 'fulfilled') {
      setTasks(t.value.tasks || [])
      setTaskStats(t.value.stats ?? null)
    } else {
      // 旧实现在这里什么都不做：后台任务那半份静默失败 → 面板照旧写「共 0 · 运行中 0 /
      // 当前没有后台任务」，用户看到的是一个**编造的事实**（实测：后端其实有任务）。
      // 与任务历史一样必须显式报错；统计读数置 null（= 未知）以免继续显示 0。
      setTaskStats(null)
      setTaskErr(`读取后台任务失败：${t.reason?.message || t.reason}`)
    }
    setBusy(false)
  }, [statusFilter, loadRuns, loadBackgroundTasks])

  // 打开面板即拉一次；切状态筛选时重拉（筛选在服务端做，避免前端过滤与后端口径分叉）。
  useEffect(() => { refresh() }, [refresh])

  async function onRetry(id) {
    setNotice('')
    try {
      const r = await doRetry(id)
      setNotice(r?.id ? `已重试，新任务 ${r.id}` : '已重试')
      await refresh()
    } catch (e) {
      setErr(`重试失败：${e.message}`)
    }
  }

  async function onCancelRun(id) {
    setNotice('')
    try {
      await doCancelRun(id)
      setNotice('已请求取消（协作式：将在当前工具执行完成后的边界停止）')
      await refresh()
    } catch (e) {
      setErr(`取消失败：${e.message}`)
    }
  }

  async function onCancelTask(id) {
    setNotice('')
    try {
      const r = await doCancelTask(id)
      setNotice(r?.message || '已终止后台任务')
      await refresh()
    } catch (e) {
      setErr(`终止失败：${e.message}`)
    }
  }

  return (
    <div className="tp-wrap">
      {/* 区内工具条：只放本分区特有的非主操作（全局统计 + 刷新）。
          标题已由设置页外层 header 提供，这里不再自画一个「任务」——重复标题
          在全屏页面上只是白占一行。 */}
      <div className="tp-bar">
        <span className="tp-stat" title="全局：正在执行 / 排队中（不受下方筛选影响）">
          执行中 {statText(runStats?.active)} · 排队 {statText(runStats?.queued)}
        </span>
        <span className="spacer" />
        <button className="btn small" disabled={busy} onClick={refresh}>
          {busy ? '刷新中…' : '刷新'}
        </button>
      </div>

      {err && <div className="tp-alert err">{err}</div>}
      {notice && <div className="tp-alert ok">{notice}</div>}

      {/* ---- 任务历史 ---- */}
      <div className="tp-sec">
        <div className="tp-sec-head">
          <span>任务历史</span>
          <select
            className="tp-filter"
            value={statusFilter}
            onChange={(e) => setStatusFilter(e.target.value)}
            title="按状态筛选（服务端过滤）"
          >
            <option value="">全部状态</option>
            <option value="running">执行中</option>
            <option value="pending">待执行</option>
            <option value="error">失败</option>
            <option value="interrupted">已中断</option>
            <option value="cancelled">已取消</option>
            <option value="done">已完成</option>
          </select>
        </div>
        {runs.length === 0 ? (
          <div className="tp-empty">{busy ? '加载中…'
            : err ? '读取失败，见上方提示（这不代表没有任务）' : '没有匹配的任务'}</div>
        ) : (
          <div className="tp-list">
            {runs.map((r) => {
              const badge = fileBadge(r)
              return (
              <div className="tp-row" key={r.id}>
                <StatusChip map={RUN_STATUS} status={r.status} />
                <span className="tp-text" title={r.user_content}>{oneLine(r.user_content)}</span>
                {badge && (
                  <span className={`tp-chip tp-${badge.tone}`} title={badge.title}>{badge.label}</span>
                )}
                <span className="tp-meta">{agoText(r.created_at)}</span>
                {r.error && <span className="tp-err" title={r.error}>!</span>}
                {onOpenSession && (
                  <button className="tp-btn" title="切到该会话"
                    onClick={() => onOpenSession(r.session_id)}>查看</button>
                )}
                {!isTerminalRun(r.status) ? (
                  <button className="tp-btn" title="取消该任务（协作式）"
                    onClick={() => onCancelRun(r.id)}>取消</button>
                ) : (
                  <button className="tp-btn" title="以相同输入新建一个任务重试"
                    onClick={() => onRetry(r.id)}>重试</button>
                )}
              </div>
              )
            })}
          </div>
        )}
      </div>

      {/* ---- 后台任务 ---- */}
      <div className="tp-sec">
        <div className="tp-sec-head">
          <span>后台任务</span>
          <span className="tp-stat">共 {statText(taskStats?.total)} · 运行中 {statText(taskStats?.running)}</span>
        </div>
        {/* 错误贴着它所属的那半份数据放：顶部那条 `err` 只讲任务历史。 */}
        {taskErr && <div className="tp-alert err">{taskErr}</div>}
        {/* 如实声明生命周期边界：注册表仅存内存，重启即丢，空列表不等于从未跑过 */}
        <div className="tp-hint">
          后台任务仅保存在内存中：服务重启后该列表清空（正在跑的进程会失去跟踪）。
        </div>
        {tasks.length === 0 ? (
          <div className="tp-empty">{busy ? '加载中…'
            : taskErr ? '读取失败（这不代表没有后台任务）' : '当前没有后台任务'}</div>
        ) : (
          <div className="tp-list">
            {tasks.map((t) => (
              <div className="tp-row" key={t.id}>
                <StatusChip map={TASK_STATUS} status={t.status} />
                <span className="tp-text mono" title={t.command}>{oneLine(t.command)}</span>
                <span className="tp-meta">
                  {t.active ? '运行中' : t.duration_ms != null ? fmtDuration(t.duration_ms) : ''}
                </span>
                <button className="tp-btn danger" title="终止该后台任务（整个进程树）"
                  disabled={!t.active} onClick={() => onCancelTask(t.id)}>终止</button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
