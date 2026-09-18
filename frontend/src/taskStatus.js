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

/// 终态判定（与服务端 `terminal_payload_json` 同一口径）：只有终态任务可重试。
const TERMINAL = new Set(['done', 'error', 'cancelled', 'interrupted'])
export const isTerminalRun = (status) => TERMINAL.has(status)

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
