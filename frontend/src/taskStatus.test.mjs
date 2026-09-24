// `taskStatus.js` 纯逻辑的单测：状态映射、终态判定、相对时间、单行摘要。
//
// 运行：node src/taskStatus.test.mjs
//
// 为何只测纯函数：这些是「面板展示口径」的唯一定义点——状态中文标签、配色、
// 「哪些状态可重试」都由它们决定。口径漂移会让按钮出现在不该出现的位置
// （例如对运行中的任务显示「重试」会造出两个并行任务），或状态显示成英文。

import assert from 'node:assert/strict'
import { RUN_STATUS, TASK_STATUS, statusMeta, isTerminalRun, agoText, oneLine, fileBadge } from './taskStatus.js'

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

t('终态判定与后端口径一致', () => {
  for (const s of ['done', 'error', 'cancelled', 'interrupted']) {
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
