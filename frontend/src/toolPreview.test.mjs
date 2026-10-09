// toolPreview.js 纯逻辑护栏（不启浏览器）。
//   node frontend/src/toolPreview.test.mjs
//
// 这组用例守的是配置**唯一的静默失效形态**：白名单里写错一项 → 那个工具静默消失，
// 用户看不到任何报错。判据必须把「写错」与「来源没接上」分开——两者下一步动作完全不同。
//
// 两个端点（模式 / 子代理类型）共用本文件里的全部函数，因此这里同时守住「两处答案一致」。
import assert from 'node:assert/strict'
import fs from 'node:fs'
import {
  flattenSources,
  entryReachability,
  unreachableEntries,
  effectiveSummary,
  universeOf,
  EXTERNAL_SOURCE_PREFIXES,
} from './toolPreview.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 模式端点的一份完整读数（含 roster 三态里最常见的数组形态）。
const MODE_SAMPLE = {
  subject: 'mode',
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

/// 子代理端点的一份读数（`roster` 换成 `declared_tools`，另有 `unrestricted`）。
const AGENT_SAMPLE = {
  subject: 'agent',
  agent: 'explore',
  builtin: true,
  source: 'builtin',
  declared_tools: ['read_file', 'list_dir', 'search_code'],
  unrestricted: false,
  mode: 'default',
  workspace_missing: false,
  read_only: false,
  counts: { candidates: 3, allowed: 3, blocked: 0 },
  allowed: [
    { name: 'list_dir', group: '文件', source: 'builtin' },
    { name: 'read_file', group: '文件', source: 'builtin' },
    { name: 'search_code', group: '文件', source: 'builtin' },
  ],
  blocked: [],
  external_sources: { mcp: [], plugins: [] },
}

t('flattenSources：把 {mcp,plugins} 摊平成带状态的来源清单', () => {
  const src = flattenSources(MODE_SAMPLE)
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
  const r = entryReachability('mcp__github__list_issuez', ['read_file'], flattenSources(MODE_SAMPLE))
  assert.equal(r.matched, false)
  assert.equal(r.unresolved, false, '来源已连接时这是确凿的「这个名字不存在」')
  assert.match(r.reason, /拼错|没有叫这个名字/)
})

t('entryReachability：来源未连接时标记为「核对不了」，不误报写错', () => {
  const sources = flattenSources(MODE_SAMPLE)
  const r = entryReachability('mcp__gitlab__list_issues', ['read_file'], sources)
  assert.equal(r.matched, false)
  assert.equal(r.unresolved, true, '来源 idle 时判不了，必须与「写错」分开')
  assert.match(r.reason, /未连接/)
  const w = entryReachability('mcp__gitlab__*', ['read_file'], sources)
  assert.equal(w.unresolved, true)
})

t('unreachableEntries：全集必须含「被拦下但真实存在」的工具', () => {
  const universe = universeOf(MODE_SAMPLE)
  const sources = flattenSources(MODE_SAMPLE)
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

t('universeOf：两端点同源，且取的是 allowed ∪ blocked', () => {
  assert.deepEqual(universeOf(MODE_SAMPLE).sort(), [
    'mcp__github__list_issues', 'read_file', 'run_command', 'write_file',
  ])
  assert.deepEqual(universeOf(AGENT_SAMPLE).sort(), [
    'list_dir', 'read_file', 'search_code',
  ])
  assert.deepEqual(universeOf(null), [], '没有读数时返回空数组（不是抛错）')
  // 两个端点的字段名不同（roster vs declared_tools），但全集取法**必须一致**——
  // 用名单字段当全集会让两端点给出不同的「未命中」判断。
  assert.deepEqual(universeOf({ allowed: null, blocked: null }), [])
})

t('子代理端点的声明名单也走同一条命中判据', () => {
  const universe = universeOf(AGENT_SAMPLE)
  const sources = flattenSources(AGENT_SAMPLE)
  assert.deepEqual(unreachableEntries(AGENT_SAMPLE.declared_tools, universe, sources), [])
  // 类型里写了写类工具但没生效（真实存在的工具）→ 不是「未命中」，是「被拦」
  const withWrite = {
    ...AGENT_SAMPLE,
    declared_tools: ['read_file', 'write_file'],
    blocked: [{ name: 'write_file', layer: 'agent_type', reason: 'x' }],
  }
  assert.deepEqual(
    unreachableEntries(withWrite.declared_tools, universeOf(withWrite), sources),
    [],
    '被类型白名单拦下的工具仍真实存在，不得标成未命中',
  )
})

t('effectiveSummary：数字取端点读数，并如实说明外部来源与工作区缺失', () => {
  const s = effectiveSummary(MODE_SAMPLE)
  assert.match(s, /候选 4 项：放行 3 项，拦截 1 项/)
  const noExt = effectiveSummary({ ...MODE_SAMPLE, external: false })
  assert.match(noExt, /不加载外部资源/)
  const missing = effectiveSummary({
    ...MODE_SAMPLE,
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

t('effectiveSummary：子代理端点不硬套「某个类型」的名字', () => {
  // 子代理端点的 `agent` 是「这个类型自己」，不是「被指定的那个类型」——文案必须分开，
  // 否则会写出「explore 的白名单拦下了 explore」（读起来像两个东西）。
  const s = effectiveSummary({
    ...AGENT_SAMPLE,
    blocked: [{ name: 'write_file', layer: 'agent_type', reason: 'x' }],
  })
  assert.match(s, /被子代理类型自己的白名单拦下/)
  assert.doesNotMatch(s, /被子代理类型「explore」/)
  // 模式端点带 `agent`（可选叠加的类型）时必须点名它——那是用户指定的另一个东西
  const m = effectiveSummary({
    ...MODE_SAMPLE,
    agent: 'explore',
    blocked: [{ name: 'write_file', layer: 'agent_type', reason: 'x' }],
  })
  assert.match(m, /被子代理类型「explore」的白名单拦的/)
  // 未声明白名单（空 = 不限制）必须说出来：那正是「它能调用放行集合里的一切」这一事实
  assert.match(effectiveSummary({ ...AGENT_SAMPLE, unrestricted: true }), /未声明工具白名单 → 不限制/)
})

t('外部来源前缀与后端 mcp::TOOL_PREFIX / plugins::TOOL_PREFIX 同值', () => {
  assert.deepEqual(EXTERNAL_SOURCE_PREFIXES, [['mcp__', 'mcp'], ['ex__', 'plugin']])
  assert.equal(entryReachability('ex__demo__do_it', ['ex__demo__do_it']).matched, true)
})

t('预览面板是共享组件，两个分区都导入它（一份实现，不是两份）', () => {
  const panel = fs.readFileSync(new URL('./settingsEffective.jsx', import.meta.url), 'utf8')
  assert.match(panel, /export function EffectivePanel\(/, '面板组件必须存在且可复用')
  // 数字与清单来自端点读数，不得在界面里重算
  assert.match(panel, /effectiveSummary\(effective\)/, '结论文案必须由纯逻辑给出（界面不另写一版）')
  assert.match(panel, /unreachableEntries\(/, '未命中项必须由纯逻辑算出')
  assert.match(panel, /u\.reason/, '未命中原因直接渲染纯逻辑给的 reason，不另写一版')
  // 草稿未保存时预览算的是旧定义，必须说出来（否则用户会认为改动没生效）
  assert.match(panel, /预览仍是<strong>已保存<\/strong>的那份定义/)
  // 名单字段两端点不同名，面板必须两者都认（只认一个会让另一端点的未命中恒为空 → 假绿）
  assert.match(panel, /effective\?\.roster \?\? effective\?\.declared_tools/)

  for (const [file, why] of [
    ['./settingsModes.jsx', '模式分区'],
    ['./settingsAgents.jsx', '子代理分区'],
  ]) {
    const src = fs.readFileSync(new URL(file, import.meta.url), 'utf8')
    assert.match(
      src, /import \{ EffectivePanel \} from '\.\/settingsEffective\.jsx'/,
      `${why}必须导入共享面板（各写一份必然漂移）`,
    )
    assert.match(src, /<EffectivePanel /, `${why}必须真的渲染它`)
  }
})

t('模式分区不再自带预览实现（搬走的那份不得复活）', () => {
  const src = fs.readFileSync(new URL('./settingsModes.jsx', import.meta.url), 'utf8')
  assert.doesNotMatch(
    src, /function ModeEffectivePanel\(/,
    '面板已迁到 settingsEffective.jsx；这里再有一份就是两份实现',
  )
  const editor = fs.readFileSync(new URL('./modeEditor.js', import.meta.url), 'utf8')
  for (const fn of ['flattenSources', 'entryReachability', 'unreachableEntries', 'effectiveSummary']) {
    assert.doesNotMatch(
      editor, new RegExp(`export function ${fn}\\(`),
      `${fn} 已迁到 toolPreview.js；modeEditor.js 不得再导出（两个导入入口必然漂移）`,
    )
  }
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
