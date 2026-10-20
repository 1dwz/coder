// `taskPanel.jsx` 的「读不到 ≠ 0」契约（无框架，node 直接跑）：
//   node frontend/src/taskPanelContract.test.mjs
//
// 守的是什么：设置页「任务监控」的两半数据（任务历史 / 后台任务）各自独立失败时，
// 界面必须**区分**「已知为 0」与「读不到」。
//
// 实测缺陷（2026-10-21，部署版 + 拦截 `/api/tasks?…` 一次）：
//   `refresh()` 只写了 `t.status === 'fulfilled'` 分支，rejected 分支**什么都不做** →
//   后台任务那半份静默失败，面板照旧显示「共 0 · 运行中 0 / 当前没有后台任务」，
//   顶部连一条提示都没有。同一时刻后端其实有 6 个后台任务。
//   用户点进「任务监控」找自己那个正在跑的命令，得到的答案是「没有」——
//   一个**由请求失败编造的事实**。任务历史那半份虽然 `setErr` 了，统计行仍显示 0，同病。
//
// 为什么用静态断言而不是只靠 dom-check：dom-check 要跑真浏览器、3 分钟一轮，
// 而这条判据是**纯文本级**的（有没有那个分支、有没有 `?? 0`），静态版能在 50ms 内守住。
// 两者都在：静态守「分支存在且口径对」，dom-check 守「真渲染出来是这个样」。
//
// ⚠ 判据是**代码**（分支、表达式）→ 扫 `stripNoise` 剥壳后的骨架；
//   文案（`当前没有后台任务`）是**字面量** → 扫原文（铁律 10′）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { stripNoise } from '../scripts/stripNoise.mjs'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

const RAW = readFileSync(new URL('./taskPanel.jsx', import.meta.url), 'utf8')
const CODE = stripNoise(RAW)

t('两半数据都有各自的失败分支（不得只有 fulfilled 分支）', () => {
  // 每个 allSettled 结果都要有 else：旧实现只有 `if (t.status === 'fulfilled') { … }`
  const elseCount = (CODE.match(/else\s*\{/g) || []).length
  assert.ok(elseCount >= 2,
    `taskPanel 里只有 ${elseCount} 个 else 分支——两半数据（loadRuns / loadBackgroundTasks）` +
    '都必须处理 rejected，否则那半份静默失败、界面谎报「没有」')
  assert.match(CODE, /setTaskErr\s*\(/, '后台任务那半份没有专门的失败文案（setTaskErr）')
  assert.match(CODE, /setRunStats\s*\(\s*null\s*\)/, '任务历史失败时统计读数必须置 null（= 未知），不是留着 0')
  assert.match(CODE, /setTaskStats\s*\(\s*null\s*\)/, '后台任务失败时统计读数必须置 null（= 未知），不是留着 0')
})

t('统计读数不得用 ?? 0 把「读不到」显示成 0（那是编造事实）', () => {
  // 判据只看**统计读数**的渲染：`?? 0` 在别处（如 row 计数）可能是合理的
  // 解析自检：连读数标识符都扫不到就说明文件结构变了，下面几条会静默变绿\n  assert.match(CODE, /statText/, '解析失配：连 statText 都找不到，先修本文件的切分方式')
  assert.ok(!/\?\?\s*0/.test(CODE),
    'taskPanel 里出现 `?? 0`：读不到会被显示成 0。统计口径的唯一实现是 `statText()`（非有限数字 → —）')
  assert.match(CODE, /const statText = /, '缺少 statText（统计读数的唯一实现）')
  // 反向：两个读数都必须经它
  for (const expr of ['runStats', 'taskStats']) {
    const used = new RegExp(`statText\\(\\s*${expr}`).test(CODE)
    assert.ok(used, `${expr} 没有经 statText 渲染——绕开唯一实现就会重新出现「读不到显示 0」`)
  }
})

t('失败时的空态文案不得声称「没有」（原文层判据：文案是字面量）', () => {
  // 两条空态都必须带「失败时不代表没有」的兜底分支
  assert.match(RAW, /这不代表没有任务/, '任务历史空态缺「失败不代表没有」的说明')
  assert.match(RAW, /这不代表没有后台任务/, '后台任务空态缺「失败不代表没有」的说明')
  // 而且兜底必须挂在错误上（否则永不可达）
  assert.match(CODE, /taskErr\s*\?/, '后台任务空态的兜底没有挂在 taskErr 上 → 永不可达')
  assert.match(CODE, /err\s*\?/, '任务历史空态的兜底没有挂在 err 上 → 永不可达')
})

t('刷新时必须清掉上一轮的失败态（否则失败会粘住、再也不会自愈）', () => {
  assert.match(CODE, /setErr\(''\)/, 'refresh 没清 err')
  assert.match(CODE, /setTaskErr\(''\)/, 'refresh 没清 taskErr：一次失败后点「刷新」仍显示旧错误')
})

await runCases(cases)
