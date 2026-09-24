// `unseen.js` 的行为契约（无框架，node 直接跑）：
//   node frontend/src/unseen.test.mjs
//
// 守的是两类只有「后台跑任务」才会暴露的毛病：
//   1) 标题徽标残留 —— 计数归零后必须回到原始标题，否则用户永远看到 (0)；
//   2) 提醒判据与轮询判据被写成同一个 —— 那要么「切到别的窗口就没提醒」，
//      要么「人盯着屏幕也弹通知」。两者判据**必须**不同，理由见 unseen.js 顶部注释。
import assert from 'node:assert/strict'
import {
  baseTitle, canNotify, notificationBody, permissionText, shouldCountUnseen, titleWithBadge,
} from './unseen.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('titleWithBadge：0 与非法值都回到基础标题', () => {
  assert.equal(titleWithBadge('Coder — AI 编程服务器', 0), 'Coder — AI 编程服务器')
  assert.equal(titleWithBadge('T', 1), '(1) T')
  assert.equal(titleWithBadge('T', 12), '(12) T')
  for (const bad of [null, undefined, NaN, -3, '3', {}]) {
    assert.equal(titleWithBadge('T', bad), 'T', `输入 ${String(bad)}`)
  }
})

t('baseTitle：从带徽标的标题里剥出基础值（幂等，可反复派生）', () => {
  assert.equal(baseTitle('(3) Coder — AI 编程服务器'), 'Coder — AI 编程服务器')
  assert.equal(baseTitle('Coder — AI 编程服务器'), 'Coder — AI 编程服务器')
  // 反复剥不会把正文里的括号吃掉（只剥**开头**的计数）
  assert.equal(baseTitle('(2) (1) 保留'), '(1) 保留')
  assert.equal(baseTitle(''), 'Coder')
  assert.equal(baseTitle(null), 'Coder')
  // 中间出现的 (n) 不是徽标，不得误删
  assert.equal(baseTitle('Coder (7)'), 'Coder (7)')
})

t('shouldCountUnseen：只在「有结果」且「没在看」时计数', () => {
  assert.equal(shouldCountUnseen({ foreground: false, ended: true }), true)
  assert.equal(shouldCountUnseen({ foreground: true, ended: true }), false, '人就盯着屏幕，别叠徽标')
  assert.equal(shouldCountUnseen({ foreground: false, ended: false }), false, '没结束就没有提醒')
  assert.equal(shouldCountUnseen({}), false)
  // foreground 缺失（拿不到判定）按「没在看」处理：宁可多提醒一次，不要漏掉失败
  assert.equal(shouldCountUnseen({ ended: true }), true)
})

t('notificationBody：四种终态各有说法，缺详情不编造', () => {
  assert.equal(notificationBody({ status: 'done', detail: 'undo-list' }), '任务完成：undo-list')
  assert.equal(notificationBody({ status: 'error' }), '任务失败')
  assert.equal(notificationBody({ status: 'cancelled', detail: '   ' }), '任务已取消')
  assert.equal(notificationBody({ status: 'interrupted', detail: null }), '任务被中断')
  assert.equal(notificationBody({ status: 'whatever' }), '已结束', '未知状态不得显示成「完成」')
})

t('canNotify：开关 + 权限两个条件缺一不可', () => {
  assert.equal(canNotify({ enabled: true, permission: 'granted' }), true)
  assert.equal(canNotify({ enabled: true, permission: 'denied' }), false)
  assert.equal(canNotify({ enabled: true, permission: 'prompt' }), false, '没授权就不该尝试弹')
  assert.equal(canNotify({ enabled: false, permission: 'granted' }), false, '用户关了就必须闭嘴')
  assert.equal(canNotify({}), false)
})

t('permissionText：真实初始值是 "default"，不是 "prompt"', () => {
  assert.equal(permissionText('granted'), '已授权')
  assert.ok(permissionText('denied').includes('拒绝'))
  // Chrome 实测：未申请过时 Notification.permission === 'default'。
  // 曾把它落到「不支持」分支上 → 界面在支持通知的浏览器里显示「不支持」。
  assert.ok(permissionText('default').includes('申请'))
  assert.ok(permissionText('prompt').includes('申请'), '旧叫法也要认')
  assert.ok(permissionText(undefined).includes('不支持'))
  assert.ok(permissionText('unsupported').includes('不支持'))
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
