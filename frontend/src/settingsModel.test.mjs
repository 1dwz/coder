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
import { readFileSync } from 'node:fs'

import {
  FOLLOW_VALUE, KIND_CHAT, KIND_SUBAGENT, KIND_SUBAGENT_TYPE, THINKING_LEVELS, FORMAT_LABEL,
  purposeRows, purposeTitle, purposeHint, sourceLabel, modelOptions,
  bindingsPayload, usageByModel, danglingBindings,
  thinkingCapability, clampLevel, normalizeLevel, strengthButtons, applyStrength, levelsToSpec,
  thinkingFormats, thinkingEffortModes, thinkingModel, thinkingPayload, modelBadges,
  CAPABILITIES, capabilityState, applyCapability,
  CONTEXT_PRESETS, contextWindowChoice, emptyModel, httpWarning,
  MAX_OUTPUT_PRESETS, maxOutputChoice,
  DEFAULT_BASE_URL, blankField, catalogWritable, catalogAutoMark, catalogFill, catalogPick, catalogExact, catalogSummary, fmtCatalogTime,
  advanceFromStep1, wizardProblems, stepProblems,
  draftFromSettings,
  SETTINGS_GROUPS, settingsItem, filterSettingsGroups,
  effectiveModel, navBadgeCount,
  duplicateModelIds, upstreamHost,
} from './settingsModel.js'

import { runCases } from './testRunner.mjs'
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

