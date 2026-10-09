// 「模型」分区的纯逻辑护栏（不启浏览器）。
//   node frontend/src/settingsModel.test.mjs
//
// 钉住四件容易出错、且出错后界面会「自相矛盾」的事：
//  ① 用途行的生效值必须**按草稿重算**（不能照抄后端已保存值），否则改了下拉还没保存时
//     下拉与右侧「→ 实际生效」会互相打架；
//  ② 复刻的后端解析链必须逐层正确（类型 > 子代理默认 > 默认模型），否则「界面说用 A、
//     实际跑 B」——本功能最坏的失效形态；
//  ③ 引用计数与失效引用必须与用途行同源，否则会出现「用途区说没人用、卡片上说被 2 处引用」；
//  ④ 思考语义：等级必须按模型声明的能力收敛（先向上、再向下）、payload 必须显式带五个字段
//     （缺字段 = 后端按默认处理 = 静默重置用户配置）。
import assert from 'node:assert/strict'

import {
  FOLLOW_VALUE, KIND_CHAT, KIND_SUBAGENT, KIND_SUBAGENT_TYPE, THINKING_LEVELS,
  purposeRows, purposeTitle, purposeHint, sourceLabel, modelOptions,
  bindingsPayload, bindingsChanged, usageByModel, danglingBindings,
  thinkingCapability, clampLevel, normalizeLevel, strengthButtons, applyStrength, levelsToSpec,
  thinkingFormats, thinkingEffortModes, thinkingModel, thinkingPayload, modelBadges,
  CAPABILITIES, capabilityState, applyCapability,
  CONTEXT_PRESETS, contextWindowChoice, emptyModel, httpWarning,
  advanceFromStep1, wizardProblems, stepProblems, modelsChanged,
  settingsDirtyScopes, settingsDraftChanged, draftFromSettings, SETTINGS_DRAFT_FIELDS,
  SETTINGS_GROUPS, settingsItem, filterSettingsGroups,
} from './settingsModel.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- 测试夹具 ----------------

