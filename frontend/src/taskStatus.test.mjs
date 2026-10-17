// `taskStatus.js` 纯逻辑的单测：状态映射、终态判定、相对时间、单行摘要。
//
// 运行：node src/taskStatus.test.mjs
//
// 为何只测纯函数：这些是「面板展示口径」的唯一定义点——状态中文标签、配色、
// 「哪些状态可重试」都由它们决定。口径漂移会让按钮出现在不该出现的位置
// （例如对运行中的任务显示「重试」会造出两个并行任务），或状态显示成英文。

import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import {
  RUN_STATUS, TASK_STATUS, statusMeta, isTerminalRun,
  TERMINAL_RUN_STATUSES, agoText, oneLine, fileBadge, terminalNotice,
} from './taskStatus.js'

const t = (name, fn) => {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    console.error(`  FAIL ${name}\n     ${e.message}`)
    process.exitCode = 1
  }
}

console.log('taskPanel')

// ---------------- statusMeta ----------------

t('已知状态返回中文标签与配色', () => {
  assert.equal(statusMeta(RUN_STATUS, 'running').label, '执行中')
  assert.equal(statusMeta(RUN_STATUS, 'interrupted').label, '已中断')
  assert.equal(statusMeta(TASK_STATUS, 'timed_out').label, '已超时')
})

t('未知状态原样显示且给中性色（不假装认识）', () => {
  const m = statusMeta(RUN_STATUS, 'brand_new')
  assert.equal(m.label, 'brand_new')
  assert.equal(m.tone, 'mute')
})

t('空状态不崩且不显示 undefined', () => {
  assert.equal(statusMeta(RUN_STATUS, '').label, '未知')
  assert.equal(statusMeta(RUN_STATUS, undefined).label, '未知')
})

// ---------------- isTerminalRun ----------------

t('终态判定与前端口径一致（本地一致性，非跨语言）', () => {
  for (const s of TERMINAL_RUN_STATUSES) {
    assert.equal(isTerminalRun(s), true, `${s} 应为终态（可重试）`)
  }
  for (const s of ['pending', 'running']) {
    assert.equal(isTerminalRun(s), false, `${s} 非终态（应显示取消而非重试）`)
  }
})

t('未知状态不算终态（保守：宁可不给重试按钮）', () => {
  assert.equal(isTerminalRun('whatever'), false)
  assert.equal(isTerminalRun(undefined), false)
})

// ---------------- 跨语言契约：后端是唯一事实源 ----------------
//
// 这段取代了原先那条**假护栏**（名为「终态判定与后端口径一致」，实际只是把同一份
// 字面量又抄了一遍）：实测把后端 `is_terminal_status` 加上一个终态名后，它照旧全绿。
// 详见 specs/008-context-card-summary/bugs/fake-guard-terminal-status.md。
//
// 做法与 `runChanges.test.mjs` / `storageStats.test.mjs` / `goalContract.test.mjs` 同源：
// 解析 Rust 源码取真实集合，让不同步变成一条会 FAIL 的断言。
//
// 两条硬要求（见 `.coder/memory/代码质量基线.md` 铁律 6），缺一条就是新的假护栏：
//   ① 解析失败必须 FAIL（断言数量下限）——否则正则失配 → 集合空 → 循环零次 → 永远绿；
//   ② 兜底值当成失败——`statusMeta` 对未知状态回落「原样显示」，所以「有中文标签」
//      必须同时排除「标签等于状态本身」。

const RUNS_RS = new URL('../../crates/app/src/routes/runs.rs', import.meta.url)
const DB_RS = new URL('../../crates/app/src/db/mod.rs', import.meta.url)
const TASKS_RS = new URL('../../crates/app/src/tools/tasks/mod.rs', import.meta.url)

/// 后端终态判据的唯一实现：`fn is_terminal_status(...) -> bool { matches!(status, "a" | "b" …) }`
function backendTerminalStatuses() {
  const src = readFileSync(RUNS_RS, 'utf8')
  const at = src.indexOf('fn is_terminal_status')
  assert.ok(at >= 0, '没找到 is_terminal_status —— 后端改名了，先确认这条守卫还守得住')
  const m = src.slice(at).match(/matches!\(status,([^)]*)\)/)
  assert.ok(m, '解析不到 matches! 集合：正则失配等于这条守卫失效，必须先修它')
  const names = [...m[1].matchAll(/"([a-z_]+)"/g)].map((x) => x[1])
  assert.ok(names.length >= 4, `只解析到 ${names.length} 个终态名，断言已无意义: ${names}`)
  return names.sort()
}

