// 待执行队列的**会话归属**不变量（纯函数 + 静态读 App.jsx，不启浏览器）。
//   node frontend/src/queueScope.test.mjs
//
// 为什么值得钉住：队列是会话级的，而拉取是异步的。此前 `queue` 只是一个裸数组、
// `refreshQueue()` 不带目标会话，于是两个 bug 同源爆发（都实测复现过）：
//   1. 刷新（F5）后「待执行 N」提示条消失 —— 恢复会话时 `currentIdRef` 还是 `null`，
//      `refreshQueue` 直接早退，队列从来没被拉过（服务端队列其实还在）；
//   2. 提示条跨会话显示 —— 切会话时 `setCurrent(s)` 要等一次渲染才更新 ref，紧接着读
//      `currentIdRef` 拿到的是**上一个**会话的 id，于是拉回旧会话的队列渲染在新会话上。
//
// 「切换时记得清空」挡不住这两条：清空发生在请求**之前**，而污染的响应是之后才到的。
// 所以判据必须由渲染处自己验（与撤销条 isUndoForSession 同一手法），本文件第 1、3 条钉它。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { stripNoise } from '../scripts/stripNoise.mjs'
import { EMPTY_QUEUE, queueFor, isQueueForSession } from './queueState.js'
import { updateQueuedChat } from './api.js'

const APP_RAW = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
// 队列条的**渲染**已搬到线程区组件（自 App.jsx 抽出）；状态、拉取与提交仍在 App。
// 渲染侧的断言改读 threadPane.jsx —— 按文件名写死 App.jsx 的守卫在拆分当轮会整片变红。
const THREAD_RAW = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')
const THREAD = stripNoise(THREAD_RAW)
// 判据用剥壳后的代码（注释/文案里的词不算），但**字符串字面量要另用原文**：
// stripNoise 会把 `className="queue-bar"` 变成 `className=""`，注释则整句消失。
const APP = stripNoise(APP_RAW)

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- 归属判据 ----------------

t('只有 sessionId 与会话一致时才显示，缺失一律不显示', () => {
  const q = queueFor('A', [{ id: 1 }])
  assert.equal(isQueueForSession(q, 'A'), true)
  assert.equal(isQueueForSession(q, 'B'), false, '别的会话的待执行条必须藏起来')
  assert.equal(isQueueForSession(EMPTY_QUEUE, 'A'), false, '空态（未拉过）不显示')
  assert.equal(isQueueForSession({ items: [{ id: 1 }] }, 'A'), false, '缺 sessionId 不得当成当前会话')
  assert.equal(isQueueForSession(q, null), false, '没有当前会话（空态）不显示')
  assert.equal(isQueueForSession(null, 'A'), false)
  assert.equal(isQueueForSession(undefined, undefined), false)
})

t('队列条上的条数取自**已验归属**的那份数组', () => {
  // 计数与显示必须是同一条判据的产物：本用例钉「计数直接读 queue.items」，
  // 归属判据由上面那条用例与下面的渲染门禁一起保证。
  const m = /isQueueForSession\(queue,\s*current\?\.id\)\s*&&\s*queue\.items\.length\s*>\s*0/.exec(THREAD)
  assert.ok(m, '门禁必须先验归属再读 queue.items.length（在 threadPane.jsx）')
})

t('queueFor 对缺字段/非数组保持健壮（后端字段缺失不该让界面崩）', () => {
  assert.deepEqual(queueFor('A', null), { sessionId: 'A', items: [] })
  assert.deepEqual(queueFor('A', undefined), { sessionId: 'A', items: [] })
  assert.deepEqual(queueFor('A', 'oops'), { sessionId: 'A', items: [] })
  assert.deepEqual(queueFor(null, [{ id: 1 }]), { sessionId: null, items: [{ id: 1 }] })
})

// ---------------- 静态不变量 ----------------

t('渲染条件必须验会话归属', () => {
  const m = /isQueueForSession\(queue,\s*current\?\.id\)\s*&&\s*queue\.items\.length\s*>\s*0/.exec(THREAD)
  assert.ok(m, '队列条必须写成 isQueueForSession(queue, current?.id) && queue.items.length > 0 && (…)')
  const bar = THREAD_RAW.indexOf('className="queue-bar"')
  assert.ok(bar >= 0, 'threadPane.jsx 里找不到 .queue-bar 渲染')
  // 判据必须在 .queue-bar **之前**且相邻（同一处分支）——换成一屏之外的另一处条件
  // 就会变成「门禁与渲染各自为政」，那正是这个 bug 的成因。
  // 门禁必须紧贴在 .queue-bar 那条分支上（原文里量距离：剥壳后类名已变成 ""，量不到）。
  const near = THREAD_RAW.slice(Math.max(0, bar - 600), bar)
  assert.ok(
    near.includes('isQueueForSession(queue, current?.id)') && near.includes('queue.items.length > 0'),
    'isQueueForSession 门禁必须与 .queue-bar 渲染同处、且就在它前面 600 字符内',
  )
})

