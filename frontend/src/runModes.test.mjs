// 模式选择器纯逻辑的回归测试（无框架，node 直接跑）：
//   node frontend/src/runModes.test.mjs
//
// 为什么值得单独测：模式选择器有**两条独立判据**（会话是否已开始 / 锁定值是否还在选项里），
// 错了不会报错，只会静默给出一个与后端不一致的界面——
//   「界面可选、后端 409 拒绝」或反过来「明明能选却置灰」。两者都最难发现。
//
// 另有一条**语义**守卫：`.coder/system.md` 不再禁用模式（身份段与模式指令住在不同段位）。
// 若谁把「有身份文件 ⇒ 置灰」加回来，这里会红。
import assert from 'node:assert/strict'
import { modeSelectorState, selectValueFor, modePayload, modeLabel, modeSuffix } from './runModes.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const MODES = [
  { name: 'default', description: '全能力', read_only: false, external: true },
  { name: 'minimal', description: '极简', read_only: false, external: false },
  { name: 'dispatch', description: '靠派发干活', read_only: false, external: true, subagent_mode: 'default' },
]

t('会话未开始 → 可选，未锁定', () => {
  const s = modeSelectorState(MODES, { mode: null }, false)
  assert.equal(s.selectable, true)
  assert.equal(s.locked, false)
  assert.equal(s.reason, '')
  assert.deepEqual(s.options, MODES)
})

t('会话已开始（有消息）→ 不可选，且给出锁定原因', () => {
  const s = modeSelectorState(MODES, { mode: 'minimal' }, true)
  assert.equal(s.selectable, false)
  assert.equal(s.locked, true)
  assert.equal(s.value, 'minimal', '已锁定展示锁定值，而不是草稿')
  assert.ok(s.reason.includes('锁定'), s.reason)
  assert.ok(s.reason.includes('新建会话'), '要给出人的下一步: ' + s.reason)
})

t('会话 DTO 里没有「模式是否可选」这一态（身份文件不再禁用模式）', () => {
  // 即便调用方硬塞一个 mode_selectable:false，也不得让选择器置灰——
  // 该字段已从后端 DTO 移除，读它等于让一条已删除的规则继续生效。
  const s = modeSelectorState(MODES, { mode: null, mode_selectable: false }, false)
  assert.equal(s.selectable, true, '身份文件不得禁用模式')
  assert.equal(s.reason, '')
})

t('锁定值优先于选择器草稿（后端锁定后界面必须显示锁定值）', () => {
  const s = modeSelectorState(MODES, { mode: 'minimal' }, true)
  assert.equal(s.value, 'minimal')
})

t('modes 缺省/非数组不炸，选项回落空数组', () => {
  for (const bad of [undefined, null, 'x', 42]) {
    const s = modeSelectorState(bad, { mode: null }, false)
    assert.deepEqual(s.options, [])
    assert.equal(s.selectable, true)
  }
})

t('session 缺省时不炸（DTO 未到达的中间态）', () => {
  const s = modeSelectorState(MODES, undefined, false)
  assert.equal(s.selectable, true)
  assert.equal(s.value, '')
})

t('selectValueFor：清单外的锁定值回落 default（不产生「值匹配不上任何 option」的控件）', () => {
  // 真实场景：会话被强制套用内部模式 plan（工作区目录丢失），而 plan 不在选择器里；
  // 自定义模式被删掉后同理。直接把它当 value 会让 React 显示第一项，界面与实际生效模式不一致。
  assert.equal(selectValueFor(MODES, 'plan'), 'default')
  assert.equal(selectValueFor(MODES, 'my-deleted-mode'), 'default')
  assert.equal(selectValueFor(MODES, ''), 'default')
  assert.equal(selectValueFor(MODES, 'default'), 'default')
  assert.equal(selectValueFor(MODES, 'minimal'), 'minimal')
  assert.equal(selectValueFor(undefined, 'minimal'), 'default', '清单未知时不假装存在')
})

t('modePayload：空与 default 都不带 mode 字段（后端按默认解释）', () => {
  assert.equal(modePayload(''), undefined)
  assert.equal(modePayload('default'), undefined)
  assert.equal(modePayload('  '), undefined)
  assert.equal(modePayload(undefined), undefined)
  assert.equal(modePayload('dispatch'), 'dispatch')
  assert.equal(modePayload('minimal'), 'minimal')
})

t('modeLabel：已知模式给中文短标签，未知原样返回（不吞信息）', () => {
  assert.equal(modeLabel(''), '默认')
  assert.equal(modeLabel('default'), '默认')
  assert.equal(modeLabel('minimal'), '极简')
  // plan 不再是可选项，但老会话可能锁定在它上面，界面仍得把那个值说人话
  assert.equal(modeLabel('plan'), '只读')
  assert.equal(modeLabel('my-custom'), 'my-custom')
  // 已删除的模式名不识别：原样返回（不吞信息，也不假装它是某个内置标签）
  assert.equal(modeLabel('orchestrator'), 'orchestrator')
})

t('modeSuffix：只读、不加载外部、子代理模式各自可见，默认模式不加后缀', () => {
  assert.equal(modeSuffix({ read_only: false, external: true }), '')
  assert.equal(modeSuffix({ read_only: true, external: true }), '（只读）')
  assert.equal(modeSuffix({ read_only: false, external: false }), '（不加载外部）')
  assert.equal(modeSuffix({ read_only: true, external: false }), '（只读、不加载外部）')
  assert.equal(modeSuffix(undefined), '')
  // 子代理模式：父模式自己不写文件、不跑命令时靠它把子代理改派到全能力——
  // 界面不提这件事会让人以为「选了它什么都改不了」，而事实恰好相反。
  assert.equal(
    modeSuffix({ read_only: false, external: true, subagent_mode: 'default' }),
    '（子代理全能力）',
  )
  assert.equal(
    modeSuffix({ read_only: false, external: false, subagent_mode: 'minimal' }),
    '（不加载外部、子代理：极简）',
  )
  // 继承（null / 缺字段 / 空串）不加后缀：那是默认行为，不必占位置
  assert.equal(modeSuffix({ read_only: false, external: true, subagent_mode: null }), '')
  assert.equal(modeSuffix({ read_only: false, external: true, subagent_mode: '  ' }), '')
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
