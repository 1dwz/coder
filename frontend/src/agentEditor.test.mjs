// agentEditor.js 纯逻辑护栏（不启浏览器）。
//   node frontend/src/agentEditor.test.mjs
//
// 这些判据错了**不会报错**，只会静默给出一个与后端不一致的界面：
// 「按钮亮着、一点 400」或反过来「明明能改却置灰」。两种都是最难发现的失效。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import {
  validateAgentName,
  agentDraft,
  agentPayload,
  agentDirty,
  canEditAgent,
  canDeleteAgent,
  scopeOfAgentSource,
  agentEditableInScope,
  agentPanelState,
  instructionsBytes,
  instructionsTooLong,
  instructionsEmpty,
  agentToolsSummary,
  agentSourceLabel,
  agentDraftFrom,
  agentToolsMode,
  INSTRUCTIONS_MAX_BYTES,
} from './agentEditor.js'
import { NAME_MAX_CHARS } from './definitionNames.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- validateAgentName ----------------

t('类型名校验：空/空白串不通过', () => {
  assert.ok(validateAgentName(''))
  assert.ok(validateAgentName('   '))
})

t('类型名校验：非白名单字符一律不通过（后端是**白名单**，不是特殊字符黑名单）', () => {
  // 后端 `agents::valid_name` 只允许 `is_ascii_alphanumeric | '-' | '_' | '.'`。
  // 旧实现是黑名单（只拒 `/ \ : * ? " < > |`），于是下面这一整组在前端**放行**、
  // 后端一律 400 —— 用户填完整张表、点保存才拿到报错（实测 `PUT /api/agents/中文名` → 400）。
  for (const bad of [
    'a/b', 'a\\b', 'a:b', 'a*b', 'a?b', 'a"b', 'a<b', 'a>b', 'a|b', 'a\nb',
    // 空格与中文：黑名单时代最典型的漏网者
    'a b', '分析员', '中文名', 'a@b', 'a#b', 'a+b', 'a(b)', 'a;b', "a'b", 'a=b',
    'a%b', 'a&b', 'a!b', 'a^b', 'a$b', 'a~b', 'a{b}', 'a[b]', 'aé', 'a😀',
  ]) {
    assert.ok(validateAgentName(bad), `必须报错: ${JSON.stringify(bad)}`)
  }
  // 点开头的名字必须在前端就拦（与后端 `agents::valid_name` 同口径）：
  // `scan_dir` 跳过点开头的文件，因此这类名字存下去也永远不会被加载。后端已 400，
  // 前端不拦就只是让用户填完整张表、点保存才拿到 400。
  for (const dotted of ['.', '..', '.hidden', '.a.b']) {
    assert.match(validateAgentName(dotted), /不能以 \. 开头/, `必须报错: ${dotted}`)
  }
})

t('类型名校验：白名单内的名字通过，超长不通过', () => {
  // 注意：**不含中文**。中文会被后端 400（旧用例把「分析员」当合法名，正是那个缺陷的固化）。
  for (const ok of ['db-migrator', 'my_agent.v2', 'Agent1', 'a.b-c_d']) {
    assert.equal(validateAgentName(ok), '', ok)
  }
  assert.match(validateAgentName('a'.repeat(65)), /不得超过 64/)
  assert.equal(validateAgentName('a'.repeat(64)), '', '恰好 64 必须放行')
})

// 跨语言契约（2026-10-15 补）：字符集与长度上限是**后端事实**，前端只是副本。
// 旧实现是黑名单且注释写的是白名单，两者不一致且无测试发现 —— 这里解析 Rust 源码钉住。
t('名字判据与后端 agents::valid_name 同口径（跨语言契约）', () => {
  const rs = readFileSync(new URL('../../crates/app/src/agents.rs', import.meta.url), 'utf8')
  const at = rs.indexOf('pub(crate) fn valid_name')
  assert.ok(at >= 0, '没找到 agents::valid_name —— 后端改名了，先修这条守卫')
  const body = rs.slice(at, at + 600)
  assert.match(body, /name\.len\(\) <= (\d+)/, '解析不到长度上限')
  const limit = Number(body.match(/name\.len\(\) <= (\d+)/)[1])
  assert.equal(NAME_MAX_CHARS, limit, '前端长度上限必须与后端一致')
  assert.match(
    body,
    /is_ascii_alphanumeric\(\)\s*\|\|\s*matches!\(c, '-' \| '_' \| '\.'\)/,
    '后端字符集表达式变了（可能放宽或收紧）：NAME_CHARSET_RE 必须同步',
  )
  assert.match(body, /!name\.starts_with\('\.'\)/, '后端禁点开头这条变了：前端对应检查要同步')
  // 用真实规则回灌一组名字，确保「表达式对、判据也对」
  for (const ok of ['a', 'a.b', 'A1-_']) assert.equal(validateAgentName(ok), '', ok)
  for (const bad of ['分析员', 'a b', 'a@b', '.foo']) assert.ok(validateAgentName(bad), bad)
})

