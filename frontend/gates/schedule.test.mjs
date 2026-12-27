/**
 * 门禁：计划任务式排期 ⇄ cron 的映射（`src/features/settings/schedule-draft.ts`）。
 *
 * 为什么值得一道门禁：这段映射错了不会报错，只会「按错误的时间跑任务」——例如把
 * 「周一至周五」写成 `*`（天天跑）、把周日的 `0` 当成周一（差一天）、把多个时间点的
 * 分并列后当成两个时刻（实际是笛卡尔积）。三条都属于静默错，靠人眼看表达式看不出来。
 *
 * Node 26 直接能 import `.ts`（类型剥离），所以这里跑的是**真实实现**，不是复制粘贴。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import {
  ALL_DAYS,
  cronFromTimes,
  daysLabel,
  describeSpec,
  expandTimes,
  intervalInput,
  intervalSeconds,
  normalizeTimes,
  timesFromCron,
  validateForm,
} from '../src/features/settings/schedule-draft.ts'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('① 三个时间点 + 工作日 → 一条 cron，周一至周五写成 1,2,3,4,5', () => {
  assert.equal(
    cronFromTimes(['10:00', '12:00', '15:00'], [1, 2, 3, 4, 5]),
    '0 10,12,15 * * 1,2,3,4,5',
  )
})

t('② 星期全选写成 *（不写 0,1,2,3,4,5,6）', () => {
  assert.equal(cronFromTimes(['09:00'], ALL_DAYS), '0 9 * * *')
  // 顺序无关：给一份乱序的七天仍然收敛成 `*`
  assert.equal(cronFromTimes(['09:00'], [3, 1, 0, 6, 5, 4, 2]), '0 9 * * *')
})

t('③ 周日是 0 而不是 7（差一天的那类错）', () => {
  assert.equal(cronFromTimes(['09:00'], [0]), '0 9 * * 0')
  assert.equal(daysLabel([0]), '周日')
  assert.deepEqual(timesFromCron('0 9 * * 0')?.days, [0])
})

t('④ 时间点去重并按时间升序（输入顺序不影响结果）', () => {
  assert.deepEqual(normalizeTimes(['15:00', '10:00', '10:00']), ['10:00', '15:00'])
  assert.equal(cronFromTimes(['15:00', '10:00'], [1]), '0 10,15 * * 1')
})

t('⑤ 分不同 → 笛卡尔积是真实语义，并且能一眼算出来', () => {
  const times = ['10:30', '12:00']
  const spec = cronFromTimes(times, [1])
  assert.equal(spec, '0,30 10,12 * * 1')
  // 展开后不是 2 个时刻而是 4 个：界面必须把这件事说出来（`expandTimes` 的用途）
  assert.deepEqual(expandTimes(times), ['10:00', '10:30', '12:00', '12:30'])
})

t('⑥ 生成 → 解析 往返一致（界面回读自己写的排期）', () => {
  for (const [times, days] of [
    [['10:00', '12:00', '15:00'], [1, 2, 3, 4, 5]],
    [['00:00'], [0]],
    [['23:59'], [6, 0]],
  ]) {
    const spec = cronFromTimes(times, days)
    const back = timesFromCron(spec)
    assert.ok(back, `${spec} 应该能解析回来`)
    assert.deepEqual(back.times, expandTimes(times))
    assert.deepEqual([...back.days].sort(), [...new Set(days)].sort())
  }
})

t('⑦ 认不出的写法返回 null（不猜一份"看起来差不多"的时刻表）', () => {
  for (const spec of ['0 9 1 * *', '*/15 * * * *', '0 9 * * 7', '0 9 * * mon-fri', '0 9 * *']) {
    assert.equal(timesFromCron(spec), null, `${spec} 不该被认成界面能编辑的形状`)
  }
})

t('⑧ 间隔：分钟/小时 → 秒；秒 → 输入框取值', () => {
  assert.equal(intervalSeconds(10, 'minute'), 600)
  assert.equal(intervalSeconds(2, 'hour'), 7200)
  assert.deepEqual(intervalInput(600), { amount: 10, unit: 'minute' })
  assert.deepEqual(intervalInput(7200), { amount: 2, unit: 'hour' })
  // 不是整分钟的旧数据（90 秒）回读成分钟时向上取整到 2 分钟，不会变成 1（更频繁）
  assert.deepEqual(intervalInput(90), { amount: 2, unit: 'minute' })
})

