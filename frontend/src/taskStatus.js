// 任务面板的**纯逻辑**：状态映射、终态判定、相对时间、单行摘要。
//
// 为什么单独放一个 `.js` 而不是写在 `taskPanel.jsx` 里：本项目的前端测试
// 用 `node src/*.test.mjs` 直接跑，**没有 JSX 转译**（见 package.json 的 test 脚本，
// 现有测试全部只 import `.js`）。把无副作用的纯函数放在这里，它们才能被单测覆盖；
// JSX 文件只留渲染与交互。
//
// 这些函数是「面板展示口径」的唯一定义点：状态中文标签、配色、以及「哪些状态可重试」
// 都由它们决定。口径漂移会让按钮出现在不该出现的位置（例如对运行中的任务显示「重试」
// 会造出两个并行任务），或把状态显示成英文。

/// 任务（run）状态 → 中文标签 + 颜色类名。
///
/// ⚠️ 键集合是**后端事实**（`db/mod.rs` 的 `Run` 生命周期），不是界面偏好：
/// 少一个键时 `statusMeta` 会悄悄回落到「原样显示 + 中性色」，任务面板上就出现一行
/// 英文状态名。这条由 `taskStatus.test.mjs` 解析后端源码把守。
export const RUN_STATUS = {
  pending: { label: '待执行', tone: 'wait' },
  running: { label: '执行中', tone: 'run' },
  done: { label: '已完成', tone: 'ok' },
  error: { label: '失败', tone: 'err' },
  cancelled: { label: '已取消', tone: 'mute' },
  interrupted: { label: '已中断', tone: 'warn' },
}

/// 后台任务（shell 进程）状态 → 中文标签 + 颜色类名。
/// 与 `RUN_STATUS` 分开：两者是不同的状态机（`timed_out` / `killed` 只属于后台任务）。
export const TASK_STATUS = {
  running: { label: '运行中', tone: 'run' },
  completed: { label: '已完成', tone: 'ok' },
  failed: { label: '失败', tone: 'err' },
  killed: { label: '已终止', tone: 'mute' },
  timed_out: { label: '已超时', tone: 'warn' },
}

/// 未知状态**不假装认识**：原样显示并给中性配色（后端新增状态时不误导用户）。
export function statusMeta(map, status) {
  return map[status] || { label: status || '未知', tone: 'mute' }
}

/// 终态 run 的判据。
///
/// **唯一权威在后端**：`crates/app/src/routes/runs.rs::is_terminal_status` 的 `matches!`
/// （注释写明 `retry_run` / `run_status` / SSE 侧 `is_terminal` / `undo_run` 四处共用它）。
/// 这里是一份**手工副本**，由 `taskStatus.test.mjs` 解析后端源码逐字比对——
/// 不要靠注释维系（曾因此让一条名为「与后端口径一致」的断言变成假护栏：后端新增终态名时
/// 它照旧全绿，详见 `specs/008-context-card-summary/bugs/fake-guard-terminal-status.md`）。
export const TERMINAL_RUN_STATUSES = ['done', 'error', 'cancelled', 'interrupted']
const TERMINAL = new Set(TERMINAL_RUN_STATUSES)
export const isTerminalRun = (status) => TERMINAL.has(status)

/// 终态事件 → 气泡里的提示文案。
///
/// **`interrupted` 与「模型报错」必须分开**（本仓实测过的误导形态）：
/// 后端在 run 终态且事件日志已被回收时合成一条 terminal 事件，其中 `status === 'interrupted'`
/// 表示任务被**中断**（进程重启后清理僵尸 run），与「模型/上游报错」是两回事——
/// 若都渲染成 `[错误]`，用户无法判断该**重发**还是该**改配置**。
/// 未知 status 保留旧行为（`错误：…`）以免改变既有语义。
///
/// 从 App.jsx 抽出：原先内联在组件体里且零测试覆盖。
export function terminalNotice(ev) {
  if (ev?.status === 'interrupted') return `已中断：${ev.message || '任务已中断'}`
  return `错误：${ev?.message || '任务已结束'}`
}

/// 相对时间（秒级）：面板是「扫一眼最近发生了什么」的视图，绝对时间戳反而难读。
/// 未来时间（时钟偏差）钳到「刚刚」，不显示负数；非法输入返回空串（不显示 NaN）。
export function agoText(iso, now = Date.now()) {
  if (!iso) return ''
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return ''
  const s = Math.max(0, Math.round((now - t) / 1000))
  if (s < 60) return '刚刚'
  if (s < 3600) return `${Math.floor(s / 60)} 分钟前`
  if (s < 86400) return `${Math.floor(s / 3600)} 小时前`
  return `${Math.floor(s / 86400)} 天前`
}

/// 单行摘要文本（命令或用户输入）：压平换行、截断，避免撑破行高。
export function oneLine(text, max = 120) {
  const t = String(text || '').replace(/\s+/g, ' ').trim()
  return t.length > max ? `${t.slice(0, max)}…` : t
}

/// 任务行上的「动过文件」角标。返回 `null` = 不显示。
///
/// 三种情况必须分开，混了就是在编造事实：
/// - 后端**没给** `files_touched`（旧服务 + 新前端）→ `null`。显示成「没改文件」
///   就是把「我不知道」伪装成「没有」，是本面板最不该犯的错。
/// - `0` → `null`。纯对话任务占一格只会稀释信息。
/// - `>0` 且 `undoable` → 「改过 N 个文件」。**不承诺这一行可撤销**：会话里的撤销入口
///   只属于「最近一次动过手且已结束」的那条任务，对着旧行说「可撤销」就是许了一个
///   界面兑现不了的诺（撤销旧任务会把它之后的合法编辑一起覆盖掉，本就没有那个按钮）。
/// - `>0` 但**不可撤销** → 文案必须说明「都没镜像成」：用户看完清单去找撤销按钮
///   却找不到，会以为功能坏了；超限未镜像与镜像失败是真实存在的两种情况。
export function fileBadge(run) {
  const n = run && run.files_touched
  if (typeof n !== 'number' || !Number.isFinite(n) || n <= 0) return null
  return run.undoable === true
    ? { count: n, label: `改过 ${n} 个文件`, title: `本任务改动了 ${n} 个文件，原始内容都已镜像。撤销入口只给会话里最近一次改动的那条任务（撤销更早的会连它之后的编辑一起覆盖）`, tone: 'ok' }
    : { count: n, label: `动过 ${n} 个文件（未镜像）`, title: `本任务动过 ${n} 个文件，但都没能镜像成原始内容，因此无法撤销`, tone: 'warn' }
}
