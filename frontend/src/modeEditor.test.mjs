// modeEditor.js 纯逻辑护栏（不启浏览器）。
//   node frontend/src/modeEditor.test.mjs
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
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
  skillsDraft,
  modeDraftFrom,
  modesPayloadRows,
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
} from './modeEditor.js'
import { NAME_MAX_CHARS } from './definitionNames.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- validateModeName ----------------

t('模式名校验：空/空白串不通过', () => {
  assert.ok(validateModeName(''), '空串必须报错')
  assert.ok(validateModeName('   '), '空白串必须报错')
})

t('模式名校验：点与点路径不通过（名字是目录名，容器建不出来）', () => {
  assert.match(validateModeName('.'), /不能是/)
  assert.match(validateModeName('..'), /不能是/)
})

t('模式名校验：非白名单字符一律不通过（后端是**白名单**，不是特殊字符黑名单）', () => {
  // 后端 `modes::valid_name` 只允许 `is_ascii_alphanumeric | '-' | '_' | '.'`。
  // 旧实现是黑名单（只拒 `/ \ : * ? " < > |`），于是下面这一整组在前端**放行**、
  // 后端一律 400（实测 `PUT /api/modes/中文模式` → 400）。
  for (const bad of [
    'a/b', 'a\\b', 'a:b', 'a*b', 'a?b', 'a"b', 'a<b', 'a>b', 'a|b', 'a\nb',
    // 空格与中文：黑名单时代最典型的漏网者
    'a b', '我的模式', '中文模式', 'a@b', 'a#b', 'a+b', 'a(b)', 'a;b', "a'b", 'a=b',
    'a%b', 'a&b', 'a!b', 'a^b', 'a$b', 'a~b', 'a{b}', 'a[b]', 'aé', 'a😀',
  ]) {
    assert.ok(validateModeName(bad), `必须报错: ${JSON.stringify(bad)}`)
  }
  // **有意差异**：点开头的模式名后端是**接受**的（`modes::scan_dir` 不跳点开头的文件，
  // 实测 `PUT /api/modes/.foo` → 200），不要「顺手统一」成禁止。
  for (const dotted of ['.foo', '.a.b']) {
    assert.equal(validateModeName(dotted), '', `${dotted} 后端接受，前端不得拦`)
  }
})

t('模式名校验：白名单内的名字通过，超长不通过', () => {
  // 注意：**不含中文**。中文会被后端 400（旧用例把「我的模式」当合法名，正是那个缺陷的固化）。
  for (const ok of ['default', 'minimal', 'my-mode_123', 'a.b']) {
    assert.equal(validateModeName(ok), '', ok)
  }
  assert.match(validateModeName('a'.repeat(65)), /不得超过 64/)
  assert.equal(validateModeName('a'.repeat(64)), '', '恰好 64 必须放行')
})

// 跨语言契约（2026-10-15 补）：字符集与长度上限是**后端事实**，前端只是副本。
t('名字判据与后端 modes::valid_name 同口径（跨语言契约）', () => {
  const rs = readFileSync(new URL('../../crates/app/src/modes.rs', import.meta.url), 'utf8')
  const at = rs.indexOf('pub(crate) fn valid_name')
  assert.ok(at >= 0, '没找到 modes::valid_name —— 后端改名了，先修这条守卫')
  const body = rs.slice(at, at + 600)
  assert.match(body, /name\.len\(\) <= (\d+)/, '解析不到长度上限')
  assert.equal(NAME_MAX_CHARS, Number(body.match(/name\.len\(\) <= (\d+)/)[1]), '前端长度上限必须与后端一致')
  assert.match(
    body,
    /is_ascii_alphanumeric\(\)\s*\|\|\s*matches!\(c, '-' \| '_' \| '\.'\)/,
    '后端字符集表达式变了（可能放宽或收紧）：NAME_CHARSET_RE 必须同步',
  )
  // 与子代理侧的**有意差异**：模式侧后端**不**禁点开头（各自的扫描器不同）。
  // 这条断言防的是「顺手统一」——统一成禁止会把后端支持的名字挡在界面之外。
  assert.doesNotMatch(body, /starts_with\('\.'\)/, '模式侧后端不禁点开头，前端也不得拦')
  // 用真实规则回灌一组名字
  for (const ok of ['a', 'a.b', '.foo']) assert.equal(validateModeName(ok), '', ok)
  for (const bad of ['我的模式', 'a b', 'a@b']) assert.ok(validateModeName(bad), bad)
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
    ['description', 'external', 'lock', 'name', 'prompt', 'read_only', 'skills', 'skillsMode', 'tools', 'toolsMode'],
  )
})