const model = (name, base = 'http://x', extra = {}) => ({
  name, base_url: base, api_key: '', model: `${name}-id`,
  context_window: 0, max_tokens: 0, vision: false,
  thinking_level: '', thinking_map: '', thinking_format: 'auto', effort_mode: 'auto', ...extra,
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

// ---------------- ⑤ 思考强度 ----------------

/// 后端 `GET /api/settings` 里 `thinking` 的形状。
const TH = {
  levels: THINKING_LEVELS,
  formats: ['auto', 'openai', 'deepseek', 'zai'],
  effort_modes: ['auto', 'on', 'off'],
  degraded: [],
}

t('能力声明：留空 = 默认除极高/最大外全部可用；非空 = 白名单', () => {
  assert.deepEqual(thinkingCapability('').levels, ['off', 'minimal', 'low', 'medium', 'high'])
  assert.deepEqual(thinkingCapability('low, high ,max').levels, ['low', 'high', 'max'])
  assert.deepEqual(thinkingCapability('low,high=-,max').levels, ['low', 'max'])
  assert.deepEqual(thinkingCapability('off').levels, ['off'], '只声明 off = 这个模型不做推理')
  assert.deepEqual(thinkingCapability('low, 随便').levels, ['low'], '无法识别的词跳过')
  assert.deepEqual(thinkingCapability('max, low').levels, ['low', 'max'], '顺序按等级从低到高')
})

t('强度落到支持集合：先向上找、再向下找，都没有则 off（与后端同口径）', () => {
  assert.equal(clampLevel('max', thinkingCapability('off,low,high')), 'high')
  assert.equal(clampLevel('max', thinkingCapability('low,medium')), 'medium')
  assert.equal(clampLevel('minimal', thinkingCapability('low,high')), 'low')
  assert.equal(clampLevel('low', thinkingCapability('low,high')), 'low')
  assert.equal(clampLevel('max', thinkingCapability('off')), 'off')
  assert.equal(clampLevel('随便', thinkingCapability('low')), 'off')
})

t('强度按钮组：全部档位都在（含「不指定」「关闭」），并标出哪些未被声明支持', () => {
  const btns = strengthButtons({ thinking_level: 'high', thinking_map: 'low,high' }, TH)
  assert.deepEqual(btns.map((b) => b.value), ['', 'off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'])
  assert.equal(btns.find((b) => b.value === 'high').active, true)
  assert.equal(btns.find((b) => b.value === 'high').supported, true)
  assert.equal(btns.find((b) => b.value === 'low').supported, true)
  assert.equal(btns.find((b) => b.value === 'max').supported, false, '未声明的档位要标出来')
  assert.equal(btns.find((b) => b.value === '').supported, true, '「不指定」永远可用')
  for (const b of btns) assert.ok(b.label, `${b.value} 必须有中文文案`)
})

t('点强度按钮：顺手把未声明的档位加进支持集合（否则会「显示极高、实际发高」）', () => {
  // 默认集合含低/中/高：只改当前值，不动声明
  assert.deepEqual(applyStrength({ thinking_map: '' }, 'high'), { thinking_level: 'high' })
  assert.deepEqual(applyStrength({ thinking_map: 'low,high' }, 'low'), { thinking_level: 'low' })
  // 默认集合**不含**极高/最大：点它们必须把声明写出来（否则用户点了却拿到别的档位）
  assert.deepEqual(applyStrength({ thinking_map: '' }, 'xhigh'), {
    thinking_level: 'xhigh',
    thinking_map: 'off,minimal,low,medium,high,xhigh',
  })
  // 已声明但不含该档位：把它加进去（保留原有的显式上游取值写法）
  assert.deepEqual(
    applyStrength({ thinking_map: 'low=low1,high' }, 'max'),
    { thinking_level: 'max', thinking_map: 'low=low1,high,max' },
  )
  // 声明过「不做推理」的模型点某一档 = 把它变成推理模型
  assert.deepEqual(
    applyStrength({ thinking_map: 'off' }, 'high'),
    { thinking_level: 'high', thinking_map: 'off,high' },
  )
  // 「不指定」只改值，不动声明
  assert.deepEqual(applyStrength({ thinking_map: 'low,high' }, ''), { thinking_level: '' })

  // 关键不变式：点完之后，这个模型真的会发那一档（不会静默降级）
  for (const want of THINKING_LEVELS.filter((l) => l !== 'off')) {
    for (const start of ['', 'off', 'low,high']) {
      const patch = applyStrength({ thinking_map: start }, want)
      const after = { name: 'A', thinking_map: start, ...patch }
      const th = thinkingModel(after, TH)
      assert.equal(th.effective, want, `从 ${start || '（未声明）'} 点「${want}」必须真的发它`)
      assert.equal(th.adjusted, false, `从 ${start || '（未声明）'} 点「${want}」不得再需要调整`)
    }
  }
})

t('能力集合写回文本：按等级从低到高、保留显式上游取值（与后端同口径）', () => {
  assert.equal(levelsToSpec(['max', 'low']), 'low,max')
  assert.equal(levelsToSpec(['low', 'high'], { low: 'low1' }), 'low=low1,high')
  assert.equal(levelsToSpec([]), '')
})

t('能力开关：「思考模式」关 = 只声明不做推理（不由它替用户关本质上的思考）', () => {
  assert.deepEqual(applyCapability('vision', true), { vision: true })
  assert.deepEqual(applyCapability('vision', false), { vision: false })
  assert.deepEqual(applyCapability('thinking', true), { thinking_map: '', thinking_level: '' })
  assert.deepEqual(applyCapability('thinking', false), { thinking_map: 'off', thinking_level: '' })
  // 开关状态必须与声明同源（不存在第二个字段）
  assert.deepEqual(capabilityState({ vision: true, thinking_map: '' }), { vision: true, thinking: true })
  assert.deepEqual(capabilityState({ thinking_map: 'off' }), { vision: false, thinking: false })
  assert.deepEqual(capabilityState({}), { vision: false, thinking: true }, '留空 = 默认支持 = 开着')
})

t('思考文案：只说会发什么，不说内部动作（「收敛」这类词不得出现在界面上）', () => {
  const adjusted = thinkingModel({ name: 'A', thinking_level: 'max', thinking_map: 'low,high' }, TH)
  assert.equal(adjusted.adjusted, true)
  assert.match(adjusted.effect, /最大/, '要说清用户选的是哪一档')
  assert.match(adjusted.effect, /发「高」/, '要说清实际会发哪一档')
  assert.doesNotMatch(adjusted.effect, /收敛/, '内部术语不得出现在文案里')

  const plain = thinkingModel({ name: 'A', thinking_level: 'high' }, TH)
  assert.equal(plain.adjusted, false)
  assert.match(plain.effect, /发送强度「高」/)
  assert.match(plain.effect, /自动探测到的字段/, 'auto 下只能这么说，不能编一个具体格式名')
  assert.doesNotMatch(plain.effect, /「auto」/, '不得露出内部值')
  // 显式选了格式时才能报具体名字
  const ds = thinkingModel({ name: 'A', thinking_level: 'high', thinking_format: 'deepseek' }, TH)
  assert.match(ds.effect, /「DeepSeek」的字段/)

  const none = thinkingModel({ name: 'A' }, TH)
  assert.equal(none.level, '')
  assert.match(none.effect, /不发送任何思考参数/)

  // 关闭：openai / string-thinking 没有公认的关闭写法，必须如实说明
  const off = thinkingModel({ name: 'A', thinking_level: 'off', thinking_format: 'openai' }, TH)
  assert.match(off.effect, /没有公认的关闭写法/)
  const offDs = thinkingModel({ name: 'A', thinking_level: 'off', thinking_format: 'deepseek' }, TH)
  assert.match(offDs.effect, /明确要求上游不思考/)
  assert.match(offDs.effect, /DeepSeek/, '关闭文案里的格式也要说人话')

  // 降级（静默）必须在界面上可见
  const deg = thinkingModel({ name: 'A', thinking_level: 'high' }, { ...TH, degraded: ['A'] })
  assert.equal(deg.degraded, true)
  assert.match(deg.effect, /降级|自动改为不发送/)
})

t('模型行徽标：直接显示会发的档位，不再只说「发生了调整」', () => {
  const b = modelBadges({ name: 'A', thinking_level: 'max', thinking_map: 'low,high' }, TH)
  assert.equal(b.length, 1)
  assert.match(b[0].text, /最大/, '徽标要带出用户选的档位')
  assert.match(b[0].text, /→高/, '也要带出会发的档位')
  assert.doesNotMatch(b[0].text, /收敛/)
  assert.ok(b[0].title)
  assert.deepEqual(modelBadges({ name: 'A' }, TH), [], '不指定强度时不留空徽标')
  assert.match(modelBadges({ name: 'A', thinking_level: 'off' }, TH)[0].text, /已关/)
  assert.equal(modelBadges({ name: 'A', thinking_level: 'high' }, { ...TH, degraded: ['A'] })[0].kind, 'warn')
})

t('思考展示：未知等级/未知枚举值按未指定与 auto 归一（与后端同口径）', () => {
  const m = thinkingModel(
    { name: 'A', thinking_level: 'ultra', thinking_format: '乱写', effort_mode: '乱写' },
    TH,
  )
  assert.equal(m.level, '')
  assert.equal(m.format, 'auto')
  assert.equal(m.effort, 'auto')
  assert.equal(normalizeLevel('  HIGH ', TH), 'high')
  assert.equal(normalizeLevel('max', { levels: ['low'] }), '', '不在下发表里的等级归一为空')
})

t('思考 payload 必须显式带四个字段（缺字段 = 后端按默认处理 = 静默重置）', () => {
  assert.deepEqual(
    thinkingPayload({
      thinking_level: 'OFF', thinking_map: ' low , high ', thinking_format: 'DeepSeek', effort_mode: 'ON',
    }),
    { thinking_level: 'off', thinking_map: 'low , high', thinking_format: 'deepseek', effort_mode: 'on' },
  )
  assert.deepEqual(thinkingPayload({}),
    { thinking_level: '', thinking_map: '', thinking_format: '', effort_mode: '' })
})

t('格式/effort 选项表由后端下发，且不得再出现预算', () => {
  assert.ok(thinkingFormats(TH).find((o) => o.value === 'deepseek').label.includes('deepseek'))
  assert.ok(thinkingEffortModes(TH).some((o) => o.value === 'auto'))
  assert.equal(thinkingFormats(TH).length, TH.formats.length)
  // 预算那一套是旧玩法，已整套移除：选项文案里不得再出现「预算」
  const labels = [...thinkingFormats(TH), ...thinkingEffortModes(TH)].map((o) => o.label).join()
  assert.ok(!labels.includes('预算'), `选项文案不得再提预算: ${labels}`)
})

// ---------------- ⑥ 新建向导与上下文窗口 ----------------

t('新建模型默认值：不发送任何思考参数（与历史配置逐字节一致）', () => {
  const m = emptyModel()
  assert.equal(m.thinking_level, '')
  assert.equal(m.thinking_map, '')
  assert.equal(m.thinking_format, 'auto')
  assert.equal(m.effort_mode, 'auto')
  assert.equal(m.context_window, 0)
  assert.deepEqual(Object.keys(m).sort(), Object.keys(model('x')).sort(), '字段表必须与既有模型一致')
})

t('HTTP 明文地址必须给警告（含本机地址：Key 与对话确实以明文经过该连接）', () => {
  assert.match(httpWarning('http://127.0.0.1:3099/v1'), /明文/)
  assert.match(httpWarning('HTTP://api.example.com/v1'), /明文/, '大小写不敏感')
  assert.match(httpWarning('http://x'), /HTTPS/, '要给出建议')
  assert.equal(httpWarning('https://api.example.com/v1'), '')
  assert.equal(httpWarning(''), '')
})

t('向导第 1 步 → 第 2 步：显示名称留空则用 Model ID 兜底', () => {
  assert.equal(advanceFromStep1({ model: 'deepseek-v4', name: '' }).name, 'deepseek-v4')
  assert.equal(advanceFromStep1({ model: 'x', name: '  我的模型  ' }).name, '  我的模型  ')
  assert.equal(advanceFromStep1({ model: 'x' }).name, 'x')
})

t('向导校验：只拦真的会让功能坏掉的两类（缺 Model ID / 名称缺失或重名）', () => {
  const models = [model('已有', 'http://a')]
  // 缺 Model ID
  assert.deepEqual(wizardProblems({ model: '', name: 'x' }, models, -1).map((p) => p.field), ['model'])
  // 名称缺失（Model ID 填了）
  assert.deepEqual(wizardProblems({ model: 'gpt-5', name: '' }, models, -1).map((p) => p.field), ['name'])
  // 重名（新增时 index=-1，与所有现有项比）
  const dup = wizardProblems({ model: 'gpt-5', name: '已有' }, models, -1)
  assert.equal(dup.length, 1)
  assert.equal(dup[0].field, 'name')
  assert.match(dup[0].message, /已被另一个模型占用/)
  // 编辑自己时不算重名
  assert.deepEqual(wizardProblems({ model: 'gpt-5', name: '已有' }, models, 0), [])
  // Base URL 为空**不拦**（那是合法的「暂不启用」状态）
  assert.deepEqual(wizardProblems({ model: 'gpt-5', name: '新的', base_url: '' }, models, -1), [])
})

t('向导校验按步骤分发：第 1 步只管 Model ID，其余在第 2 步', () => {
  const ps = [{ field: 'model', message: 'm' }, { field: 'name', message: 'n' }]
  assert.deepEqual(stepProblems(ps, 1).map((p) => p.field), ['model'])
  assert.deepEqual(stepProblems(ps, 2).map((p) => p.field), ['name'])
  assert.deepEqual(stepProblems(null, 1), [], '没有问题时不得抛错')
})

t('上下文窗口：命中档位就选中它，否则标为自定义（真值始终是那一个数字）', () => {
  assert.equal(contextWindowChoice(200000).preset, '200000')
  assert.equal(contextWindowChoice(200000).custom, false)
  assert.equal(contextWindowChoice(0).preset, '0')
  assert.equal(contextWindowChoice(150000).preset, 'custom')
  assert.equal(contextWindowChoice(150000).custom, true)
  assert.equal(contextWindowChoice('128000').preset, '128000', '字符串数字也要命中')
  assert.equal(contextWindowChoice(undefined).value, 0)
  for (const p of CONTEXT_PRESETS) assert.ok(p.label, `${p.value} 必须有文案`)
})

t('模型列表的未保存判定：逐字段比较，两处草稿各自独立', () => {
  const saved = { llm_models: [model('A', 'http://a')] }
  assert.equal(modelsChanged(saved, { llm_models: [model('A', 'http://a')] }), false)
  // 任一关注字段变化都要算（漏一个字段 = 改了它却不亮「未保存」）
  for (const patch of [
    { name: 'B' }, { base_url: 'http://b' }, { api_key: 'k' }, { model: 'other' },
    { context_window: 1000 }, { max_tokens: 500 }, { vision: true },
    { thinking_level: 'high' }, { thinking_map: 'low' }, { thinking_format: 'qwen' }, { effort_mode: 'off' },
  ]) {
    const draft = { llm_models: [{ ...model('A', 'http://a'), ...patch }] }
    assert.equal(modelsChanged(saved, draft), true, `${Object.keys(patch)[0]} 变更必须算作有改动`)
  }
  // 数量变化 / 空值差异
  assert.equal(modelsChanged(saved, { llm_models: [] }), true)
  assert.equal(modelsChanged({}, { llm_models: [model('A', 'http://a')] }), true)
})

// ---------------- ⑦ 设置页导航 ----------------

t('设置页导航：分组与项目齐全，且每项都有说明（说明在内容区顶部显示）', () => {
  const flat = SETTINGS_GROUPS.flatMap((g) => g.items)
  assert.deepEqual(
    flat.map((i) => i.key),
    ['model', 'general', 'goal', 'mcp', 'plugin', 'modes', 'agents', 'catalog', 'tasks', 'storage'],
    '十个分区一个都不能少（漏一个就等于那一页进不去）',
  )
  // key 必须唯一：侧栏按 key 高亮、`settingsTab` 按 key 分发内容，重复 key 会让两个分区
  // 同时高亮、或点一个进到另一个。
  const keys = flat.map((i) => i.key)
  assert.equal(new Set(keys).size, keys.length, `设置分区 key 不得重复：${keys.join(', ')}`)
  for (const g of SETTINGS_GROUPS) {
    assert.ok(g.title, '分组必须有标题')
    assert.ok(g.items.length > 0, `${g.title} 不得是空组`)
    for (const i of g.items) {
      assert.ok(i.label && i.ico && i.desc && i.keywords, `${i.key} 缺 label/ico/desc/keywords`)
    }
  }
  // settingsItem 要能取到标题与说明（内容区顶部靠它；取不到就显示空白标题）
  const it = settingsItem('model')
  assert.equal(it.label, '模型')
  assert.ok(it.desc.includes('API Key'))
  assert.equal(it.group, '应用')
  assert.equal(settingsItem('不存在'), null)
})

t('设置搜索：按标签/英文别名/说明匹配，空组去掉', () => {
  // 中文标签
  assert.deepEqual(filterSettingsGroups('模型').flatMap((g) => g.items.map((i) => i.key)), ['model'])
  // 英文别名（用户可能按术语找）
  assert.ok(filterSettingsGroups('reasoning').flatMap((g) => g.items).some((i) => i.key === 'model'))
  assert.ok(filterSettingsGroups('mcp').flatMap((g) => g.items).some((i) => i.key === 'mcp'))
  assert.ok(filterSettingsGroups('快照').flatMap((g) => g.items).some((i) => i.key === 'storage'))
  assert.ok(filterSettingsGroups('技能').flatMap((g) => g.items).some((i) => i.key === 'catalog'),
    '「技能」清单现在住在工具与能力分区里，搜它必须能找到那一页')
  // 「子代理」现在**两个**分区都沾边：可写的那份在 `agents`（新建/编辑类型），
  // 只读的总览在 `catalog`。两条都必须命中——只留一条会让用户搜到「只读清单」
  // 却找不到能改的地方，或反过来。
  assert.ok(filterSettingsGroups('子代理').flatMap((g) => g.items).some((i) => i.key === 'agents'),
    '搜「子代理」必须能找到可编辑的那个分区')
  assert.ok(filterSettingsGroups('子代理').flatMap((g) => g.items).some((i) => i.key === 'catalog'))
  // 更具体的词要能区分两者（否则两个分区永远一起出现，等于没分）
  assert.ok(filterSettingsGroups('type').concat(filterSettingsGroups('类型')).flatMap((g) => g.items).some((i) => i.key === 'agents'))
  // 大小写与空白
  assert.deepEqual(filterSettingsGroups('  MCP  '), filterSettingsGroups('mcp'))
  // 说明文字也算命中
  assert.ok(filterSettingsGroups('局域网').flatMap((g) => g.items).some((i) => i.key === 'general'))
  // 「提问与目标」分区：搜目标/超时都必须能找到它（否则用户以为没有这项设置）
  assert.ok(filterSettingsGroups('目标').flatMap((g) => g.items).some((i) => i.key === 'goal'))
  assert.ok(filterSettingsGroups('超时').flatMap((g) => g.items).some((i) => i.key === 'goal'))
  assert.ok(filterSettingsGroups('unattended').flatMap((g) => g.items).some((i) => i.key === 'goal'))
  // 空查询 = 全部
  assert.deepEqual(filterSettingsGroups(''), SETTINGS_GROUPS)
  assert.deepEqual(filterSettingsGroups(undefined), SETTINGS_GROUPS)
  // 无命中：返回空数组（不是「留着组标题的空壳」）
  assert.deepEqual(filterSettingsGroups('绝对不存在的词'), [])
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
  assert.equal(FOLLOW_VALUE, '', '「跟随上一层」必须是空串（与后端「空串 = 不覆盖」同口径）')
})

t('模型下拉：列全部模型并标注未启用，但不隐藏它们', () => {
  const opts = modelOptions([model('A', 'http://a'), model('停用', ''), { }])
  assert.deepEqual(opts.map((o) => o.value), ['A', '停用', ''])
  assert.equal(opts[0].usable, true)
  assert.equal(opts[1].usable, false, '未启用的仍要列出（用户可能正在编辑它）')
  assert.equal(opts[2].label, '（未命名模型）')
})

// ---------------- ⑨ 未保存判定（草稿 vs 已保存基线） ----------------
//
// 这一组守的是「未保存」标记的可信度：它曾经拿草稿跟自己比（`modelsChanged(settings, subDraft)`
// 的第二个参数里压根没有 `llm_models`），于是只要模型库非空就恒为「有改动」。
// 一个常亮的标记与旁边那个「保存」按钮一起，构成了「它到底要我干什么」的困惑。

/// 一份「刚从服务端读回来」的设置（基线形状：含派生视图与只读凭据）。
const savedSettings = (over = {}) => ({
  llm_models: [model('A', 'http://a'), model('B', 'http://b')],
  llm_active: 'A',
  subagent_models: { default: '', types: { general: 'B' } },
  skills_dir: '',
  lan_enabled: false,
  lan_token: 'tok',
  model_purposes: purposes(),
  ...over,
})
const subOf = (s) => ({
  llm_active: String(s.llm_active || ''),
  subagentDefault: String(s.subagent_models?.default || ''),
  subagentTypes: { ...(s.subagent_models?.types || {}) },
})

t('未保存判定：与基线一致时**不得**报有改动（旧实现下这条必红）', () => {
  const saved = savedSettings()
  // 同一份内容的新对象：键顺序、数字/字符串差异都不算改动
  const draft = { ...saved, llm_models: saved.llm_models.map((m) => ({ ...m })) }
  assert.deepEqual(settingsDirtyScopes(saved, draft, subOf(saved)), [])
  assert.equal(settingsDraftChanged(saved, draft, subOf(saved)), false)
})

t('未保存判定：模型库任一字段变化 → 归入「模型」分区', () => {
  const saved = savedSettings()
  const draft = { ...saved, llm_models: [{ ...saved.llm_models[0], base_url: 'http://z' }, saved.llm_models[1]] }
  assert.deepEqual(settingsDirtyScopes(saved, draft, subOf(saved)), ['model'])
  // 增删模型同样算
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, llm_models: saved.llm_models.slice(0, 1) }, subOf(saved)), ['model'])
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, llm_models: [] }, subOf(saved)), ['model'])
})