t('⑨ 人话说明：列表行不显示裸表达式', () => {
  assert.equal(describeSpec('interval', '600'), '每 10 分钟')
  assert.equal(describeSpec('interval', '7200'), '每 2 小时')
  assert.equal(describeSpec('interval', '90'), '每 90 秒')
  assert.equal(describeSpec('cron', '0 10,12,15 * * 1,2,3,4,5'), '周一至周五 10:00 · 12:00 · 15:00')
  assert.equal(describeSpec('cron', '0 9 * * *'), '每天 09:00')
  // 连续的六个星期写成区间，而不是六个枚举字
  assert.equal(describeSpec('cron', '0 9 * * 1,2,3,4,5,6'), '周一至周六 09:00')
  // 不连续的仍然逐个列
  assert.equal(daysLabel([1, 3]), '周一、周三')
  // 解不出来的原样显示，不编
  assert.equal(describeSpec('cron', '0 9 1 * *'), '0 9 1 * *')
})

t('⑩ 保存前自检：拦住空标题 / 空目录 / 空指令 / 太密的间隔 / 空时间点', () => {
  const base = { title: 't', cwd: 'D:\\w', prompt: 'p', kind: 'interval', secs: 600, times: ['09:00'], days: [1] }
  assert.equal(validateForm(base), null)
  assert.match(validateForm({ ...base, title: '  ' }) ?? '', /标题/)
  assert.match(validateForm({ ...base, cwd: '' }) ?? '', /工作目录/)
  assert.match(validateForm({ ...base, prompt: '' }) ?? '', /指令/)
  assert.match(validateForm({ ...base, secs: 30 }) ?? '', /间隔/)
  assert.match(validateForm({ ...base, secs: 366 * 24 * 3600 + 60 }) ?? '', /366 天/)
  assert.equal(
    validateForm({ ...base, kind: 'cron', times: ['09:00'], days: [1] }),
    null,
  )
  assert.match(validateForm({ ...base, kind: 'cron', times: [] }) ?? '', /时间点/)
  assert.match(validateForm({ ...base, kind: 'cron', days: [] }) ?? '', /星期/)
  // 高级（直接写 cron）：时间点/星期不参与，改看 rawSpec
  const adv = { ...base, kind: 'cron', times: [], days: [], advanced: true }
  assert.match(validateForm({ ...adv, rawSpec: '  ' }) ?? '', /cron 表达式/)
  assert.equal(validateForm({ ...adv, rawSpec: '0 9 * * 1-5' }), null)
})

t('⑪ 设置弹窗「完成」会提交未保存的定时编辑（不再直关丢修改）', () => {
  const root = fileURLToPath(new URL('..', import.meta.url))
  const app = readFileSync(join(root, 'src/app/App.tsx'), 'utf8')
  const form = readFileSync(join(root, 'src/features/settings/sections/ScheduleForm.tsx'), 'utf8')
  const schedules = readFileSync(join(root, 'src/features/settings/sections/Schedules.tsx'), 'utf8')
  assert.match(app, /settingsCommitRef/, 'App 设置弹窗必须持有提交钩子')
  assert.match(app, /const finishSettings = async \(\) =>/, '完成/关闭必须走 finishSettings')
  assert.match(app, /onClick=\{\(\) => void finishSettings\(\)\}/, '底部「完成」必须调用 finishSettings')
  assert.match(form, /onRegisterCommit\(async \(\) => \{/, 'ScheduleForm 必须向弹窗注册提交入口')
  // 注册进去的闭包只挂一次（effect 依赖表里没有 form）：直接读渲染作用域的 `form`
  // 会永远读到挂载那一刻的初值，脏检查恒为「没改动」→ 点「完成」一次 PATCH 都发不出去
  // （2026-12-28 操作者复现的「改指令后保存不生效」就是这么来的）。
  assert.match(form, /formRef\.current = form/, '脏检查必须读最新 form（formRef 每次渲染刷新）')
  assert.match(
    form,
    /JSON\.stringify\(cur\) !== JSON\.stringify\(initial\.current\)/,
    '没改过时不发无意义 PATCH（拿最新草稿与初值比）',
  )
  assert.doesNotMatch(
    form,
    /JSON\.stringify\(form\) !== JSON\.stringify\(initial\.current\)/,
    '脏检查不得直接读渲染作用域的 form：effect 只挂一次，闭包里的 form 永远是初值',
  )
  assert.match(schedules, /onRegisterCommit=\{registerCommit\}/, '定时分区必须把注册入口传给编辑表单')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`schedule: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`schedule: 全部 ${cases.length} 个用例通过`)
