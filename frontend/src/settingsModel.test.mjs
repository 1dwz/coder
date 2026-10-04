// 「模型」分区的纯逻辑护栏（不启浏览器）。
//   node frontend/src/settingsModel.test.mjs
//
// 钉住四件容易出错、且出错后界面会「自相矛盾」的事：
//  ① 用途行的生效值必须**按草稿重算**（不能照抄后端已保存值），否则改了下拉还没保存时
//     下拉与右侧「→ 实际生效」会互相打架；
//  ② 复刻的后端解析链必须逐层正确（类型 > 子代理默认 > 默认模型），否则「界面说用 A、
//     实际跑 B」——本功能最坏的失效形态；
//  ③ 引用计数与失效引用必须与用途行同源，否则会出现「用途区说没人用、卡片上说被 2 处引用」；
//  ④ 思考语义：关掉时等级必须被忽略、payload 必须显式带两个字段（缺字段 = 后端按默认处理）。
import assert from 'node:assert/strict'

import {
  FOLLOW_VALUE, KIND_CHAT, KIND_SUBAGENT, KIND_SUBAGENT_TYPE, THINKING_OFF, THINKING_ON,
  purposeRows, purposeTitle, purposeHint, sourceLabel, modelOptions,
  bindingsPayload, bindingsChanged, usageByModel, danglingBindings,
  thinkingModes, thinkingEfforts, thinkingModel, thinkingPayload, normalizeEffort,
} from './settingsModel.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- 测试夹具 ----------------

const model = (name, base = 'http://x', extra = {}) => ({
  name, base_url: base, api_key: '', model: `${name}-id`,
  context_window: 0, max_tokens: 0, vision: false,
  thinking: THINKING_ON, thinking_effort: '', ...extra,
})

/// 后端 `GET /api/settings` 里 `model_purposes` 的形状（agent_type 只在类型行出现）。
const purposes = () => ([
  { kind: KIND_CHAT, bound: '', effective: '', problems: [], configured: false },
  { kind: KIND_SUBAGENT, bound: '', effective: '', problems: [], configured: false },
  { kind: KIND_SUBAGENT_TYPE, agent_type: 'general', bound: '', effective: '', problems: [], configured: false },
  { kind: KIND_SUBAGENT_TYPE, agent_type: 'research', bound: '', effective: '', problems: [], configured: false },
])

const M = () => [model('默认', 'http://d'), model('便宜', 'http://c'), model('强', 'http://s'), model('停用', '')]

// ---------------- ① 用途行按草稿重算 ----------------

t('未保存的下拉改动立刻反映到「实际生效」列', () => {
  const draft = { llm_active: '默认', subagentDefault: '便宜', subagentTypes: {} }
  const rows = purposeRows(purposes(), M(), draft)
  const chat = rows.find((r) => r.key === 'chat')
  const sub = rows.find((r) => r.key === 'subagent')
  assert.equal(chat.effective, '默认')
  assert.equal(chat.source, 'default')
  assert.equal(sub.effective, '便宜')
  assert.equal(sub.source, 'subagent_default')
  // 类型行未绑定 → 跟随子代理默认（不是默认模型）
  assert.equal(rows.find((r) => r.key === 'type:general').effective, '便宜')
  assert.equal(rows.find((r) => r.key === 'type:general').source, 'subagent_default')
  // 改草稿（模拟用户改下拉）→ 立即变，不需要保存
  const rows2 = purposeRows(purposes(), M(), { ...draft, subagentTypes: { general: '强' } })
  assert.equal(rows2.find((r) => r.key === 'type:general').effective, '强')
  assert.equal(rows2.find((r) => r.key === 'type:general').source, 'subagent_type')
  assert.equal(rows2.find((r) => r.key === 'type:research').effective, '便宜')
})

// ---------------- ② 解析链逐层 ----------------

t('解析链：类型专属 > 子代理默认 > 默认模型', () => {
  const rows = purposeRows(purposes(), M(), {
    llm_active: '默认',
    subagentDefault: '',
    subagentTypes: { research: '强' },
  })
  assert.equal(rows.find((r) => r.key === 'type:research').effective, '强')
  assert.equal(rows.find((r) => r.key === 'type:research').source, 'subagent_type')
  // 未配子代理默认 → 落回默认模型这一层
  assert.equal(rows.find((r) => r.key === 'subagent').source, 'default')
  assert.equal(rows.find((r) => r.key === 'type:general').effective, '默认')
  assert.equal(rows.find((r) => r.key === 'type:general').source, 'default')
})