t('未保存判定：三个用途绑定（默认 / 子代理默认 / 类型专属）都归入「模型」分区', () => {
  const saved = savedSettings()
  const sub = subOf(saved)
  assert.deepEqual(settingsDirtyScopes(saved, saved, { ...sub, llm_active: 'B' }), ['model'])
  assert.deepEqual(settingsDirtyScopes(saved, saved, { ...sub, subagentDefault: 'A' }), ['model'])
  assert.deepEqual(settingsDirtyScopes(saved, saved, { ...sub, subagentTypes: { general: 'A' } }), ['model'])
  // 清空一条绑定也是改动（空串 = 不覆盖，是用户显式选择）
  assert.deepEqual(settingsDirtyScopes(saved, saved, { ...sub, llm_active: '' }), ['model'])
})

t('未保存判定：通用分区字段变化 → 归入「通用」；两处都改按固定顺序返回', () => {
  const saved = savedSettings()
  const sub = subOf(saved)
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, skills_dir: 'D:/s' }, sub), ['general'])
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, lan_enabled: true }, sub), ['general'])
  const both = { ...saved, skills_dir: 'D:/s', llm_models: [] }
  assert.deepEqual(settingsDirtyScopes(saved, both, sub), ['model', 'general'], '顺序固定：先模型后通用')
})

