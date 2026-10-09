// modeEditor.js 纯逻辑护栏（不启浏览器）。
//   node frontend/src/modeEditor.test.mjs
import assert from 'node:assert/strict'
import {
  validateModeName,
  modeDraft,
  modePayload,
  modeDirty,
  toolsSummary,
  modePanelState,
  canDelete,
  canEdit,
  scopeOfSource,
  editableInScope,
  classifyEntry,
  isWildcardEntry,
  wildcardPrefix,
  entryCovers,
  toggleAll,
  concreteEntries,
  wildcardEntries,
  PROMPT_MAX_BYTES,
  promptBytes,
  promptTooLong,
  flattenSources,
  entryReachability,
  unreachableEntries,
  effectiveSummary,
  EXTERNAL_SOURCE_PREFIXES,
} from './modeEditor.js'
import fs from 'node:fs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- validateModeName ----------------

t('模式名校验：空/空白串不通过', () => {
  assert.ok(validateModeName(''), '空串必须报错')
  assert.ok(validateModeName('   '), '空白串必须报错')
})

t('模式名校验：点与点路径不通过', () => {
  assert.match(validateModeName('.'), /不能是/)
  assert.match(validateModeName('..'), /不能是/)
})

t('模式名校验：路径分隔符与特殊字符不通过', () => {
  assert.ok(validateModeName('a/b'), '含 / 必须报错')
  assert.ok(validateModeName('a\\b'), '含 \\ 必须报错')
  assert.ok(validateModeName('a:b'), '含 : 必须报错')
  assert.ok(validateModeName('a*b'), '含 * 必须报错')
  assert.ok(validateModeName('a?b'), '含 ? 必须报错')
  assert.ok(validateModeName('a"b'), '含 " 必须报错')
  assert.ok(validateModeName('a<b'), '含 < 必须报错')
  assert.ok(validateModeName('a>b'), '含 > 必须报错')
  assert.ok(validateModeName('a|b'), '含 | 必须报错')
  assert.ok(validateModeName('a\nb'), '含换行必须报错')
})

t('模式名校验：合法名字通过', () => {
  assert.equal(validateModeName('default'), '')
  assert.equal(validateModeName('minimal'), '')
  assert.equal(validateModeName('我的模式'), '')
  assert.equal(validateModeName('my-mode_123'), '')
})

t('模式名校验：超长不通过', () => {
  const long = 'a'.repeat(65)
  assert.match(validateModeName(long), /不得超过 64/)
})

// ---------------- modeDraft ----------------

t('modeDraft：tools 为 null → toolsMode 为 all', () => {
  const d = modeDraft({ name: 'test', tools: null })
  assert.equal(d.toolsMode, 'all')
  assert.deepEqual(d.tools, [])
})

t('modeDraft：tools 为 [] → toolsMode 必须是 list，绝不能当成 all', () => {
  const d = modeDraft({ name: 'test', tools: [] })
  assert.equal(d.toolsMode, 'list', '空数组 tools 必须映射成 list 模式，不能当成不限制')
  assert.deepEqual(d.tools, [])
})

t('modeDraft：tools 非空数组 → toolsMode 为 list，保留全部名字', () => {
  const d = modeDraft({ name: 'test', tools: ['read_file', 'write_file'] })
  assert.equal(d.toolsMode, 'list')
  assert.deepEqual(d.tools, ['read_file', 'write_file'])
})

t('modeDraft：缺失字段补默认值', () => {
  const d = modeDraft({})
  assert.equal(d.name, '')
  assert.equal(d.description, '')
  assert.equal(d.read_only, false)
  assert.equal(d.external, true, 'external 默认 true')
  assert.equal(d.lock, false)
  assert.equal(d.toolsMode, 'all')
  assert.deepEqual(d.tools, [])
  assert.equal(d.prompt, '')
})

// ---------------- modePayload ----------------

t('modePayload：toolsMode all → tools 字段为 null', () => {
  const p = modePayload({ toolsMode: 'all', tools: ['a', 'b'] })
  assert.equal(p.tools, null, 'all 模式下 tools 必须是 null，不能是数组')
})