t('停用（Base URL 为空）的绑定被跳过并继续往下找', () => {
  const rows = purposeRows(purposes(), M(), {
    llm_active: '默认',
    subagentDefault: '停用',
    subagentTypes: { research: '停用' },
  })
  // 子代理默认指向停用模型 → 必须回落默认模型，而不是显示「生效 = 停用」
  const sub = rows.find((r) => r.key === 'subagent')
  assert.equal(sub.effective, '默认', '停用模型不该被当成生效值')
  assert.equal(sub.source, 'default')
  // 类型行同理
  const rs = rows.find((r) => r.key === 'type:research')
  assert.equal(rs.effective, '默认')
})

/// **默认模型自己**停用时也必须回落首个可用模型（与后端 `resolve_model` 同口径）。
///
/// 这条曾经漏过：前端写成「绑定了就认它」，于是默认模型停用时界面显示「→ 无可用模型」，
/// 而执行期实际跑的是列表里第一个可用模型——正是本功能最坏的失效形态（显示与执行分叉）。
t('默认模型停用时回落首个可用模型（与后端同口径）', () => {
  const rows = purposeRows(purposes(), M(), { llm_active: '停用', subagentDefault: '', subagentTypes: {} })
  const chat = rows.find((r) => r.key === 'chat')
  assert.equal(chat.effective, '默认', '停用的默认模型必须跳过，回落首个可用')
  assert.equal(chat.source, 'first_available')
  // 各子代理行也顺着这条链落到同一个模型
  for (const r of rows) {
    assert.equal(r.effective, '默认', `${r.title} 应与默认模型同值`)
  }
  // 完全没有可用模型时才报「无可用模型」
  const none = purposeRows(purposes(), [model('停用', '')], { llm_active: '停用', subagentDefault: '', subagentTypes: {} })
  assert.equal(none.find((r) => r.key === 'chat').effective, '')
})

t('未配默认模型时回落到首个可用模型', () => {
  const rows = purposeRows(purposes(), M(), { llm_active: '', subagentDefault: '', subagentTypes: {} })
  const chat = rows.find((r) => r.key === 'chat')
  assert.equal(chat.effective, '默认', '首个可用模型是列表里第一个 Base URL 非空的')
  assert.equal(chat.source, 'first_available')
})

t('一个可用模型都没有时不假装有', () => {
  const rows = purposeRows(purposes(), [model('停用', '')], { llm_active: '', subagentDefault: '', subagentTypes: {} })
  for (const r of rows) {
    assert.equal(r.effective, '', `${r.title} 不该报出生效模型`)
    assert.equal(r.source, '')
  }
})

// ---------------- ③ 引用计数与失效引用 ----------------

t('引用计数覆盖各用途，删除提示据此生成', () => {
  const rows = purposeRows(purposes(), M(), {
    llm_active: '默认',
    subagentDefault: '便宜',
    subagentTypes: { research: '强' },
  })
  const usage = usageByModel(rows)
  assert.deepEqual(usage.get('默认'), ['默认模型（主对话）'])
  assert.deepEqual(usage.get('便宜'), ['子代理默认模型'])
  assert.deepEqual(usage.get('强'), ['子代理：research'])
  assert.equal(usage.get('停用'), undefined, '未被引用的模型不出现在表里')
})

t('失效引用：草稿里绑了、模型列表里没有的名字要单独列出', () => {
  const rows = purposeRows(purposes(), M(), {
    llm_active: '早就删掉的模型',
    subagentDefault: '',
    subagentTypes: { research: '另一个不存在的' },
  })
  const bad = danglingBindings(rows, M())
  assert.deepEqual(
    bad.map((b) => [b.key, b.bound]),
    [['chat', '早就删掉的模型'], ['type:research', '另一个不存在的']],
  )
  // 清掉引用后不再出现（模拟点「清除该绑定」）
  const rows2 = purposeRows(purposes(), M(), { llm_active: '', subagentDefault: '', subagentTypes: {} })
  assert.deepEqual(danglingBindings(rows2, M()), [])
})

// ---------------- ④ payload 与改动判定 ----------------

t('payload 组装：空绑定不落盘、类型值是字符串', () => {
  const p = bindingsPayload({
    llm_active: ' 默认 ',
    subagentDefault: '   ',
    subagentTypes: { general: '强', research: '' },
  })
  assert.equal(p.llm_active, '默认', '要去空白')
  assert.deepEqual(p.subagent_models, { default: '', types: { general: '强' } })
})