t('未保存判定：提问与目标字段变化 → 归入「提问与目标」分区', () => {
  const saved = savedSettings({ ask_timeout_secs: 1800, goal_max_turns: 50, goal_ask_timeout_secs: 120 })
  const sub = subOf(saved)
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, ask_timeout_secs: 60 }, sub), ['goal'])
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, goal_max_turns: 10 }, sub), ['goal'])
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, goal_ask_timeout_secs: 30 }, sub), ['goal'])
  // 数字与字符串同值不算改动（输入框回字符串）
  assert.deepEqual(settingsDirtyScopes(saved, { ...saved, goal_max_turns: '50' }, sub), [])
  // 与通用分区同改 → 两者都报，顺序固定（通用在前、目标在后）
  assert.deepEqual(
    settingsDirtyScopes(saved, { ...saved, skills_dir: 'D:/s', goal_max_turns: 9 }, sub),
    ['general', 'goal'],
  )
})

t('未保存判定：与保存无关的字段变化不算改动', () => {
  // lan_token 是服务端凭据（只读展示，PUT 里没有它）；model_purposes / thinking 是
  // 后端算出来的派生视图。它们变了不该点亮「未保存」，否则用户会以为自己改了什么。
  const saved = savedSettings()
  const draft = { ...saved, lan_token: 'new', model_purposes: [], thinking: { levels: [] } }
  assert.deepEqual(settingsDirtyScopes(saved, draft, subOf(saved)), [])
})

