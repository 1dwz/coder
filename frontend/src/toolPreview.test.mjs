// toolPreview.js 纯逻辑护栏（不启浏览器）。
//   node frontend/src/toolPreview.test.mjs
//
// 这组用例守的是配置**唯一的静默失效形态**：白名单里写错一项 → 那个工具静默消失，
// 用户看不到任何报错。判据必须把「写错」与「来源没接上」分开——两者下一步动作完全不同。
//
// 两个端点（模式 / 子代理类型）共用本文件里的全部函数，因此这里同时守住「两处答案一致」。
import assert from 'node:assert/strict'
import fs from 'node:fs'
import { readFileSync } from 'node:fs'
import {
  flattenSources,
  entryReachability,
  unreachableEntries,
  effectiveSummary,
  universeOf,
  EXTERNAL_SOURCE_PREFIXES,
} from './toolPreview.js'
import {
  EXTERNAL_PREFIXES, EXTERNAL_TOOL_SEPARATOR, prefixOfKind,
} from './toolsCatalog.js'
import { classifyEntry, isWildcardEntry, WILDCARD_SUFFIX, wildcardPrefix } from './modeEditor.js'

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

// 跨语言契约（2026-10-15 补）：命名空间前缀是**后端事实**，前端三处只是副本。
// 旧实现把自己抄的那份值与同一份字面量 deepEqual —— 断言的是「我认得我写的这串」。
// 实测把后端 `mcp::TOOL_PREFIX` 改成 `mcpns__`、`plugins::TOOL_PREFIX` 改成 `ext__`，
// 本文件与 catalogTab / modeEditor 三处前端测试**照旧全绿**；真漂移的症状是
// 「界面上写进白名单的 `mcp__github__*` 被后端 400」或「工具全名解析不出提供方」。
const MCP_RS = new URL('../../crates/app/src/mcp/mod.rs', import.meta.url)
const PLUGINS_RS = new URL('../../crates/app/src/plugins/mod.rs', import.meta.url)

/** 从 `mcp/mod.rs` / `plugins/mod.rs` 取 `pub const TOOL_PREFIX: &str = "…";`。 */
function backendPrefix(rel, label) {
  const src = readFileSync(rel, 'utf8')
  const m = src.match(/pub const TOOL_PREFIX: &str = "([^"]+)";/)
  assert.ok(m, `解析不到 ${label} 的 TOOL_PREFIX —— 后端改名了，先修这条守卫`)
  assert.ok(m[1].length >= 2, `${label} 的前缀异常短：${m[1]}`)
  return m[1]
}

/** 同上的 `TOOL_SEPARATOR`（两处后端同为 `__`）。 */
function backendSeparator(rel, label) {
  const src = readFileSync(rel, 'utf8')
  const m = src.match(/pub const TOOL_SEPARATOR: &str = "([^"]+)";/)
  assert.ok(m, `解析不到 ${label} 的 TOOL_SEPARATOR`)
  return m[1]
}

t('外部来源前缀与后端 mcp/plugins::TOOL_PREFIX 逐字一致（跨语言契约）', () => {
  const mcp = backendPrefix(MCP_RS, 'mcp')
  const plugin = backendPrefix(PLUGINS_RS, 'plugins')
  // 后端注释里的硬约束：两者**互不重叠**，否则同名 server 与插件产出相同工具名、上游 400 拒收。
  assert.notEqual(mcp, plugin, '两个前缀相同会让工具名撞名（后端注释里的实测结论）')

  assert.deepEqual(
    EXTERNAL_SOURCE_PREFIXES,
    [[mcp, 'mcp'], [plugin, 'plugin']],
    '后端前缀变了：toolsCatalog.js::EXTERNAL_TOOL_PREFIXES 必须同步（三处前端共用它）',
  )
  // 分隔符也同源：拼名字与剥提供方都用它
  assert.equal(EXTERNAL_TOOL_SEPARATOR, backendSeparator(MCP_RS, 'mcp'))
  assert.equal(EXTERNAL_TOOL_SEPARATOR, backendSeparator(PLUGINS_RS, 'plugins'))

  // 回灌真实前缀：分类判据必须认得它们
  for (const [prefix, kind] of EXTERNAL_SOURCE_PREFIXES) {
    assert.equal(classifyEntry(`${prefix}demo__do_it`), 'external', `${prefix} 全名应判为外部工具`)
    assert.equal(classifyEntry(`${prefix}demo${EXTERNAL_TOOL_SEPARATOR}*`), 'wildcard', `${prefix} 通配应判为通配`)
    assert.equal(prefixOfKind(kind), prefix, `${kind} 的前缀反查必须一致`)
  }
  assert.equal(entryReachability(`${EXTERNAL_PREFIXES[1]}demo__do_it`, [`${EXTERNAL_PREFIXES[1]}demo__do_it`]).matched, true)
})