/// `Run` 的完整状态值域：后端 `db/mod.rs` 在 `struct Run` 上方那条生命周期注释里写明。
/// 格式：`生命周期：pending → running → done | error | cancelled | interrupted（…）`
function backendRunStatuses() {
  const src = readFileSync(DB_RS, 'utf8')
  const m = src.match(/生命周期：([^\n（(]+)/)
  assert.ok(m, '解析不到 Run 生命周期注释 —— 后端改了注释写法，先确认这条守卫还守得住')
  const names = [...m[1].matchAll(/[a-z_]{3,}/g)].map((x) => x[0])
  assert.ok(names.length >= 4, `只解析到 ${names.length} 个 run 状态，断言已无意义: ${names}`)
  return [...new Set(names)].sort()
}

/// 后台任务状态：后端 `tools/tasks/mod.rs` 在 `status` 字段注释里列出全集。
/// 格式：`pub status: String, // running / completed / failed / killed / timed_out`
function backendTaskStatuses() {
  const src = readFileSync(TASKS_RS, 'utf8')
  const m = src.match(/pub status: String,\s*\/\/\s*([^\n]+)/)
  assert.ok(m, '解析不到 TaskInner.status 的取值注释 —— 后端改了写法，先确认这条守卫还守得住')
  const names = [...m[1].matchAll(/[a-z_]{4,}/g)].map((x) => x[0])
  assert.ok(names.length >= 4, `只解析到 ${names.length} 个后台任务状态，断言已无意义: ${names}`)
  return [...new Set(names)].sort()
}

t('前端终态集合与后端 is_terminal_status 逐字相同（跨语言契约）', () => {
  const backend = backendTerminalStatuses()
  assert.deepStrictEqual(
    [...TERMINAL_RUN_STATUSES].sort(), backend,
    '后端终态集合变了：`frontend/src/taskStatus.js::TERMINAL_RUN_STATUSES` 必须同步' +
    '（不同步的症状是「已结束的任务没有重试按钮」或「运行中的任务被当终态」）',
  )
})

t('RUN_STATUS 覆盖后端全部 run 状态，且各有真中文标签（不得回落到状态名本身）', () => {
  const backend = backendRunStatuses()
  for (const s of backend) {
    assert.ok(s in RUN_STATUS, `后端状态 ${s} 在前端 RUN_STATUS 里没有条目：面板会显示英文状态名`)
    const { label } = RUN_STATUS[s]
    assert.ok(label && label.trim().length > 0, `${s} 的标签是空的`)
    assert.notEqual(label, s, `${s} 的「标签」就是状态名本身 —— 等于没做汉化`)
    assert.match(label, /[\u4e00-\u9fa5]/, `${s} 的标签「${label}」不含中文`)
  }
})

t('RUN_STATUS 不得有后端已不存在的死键（状态改名后必须同步）', () => {
  const known = new Set(backendRunStatuses())
  const dead = Object.keys(RUN_STATUS).filter((k) => !known.has(k))
  assert.deepStrictEqual(
    dead, [],
    `RUN_STATUS 里有后端不存在的状态（改名后忘了同步，该条目永远不会命中）：${dead.join(', ')}`,
  )
})

t('TASK_STATUS 覆盖后端全部后台任务状态，且各有真中文标签', () => {
  const backend = backendTaskStatuses()
  assert.deepStrictEqual(
    Object.keys(TASK_STATUS).sort(), backend,
    '后台任务状态集合与后端不一致（多写会在界面上出现永不命中的死键，少写会显示英文名）',
  )
  for (const [key, v] of Object.entries(TASK_STATUS)) {
    assert.match(v.label, /[\u4e00-\u9fa5]/, `${key} 的标签「${v.label}」不含中文`)
    assert.notEqual(v.label, key, `${key} 的「标签」就是状态名本身`)
  }
})

// ---------------- agoText ----------------

t('相对时间分档正确', () => {
  const now = Date.parse('2026-09-18T12:00:00+00:00')
  const at = (iso) => agoText(iso, now)
  assert.equal(at('2026-09-18T11:59:30+00:00'), '刚刚')
  assert.equal(at('2026-09-18T11:30:00+00:00'), '30 分钟前')
  assert.equal(at('2026-09-18T09:00:00+00:00'), '3 小时前')
  assert.equal(at('2026-09-16T12:00:00+00:00'), '2 天前')
})

t('未来时间（时钟偏差）钳到「刚刚」，不显示负数', () => {
  const now = Date.parse('2026-09-18T12:00:00+00:00')
  assert.equal(agoText('2026-09-18T12:05:00+00:00', now), '刚刚')
})

t('缺失或非法时间返回空串（不显示 NaN）', () => {
  assert.equal(agoText(''), '')
  assert.equal(agoText(null), '')
  assert.equal(agoText('not-a-date'), '')
})

// ---------------- oneLine ----------------

t('压平换行与多余空白', () => {
  assert.equal(oneLine('a\n\n  b\tc'), 'a b c')
})

t('超长截断并加省略号', () => {
  const long = 'x'.repeat(200)
  const out = oneLine(long, 10)
  assert.equal(out, `${'x'.repeat(10)}…`)
  assert.equal(oneLine('short', 10), 'short')
})

t('空输入返回空串（不抛）', () => {
  assert.equal(oneLine(null), '')
  assert.equal(oneLine(undefined), '')
})

// ---------------- fileBadge ----------------

t('没给 files_touched 时不显示角标（旧后端 + 新前端不得伪装成「没改文件」）', () => {
  assert.equal(fileBadge({}), null)
  assert.equal(fileBadge({ status: 'done' }), null)
  assert.equal(fileBadge({ files_touched: undefined, undoable: true }), null)
  // 非数字一律按「不知道」处理：不得显示成 0，也不得渲染出 NaN
  assert.equal(fileBadge({ files_touched: '3' }), null)
  assert.equal(fileBadge({ files_touched: null }), null)
  assert.equal(fileBadge({ files_touched: NaN }), null)
  assert.equal(fileBadge(null), null)
})

t('0 或负数不显示：纯对话任务不该占一格', () => {
  assert.equal(fileBadge({ files_touched: 0, undoable: false }), null)
  assert.equal(fileBadge({ files_touched: -1, undoable: true }), null)
})

t('可撤销：说清镜像已就位，但**不**许「这一行可撤销」的诺', () => {
  const b = fileBadge({ files_touched: 3, undoable: true })
  assert.equal(b.count, 3)
  assert.equal(b.label, '改过 3 个文件')
  assert.equal(b.tone, 'ok')
  assert.match(b.title, /原始内容都已镜像/)
  assert.match(b.title, /最近一次改动的那条任务/)
  // 会话里的撤销入口只属于最近那条；对旧行说「可撤销」是界面兑现不了的承诺
  assert.doesNotMatch(b.title, /可在会话里撤销/)
})

t('动过手但都没镜像成：必须如实说明无法撤销，否则用户以为功能坏了', () => {
  const b = fileBadge({ files_touched: 2, undoable: false })
  assert.equal(b.label, '动过 2 个文件（未镜像）')
  assert.equal(b.tone, 'warn')
  assert.match(b.title, /无法撤销/)
})

// ---------------- 终态事件文案（interrupted ≠ 报错） ----------------
// 从 App.jsx 抽出时零测试覆盖。后端在终态且事件日志已回收时会合成一条 terminal 事件，
// 其中 interrupted = 任务被中断（进程重启清理僵尸 run），与「模型/上游报错」是两回事。
// 混成一句会让用户无法判断该**重发**还是该**改配置**。

t('terminalNotice：interrupted 与报错必须分开，不能都渲染成「错误」', () => {
  assert.equal(terminalNotice({ status: 'interrupted', message: '进程重启' }), '已中断：进程重启')
  assert.equal(terminalNotice({ status: 'error', message: '上游 500' }), '错误：上游 500')
  // done / cancelled 等非 interrupted 一律按错误口径（保留既有语义，不改行为）
  assert.equal(terminalNotice({ status: 'done', message: 'x' }), '错误：x')
  assert.equal(terminalNotice({ status: 'cancelled', message: 'x' }), '错误：x')
})

t('terminalNotice：缺 message 时给默认文案，不出现空尾巴', () => {
  // 「上次任务已中断：」后面空着是用户看不到任何原因的形态
  assert.equal(terminalNotice({ status: 'interrupted' }), '已中断：任务已中断')
  assert.equal(terminalNotice({ status: 'interrupted', message: '' }), '已中断：任务已中断')
  assert.equal(terminalNotice({ status: 'error' }), '错误：任务已结束')
  assert.equal(terminalNotice({ status: 'error', message: '' }), '错误：任务已结束')
})

t('terminalNotice：事件对象缺失不抛', () => {
  assert.equal(terminalNotice(null), '错误：任务已结束')
  assert.equal(terminalNotice(undefined), '错误：任务已结束')
  assert.equal(terminalNotice({}), '错误：任务已结束')
})