t('modePayload：toolsMode list → 数组，空数组原样保留', () => {
  assert.deepEqual(modePayload({ toolsMode: 'list', tools: [] }).tools, [], '空数组必须原样发出去，不能变成 null')
  assert.deepEqual(modePayload({ toolsMode: 'list', tools: ['b', 'a', '  c  '] }).tools, ['a', 'b', 'c'], '去重排序去空白')
})

// ---------------- modeDirty ----------------

t('modeDirty：基线与草稿完全一致 → false', () => {
  const baseline = { name: 'x', description: 'd', read_only: false, external: true, lock: false, tools: null, prompt: '' }
  const draft = modeDraft(baseline)
  assert.equal(modeDirty(baseline, draft), false)
})

t('modeDirty：tools: [] 与 tools: null 是不同的，必须返回 true', () => {
  const baseline = { name: 'x', description: '', read_only: false, external: true, lock: false, tools: null, prompt: '' }
  const draft = modeDraft({ name: 'x', tools: [] })
  assert.equal(modeDirty(baseline, draft), true, '空数组白名单 ≠ 不限制，必须判定为有改动')
})

t('modeDirty：顺序不同不算改动', () => {
  const baseline = { name: 'x', description: '', read_only: false, external: true, lock: false, tools: ['a', 'b'], prompt: '' }
  const draft = modeDraft({ name: 'x', tools: ['b', 'a'] })
  assert.equal(modeDirty(baseline, draft), false, '排序不同不算改动')
})

t('modeDirty：工具名增删算改动', () => {
  const baseline = { name: 'x', description: '', read_only: false, external: true, lock: false, tools: ['a', 'b'], prompt: '' }
  const draftAdd = modeDraft({ name: 'x', tools: ['a', 'b', 'c'] })
  const draftDel = modeDraft({ name: 'x', tools: ['a'] })
  assert.equal(modeDirty(baseline, draftAdd), true)
  assert.equal(modeDirty(baseline, draftDel), true)
})

t('modeDirty：布尔字段变化算改动', () => {
  const base = { name: 'x', description: '', read_only: false, external: true, lock: false, tools: null, prompt: '' }
  assert.equal(modeDirty(base, { ...base, read_only: true }), true)
  assert.equal(modeDirty(base, { ...base, external: false }), true)
  assert.equal(modeDirty(base, { ...base, lock: true }), true)
})

t('modeDirty：description / prompt 变化算改动', () => {
  const base = { name: 'x', description: 'old', read_only: false, external: true, lock: false, tools: null, prompt: 'old' }
  assert.equal(modeDirty(base, { ...base, description: 'new' }), true)
  assert.equal(modeDirty(base, { ...base, prompt: 'new' }), true)
})

t('modeDirty：无基线返回 false', () => {
  assert.equal(modeDirty(null, {}), false)
  assert.equal(modeDirty(undefined, {}), false)
})

// ---------------- 反向对照验证：已实测关键 bug 会被测试捕获 ----------------
// 已验证：
// 1. 若 modeDraft 把 [] 映射成 all，测试「空数组 tools 必须映射成 list」会红
// 2. 若 modeDirty 把 [] 与 null 当成相等，测试「tools: [] 与 tools: null 是不同的」会红

// ---------------- toolsSummary ----------------

t('toolsSummary：null → 不限制', () => {
  assert.match(toolsSummary({ tools: null }), /不限制/)
})

t('toolsSummary：空数组 → 仅保留协议工具', () => {
  assert.match(toolsSummary({ tools: [] }), /白名单为空/)
  assert.match(toolsSummary({ tools: [] }), /update_plan.*finish_task/)
})

t('toolsSummary：非空数组 → 计数', () => {
  assert.match(toolsSummary({ tools: ['a', 'b'] }), /列出 2 项/)
})