t('通配后缀与后端 WILDCARD_SUFFIX 同字符（跨语言契约）', () => {
  const src = readFileSync(new URL('../../crates/app/src/tools/restriction.rs', import.meta.url), 'utf8')
  const m = src.match(/pub const WILDCARD_SUFFIX: char = '([^']+)';/)
  assert.ok(m, '解析不到 restriction::WILDCARD_SUFFIX —— 后端改名了，先修这条守卫')
  assert.equal(WILDCARD_SUFFIX, m[1], '后端通配后缀变了：modeEditor.js::WILDCARD_SUFFIX 必须同步')
  // 模式白名单里的通配项必须能被前端自己认出来（否则「按钮亮着、一点存不下」）
  assert.equal(isWildcardEntry(`mcp__github__${WILDCARD_SUFFIX}`), true)
  assert.equal(wildcardPrefix(`mcp__github__${WILDCARD_SUFFIX}`), 'mcp__github__')
  // 来源级通配（整个 server 全放行）：前缀就是 `mcp__`
  assert.equal(isWildcardEntry(`mcp__${WILDCARD_SUFFIX}`), true)
  assert.equal(wildcardPrefix(`mcp__${WILDCARD_SUFFIX}`), 'mcp__')
  // 与后端一样的收紧点：不许给内置开通配、不许纯 `*`、不许 `*` 在中间
  for (const bad of [`read_file${WILDCARD_SUFFIX}`, WILDCARD_SUFFIX, `mcp__a__*b${WILDCARD_SUFFIX}`, ''])
    assert.equal(isWildcardEntry(bad), false, `必须不认: ${JSON.stringify(bad)}`)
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

t('两个分区的指令预览作废口径必须一致（否则一侧留下陈旧 system 全文）', () => {
  // 真实缺陷（2026-10-15 发现并修）：模式侧与子代理侧代码近乎逐字同构，但「指令预览」
  // （`promptPreview`，两分区共用同一份 state 与同一个面板）的作废点不对称：
  //   模式侧：`setPromptPreview(null)` 在 `loadModeEffective` 里 → 选中与**保存**都会经它作废；
  //   子代理侧：只在 `loadAgent`（选中）里 → **保存后不清**。
  // 后果可观测：`GET /api/prompt/preview` 是按**已保存定义即时重算**的
  // （实测：保存前后 48120 → 48138 字符，新写的那句立刻在返回值里），
  // 所以「不刷新」＝ 面板里仍是**改前那份 system 全文**，而它旁边就写着“保存成功”。
  //
  // 本条用「三个入口都要作废」的形态断言堵住它（三个入口均为用户可见的切换点）：
  // 选中、保存、删除。反向对照：把任一处的 setPromptPreview(null) 删掉，本条即红。
  //
  // ⚠️ **符号住在哪个文件要显式给出**：
  //   - 模式侧那三个 handler 已随状态簇搬进 `useModes.js`（hook）；
  //   - 子代理侧同理在 `useAgents.js`；
  //   - `loadPromptPreview`（两分区共用的预览拉取）留在 App.jsx（它操作的全是宿主持有的
  //     共享 state）。
  // 只读 App.jsx 会找不到函数而报红——那是「搬迁迫使你决定断言指向哪」的预期行为。
  const files = {
    mode: readFileSync(new URL('./useModes.js', import.meta.url), 'utf8'),
    agent: readFileSync(new URL('./useAgents.js', import.meta.url), 'utf8'),
  }
  const linesOf = { mode: files.mode.split(/\r?\n/), agent: files.agent.split(/\r?\n/) }
  const bodyOf = (side, name) => {
    const lines = linesOf[side]
    const at = lines.findIndex((l) => new RegExp(`(const|function)\\s+${name}\\b`).test(l))
    assert.ok(at >= 0, `在 ${side} 侧找不到函数：${name}（搬迁后请同步本用例的文件映射）`)
    let depth = 0
    for (let i = at; i < lines.length; i++) {
      for (const ch of lines[i]) { if (ch === '{') depth++; else if (ch === '}') depth-- }
      if (i > at && depth <= 0) return lines.slice(at, i + 1).join('\n')
    }
    return assert.fail(`函数体大括号不配对：${side}/${name}`)
  }
  // 保存：两侧都必须作废（**沿调用链判定**——模式侧那句在 `loadModeEffective` 里，
  // 由 `saveMode` 调用它而生效；只查函数字面会把一条本来就对的路径报成红的）。
  // 反向对照：把链上任一环的 `setPromptPreview(null)` 删掉，本条即红。
  const reaches = (side, body) => {
    if (/setPromptPreview\(null\)/.test(body)) return true
    for (const callee of ['loadModeEffective', 'loadAgentEffective', 'loadMode', 'loadAgent']) {
      if (body.includes(callee + '(')) {
        const lines = linesOf[side]
        const ok = lines.some((l, i) => new RegExp(`(const|function)\\s+${callee}\\b`).test(l))
        if (ok && /setPromptPreview\(null\)/.test(bodyOf(side, callee))) return true
      }
    }
    return false
  }
  for (const [side, fn, why] of [['mode', 'saveMode', '模式'], ['agent', 'saveAgentDef', '子代理']]) {
    assert.ok(reaches(side, bodyOf(side, fn)),
      `${why}保存后必须作废指令预览（直接清或经被调函数清）：否则面板显示改前那份 system，而旁边写着“保存成功”`)
  }
  // 删除：两侧都必须作废（定义已不存在，旧全文没有可刷新的对象）
  for (const [side, fn, why] of [['mode', 'removeMode', '模式'], ['agent', 'removeAgentDef', '子代理']]) {
    assert.match(bodyOf(side, fn), /setPromptPreview\(null\)/,
      `${why}删除后必须作废指令预览（留着会显示已不存在的定义的 system 全文）`)
  }
  // 选中：两条路径合起来必须覆盖两个分区（模式侧在 loadModeEffective、子代理侧在 loadAgent）
  assert.ok(
    /setPromptPreview\(null\)/.test(bodyOf('mode', 'loadModeEffective'))
    && /setPromptPreview\(null\)/.test(bodyOf('agent', 'loadAgent')),
    '选中路径必须作废指令预览（换模式/换类型后不得留下上一个的 system）',
  )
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
