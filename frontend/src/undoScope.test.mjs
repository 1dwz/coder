// 撤销条的**会话归属**不变量（纯函数 + 静态读 App.jsx，不启浏览器）。
//   node frontend/src/undoScope.test.mjs
//
// 为什么值得钉住：撤销条绑定的是一条 run 改过的文件，而 run 属于某一个会话。
// 它一旦渲染到别的会话上，用户会把它当成自己当前任务的改动 —— 按下去覆盖的是
// **另一个会话那个任务**动过的文件（真会改磁盘，不是显示问题）。
//
// 实测复现（release 构建 + 真实浏览器）：打开有快照的会话看到撤销条 → 点工作区的
// 「＋」新建会话 → 空会话里仍挂着上一个会话那条撤销条，逐字相同。
// 根因是 `startSession` 没有复位会话级状态；而「切换会话时记得清」这种约定每加一条
// 新路径就会漏一次，所以渲染处必须自己验归属（本文件第 2、3 条钉的就是它）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { isUndoForSession } from './runChanges.js'

const APP = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
// 撤销条的**渲染**已搬到线程区组件（自 App.jsx 抽出）；状态与入口仍在 App。
// 守卫跟到文案/JSX 真正所在的那个文件：搬家当轮它会红一下，正好提醒改成新位置。
const THREAD = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- 归属判据 ----------------

t('只有 sessionId 与会话一致时才显示，缺失一律不显示', () => {
  const info = { sessionId: 'A', runId: 'r1' }
  assert.equal(isUndoForSession(info, 'A'), true)
  assert.equal(isUndoForSession(info, 'B'), false, '别的会话的撤销条必须藏起来')
  assert.equal(isUndoForSession({ runId: 'r1' }, 'A'), false, '缺 sessionId（旧数据）不得当成当前会话')
  assert.equal(isUndoForSession(info, null), false, '没有当前会话（空态）不显示')
  assert.equal(isUndoForSession(null, 'A'), false)
  assert.equal(isUndoForSession(undefined, undefined), false)
})

// ---------------- 静态不变量：渲染处必须验归属 ----------------

/** 取 `marker` 起始、花括号配平的那段代码（只处理一层函数体，够用）。 */
function blockFrom(src, marker) {
  const i = src.indexOf(marker)
  assert.ok(i >= 0, `App.jsx 里找不到 ${marker}`)
  const start = src.indexOf('{', i)
  let depth = 0
  for (let j = start; j < src.length; j++) {
    if (src[j] === '{') depth++
    else if (src[j] === '}') {
      depth--
      if (depth === 0) return src.slice(start, j + 1)
    }
  }
  assert.fail(`App.jsx 里 ${marker} 的花括号不配平`)
}

t('撤销条的渲染条件必须验会话归属（不能只靠切换时清空）', () => {
  const m = /isUndoForSession\(undoInfo,\s*current\?\.id\)\s*&&\s*!busy\s*&&/.exec(THREAD)
  assert.ok(m, '撤销条必须写成 isUndoForSession(undoInfo, current?.id) && !busy && (…)（在 threadPane.jsx）')
  const bar = THREAD.indexOf('className="undo-bar"')
  assert.ok(bar >= 0, 'threadPane.jsx 里找不到 .undo-bar 渲染')
  assert.ok(bar > m.index && bar - m.index < 400, '判据必须与 .undo-bar 渲染在同一处分支里相邻')
})

t('每一处 setUndoInfo(对象) 都必须带上 sessionId', () => {
  const calls = [...APP.matchAll(/setUndoInfo\(\{([^}]*)\}\)/g)]
  assert.ok(
    calls.length >= 2,
    `只找到 ${calls.length} 处 setUndoInfo({…})，入口不止一条（刚结束 / 重开会话恢复）`,
  )
  for (const c of calls) {
    assert.match(c[1], /sessionId/, `这处 setUndoInfo 没带会话归属：${c[0]}`)
  }
})

t('新建会话必须复位会话级状态（撤销条 / 撤销说明 / 排队面板）', () => {
  const body = blockFrom(APP, 'async function startSession(')
  for (const need of ['setUndoInfo(null)', 'setUndoNote(', 'setQueue(EMPTY_QUEUE)']) {
    assert.ok(body.includes(need), `startSession 少了 ${need}：新会话会显示上一个会话的状态`)
  }
  // 队列状态的形状只在 queueState.js 定义一处：这里再写 `{ sessionId: null, items: [] }`
  // 就等于形状有两个来源，以后加字段必然漏改一处（归属判据正是栽在这种「两处形状」上）。
  assert.ok(
    !/setQueue\(\{/.test(body),
    'startSession 不要自己造队列字面量，用 EMPTY_QUEUE',
  )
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