// 通配项必须单独计数：「已列出 3 项」在写着 mcp__* 的模式上会让人以为外部工具全被挡住了。
t('toolsSummary：通配项单独追加一句，不得被并进条数', () => {
  const s = toolsSummary({ tools: ['read_file', 'mcp__github__*'] }, ['mcp__github__*'])
  assert.match(s, /列出 2 项/, s)
  assert.match(s, /外部来源通配：mcp__github__\*/, s)
  // 无通配时不出现那句（不制造恒亮的噪音）
  assert.doesNotMatch(toolsSummary({ tools: ['read_file'] }), /通配/)
})

// ---------------- 白名单项分类与覆盖（与后端 validate_tools / pattern_matches 同口径） ----------------

t('classifyEntry：内置 / 外部全名 / 通配三态', () => {
  assert.equal(classifyEntry('read_file'), 'builtin')
  assert.equal(classifyEntry('mcp__github__list_issues'), 'external')
  assert.equal(classifyEntry('ex__demo__echo'), 'external')
  assert.equal(classifyEntry('mcp__github__*'), 'wildcard')
  assert.equal(classifyEntry('mcp__*'), 'wildcard')
  assert.equal(classifyEntry('ex__*'), 'wildcard')
})

t('isWildcardEntry：只认外部来源前缀 + 末尾单星', () => {
  for (const ok of ['mcp__github__*', 'mcp__*', 'ex__demo__*', 'ex__*']) {
    assert.equal(isWildcardEntry(ok), true, ok)
    assert.equal(wildcardPrefix(ok), ok.slice(0, -1), ok)
  }
  // 与后端同样收紧的四类：内置开通配 / 纯星号 / 中间星号 / 多星号
  for (const bad of ['read_*', '*', 'mcp__*__get_issue', 'mcp__a__*b*', '', null, undefined]) {
    assert.equal(isWildcardEntry(bad), false, String(bad))
    assert.equal(wildcardPrefix(bad), '', String(bad))
  }
})

t('entryCovers：通配项覆盖同 server 全部工具，不越界', () => {
  const list = ['read_file', 'mcp__github__*']
  assert.equal(entryCovers('read_file', list), true)
  assert.equal(entryCovers('mcp__github__list_issues', list), true)
  assert.equal(entryCovers('mcp__github__brand_new', list), true, '对端新增的工具也要算已放行')
  assert.equal(entryCovers('mcp__gitlab__list_issues', list), false)
  assert.equal(entryCovers('run_command', list), false)
  // 精确项仍精确匹配
  assert.equal(entryCovers('read_file', ['read_file']), true)
  assert.equal(entryCovers('read_file_extra', ['read_file']), false)
  assert.equal(entryCovers('anything', []), false)
})

t('toggleAll：整组加入 / 移出，且不动其它项', () => {
  const group = ['mcp__github__a', 'mcp__github__b']
  assert.deepEqual(toggleAll(['read_file'], group, true), ['mcp__github__a', 'mcp__github__b', 'read_file'])
  assert.deepEqual(toggleAll(['read_file', ...group], group, false), ['read_file'])
  // 通配项不受整组切换影响（它是用户显式写的策略，不是清单项的勾选）
  assert.deepEqual(toggleAll(['mcp__github__*', ...group], group, false), ['mcp__github__*'])
  assert.deepEqual(toggleAll([], group, true), group)
})

t('concreteEntries / wildcardEntries：按形态拆分', () => {
  const list = ['read_file', 'mcp__github__*', 'mcp__github__a', 'ex__*']
  assert.deepEqual(concreteEntries(list), ['mcp__github__a', 'read_file'])
  assert.deepEqual(wildcardEntries(list), ['ex__*', 'mcp__github__*'])
})

// ---------------- modePanelState ----------------

t('modePanelState：三态正确', () => {
  assert.equal(modePanelState(true, false), 'ok')
  assert.equal(modePanelState(true, true), 'missing')
  assert.equal(modePanelState(false, false), 'no-session')
  assert.equal(modePanelState(false, true), 'no-session', '没有会话时即使目录不存在也返回 no-session')
})

// ---------------- canDelete ----------------