// ---------------- agentDraft 与双态 tools ----------------

t('agentDraft：字段映射正确，tools 缺失按「不限制」', () => {
  const d = agentDraft({
    name: 'x',
    description: 'd',
    when_to_use: 'w',
    tools: ['read_file'],
    instructions: '正文',
  })
  assert.deepEqual(d, {
    name: 'x',
    description: 'd',
    whenToUse: 'w',
    tools: ['read_file'],
    instructions: '正文',
  })
  // 缺字段 / 非数组 → 空数组（= 不限制），不得抛
  for (const bad of [undefined, null, {}, { tools: 'read_file' }]) {
    assert.deepEqual(agentDraft(bad).tools, [])
  }
})

t('agentPayload：空 tools 原样送（= 不限制），不送 null', () => {
  const p = agentPayload({ description: 'd', whenToUse: 'w', tools: [], instructions: '正文' })
  assert.deepEqual(p.tools, [], '子代理侧没有「全拒」语义，空数组就是不限制')
  assert.equal('read_only' in p, false, '不得把模式的字段混进子代理 payload')
  assert.equal('lock' in p, false)
  assert.equal('subagent_mode' in p, false, 'subagent_mode 已删除，不得出现在任何 payload 里')
  const p2 = agentPayload({ tools: ['b', 'a', 'a'] })
  assert.deepEqual(p2.tools, ['a', 'b'], '必须归一排序（与后端落盘顺序一致）')
})

t('agentDirty：字段变化与工具增删都算改动，顺序不算', () => {
  const base = {
    description: 'd',
    when_to_use: 'w',
    tools: ['a', 'b'],
    instructions: '正文',
  }
  const mk = (patch) => ({ ...agentDraft(base), ...patch })
  assert.equal(agentDirty(base, mk({})), false, '无改动')
  assert.equal(agentDirty(base, mk({ description: 'd2' })), true)
  assert.equal(agentDirty(base, mk({ whenToUse: 'w2' })), true)
  assert.equal(agentDirty(base, mk({ instructions: '正文2' })), true)
  assert.equal(agentDirty(base, mk({ tools: ['a'] })), true, '删一个工具算改动')
  assert.equal(agentDirty(base, mk({ tools: ['b', 'a'] })), false, '顺序不算改动')
  assert.equal(agentDirty(null, mk({})), false, '无基线返回 false')
})

// ---------------- 可编辑 / 可删除 / 作用域 ----------------

t('canEditAgent：内置只读，自定义可编辑；判据是 builtin 不是 source', () => {
  assert.equal(canEditAgent({ name: 'general', builtin: true }), false)
  assert.equal(canEditAgent({ name: 'mine', builtin: false }), true)
  // 手写一份 <内置名>.md 后 source 变了，但内置标记仍在 → 仍不可编辑（后端也 400）
  assert.equal(
    canEditAgent({ name: 'general', builtin: true, source: 'workspace', file: '/x/general.md' }),
    false,
    '判据必须是 builtin：按 source 判会给一个点下去 400 的按钮',
  )
  // 缺 builtin 字段（老服务端/测试对象）按可编辑处理，避免整块界面突然只读
  assert.equal(canEditAgent({ name: 'x' }), true)
  assert.equal(canEditAgent(null), false)
})

t('canDeleteAgent：有文件载体的可删，内置无文件不可删', () => {
  assert.equal(canDeleteAgent({ builtin: true, source: 'builtin' }), false)
  assert.equal(canDeleteAgent({ builtin: false, source: 'workspace', file: '/x/a.md' }), true)
  assert.equal(canDeleteAgent({ builtin: false, source: 'global', file: '/x/a.md' }), true)
  // 内置名 + 覆盖文件：有文件载体。但子代理侧内置名不可被文件覆盖（scan_dir 先去重），
  // 因此这种组合实际不出现；这里断言的是「判据按 file 走」这一不变量本身。
  assert.equal(canDeleteAgent({ builtin: true, source: 'workspace', file: '/x/g.md' }), true)
  assert.equal(canDeleteAgent(null), false)
})