t('每一处 refreshQueue 调用都必须显式传目标会话', () => {
  // 定义处 `async function refreshQueue(sid)` 本身带形参，故只扫调用点。
  const calls = [...APP.matchAll(/refreshQueue\(([^)]*)\)/g)].filter((c) =>
    !/function\s+$/.test(APP.slice(Math.max(0, c.index - 20), c.index)),
  )
  assert.ok(calls.length >= 5, `只找到 ${calls.length} 处 refreshQueue 调用，入口不止这些`)
  for (const c of calls) {
    const arg = c[1].trim()
    assert.ok(arg, `这处 refreshQueue 没传目标会话（会读到还没跟上的 currentIdRef）：${c[0]}`)
    assert.ok(
      arg !== 'currentIdRef.current',
      `这处 refreshQueue 读了可能已切走的 currentIdRef：${c[0]}`,
    )
  }
})

t('队列状态不得自己造字面量（形状只在 queueState.js 一处）', () => {
  const literals = [...APP.matchAll(/setQueue\(\{/g)]
  assert.equal(
    literals.length,
    0,
    `App.jsx 里有 ${literals.length} 处 setQueue({…}) 字面量，应改用 EMPTY_QUEUE / queueFor()`,
  )
})

t('切会话必须按**目标会话**拉队列（不能读还没更新的 ref）', () => {
  // 纯代码判据（注释已被剥掉，不能靠注释定位）：
  // 队列复位与 refreshQueue(s.id) 必须紧邻成对出现。
  assert.match(
    APP,
    /setQueue\(EMPTY_QUEUE\)[\s\S]{0,300}?refreshQueue\(s\.id\)/,
    '切会话后必须 refreshQueue(s.id)：此刻 currentIdRef 还是上一个会话的 id',
  )
  // 反向：整个文件不得出现「复位了队列却没传目标会话」的形态。
  assert.ok(
    !/setQueue\(EMPTY_QUEUE\)\s*;?\s*refreshQueue\(\)/.test(APP),
    '复位队列后必须显式传目标会话，不能调用无参 refreshQueue()',
  )
})

t('待执行条目的编辑提交必须带会话归属（与撤销同一条纪律）', () => {
  // 队列是会话级的：提交编辑与重拉队列都必须显式带上**当前会话**，
  // 不能读还没跟上的 currentIdRef（切会话路径上它指向上一个会话）。
  assert.match(
    APP,
    /updateQueuedChat\(current\.id,\s*edit\.id,\s*text\)/,
    '编辑提交必须写 updateQueuedChat(current.id, …)：不显式传会话会改到别的会话的待执行任务上',
  )
  assert.match(
    APP,
    /await updateQueuedChat\([\s\S]{0,120}?refreshQueue\(current\.id\)/,
    '编辑成功后必须按当前会话重拉队列（不做乐观改写：编辑期间这条可能已被出队开始执行）',
  )
  // 行内编辑态只允许有一条（同时编辑两条会让「Enter 保存」的归属含糊）。
  const edits = [...APP.matchAll(/setQueueEdit\(\{\s*id:/g)]
  assert.ok(edits.length >= 1, '找不到打开编辑态的入口')
  assert.ok(
    /queueEdit\?\.id === q\.id/.test(THREAD),
    '渲染必须按 queueEdit.id === q.id 判定是哪一条在编辑（否则会同时打开多行编辑框）',
  )
  // 编辑只能改正文：请求里不得携带 mode（那是权限语义，改它等于静默扩权）。
  assert.ok(
    !/updateQueuedChat[\s\S]{0,200}?mode/.test(APP),
    '编辑请求不得携带 mode —— 只读标记由服务端原样保留，编辑正文不该改变权限语义',
  )
})

t('编辑接口的请求形状：PATCH + 只带 content（不夹带 mode）', async () => {
  // 真调 API 层（stub fetch），而不是扫源码：这条钉的是**请求契约**本身 ——
  // 方法、路径、以及「请求体里只有 content」。
  // 最后一条最重要：一旦请求体里夹带 mode，服务端就可能据此把只读标记改掉，
  // 而「编辑正文顺手把只读任务变成全能力」是**静默扩权**，界面上看不出区别。
  const calls = []
  const orig = globalThis.fetch
  globalThis.fetch = async (url, opts) => {
    calls.push({ url, opts })
    return { ok: true, status: 200, json: async () => ({ id: 7, content: '改后' }) }
  }
  try {
    await updateQueuedChat('s/1', 7, '改后')
  } finally {
    globalThis.fetch = orig
  }
  assert.equal(calls.length, 1)
  assert.equal(calls[0].opts.method, 'PATCH', '编辑必须用 PATCH（同一个 URL 上的 DELETE 是撤销）')
  assert.equal(
    calls[0].url,
    '/api/sessions/s%2F1/queue/7',
    '路径里的会话 id 必须转义，且指向该会话的那条排队任务',
  )
  assert.deepEqual(
    Object.keys(JSON.parse(calls[0].opts.body)),
    ['content'],
    '编辑请求体只允许有 content：带上 mode 就是允许「编辑」改变只读标记',
  )
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