t('canDelete：有文件载体的模式（项目级/全局）返回 true，内置无文件返回 false', () => {
  assert.equal(canDelete({ source: 'workspace' }), true)
  assert.equal(canDelete({ source: 'global' }), true, '全局层有文件，可删')
  assert.equal(canDelete({ source: 'builtin' }), false)
  assert.equal(canDelete({ source: null }), false)
  assert.equal(canDelete({}), false)
})

// ---------------- 作用域（scope）----------------

t('scopeOfSource：workspace/global 映射到 project/global，其余一律 project', () => {
  assert.equal(scopeOfSource('workspace'), 'project')
  assert.equal(scopeOfSource('global'), 'global')
  assert.equal(scopeOfSource('builtin'), 'project')
  assert.equal(scopeOfSource(undefined), 'project')
  assert.equal(scopeOfSource(null), 'project')
})

t('editableInScope：只有定义所在层才可编辑/删除，防止把定义静默搬到另一层', () => {
  const proj = { source: 'workspace', file: 'D:/ws/.coder/modes/x.md', builtin: false }
  const glob = { source: 'global', file: 'C:/data/modes/x.md', builtin: false }
  const builtin = { source: 'builtin', file: null, builtin: true }
  // 项目级定义只能在 project 层改
  assert.equal(editableInScope(proj, 'project'), true)
  assert.equal(editableInScope(proj, 'global'), false)
  // 全局定义只能在 global 层改
  assert.equal(editableInScope(glob, 'global'), true)
  assert.equal(editableInScope(glob, 'project'), false)
  // 内置无文件：哪一层都不能改
  assert.equal(editableInScope(builtin, 'project'), false)
  assert.equal(editableInScope(builtin, 'global'), false)
  assert.equal(editableInScope(null, 'project'), false)
})

t('editableInScope：手写覆盖内置的层，仍按它所在层判定（builtin 标记不阻断）', () => {
  // 手写 `<内置名>.md` 后 source 变成该层，但 builtin 仍为 true；此时应能删（后端会允许）。
  const overridden = { source: 'global', file: 'C:/data/modes/minimal.md', builtin: true }
  assert.equal(editableInScope(overridden, 'global'), true)
  assert.equal(editableInScope(overridden, 'project'), false)
})

// ---------------- canEdit ----------------
// 内置模式定义不得从界面改写（后端 PUT 同名内置名亦 400）。
// 判据必须是 `builtin` 而不是 `source`：手写一份 <内置名>.md 后 source 变成 workspace，
// 但那条模式**依然是内置模式**，仍不得给编辑入口（否则界面亮着按钮、一点就 400）。
t('canEdit：内置模式不可编辑，自定义可编辑', () => {
  assert.equal(canEdit({ name: 'minimal', builtin: true, source: 'builtin' }), false)
  assert.equal(
    canEdit({ name: 'minimal', builtin: true, source: 'workspace' }), false,
    '有工作区覆盖文件的内置模式仍不可从界面编辑',
  )
  assert.equal(canEdit({ name: 'my-mode', builtin: false, source: 'workspace' }), true)
  assert.equal(canEdit({ name: 'my-mode', builtin: false, source: 'builtin' }), true)
  // 缺 builtin 字段（造出来的对象 / 老接口）按可编辑，避免整块界面突然只读
  assert.equal(canEdit({ name: 'x' }), true)
  assert.equal(canEdit(null), false)
  assert.equal(canEdit(undefined), false)
})

// ---------------- prompt 大小校验 ----------------

t('promptBytes：UTF-8 字节数计算正确', () => {
  assert.equal(promptBytes(''), 0)
  assert.equal(promptBytes('hello'), 5)
  assert.equal(promptBytes('你好'), 6, '两个中文字符 UTF-8 占 6 字节')
})

t('promptTooLong：超过 32KiB 返回 true', () => {
  const okText = 'a'.repeat(PROMPT_MAX_BYTES)
  const overText = 'a'.repeat(PROMPT_MAX_BYTES + 1)
  assert.equal(promptTooLong(okText), false)
  assert.equal(promptTooLong(overText), true)
})