t('scopeOfAgentSource / agentEditableInScope：按定义所在层判定', () => {
  assert.equal(scopeOfAgentSource('workspace'), 'project')
  assert.equal(scopeOfAgentSource('global'), 'global')
  assert.equal(scopeOfAgentSource(undefined), 'project')
  // 只在它所在层可编辑/删除，防止把定义静默搬到另一层
  assert.equal(agentEditableInScope({ source: 'workspace', file: '/x/a.md' }, 'project'), true)
  assert.equal(agentEditableInScope({ source: 'workspace', file: '/x/a.md' }, 'global'), false)
  assert.equal(agentEditableInScope({ source: 'global', file: '/x/a.md' }, 'global'), true)
  assert.equal(agentEditableInScope({ source: 'global', file: '/x/a.md' }, 'project'), false)
  assert.equal(agentEditableInScope({ builtin: true, source: 'builtin' }, 'project'), false)
  assert.equal(agentEditableInScope(null, 'project'), false)
})

t('agentPanelState：三态（没有会话优先于目录缺失）', () => {
  assert.equal(agentPanelState(true, false), 'ok')
  assert.equal(agentPanelState(true, true), 'missing')
  assert.equal(agentPanelState(false, false), 'no-session')
  assert.equal(agentPanelState(false, true), 'no-session')
})

// ---------------- 指令正文边界 ----------------

t('instructionsBytes / TooLong / Empty：UTF-8 字节口径与后端一致', () => {
  assert.equal(instructionsBytes('abc'), 3)
  assert.equal(instructionsBytes('中'), 3, 'UTF-8 中文 3 字节')
  assert.equal(instructionsBytes(''), 0)
  assert.equal(instructionsBytes(undefined), 0)
  assert.equal(instructionsTooLong('x'.repeat(INSTRUCTIONS_MAX_BYTES)), false, '恰好等于上限不算超')
  assert.equal(instructionsTooLong('x'.repeat(INSTRUCTIONS_MAX_BYTES + 1)), true)
  assert.equal(instructionsEmpty('   \n '), true)
  assert.equal(instructionsEmpty('正文'), false)
  assert.equal(instructionsEmpty(undefined), true)
})

// ---------------- 摘要与徽标 ----------------

t('agentToolsSummary：空 = 不限制，非空 = 列出建议', () => {
  assert.match(agentToolsSummary({ tools: [] }), /不限制/)
  assert.match(agentToolsSummary({}), /不限制/)
  assert.match(agentToolsSummary({ tools: ['read_file', 'list_dir'] }), /read_file \/ list_dir/)
})

t('agentSourceLabel：内置 / 项目 / 全局 / 已覆盖四态分明', () => {
  assert.equal(agentSourceLabel({ builtin: true, source: 'builtin' }), '内置')
  assert.equal(agentSourceLabel({ builtin: false, source: 'workspace', file: '/x/a.md' }), '项目')
  assert.equal(agentSourceLabel({ builtin: false, source: 'global', file: '/x/a.md' }), '全局')
  assert.equal(agentSourceLabel({ builtin: true, source: 'builtin', file: '/x/g.md' }), '内置·已覆盖')
  assert.equal(agentSourceLabel(null), '')
})

t('agentDraftFrom：复制指令与白名单、不复制选型字段', () => {
  const d = agentDraftFrom(
    {
      name: 'explore',
      description: '只读定位',
      when_to_use: '想知道东西在哪',
      tools: ['read_file', 'list_dir', 'search_code'],
      instructions: '广度优先，只给路径清单。',
    },
    'my-explorer',
  )
  assert.equal(d.name, 'my-explorer')
  assert.deepEqual(d.tools, ['read_file', 'list_dir', 'search_code'], '工具白名单必须复制（真门禁）')
  assert.equal(d.instructions, '广度优先，只给路径清单。', '指令正文必须复制')
  // 这两个字段是**模型选型依据**，照抄会让两个类型在清单里长得一模一样
  assert.equal(d.description, '', 'description 不复制')
  assert.equal(d.whenToUse, '', 'when_to_use 不复制')
  // 不共享数组引用
  const src = ['read_file']
  const d2 = agentDraftFrom({ tools: src }, 'x')
  d2.tools.push('write_file')
  assert.deepEqual(src, ['read_file'])
  // 内置类型「不限制」的情形：空数组必须保真（= 不限制，不是全拒）
  const un = agentDraftFrom({ tools: [] }, 'x')
  assert.deepEqual(un.tools, [])
  assert.equal(agentToolsMode(un), 'all')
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