// ---------------- 技能三态（skills） ----------------
//
// 背景：模式可以「不加载技能」或「只要指定的几个技能」，另外还有一个**模式专属技能目录**
// （磁盘上的容器内 `skills/`，由后端按定义文件位置推导，不在定义文件里）。
// 这三态必须端到端保真：映错一态的症状是「界面上选了一项、保存成功，而实际生效的是另一项」。

t('skillsDraft：三态解析，未知取值一律按「全部」', () => {
  assert.deepEqual(skillsDraft('all'), { skillsMode: 'all', skills: [] })
  assert.deepEqual(skillsDraft(undefined), { skillsMode: 'all', skills: [] })
  assert.deepEqual(skillsDraft(null), { skillsMode: 'all', skills: [] })
  assert.deepEqual(skillsDraft('none'), { skillsMode: 'none', skills: [] })
  assert.deepEqual(skillsDraft(['git', 'deploy']), { skillsMode: 'only', skills: ['deploy', 'git'] })
  // 无法识别的取值必须按 all（缺省语义）：显示成「不加载」会让用户以为技能被关掉了，
  // 而实际它们仍会被加载——与后端「写坏的 skills 键按 all 处理」同向。
  assert.deepEqual(skillsDraft('不是合法值'), { skillsMode: 'all', skills: [] })
  assert.deepEqual(skillsDraft(42), { skillsMode: 'all', skills: [] })
})

t('modeDraft：skills 三态各自保真（不得把 none / 数组压成 all）', () => {
  assert.equal(modeDraft({ name: 'x', skills: 'all' }).skillsMode, 'all')
  assert.equal(modeDraft({ name: 'x', skills: 'none' }).skillsMode, 'none')
  const only = modeDraft({ name: 'x', skills: ['b', 'a'] })
  assert.equal(only.skillsMode, 'only')
  assert.deepEqual(only.skills, ['a', 'b'], '名字应归一排序（与 tools 同口径）')
})

t('modePayload：skills 三态各自送对形态', () => {
  assert.equal(modePayload({ skillsMode: 'all' }).skills, 'all')
  assert.equal(modePayload({ skillsMode: 'none' }).skills, 'none')
  assert.deepEqual(modePayload({ skillsMode: 'only', skills: ['b', 'a'] }).skills, ['a', 'b'])
  // 缺 skillsMode 时按 all（默认值本身），不得送一个会被后端拒绝的空数组
  assert.equal(modePayload({}).skills, 'all')
})

t('modeDirty：skills 三态变化算改动，顺序不算', () => {
  const base = { description: 'd', skills: 'none' }
  assert.equal(modeDirty(base, { description: 'd', skillsMode: 'none' }), false)
  assert.equal(modeDirty(base, { description: 'd', skillsMode: 'all' }), true, 'none → all 是改动')
  assert.equal(modeDirty({ description: 'd', skills: ['a', 'b'] }, { description: 'd', skillsMode: 'only', skills: ['b', 'a'] }), false, '顺序不算改动')
  assert.equal(modeDirty({ description: 'd', skills: ['a'] }, { description: 'd', skillsMode: 'only', skills: ['a', 'b'] }), true, '增删算改动')
  // skillsMode 未定义 = 跟随基线（与 toolsMode 同一取舍：缺键不得被当成有改动）
  assert.equal(modeDirty(base, { description: 'd' }), false)
})

t('modeDraftFrom：技能字段被复制，且不共享数组引用', () => {
  const src = { name: 'a', skills: ['x', 'y'], tools: ['read_file'] }
  const d = modeDraftFrom(src, 'b')
  assert.equal(d.skillsMode, 'only')
  assert.deepEqual(d.skills, ['x', 'y'])
  d.skills.push('z')
  d.tools.push('write_file')
  assert.deepEqual(src.skills, ['x', 'y'], '技能数组不得与模板共享引用')
  assert.deepEqual(src.tools, ['read_file'], '工具数组不得与模板共享引用')
})