// ---------------- subagent_mode 已删除：草稿/payload 不得再带它 ----------------
//
// 这条是**反向守卫**：那个字段（连同「父模式决定子代理能力」的整条链路）已于 2026-10-09 删除。
// 若它从草稿或 payload 里悄悄回来，后端会**安静忽略**它——用户以为配了、实际没生效，
// 而这正是它被删掉的原因（同一个效果曾有两个来源，只有一个真的生效）。

t('模式草稿与 payload 不得再带 subagent_mode', () => {
  const d = modeDraft({ name: 'x', subagent_mode: 'default' })
  assert.equal('subagentMode' in d, false, '草稿不得再有 subagentMode')
  const p = modePayload({ subagentMode: 'default' })
  assert.equal(
    'subagent_mode' in p,
    false,
    'payload 不得再把 subagent_mode 送给后端（会被安静忽略，用户以为生效了）',
  )
  // 回归：模式草稿的字段集固定，多一个字段就是有人加回来了
  assert.deepEqual(
    Object.keys(modeDraft({})).sort(),
    ['description', 'external', 'lock', 'name', 'prompt', 'read_only', 'tools', 'toolsMode'],
  )
})

// ---------------- 生效预览（entryReachability / unreachableEntries） ----------------
//
// 这组用例守的是模式配置**唯一的静默失效形态**：名单里写错一项 → 那个工具静默消失，
// 用户看不到任何报错。判据必须把「写错」与「来源没接上」分开——两者下一步动作不同。

const EFFECTIVE_SAMPLE = {
  mode: 'default',
  effective_mode: 'default',
  workspace_missing: false,
  read_only: false,
  external: true,
  roster: null,
  goal_active: false,
  agent: null,
  counts: { candidates: 4, allowed: 3, blocked: 1 },
  allowed: [
    { name: 'read_file', group: '文件', source: 'builtin' },
    { name: 'write_file', group: '文件', source: 'builtin' },
    { name: 'mcp__github__list_issues', group: '扩展能力', source: 'mcp' },
  ],
  blocked: [{ name: 'run_command', layer: 'mode', reason: '本次任务是模式（x）：…' }],
  external_sources: {
    mcp: [
      { name: 'github', status: 'connected', enabled: true, tools: ['mcp__github__list_issues'] },
      { name: 'gitlab', status: 'idle', enabled: true, tools: [] },
    ],
    plugins: [],
  },
}

t('flattenSources：把 {mcp,plugins} 摊平成带状态的来源清单', () => {
  const src = flattenSources(EFFECTIVE_SAMPLE)
  assert.deepEqual(src.map((s) => `${s.kind}:${s.name}:${s.status}`), [
    'mcp:github:connected',
    'mcp:gitlab:idle',
  ])
  assert.equal(src[0].toolCount, 1)
  assert.deepEqual(flattenSources(null), [], '没有读数时不得抛错')
  assert.deepEqual(flattenSources({ external_sources: { mcp: [null, {}] } }), [])
})

t('entryReachability：精确名与通配都按「是否覆盖到真实工具」判定', () => {
  const universe = ['read_file', 'mcp__github__list_issues']
  assert.equal(entryReachability('read_file', universe).matched, true)
  assert.equal(entryReachability('mcp__github__list_issues', universe).matched, true)
  const w = entryReachability('mcp__github__*', universe)
  assert.equal(w.matched, true)
  assert.equal(w.kind, 'wildcard')
  assert.deepEqual(w.hits, ['mcp__github__list_issues'])
  // `mcp__*` 匹配全部 MCP 工具（前缀 `mcp__`）
  assert.equal(entryReachability('mcp__*', universe).matched, true)
})

t('entryReachability：拼错的名字是「未命中」，不是「核对不了」', () => {
  const r = entryReachability('mcp__github__list_issuez', ['read_file'], flattenSources(EFFECTIVE_SAMPLE))
  assert.equal(r.matched, false)
  assert.equal(r.unresolved, false, '来源已连接时这是确凿的「这个名字不存在」')
  assert.match(r.reason, /拼错|没有叫这个名字/)
})