t('失效引用：绑了、模型列表里没有的名字要单独列出', () => {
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

// ---------------- ⑤ 思考强度 ----------------

// 跨语言契约（2026-10-15 补）：`THINKING_LEVELS` 与 `FORMAT_LABEL` 的键都是**后端取值**，
// 前端只是副本。此前这里全部用手写常量断言（`THINKING_LEVELS` 直接当输入用），
// 实测把后端 `Level::ALL` 的档位改掉后本文件照旧全绿（假护栏）——
// 真漂移时的症状是「界面下拉少一档、或显示一个后端不认的档位」，选中后被后端归一掉。
// 做法与 runChanges / taskStatus / goalContract 同源：解析 Rust 源码取真实集合。
const THINKING_RS = new URL('../../crates/app/src/thinking/mod.rs', import.meta.url)

/** 后端等级集合：`Level::ALL: [Level; N] = [...]` + `as_str` 的逐个映射。
 *  解析失败即 FAIL（否则正则失配 → 空集合 → 循环零次 → 永远绿）。 */
function backendThinkingLevels() {
  const src = readFileSync(THINKING_RS, 'utf8')
  const allAt = src.indexOf('pub const ALL: [Level;')
  assert.ok(allAt >= 0, '没找到 Level::ALL —— 后端改名了，先确认这条守卫还守得住')
  const countM = src.slice(allAt).match(/pub const ALL: \[Level; (\d+)\]/)
  assert.ok(countM, '解析不到 Level::ALL 的长度')
  const declared = Number(countM[1])
  // 变体顺序：`Level::X,` 逐行
  const block = src.slice(allAt).match(/pub const ALL: \[Level; \d+\] = \[([\s\S]*?)\];/)
  assert.ok(block, '解析不到 Level::ALL 的变体列表')
  const variants = [...block[1].matchAll(/Level::([A-Za-z]+)/g)].map((m) => m[1])
  assert.equal(variants.length, declared, `Level::ALL 声明 ${declared} 项但列出 ${variants.length} 项`)
  assert.ok(variants.length >= 5, `只解析到 ${variants.length} 个等级，断言已无意义`)

  // 变体 → 字符串：`Level::X => "y",`
  const mapAt = src.indexOf('pub fn as_str')
  assert.ok(mapAt >= 0, '没找到 Level::as_str')
  const asStr = src.slice(mapAt, mapAt + 2000)
  const byVariant = new Map(
    [...asStr.matchAll(/Level::([A-Za-z]+)\s*=>\s*"([a-z]+)"/g)].map((m) => [m[1], m[2]]),
  )
  const levels = variants.map((v) => {
    const s = byVariant.get(v)
    assert.ok(s, `as_str 里没有 Level::${v} 的映射`)
    return s
  })
  assert.ok(levels.length >= 5, `解析到的等级名只有 ${levels.length} 个`)
  return levels
}

/** 后端发送格式集合：`enum Format` 的变体 + `#[serde(rename_all = "kebab-case")]`。 */
function backendThinkingFormats() {
  const src = readFileSync(THINKING_RS, 'utf8')
  const at = src.indexOf('pub enum Format')
  assert.ok(at >= 0, '没找到 thinking::Format —— 后端改名了，先确认这条守卫还守得住')
  const body = src.slice(at).match(/pub enum Format \{([\s\S]*?)\n\}/)
  assert.ok(body, '解析不到 Format 的变体列表')
  // 去掉注释行再取变体名（变体的 doc 注释里有 `thinking:` 这类词，会误命中）
  const clean = body[1].split('\n').filter((l) => !l.trim().startsWith('///')).join('\n')
  const variants = [...clean.matchAll(/^\s*([A-Z][A-Za-z]*)\s*,/gm)].map((m) => m[1])
  assert.ok(variants.length >= 5, `只解析到 ${variants.length} 个格式，断言已无意义: ${variants}`)
  // kebab-case：Auto→auto、StringThinking→string-thinking
  const kebab = (s) => s.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase()
  return ['auto', ...variants.filter((v) => v !== 'Auto').map(kebab)]
}

t('等级表与后端 thinking::Level::ALL 逐字同序（跨语言契约）', () => {
  const backend = backendThinkingLevels()
  assert.deepStrictEqual(
    [...THINKING_LEVELS], backend,
    '后端等级集合/顺序变了：`frontend/src/settingsModel.js::THINKING_LEVELS` 必须同步' +
    '（顺序即「从低到高」，收敛 clamp 依赖它）',
  )
})

t('发送格式的键覆盖后端 thinking::Format 全部取值（少一个就没法选）', () => {
  const backend = backendThinkingFormats()
  const missing = backend.filter((f) => !(f in FORMAT_LABEL))
  assert.deepStrictEqual(
    missing, [],
    `这些后端格式在前端没有文案（下拉里选不到）：${missing.join(', ')}`,
  )
  const dead = Object.keys(FORMAT_LABEL).filter((k) => !backend.includes(k))
  assert.deepStrictEqual(
    dead, [],
    `前端有后端不存在的格式键（选了会被后端归一掉）：${dead.join(', ')}`,
  )
})

const TH = {
  levels: THINKING_LEVELS,
  formats: Object.keys(FORMAT_LABEL),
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
  assert.equal(m.max_tokens, 0)
  assert.deepEqual(Object.keys(m).sort(), Object.keys(model('x')).sort(), '字段表必须与既有模型一致')
})

// ---------------- ⑥.1 最大输出（本轮新增的界面入口） ----------------

t('最大输出：0 是「上游默认」档位，不是「自定义」', () => {
  // 0 必须是**列在档位里的一个选项**：它是默认行为（后端一个字段都不发），
  // 若判成「自定义」，用户看到的下拉会永远停在「自定义（0）」。
  assert.equal(maxOutputChoice(0).preset, '0')
  assert.equal(maxOutputChoice(0).custom, false)
  assert.equal(maxOutputChoice(0).label, '上游默认')
  assert.equal(maxOutputChoice(8192).preset, '8192')
  assert.equal(maxOutputChoice(8192).custom, false)
  assert.equal(maxOutputChoice(12345).preset, 'custom')
  assert.equal(maxOutputChoice(12345).custom, true)
  assert.equal(maxOutputChoice(undefined).value, 0, '缺字段回落 0（= 上游默认）')
  assert.equal(maxOutputChoice('32768').preset, '32768', '字符串数字也要命中')
  for (const p of MAX_OUTPUT_PRESETS) assert.ok(p.label, `${p.value} 必须有文案`)
  // 档位值必须都是数字字符串（下拉的 value 直接进 Number()）
  for (const p of MAX_OUTPUT_PRESETS) assert.ok(/^\d+$/.test(p.value), `${p.value} 不是数字字符串`)
})

// ---------------- ⑥.2 模型目录自动填充（本轮新增） ----------------

/// 目录条目夹具（字段与后端 `model_catalog::CatalogEntry` 一致）。
/// 刻意不带 `api`（官方地址）：候选摘要与自动填充都不用它，而对象键 `api` 会被
/// `check-imports.mjs` 的标识符扫描误判成「用了 `api.js` 的 `api` 但没导入」。
const cat = (id, extra = {}) => ({
  id, name: id, provider: 'zai', provider_name: 'Z.AI',
  canonical: '', context: 1000000, output: 131072, vision: false, reasoning: true,
  effort: ['low', 'high', 'max'], providers: 1, ...extra,
})

t('自动填充只写空字段：用户填过的值不被覆盖', () => {
  const e = cat('glm-5.3', { vision: true })
  // 全空的草稿：四项都该被填
  const empty = catalogFill(emptyModel(), e)
  assert.equal(empty.base_url, DEFAULT_BASE_URL, '留空时填默认网关（不是供应商官方地址）')
  assert.equal(empty.context_window, 1000000)
  assert.equal(empty.max_tokens, 131072)
  assert.equal(empty.vision, true)
  assert.equal(empty.thinking_map, 'low,high,max')

  // 用户已经手改过的字段：一个都不许动
  const custom = {
    ...emptyModel(),
    base_url: 'http://127.0.0.1:3099/v1/custom', context_window: 4096, max_tokens: 512,
    vision: true, thinking_map: 'off',
  }
  assert.deepEqual(catalogFill(custom, e), {}, '用户填过的值不得被覆盖')

  // 部分填：只补剩下的
  const half = { ...emptyModel(), context_window: 4096 }
  const patch = catalogFill(half, e)
  assert.equal(patch.context_window, undefined, '已填的上下文窗口不得被覆盖')
  assert.equal(patch.max_tokens, 131072)
})

t('自动填充不写 name 与 model（那是用户自己的字段）', () => {
  const patch = catalogFill(emptyModel(), cat('glm-5.3'))
  assert.equal(patch.model, undefined, 'model 由调用方显式写入（候选点击 / 用户输入）')
  assert.equal(patch.name, undefined, '显示名称是本地引用键，不由目录决定')
})

t('目录写过的值可被后一条目录数据纠正，用户改过的值不可（真前缀是另一个真实 id）', () => {
  // 真实数据：`GLM-5` 在目录里是一条独立条目（上下文 202752），`GLM-5.3` 是另一条（1000000）。
  // 用户逐字符输入 `GLM-5.3` 时，敲到 `GLM-5` 就已逐字相等并触发了自动填。
  const five = cat('GLM-5', { context: 202752, output: 131072 })
  const five3 = cat('GLM-5.3', { context: 1000000, output: 131072 })

  // 第 1 步：输入 `GLM-5`，目录值写进空草稿，并记账
  let draft = emptyModel()
  let mark = {}
  let patch = catalogFill(draft, five, mark)
  draft = { ...draft, ...patch }
  mark = catalogAutoMark(draft, patch, mark)
  assert.equal(draft.context_window, 202752, '前缀命中时确实会写进去（这是现状，不是 bug）')

  // 第 2 步：继续敲到 `GLM-5.3` —— 字段已非空，但值仍是目录写的，必须被纠正
  const patch2 = catalogFill(draft, five3, mark)
  assert.equal(patch2.context_window, 1000000, '目录写的旧值必须被新的目录数据纠正')
  // 判据本身也要能直接问：可写 = 空 **或** 仍是上次目录写的那个值
  assert.equal(catalogWritable(draft, 'context_window', mark), true)
  assert.equal(catalogWritable({ ...draft, context_window: 4096 }, 'context_window', mark), false)

  // 用户手改过：目录写的值已被改掉 ⇒ 不再允许覆盖（哪怕只是改成另一个目录也会写的数）
  const custom = { ...draft, context_window: 4096 }
  const patch3 = catalogFill(custom, five3, mark)
  assert.equal(patch3.context_window, undefined, '用户改过的值一个都不许动')

  // 记账清空（等价于「草稿来自已保存配置」）：已非空的字段一律不碰
  assert.equal(catalogFill(draft, five3, {}).context_window, undefined, '没有记账时退化为只填空字段')
  assert.equal(catalogFill(draft, five3, null).context_window, undefined, '缺省同样是只填空字段')
})

t('记账只保留「当前值仍等于它」的字段：用户改掉哪个就丢哪个', () => {
  const m1 = catalogFill(emptyModel(), cat('a'), null)
  let mark = catalogAutoMark(emptyModel(), m1, {})
  assert.equal(mark.context_window, 1000000)
  assert.equal(mark.max_tokens, 131072)
  assert.equal(mark.thinking_map, 'low,high,max')

  // 用户改了上下文窗口：只有这一项从记账里消失，其余保留
  const after = { ...emptyModel(), ...m1, context_window: 4096 }
  mark = catalogAutoMark(after, {}, mark)
  assert.equal(mark.context_window, undefined, '被用户改掉的字段必须停止参与纠正')
  assert.equal(mark.max_tokens, 131072, '没动过的字段继续可纠正')

  // `base_url` 不在记账里（它由固定默认网关填，与目录内容无关）
  assert.equal(mark.base_url, undefined)
})

t('目录说「不做推理」时填成关闭思考，而不是留空', () => {
  const off = catalogFill(emptyModel(), cat('llama', { reasoning: false, effort: [] }))
  assert.equal(off.thinking_map, 'off', '一个档位都不支持 = 关掉思考能力开关')
  // 可思考但目录没给档位：留空（= 默认集合），不凭空写成 off
  const plain = catalogFill(emptyModel(), cat('m', { reasoning: true, effort: [] }))
  assert.equal(plain.thinking_map, undefined)
  // 目录条目为空：什么都不填
  assert.deepEqual(catalogFill(emptyModel(), null), {})
})

t('目录参数缺失（0）时不得写进草稿：0 会变成「不限制」这种有语义的值', () => {
  const e = cat('m', { context: 0, output: 0 })
  const patch = catalogFill(emptyModel(), e)
  assert.equal(patch.context_window, undefined, '0 上下文不得写入')
  assert.equal(patch.max_tokens, undefined, '0 输出不得写入')
  assert.equal(patch.base_url, DEFAULT_BASE_URL, '地址仍可填（与这两个数字无关）')
})

t('点击候选行：Model ID 一定写入，其余只补空字段', () => {
  const e = cat('glm-5.3', { name: 'GLM-5.3', vision: true })
  const picked = catalogPick({ ...emptyModel(), name: '我的模型', context_window: 4096 }, e)
  assert.equal(picked.model, 'glm-5.3', '点它的意图就是选这个 id')
  assert.equal(picked.name, undefined, '已填的显示名称不动')
  assert.equal(picked.context_window, undefined, '已填的上下文窗口不动')
  assert.equal(picked.max_tokens, 131072, '空的输出要补上')
  // 名称为空时才用目录名兜底
  assert.equal(catalogPick(emptyModel(), e).name, 'GLM-5.3')
  assert.deepEqual(catalogPick(emptyModel(), null), {})
})

t('逐字相等才自动填：输入到一半不触发', () => {
  const list = [cat('glm-5.3'), cat('z-ai/glm-5.3-prime'), cat('glm-5.3-flash')]
  assert.equal(catalogExact(list, 'glm-5.3').id, 'glm-5.3')
  assert.equal(catalogExact(list, '  GLM-5.3  ').id, 'glm-5.3', '大小写与空白不敏感')
  assert.equal(catalogExact(list, 'glm-5'), null, '半截输入不得触发自动填')
  assert.equal(catalogExact(list, ''), null)
  assert.equal(catalogExact([], 'glm-5.3'), null)
  assert.equal(catalogExact(null, 'glm-5.3'), null, '没有候选表时不得抛错')
})

t('候选摘要把「选哪一条」需要的信息都说出来', () => {
  const s = catalogSummary(cat('glm-5.3', { context: 1000000, output: 131072, providers: 103 }))
  assert.ok(s.includes('Z.AI'), s)
  assert.ok(s.includes('上下文 1,000,000'), s)
  assert.ok(s.includes('输出 131,072'), s)
  assert.ok(s.includes('无图片'), s)
  assert.ok(s.includes('思考 low/high/max'), s)
  assert.ok(s.includes('103 家供应商'), s)
  // 不做推理的模型要说「不思考」，不能只说「无思考档位」（后者读不出是能力问题）
  assert.ok(catalogSummary(cat('m', { reasoning: false, effort: [] })).includes('不思考'))
  assert.equal(catalogSummary(null), '')
})

t('目录时间戳格式固定（不随运行环境的语言/时区名变化）', () => {
  const s = fmtCatalogTime(1_700_000_000)
  assert.match(s, /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/, s)
  assert.equal(fmtCatalogTime(0), '', '0 = 没有时间戳，显示空而不是 1970')
  assert.equal(fmtCatalogTime(null), '')
  assert.equal(fmtCatalogTime('abc'), '')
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

// 本机实测（2026-10-21）：模型库里有两条 `deepseek-v4.1-flash`，唯一区别是网关端口
// （127.0.0.1:3002 与 127.0.0.1:3099）。卡上只画「名称 + Model ID」时两行逐字相同，
// 用户点「修改」前无法确认自己点的是哪一个 —— 而地址正是它们唯一的区别。
t('同名 Model ID 只能靠上游主机区分：必须把 host:port 带出来', () => {
  assert.equal(upstreamHost('http://127.0.0.1:3099/v1'), '127.0.0.1:3099')
  assert.equal(upstreamHost('https://api.example.com/v1/'), 'api.example.com', '无端口时只留主机')
  assert.equal(upstreamHost('  http://a:1/v1  '), 'a:1', '两侧空白要忽略')
  assert.equal(upstreamHost(''), '')
  assert.equal(upstreamHost(null), '')
  assert.equal(upstreamHost(undefined), '')
  // 路径里带 scheme 的畸形值不得让整段日志被当成主机（split('/') 已兜住）
  assert.equal(upstreamHost('127.0.0.1:3099/v1'), '127.0.0.1:3099', '没写协议时也要能取')
})

t('重名判据：逐字相等才算重名，大小写不同视为两个模型', () => {
  const list = [
    model('A', 'http://a:1/v1', { model: 'deepseek-v4.1-flash' }),
    model('B', 'http://a:2/v1', { model: 'deepseek-v4.1-flash' }),
    model('C', 'http://a:1/v1', { model: 'GLM-5.3' }),
    model('D', 'http://a:1/v1', { model: 'glm-5.3' }),
  ]
  const dup = duplicateModelIds(list)
  assert.ok(dup.has('deepseek-v4.1-flash'), '两条同名必须被识别')
  assert.ok(!dup.has('GLM-5.3'), '只有一条 GLM-5.3（大写）')
  assert.ok(!dup.has('glm-5.3'), '大小写不同是两个上游 id，不得当成重名')
  // 退化输入不得抛错（列表可能还没拉到）
  assert.equal(duplicateModelIds(null).size, 0)
  assert.equal(duplicateModelIds([]).size, 0)
  assert.equal(duplicateModelIds([{ name: 'X' }]).size, 0, 'Model ID 为空的不参与判定')
})

// ---------------- ⑨ 设置 → 绑定草稿（唯一消费者是用途绑定区的「当前值」） ----------------
//
// 草稿机制（基线 / 脏判定 / 保存与放弃按钮）已整份删除：现在每个改动都当场写回服务端，
// 因此不再需要「未保存」标记与它的判定（那块纯逻辑的删除与 `frontend/src/settingsFoot.test.mjs`
// 里那条契约一一对应）。保留下来的只有 `draftFromSettings` / `bindingsPayload` ——
// 它们把服务端设置与写入 payload 互转，用途下拉要用。

t('draftFromSettings：只挑三个绑定值，缺失字段回落空值', () => {
  const d = draftFromSettings({
    llm_active: 'A', subagent_models: { default: 'B', types: { general: 'C' } }, skills_dir: 'x',
  })
  assert.deepEqual(d, { llm_active: 'A', subagentDefault: 'B', subagentTypes: { general: 'C' } })
  assert.deepEqual(draftFromSettings(null), { llm_active: '', subagentDefault: '', subagentTypes: {} })
  // 与 `bindingsPayload` 互逆（写回去的就是它）
  assert.deepEqual(bindingsPayload(d), {
    llm_active: 'A', subagent_models: { default: 'B', types: { general: 'C' } },
  })
})

t('effectiveModel：会话级指定 > 全局 llm_active > 列表第一条', () => {
  const settings = {
    llm_active: 'global-model',
    llm_models: [
      { name: 'global-model', context_window: 128000 },
      { name: 'other-model', context_window: 32000 },
    ],
  }
  // ① 会话级指定优先
  let r = effectiveModel({ sessionId: 's1', sessionModels: { s1: 'other-model' }, settings })
  assert.equal(r.name, 'other-model')
  assert.equal(r.model.name, 'other-model')
  assert.equal(r.contextWindow, 32000)
  assert.equal(r.overridden, true, '会话用了与全局不同的模型 -> 算覆盖')
  // ② 会话没指定 → 全局
  r = effectiveModel({ sessionId: 's1', sessionModels: {}, settings })
  assert.equal(r.name, 'global-model')
  assert.equal(r.overridden, false, '没指定就不算覆盖')
  // ③ 会话指定了与全局**同名**的那个 → 不算覆盖（提示文案不能骗人）
  r = effectiveModel({ sessionId: 's1', sessionModels: { s1: 'global-model' }, settings })
  assert.equal(r.name, 'global-model')
  assert.equal(r.overridden, false, '同名不算覆盖')
})

t('effectiveModel：指定名在列表里不存在时回落第一条，不显示「内置 mock」', () => {
  const settings = {
    llm_active: 'gone-model',
    llm_models: [{ name: 'fallback', context_window: 8000 }],
  }
  const r = effectiveModel({ sessionId: '', sessionModels: {}, settings })
  assert.equal(r.name, 'gone-model', 'name 保留用户配置的值（界面要如实反映配置）')
  assert.equal(r.model.name, 'fallback', '但实际用的是回落那条')
  assert.equal(r.label, 'fallback')
  assert.equal(r.contextWindow, 8000)
})

t('effectiveModel：label 的回落链 name > model > 「未命名模型」', () => {
  // 这条守的是 label 的**第二级**回落：真实配置里存在「只填了 Model ID、没起 name」的模型
  // （新建向导允许留空）。只测 name 会让 `model.model` 那一级失去覆盖——反向对照实测过。
  let r = effectiveModel({ settings: { llm_models: [{ name: 'has-name', model: 'upstream-id' }] } })
  assert.equal(r.label, 'has-name', 'name 优先')
  r = effectiveModel({ settings: { llm_models: [{ model: 'upstream-id' }] } })
  assert.equal(r.label, 'upstream-id', '没有 name 时用 model 字段')
  r = effectiveModel({ settings: { llm_models: [{}] } })
  assert.equal(r.label, '未命名模型', '两者都没有才用占位文案')
})

t('effectiveModel：列表为空 -> 内置 mock，contextWindow 为 0', () => {
  const r = effectiveModel({ settings: { llm_active: '', llm_models: [] } })
  assert.equal(r.model, null)
  assert.equal(r.label, '内置 mock')
  assert.equal(r.contextWindow, 0, '0 = 未配置，顶栏不显示 /context_window')
})

t('effectiveModel：入参缺失不抛，context_window 非法值归零', () => {
  assert.equal(effectiveModel({}).label, '内置 mock')
  for (const bad of ['abc', null, undefined, -5, NaN]) {
    const r = effectiveModel({ settings: { llm_models: [{ name: 'm', context_window: bad }] } })
    assert.equal(r.contextWindow, 0, `context_window=${String(bad)} 必须归零`)
  }
})

t('navBadgeCount：只有 mode/agent/storage 在 0 时返回 null（不占位）', () => {
  // 注：入参的存储告警数键名是 `warnCount`（与 `storageStats.js::warnCount` 同名），
  // 这会被 `check-imports.mjs` 的「测试里定义了某导出的同名标识符」判据误判成
  // 「抄了一份实现、应该 import」。本文件只把它当**对象键**传参，不重实现它，
  // 所以用一个不含歧义的键名（`storageWarns`）——判据不变，只是不撞名。
  const empty = { settings: { llm_models: [] }, mcpCount: 0, pluginCount: 0, modeCount: 0, agentCount: 0, storageWarns: 0 }
  // model / mcp / plugin 恒给数字（0 也要显示「还没有」）
  assert.equal(navBadgeCount('model', empty), 0)
  assert.equal(navBadgeCount('mcp', empty), 0)
  assert.equal(navBadgeCount('plugin', empty), 0)
  // modes / agents / storage 在 0 时给 null（不挂空徽标）
  assert.equal(navBadgeCount('modes', empty), null)
  assert.equal(navBadgeCount('agents', empty), null)
  assert.equal(navBadgeCount('storage', empty), null)
  // 有值就给数
  const some = { ...empty, modeCount: 3, agentCount: 2, storageWarns: 1 }
  assert.equal(navBadgeCount('modes', some), 3)
  assert.equal(navBadgeCount('agents', some), 2)
  assert.equal(navBadgeCount('storage', some), 1)
  // catalog 永不挂徽标（只读清单不表达「需要处理什么」）
  assert.equal(navBadgeCount('catalog', { ...some, modeCount: 9 }), null)
  // 未知 key 也返回 null
  assert.equal(navBadgeCount('nope', some), null)
})

t('navBadgeCount：入参缺失不抛', () => {
  assert.equal(navBadgeCount('model'), 0)
  assert.equal(navBadgeCount('modes'), null)
})

// 接线：引用清单 / 失效引用必须传入**由 settings 派生的草稿**，不得传 `null`。
//
// 缺陷（2026-10-18）：`purposeRows` 的 `bound` 只从 draft 取，而两个调用点都传了 `null`
// ⇒ 每行 `bound` 都是空串 ⇒ `usageByModel` / `danglingBindings` 恒空：模型卡不显示
// 「被 N 处引用」、删除按钮失去「仍有引用」警告、失效引用区永不渲染。
// 上面那些纯函数单测永远是绿的——它们测的是「传对草稿时算得对」，拦不住「调用点传错」。
// 反向对照：把任一处改回 `purposeRows(..., null)` → 本条红。
t('接线：引用计数必须传 settings 派生草稿（不得传 null）', () => {
  const panel = readFileSync(new URL('./settingsModelPanel.jsx', import.meta.url), 'utf8')
  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  const nullDraft = /purposeRows\([^)]*,\s*null\s*\)/
  assert.ok(!nullDraft.test(panel), 'settingsModelPanel 不得用 null 草稿调 purposeRows')
  assert.ok(!nullDraft.test(app), 'App 不得用 null 草稿调 purposeRows')
  assert.match(
    panel,
    /purposeRows\(settings\.model_purposes, settings\.llm_models, bindings\)/,
    '必须传入 draftFromSettings 派生的绑定',
  )
  assert.match(
    app,
    /purposeRows\(settings\?\.model_purposes, settings\?\.llm_models, draftFromSettings\(settings\)\)/,
    'App 也必须传派生草稿',
  )
  // 前提：绑定由 settings 派生，而不是另一份可能过期的真值
  assert.match(panel, /const bindings = draftFromSettings\(settings\)/, 'bindings 必须由 settings 派生')
})

await runCases(cases)