t('未保存判定：数字与字符串的同一取值不算改动（后端回 0、输入框回 "0"）', () => {
  const saved = savedSettings({ lan_enabled: 0, skills_dir: ' D:/s ' })
  const draft = { ...saved, lan_enabled: false, skills_dir: 'D:/s' }
  assert.deepEqual(settingsDirtyScopes(saved, draft, subOf(saved)), [], '两侧归一化后再比，避免假「有改动」')
})

t('未保存判定：没有基线时返回空（= 判断不了），不得谎报有改动', () => {
  const draft = { llm_models: [model('A')], skills_dir: 'x', lan_enabled: true }
  assert.deepEqual(settingsDirtyScopes(null, draft, {}), [])
  assert.deepEqual(settingsDirtyScopes(undefined, null, null), [])
  assert.equal(settingsDraftChanged(null, draft, {}), false)
})

t('草稿字段清单与后端写入契约一致（多一个 = 漏报，少一个 = 误报）', () => {
  // 契约源：`crates/app/src/routes/mod.rs::SettingsPut` 的可写字段。
  assert.deepEqual(SETTINGS_DRAFT_FIELDS, ['skills_dir', 'lan_enabled'])
})

t('draftFromSettings：只挑三个绑定值，缺失字段回落空值', () => {
  const d = draftFromSettings({
    llm_active: 'A', subagent_models: { default: 'B', types: { general: 'C' } }, skills_dir: 'x',
  })
  assert.deepEqual(d, { llm_active: 'A', subagentDefault: 'B', subagentTypes: { general: 'C' } })
  assert.deepEqual(draftFromSettings(null), { llm_active: '', subagentDefault: '', subagentTypes: {} })
  // 与 `bindingsPayload` 互逆（保存写回去的就是它）
  assert.deepEqual(bindingsPayload(d), {
    llm_active: 'A', subagent_models: { default: 'B', types: { general: 'C' } },
  })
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