t('entryReachability：来源未连接时标记为「核对不了」，不误报写错', () => {
  const sources = flattenSources(EFFECTIVE_SAMPLE)
  const r = entryReachability('mcp__gitlab__list_issues', ['read_file'], sources)
  assert.equal(r.matched, false)
  assert.equal(r.unresolved, true, '来源 idle 时判不了，必须与「写错」分开')
  assert.match(r.reason, /未连接/)
  const w = entryReachability('mcp__gitlab__*', ['read_file'], sources)
  assert.equal(w.unresolved, true)
})

t('unreachableEntries：全集必须含「被拦下但真实存在」的工具', () => {
  const universe = [
    ...EFFECTIVE_SAMPLE.allowed.map((a) => a.name),
    ...EFFECTIVE_SAMPLE.blocked.map((b) => b.name),
  ]
  const sources = flattenSources(EFFECTIVE_SAMPLE)
  // run_command 被模式拦下了，但它是真实工具 → 不得被标成「未命中」
  assert.deepEqual(
    unreachableEntries(['run_command', 'read_file'], universe, sources).map((r) => r.entry),
    [],
    '只用 allowed 当全集会把每个被拦的工具误标成未命中',
  )
  // 反面：拼错的那条必须被列出来
  assert.deepEqual(
    unreachableEntries(['read_file', 'mcp__github__nope'], universe, sources)
      .map((r) => r.entry),
    ['mcp__github__nope'],
  )
  // 名单为空 / 缺失时不得凭空报错（空白名单 ≠ 配置错误）
  assert.deepEqual(unreachableEntries([], universe, sources), [])
  assert.deepEqual(unreachableEntries(null, universe, sources), [])
})

t('effectiveSummary：数字取端点读数，并如实说明外部来源与工作区缺失', () => {
  const s = effectiveSummary(EFFECTIVE_SAMPLE)
  assert.match(s, /候选 4 项：放行 3 项，拦截 1 项/)
  const noExt = effectiveSummary({ ...EFFECTIVE_SAMPLE, external: false })
  assert.match(noExt, /不加载外部资源/)
  const missing = effectiveSummary({
    ...EFFECTIVE_SAMPLE,
    workspace_missing: true,
    agent: 'explore',
    blocked: [
      { name: 'write_file', layer: 'agent_type', reason: 'x' },
      { name: 'run_command', layer: 'mode', reason: 'y' },
    ],
  })
  assert.match(missing, /工作区目录不存在/)
  assert.match(missing, /其中 1 项是被子代理类型「explore」的白名单拦的/)
  assert.equal(effectiveSummary(null), '')
})

t('外部来源前缀与后端 mcp::TOOL_PREFIX / plugins::TOOL_PREFIX 同值', () => {
  assert.deepEqual(EXTERNAL_SOURCE_PREFIXES, [['mcp__', 'mcp'], ['ex__', 'plugin']])
  assert.equal(entryReachability('ex__demo__do_it', ['ex__demo__do_it']).matched, true)
})

t('生效预览面板：渲染的是端点读数，且必须说明「按已保存的定义算」', () => {
  const src = fs.readFileSync(new URL('./settingsModes.jsx', import.meta.url), 'utf8')
  assert.match(src, /function ModeEffectivePanel\(/, '面板组件必须存在')
  // 数字与清单来自 effective（端点），不得在界面里重算「哪些工具可用」
  assert.match(src, /effectiveSummary\(effective\)/, '结论文案必须由纯逻辑给出（界面不另写一版）')
  assert.match(src, /unreachableEntries\(/, '未命中项必须由纯逻辑算出')
  // 草稿未保存时预览算的是旧定义，必须说出来（否则用户会认为改动没生效）
  assert.match(src, /预览仍是<strong>已保存<\/strong>的那份定义/)
  assert.match(src, /onPreview\(name\)/, '面板的「刷新」必须回调 App 的加载器')
  // 未命中的原因由后端给（本文件不得再写一版原因文案）
  assert.match(src, /u\.reason/, '未命中原因直接渲染后端给的 reason')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\\n      ${e.message}`)
  }
}
console.log(failed ? `\\n${failed} 个用例失败` : `\\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
