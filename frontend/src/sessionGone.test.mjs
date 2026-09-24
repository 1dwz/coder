// `sessionGone.js` 的单测。这里钉住的是**破坏性动作的判据**：判错一次就会把用户正在
// 看的会话视图清空，所以三种探针答案必须各就其位。
//
// 运行：node src/sessionGone.test.mjs

import assert from 'node:assert/strict'
import { shouldProbe, probeAction } from './sessionGone.js'

const t = (name, fn) => {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    console.error(`  FAIL ${name}\n     ${e.message}`)
    process.exitCode = 1
  }
}

console.log('sessionGone')

// ---------------- shouldProbe ----------------

t('列表里没看到当前会话才需要探测；看得到就不用', () => {
  assert.equal(shouldProbe({ currentId: 's1', absent: true, probedId: null }), true)
  assert.equal(shouldProbe({ currentId: 's1', absent: false, probedId: null }), false)
  assert.equal(shouldProbe({ currentId: null, absent: true, probedId: null }), false)
})

t('同一个会话只问一次，换一个会话要重新问', () => {
  assert.equal(shouldProbe({ currentId: 's1', absent: true, probedId: 's1' }), false)
  assert.equal(shouldProbe({ currentId: 's2', absent: true, probedId: 's1' }), true)
})

// ---------------- probeAction ----------------

t('只有后端明确回答 404（probe === false）才复位视图', () => {
  assert.equal(probeAction({ probe: false, stillCurrent: true }), 'drop')
})

t('探针问不到时绝不做破坏性动作（重启窗口 / 口令过期 ≠ 已删除）', () => {
  // 这是本模块唯一真正值钱的断言：null 塌成 false 就会凭空吃掉用户的会话界面
  assert.equal(probeAction({ probe: null, stillCurrent: true }), 'none')
  assert.equal(probeAction({ probe: undefined, stillCurrent: true }), 'none')
})

t('后端说还在（刚创建 / 被列表上限截断）→ 不动', () => {
  assert.equal(probeAction({ probe: true, stillCurrent: true }), 'none')
})

t('探针在途时用户已自己切走 → 不得动新会话的视图', () => {
  assert.equal(probeAction({ probe: false, stillCurrent: false }), 'none')
})

t('只有 404 且仍是当前会话这一个组合会 drop', () => {
  const combos = [true, false, null].flatMap((p) => [true, false].map((c) => ({ probe: p, stillCurrent: c })))
  const drops = combos.filter((x) => probeAction(x) === 'drop')
  assert.equal(drops.length, 1, `drop 只能有一种触发组合，实际 ${JSON.stringify(drops)}`)
  assert.deepEqual(drops[0], { probe: false, stillCurrent: true })
})