t('modeDraftFrom：复制行为字段、不复制描述，且不共享数组引用', () => {
  const d = modeDraftFrom(
    {
      name: 'minimal',
      description: '极简',
      read_only: false,
      external: false,
      lock: true,
      tools: ['read_file', 'run_command'],
      prompt: '只用文件与命令。',
    },
    'my-variant',
  )
  assert.equal(d.name, 'my-variant', '模式名必须换成新的')
  assert.equal(d.description, '', '描述不复制（它显示在清单里，照抄会让两个模式难以区分）')
  assert.equal(d.prompt, '只用文件与命令。', '指令正文必须复制')
  assert.deepEqual(d.tools, ['read_file', 'run_command'], '工具白名单必须复制')
  assert.equal(d.toolsMode, 'list')
  assert.equal(d.external, false, 'external 必须复制')
  assert.equal(d.lock, true, 'lock 必须复制')
  // 数组不得与原对象共享引用（否则改副本会连带改到模板对象）
  const src = ['read_file']
  const d2 = modeDraftFrom({ tools: src }, 'x')
  d2.tools.push('edit_file')
  assert.deepEqual(src, ['read_file'], '模板的 tools 数组不得被副本改动')
  // null（不裁剪）与 []（全拒）必须各自保真——它们是不同的模式语义
  assert.equal(modeDraftFrom({ tools: null }, 'x').toolsMode, 'all')
  assert.equal(modeDraftFrom({ tools: [] }, 'x').toolsMode, 'list')
  assert.equal(modeDraftFrom({ tools: [] }, 'x').tools.length, 0)
  // 无模板 = 从零开始
  const zero = modeDraftFrom(null, 'brand-new')
  assert.equal(zero.name, 'brand-new')
  assert.equal(zero.prompt, '')
  assert.equal(zero.toolsMode, 'all')
})


t('modesPayloadRows：生效清单 + 被覆盖的那一层，两者都要列出', () => {
  // 后端 `modes` 是**层叠去重**的（一个名字只出现生效的那一条），`covered` 是被压住的同名定义。
  // 不合并的后果：被压住那份在界面上整条不可见（磁盘上还在、别的 cwd 里还会生效），
  // 用户不知道它存在、也就不会去删它。
  const payload = {
    modes: [{ name: 'dup', source: 'workspace', file: 'D:/w/.coder/modes/dup/mode.md' }],
    covered: [{ name: 'dup', source: 'global', file: 'C:/d/modes/dup/mode.md', covered: true }],
  }
  const rows = modesPayloadRows(payload)
  assert.equal(rows.length, 2, '同名两层必须都列出')
  assert.deepEqual(rows.map((r) => r.source), ['workspace', 'global'])
})

t('modesPayloadRows：缺 covered 字段（旧后端）不炸，按空处理', () => {
  const rows = modesPayloadRows({ modes: [{ name: 'a', source: 'builtin' }] })
  assert.equal(rows.length, 1)
  assert.deepEqual(modesPayloadRows({}), [], '整个响应缺失时给空数组，不给 undefined')
  assert.deepEqual(modesPayloadRows(null), [])
})

// ---------------- 外部命名空间前缀不得再长出副本 ----------------
//
// 这三处曾各写一份前缀字面量：`toolsCatalog.js`（分组）、`modeEditor.js`（白名单分类）、
// `toolPreview.js`（来源前缀表）。副本的后果是改一处漏一处——实测把后端
// `mcp::TOOL_PREFIX` 改成 `mcpns__`、`plugins::TOOL_PREFIX` 改成 `ext__`，
// 三处前端测试**照旧全绿**（2026-10-15，见 specs/008-context-card-summary/bugs/）。
// 现在唯一实现在 `toolsCatalog.js`（零 import 的叶子模块），其余两处必须**引用**它。
//
// 跨语言那半由 `toolPreview.test.mjs` 解析 Rust 源码把守；这里只守「副本不许长回来」。
t('外部命名空间前缀只有一份字面量（其余文件必须引用，不得内联）', () => {
  const cat = readFileSync(new URL('./toolsCatalog.js', import.meta.url), 'utf8')
  assert.match(cat, /export const EXTERNAL_TOOL_PREFIXES = \[/, '唯一实现必须留在 toolsCatalog.js')
  assert.match(cat, /export const EXTERNAL_TOOL_SEPARATOR = '/, '分隔符也住在这里')

  // 白名单分类与来源前缀表都不得再出现前缀字面量（注释不算：先剥注释）
  const stripComments = (s) => s
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/(^|[^:'"`\\])\/\/[^\n]*$/gm, '$1 ')
  for (const [file, why] of [
    ['./modeEditor.js', '白名单分类'],
    ['./toolPreview.js', '来源前缀表'],
  ]) {
    const src = stripComments(readFileSync(new URL(file, import.meta.url), 'utf8'))
    for (const prefix of ['mcp__', 'ex__']) {
      assert.ok(
        !src.includes(`'${prefix}'`) && !src.includes(`"${prefix}"`),
        `${why}（${file}）里又出现前缀字面量 ${prefix} —— 必须从 toolsCatalog.js 引用`,
      )
    }
  }
  // 它们确实引用到了
  const picker = readFileSync(new URL('./modeEditor.js', import.meta.url), 'utf8')
  assert.match(picker, /isExternalToolName/, 'modeEditor 必须引用共享判据')
  const preview = readFileSync(new URL('./toolPreview.js', import.meta.url), 'utf8')
  assert.match(preview, /EXTERNAL_TOOL_PREFIXES/, 'toolPreview 必须引用共享前缀表')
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
