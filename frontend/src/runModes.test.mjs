// 模式选择器纯逻辑的回归测试（无框架，node 直接跑）：
//   node frontend/src/runModes.test.mjs
//
// 为什么值得单独测：模式选择器有**三条独立判据**（工作区有身份文件 / 会话已开始 /
// 未锁定），错了不会报错，只会静默给出一个与后端不一致的界面——
//   「界面可选、后端 400 拒绝」或反过来「明明能选却置灰」。两者都最难发现。
import assert from 'node:assert/strict'
import { modeSelectorState, modePayload, modeLabel } from './runModes.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const MODES = [
  { name: 'default', description: '全能力', read_only: false },
  { name: 'orchestrator', description: '编排者', read_only: false },
  { name: 'plan', description: '只读', read_only: true },
]

t('会话未开始且工作区允许 → 可选，未锁定', () => {
  const s = modeSelectorState(MODES, { mode: null, mode_selectable: true }, false)
  assert.equal(s.selectable, true)
  assert.equal(s.locked, false)
  assert.equal(s.reason, '')
  assert.deepEqual(s.options, MODES)
})

t('会话已开始（有消息）→ 不可选，且给出锁定原因', () => {
  const s = modeSelectorState(MODES, { mode: 'orchestrator', mode_selectable: true }, true)
  assert.equal(s.selectable, false)
  assert.equal(s.locked, true)
  assert.equal(s.value, 'orchestrator', '已锁定展示锁定值，而不是草稿')
  assert.ok(s.reason.includes('锁定'), s.reason)
})

t('工作区有身份文件 → 不可选，原因是身份文件而非锁定', () => {
  const s = modeSelectorState(MODES, { mode: null, mode_selectable: false }, false)
  assert.equal(s.selectable, false)
  assert.equal(s.locked, false)
  assert.ok(s.reason.includes('.coder/system.md'), s.reason)
})

t('锁定值优先于选择器草稿（后端锁定后界面必须显示锁定值）', () => {
  // 有消息 = 已锁定，session.mode 是权威值
  const s = modeSelectorState(MODES, { mode: 'minimal', mode_selectable: true }, true)
  assert.equal(s.value, 'minimal')
})

t('modes 缺省/非数组不炸，选项回落空数组', () => {
  for (const bad of [undefined, null, 'x', 42]) {
    const s = modeSelectorState(bad, { mode: null, mode_selectable: true }, false)
    assert.deepEqual(s.options, [])
    assert.equal(s.selectable, true)
  }
})

t('session 缺省时不炸（DTO 未到达的中间态）', () => {
  const s = modeSelectorState(MODES, undefined, false)
  assert.equal(s.selectable, true, 'session 缺省时 mode_selectable 不是 false → 按可选')
  assert.equal(s.value, '')
})

t('modePayload：空与 default 都不带 mode 字段（后端按默认解释）', () => {
  assert.equal(modePayload(''), undefined)
  assert.equal(modePayload('default'), undefined)
  assert.equal(modePayload('  '), undefined)
  assert.equal(modePayload(undefined), undefined)
  assert.equal(modePayload('orchestrator'), 'orchestrator')
  assert.equal(modePayload('plan'), 'plan')
})

t('modeLabel：已知模式给中文短标签，未知原样返回（不吞信息）', () => {
  assert.equal(modeLabel(''), '默认')
  assert.equal(modeLabel('default'), '默认')
  assert.equal(modeLabel('orchestrator'), '编排者')
  assert.equal(modeLabel('plan'), '只读')
  assert.equal(modeLabel('my-custom'), 'my-custom')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