t('改动判定：逐字段比较，不受键顺序影响', () => {
  const saved = {
    llm_active: '默认',
    subagent_models: { default: '便宜', types: { general: '强', research: '' } },
  }
  const same = { llm_active: '默认', subagentDefault: '便宜', subagentTypes: { research: '', general: '强' } }
  assert.equal(bindingsChanged(saved, same), false, '键顺序不同不算改动')
  assert.equal(bindingsChanged(saved, { ...same, subagentDefault: '强' }), true)
  assert.equal(bindingsChanged(saved, { ...same, subagentTypes: { general: '强' } }), false, '空值等于没有')
  assert.equal(bindingsChanged(saved, { ...same, llm_active: '' }), true, '清空默认模型是改动')
})

// ---------------- ⑤ 思考语义 ----------------

t('思考开关：关闭时等级被忽略（不自相矛盾）', () => {
  const options = { efforts: ['low', 'medium', 'high', 'max'], budgets: { low: 1024, medium: 4096, high: 8192, max: 16384 } }
  const off = thinkingModel({ thinking: THINKING_OFF, thinking_effort: 'max' }, options)
  assert.equal(off.mode, THINKING_OFF)
  assert.equal(off.effortDisabled, true, '关掉思考时等级下拉必须置灰')
  assert.match(off.effortNote, /不会发送/, '要说清等级此刻不生效，否则用户以为二者能叠加')
  const on = thinkingModel({ thinking: THINKING_ON, thinking_effort: 'max' }, options)
  assert.equal(on.effortDisabled, false)
  assert.match(on.effortNote, /reasoning_effort=max/)
  assert.match(on.effortNote, /16384/, '要带出预算值，用户才知道 max 到底是多少')
  assert.match(on.effortNote, /取决于上游/, '不得对未实测生效的能力做保证')
})

t('未知等级/未知开关值按默认归一（与后端同口径）', () => {
  const options = { efforts: ['high'], budgets: { high: 8192 } }
  assert.equal(normalizeEffort('  MAX  ', options), '', '不在下发表里的等级归一为空')
  assert.equal(normalizeEffort('high', options), 'high')
  const m = thinkingModel({ thinking: '随便', thinking_effort: 'ultra' }, options)
  assert.equal(m.mode, THINKING_ON)
  assert.equal(m.effort, '')
})

t('思考 payload 必须显式带两个字段（缺字段 = 后端按默认处理 = 静默重置）', () => {
  assert.deepEqual(thinkingPayload({ thinking: THINKING_OFF, thinking_effort: 'high' }),
    { thinking: THINKING_OFF, thinking_effort: 'high' })
  assert.deepEqual(thinkingPayload({}), { thinking: THINKING_ON, thinking_effort: '' })
  assert.deepEqual(thinkingPayload({ thinking_effort: 'MAX' }).thinking_effort, 'max')
})

t('等级表由后端下发，前端不硬编码预算', () => {
  const opts = thinkingEfforts({ efforts: ['low', 'max'], budgets: { low: 7, max: 9 } })
  assert.deepEqual(opts.map((o) => o.value), ['', 'low', 'max'])
  assert.equal(opts[0].label, '不指定等级')
  assert.equal(opts.find((o) => o.value === 'low').budget, 7)
  // 后端没给预算时不得显示成 0（那是「没数据」而不是「预算为零」）
  assert.equal(thinkingEfforts({ efforts: ['high'] }).find((o) => o.value === 'high').budget, null)
  // 空选项也要能渲染
  assert.deepEqual(thinkingEfforts(undefined).map((o) => o.value), [''])
})

t('文案与选项齐全（缺一个就会出现 undefined 或空白）', () => {
  assert.equal(sourceLabel(undefined), '')
  for (const s of ['session_override', 'subagent_type', 'subagent_default', 'parent_session', 'default', 'first_available']) {
    assert.ok(sourceLabel(s), `${s} 必须有文案`)
  }
  assert.equal(purposeTitle({ kind: KIND_CHAT }), '默认模型（主对话）')
  assert.equal(purposeTitle({ kind: KIND_SUBAGENT }), '子代理默认模型')
  assert.equal(purposeTitle({ kind: KIND_SUBAGENT_TYPE, agent_type: 'research' }), '子代理：research')
  assert.ok(purposeHint({ kind: KIND_SUBAGENT_TYPE }).includes('优先'))
  assert.equal(thinkingModes().length, 2)
  assert.equal(FOLLOW_VALUE, '', '「跟随上一层」必须是空串（与后端「空串 = 不覆盖」同口径）')
})

t('模型下拉：列全部模型并标注未启用，但不隐藏它们', () => {
  const opts = modelOptions([model('A', 'http://a'), model('停用', ''), { }])
  assert.deepEqual(opts.map((o) => o.value), ['A', '停用', ''])
  assert.equal(opts[0].usable, true)
  assert.equal(opts[1].usable, false, '未启用的仍要列出（用户可能正在编辑它）')
  assert.equal(opts[2].label, '（未命名模型）')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
