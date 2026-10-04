// toolPolicy.js 的单测（无框架，node 直接跑）：
//   node frontend/src/toolPolicy.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import {
  GROUP_ORDER,
  normalizeNames,
  groupCatalog,
  checkedFromPolicy,
  buildPayload,
  hasChanges,
  sourceNote,
  briefDescription,
  removalWarnings,
  EMPTY_SELECTION_HINT,
  toolGateMark,
  gateMarkText,
  gateDotClass,
  toolPanelState,
  wsMissingNote,
  mcpServerOf,
  mcpToolOf,
  mcpSectionModel,
  mcpSummaryText,
  mcpPayload,
  mcpHasChanges,
  mcpUnavailableNote,
  toggleServerChecked,
  errorMessage,
} from './toolPolicy.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const cat = (name, group) => ({ name, group, description: `${name} 的第一句。后面是给模型看的长文，界面不该铺开。`, enabled: false })

t('白名单 payload 只含勾选的名字（协议工具与外部工具不进 payload）', () => {
  const payload = buildPayload(['write_file', 'read_file', 'read_file', '  list_dir  ', ''])
  assert.deepEqual(payload, ['list_dir', 'read_file', 'write_file'])
  // 排序 + 去重 + 去空白：与后端 `save()` 的归一口径一致，否则界面会显示「有改动」却写不进新东西
  assert.deepEqual(buildPayload(['b', 'a']), ['a', 'b'])
  assert.deepEqual(buildPayload(null), [])
  assert.deepEqual(buildPayload(undefined), [])
  assert.deepEqual(buildPayload(['mcp__github__x']), ['mcp__github__x'], '过滤不是这里的职责：后端会拒绝外部名字')
})

t('tools: [] 是一次真实改动，不得被当成「没改」', () => {
  // 空集合 = 只留协议工具，是最严格的配置。真值判断（`!arr.length`）会把它当成「没有值」，
  // 于是保存按钮永远灰着，用户唯一能做的就是把工具全开。
  assert.equal(hasChanges(['read_file', 'write_file', 'list_dir'], []), true)
  assert.equal(hasChanges([], ['read_file']), true)
  assert.equal(hasChanges([], []), false)
  assert.equal(hasChanges(['read_file'], ['read_file']), false)
  assert.equal(hasChanges(['read_file', 'write_file'], ['write_file', 'read_file']), false, '顺序不构成改动')
  assert.equal(hasChanges(null, ['read_file']), true)
  assert.deepEqual(buildPayload([]), [], '空 payload 要原样发出去，不能兜成 undefined')
})

t('从 catalog 分组：分组顺序固定、组内按名字排序、乱序输入稳定', () => {
  const shuffled = [
    cat('spawn_subagent', '扩展能力'),
    cat('run_command', '命令'),
    cat('write_file', '文件'),
    cat('list_dir', '文件'),
    cat('edit_file', '文件'),
    cat('wait_task', '命令'),
    cat('use_skill', '扩展能力'),
    // 交互类（ask_user_question）：新分组必须出现在夹具里，否则「顺序 == GROUP_ORDER」
    // 这条断言会在新增分组时变成假绿（缺席的分组不会出现在结果里）
    cat('ask_user_question', '交互'),
  ]
  const groups = groupCatalog(shuffled)
  assert.deepEqual(groups.map((g) => g.group), GROUP_ORDER, '分组顺序固定')
  assert.deepEqual(groups[0].items.map((i) => i.name), ['edit_file', 'list_dir', 'write_file'])
  assert.deepEqual(groups[1].items.map((i) => i.name), ['run_command', 'wait_task'])
  assert.deepEqual(groups[2].items.map((i) => i.name), ['ask_user_question'])
  assert.deepEqual(groups[3].items.map((i) => i.name), ['spawn_subagent', 'use_skill'])
  // 换一种输入顺序，结果必须逐字相同（React key 抖动会让复选框丢焦点）
  const reversed = [...shuffled].reverse()
  assert.deepEqual(groupCatalog(reversed), groups)
})

t('未知分组排在已知分组之后，缺分组的工具不消失', () => {
  const groups = groupCatalog([cat('new_thing', '新 capability'), cat('read_file', '文件'), cat('no_group')])
  assert.deepEqual(groups.map((g) => g.group), ['文件', '扩展能力', '新 capability'])
  assert.deepEqual(groups[1].items.map((i) => i.name), ['no_group'], '没有 group 字段的工具落到兜底分组')
  assert.deepEqual(groups[2].items.map((i) => i.name), ['new_thing'], '后端新增分组名不得让工具从界面上漏掉')
})

t('勾选集合来自 enabled（白名单即启用的全部内置工具）', () => {
  assert.deepEqual(checkedFromPolicy({ enabled: ['write_file', 'read_file', 'list_dir'] }),
    ['list_dir', 'read_file', 'write_file'])
  assert.deepEqual(checkedFromPolicy({}), [], '缺字段按空集合处理，绝不兜成「全部」')
})

t('来源提示：project 给出路径，default 说明尚无文件', () => {
  assert.equal(sourceNote({ source: 'project', config_path: 'D:\\p\\.coder\\tools.json' }),
    '配置：D:\\p\\.coder\\tools.json')
  assert.match(sourceNote({ source: 'default', config_path: 'D:\\p\\.coder\\tools.json' }), /尚无 tools\.json/)
  assert.equal(sourceNote(null), '')
})

t('说明只取第一句，超长再截断', () => {
  assert.equal(briefDescription('读取文件内容。第 2 句很长很长。'), '读取文件内容。')
  assert.equal(briefDescription('Read a file. Second sentence.'), 'Read a file.')
  assert.equal(briefDescription('没有标点的短句'), '没有标点的短句')
  assert.equal(briefDescription(''), '')
  assert.equal(briefDescription(null), '')
  const long = '头' + '很长'.repeat(60)
  assert.ok(briefDescription(long).length <= 81, '超长要截断')
  assert.match(briefDescription(long), /…$/)
})

t('取消勾选给出即时影响，勾选为空另有明示', () => {
  const w = removalWarnings(['read_file', 'write_file', 'list_dir'], ['read_file', 'list_dir'])
  assert.equal(w.length, 1)
  assert.match(w[0], /write_file/)
  assert.match(w[0], /不能新建或覆盖文件/)
  const empty = removalWarnings(['read_file'], [])
  assert.ok(empty.includes(EMPTY_SELECTION_HINT), '勾选为空必须说明只剩协议工具')
  assert.deepEqual(removalWarnings(['read_file'], ['read_file']), [], '没有取消就不制造噪音')
  assert.match(removalWarnings(['brand_new_tool'], [])[0], /brand_new_tool/, '没登记过的名字也要有兜底文案')
})

t('policy_source 缺失时不出「可用」标记（缺失 ≠ 全部可用）', () => {
  // 不带 cwd 的 GET /api/tools 里既没有 enabled 也没有 policy_source。
  // 若把「没有标注」渲染成「可用」，用户会以为默认开了全部工具，而实际默认只有三个。
  assert.equal(toolGateMark({ name: 'read_file', enabled: false }, null), null)
  assert.equal(toolGateMark({ name: 'read_file' }, undefined), null)
  assert.equal(toolGateMark({ name: 'read_file', enabled: true, gated: true }, ''), null)
  // 不受开关管辖的条目（协议工具 / 外部工具）不标注，即使带了 enabled
  assert.equal(toolGateMark({ name: 'update_plan', gated: false, enabled: true }, 'project'), null)
  assert.equal(toolGateMark({ name: 'run_command', gated: true, enabled: false }, 'project'), 'off')
  assert.equal(toolGateMark({ name: 'run_command', gated: true, enabled: true }, 'default'), 'on')
  assert.equal(gateMarkText(null), '')
  assert.equal(gateMarkText('off'), '未启用')
  assert.equal(gateMarkText('on'), '可用')
})

t('工具面板三态必须分开：没有会话 ≠ 工作区不存在（下一步动作不同）', () => {
  assert.equal(toolPanelState(true, false), 'ok')
  assert.equal(toolPanelState(true, true), 'missing')
  assert.equal(toolPanelState(false, false), 'no-session')
  // 没有会话时即便「目录不存在」为真也不该报失踪：那时根本没有目标工作区，
  // 把「还没开任务」说成「目录没了」会把人赶去磁盘上查一个根本没在用的路径。
  assert.equal(toolPanelState(false, true), 'no-session')
})

t('工作区失踪文案：交代事实 + 只读后果 + 人的下一步', () => {
  const note = wsMissingNote('D:/ws/demo')
  assert.match(note, /工作区目录不存在/)
  assert.match(note, /D:\/ws\/demo/, '要点名是哪个目录')
  assert.match(note, /只读/, '要说清该会话已只读')
  assert.match(note, /不能写文件/, '要说清具体失去了什么能力')
  assert.match(note, /重新选择工作区|恢复该目录/, '要给出人的下一步')
  // 路径为空时不得产出「目录不存在：」这种半截句子
  assert.match(wsMissingNote(''), /（路径为空）/)
  assert.match(wsMissingNote(undefined), /（路径为空）/)
})

// ---------------- MCP 轴 ----------------

t('MCP 全名解析与后端 split_full_name 同口径：server 取首个 __ 之前', () => {
  assert.equal(mcpServerOf('mcp__github__list_issues'), 'github')
  assert.equal(mcpToolOf('mcp__github__list_issues'), 'list_issues')
  // server 名自身可含单破折号与点（实测 ida-pro-mcp）
  assert.equal(mcpServerOf('mcp__ida-pro-mcp__decompile'), 'ida-pro-mcp')
  // 工具名可含 __（按首个分隔符切分，其余归工具）
  assert.equal(mcpServerOf('mcp__a__b__c'), 'a')
  assert.equal(mcpToolOf('mcp__a__b__c'), 'b__c')
  // 非 MCP 名 / 缺段 → 空串（不得瞎猜，否则会进错分组）
  for (const bad of ['ex__plugin__t', 'read_file', 'mcp__a', 'mcp____b', 'mcp__', '', null, undefined]) {
    assert.equal(mcpServerOf(bad), '', `不应解析出 server: ${JSON.stringify(bad)}`)
  }
})

t('MCP 区块：按 server 分组、组内排序、勾选态来自草稿', () => {
  const policy = {
    mcp_static: true,
    mcp_available: [
      { name: 'mcp__web__search', description: '搜索' },
      { name: 'mcp__github__list_issues', description: '列 issue' },
      { name: 'mcp__github__create_issue', description: '建 issue' },
    ],
    mcp_enabled: ['mcp__github__list_issues'],
  }
  const m = mcpSectionModel(policy, ['mcp__github__list_issues', 'mcp__github__create_issue'])
  assert.deepEqual(m.groups.map((g) => g.server), ['github', 'web'])
  assert.deepEqual(m.groups[0].items.map((i) => i.tool), ['create_issue', 'list_issues'])
  assert.equal(m.groups[0].items.find((i) => i.tool === 'create_issue').enabled, true, '草稿说了算')
  assert.equal(m.groups[1].items[0].enabled, false)
  assert.equal(m.availableCount, 3)
  assert.equal(m.checkedCount, 2)
  // 不传草稿 → 回落到已保存清单（组件首帧/只读场景）
  const base = mcpSectionModel(policy)
  assert.equal(base.checkedCount, 1)
  // **开关位置也必须跟草稿走**：只传清单时，用户关掉开关后勾选框会置灰（说明此刻不生效），
  // 而说明文字仍写着「静态白名单已开启」——那种自相矛盾的一屏真实出现过。
  assert.equal(mcpSectionModel(policy, [], false).staticOn, false)
  assert.match(mcpSectionModel(policy, [], false).summary, /静态白名单已关闭/)
  assert.equal(mcpSectionModel(policy, [], true).staticOn, true)
  // 传 undefined 才是「用基线值」
  assert.equal(mcpSectionModel(policy, []).staticOn, true)
})

t('已配置但当前不可用的名字必须出现在 unavailable（否则保存会静默抹掉它们）', () => {
  const policy = {
    mcp_static: true,
    mcp_available: [{ name: 'mcp__github__list_issues' }],
    // 断连 server 的工具只在已保存清单里
    mcp_enabled: ['mcp__github__list_issues', 'mcp__browser__navigate', 'mcp__gone__x'],
  }
  const m = mcpSectionModel(policy)
  assert.deepEqual(m.unavailable.map((u) => u.name), ['mcp__browser__navigate', 'mcp__gone__x'])
  assert.equal(m.unavailable[0].server, 'browser', '要解析出 server 便于人辨认')
  assert.equal(m.checkedCount, 3, '不可用的也要计入已启用数（数字必须与落盘清单一致）')
  const note = mcpUnavailableNote(m.unavailable)
  assert.match(note, /2 个/)
  assert.match(note, /browser|gone/, '要点名是哪些 server')
  assert.match(note, /保存不会丢掉/, '要打消「保存会丢」的顾虑')
  // 面板是纯文本渲染：Markdown 记号会原样画给用户看。
  // 反引号用 String.fromCharCode 构造——**源码里不得出现孤立的反引号**：
  // `check-imports.mjs` 的 stripNoise 按正则配对剥模板串，源码里一个散落的反引号
  // 会让它把后面一大段代码误当成模板串内容（于是字符串没被剥掉、报出假 MISSING）。
  const BACKTICK = String.fromCharCode(96)
  assert.ok(!note.includes('**'), '不得出现粗体记号')
  assert.ok(!note.includes(BACKTICK), '不得出现反引号')
  // 用户点 × 移除后，它必须从 unavailable 里消失
  const after = mcpSectionModel(policy, ['mcp__github__list_issues', 'mcp__gone__x'])
  assert.deepEqual(after.unavailable.map((u) => u.name), ['mcp__gone__x'])
})

t('MCP payload：开关原样送出、清单去重排序；缺字段按「不收窄」处理（与后端默认同口径）', () => {
  assert.deepEqual(mcpPayload(['b', 'a', 'a', '  c  '], true), {
    mcp_static: true,
    mcp_tools: ['a', 'b', 'c'],
  })
  assert.deepEqual(mcpPayload([], false), { mcp_static: false, mcp_tools: [] })
  // `mcp_static` 缺失（老响应/字段未定义）= 后端默认值（不收窄）：
  // 缺失时按「静态」处理会造成自相矛盾的一屏（界面显示全禁，模型实际全可用）。
  assert.equal(mcpSectionModel({ mcp_enabled: [] }).staticOn, false)
  assert.equal(mcpSectionModel({ mcp_static: true, mcp_enabled: [] }).staticOn, true)
  assert.equal(mcpSectionModel({ mcp_static: false, mcp_enabled: [] }).staticOn, false)
})

t('未保存改动判定：开关位置与清单任一变化都要算', () => {
  const policy = { mcp_static: true, mcp_enabled: ['mcp__a__b'] }
  assert.equal(mcpHasChanges(policy, true, ['mcp__a__b']), false)
  assert.equal(mcpHasChanges(policy, true, []), true, '清空清单是改动')
  assert.equal(mcpHasChanges(policy, true, ['mcp__a__b', 'mcp__c__d']), true)
  assert.equal(mcpHasChanges(policy, false, ['mcp__a__b']), true, '关掉静态是改动')
  assert.equal(mcpHasChanges({ mcp_static: false, mcp_enabled: [] }, false, []), false)
})

t('per-server 全选/清空只动该 server 的项，其它保持原样', () => {
  const cur = ['mcp__github__a', 'mcp__web__x']
  assert.deepEqual(
    toggleServerChecked(cur, ['mcp__github__a', 'mcp__github__b'], true),
    ['mcp__github__a', 'mcp__github__b', 'mcp__web__x'],
  )
  assert.deepEqual(toggleServerChecked(cur, ['mcp__github__a'], false), ['mcp__web__x'])
  assert.deepEqual(toggleServerChecked(cur, [], true), cur, '空名单不得改动任何东西')
})

t('状态说明必须如实覆盖三种形态（静态空清单不能说得像「一切正常」）', () => {
  const empty = mcpSummaryText(true, 0, 4, 0)
  assert.match(empty, /未启用任何 MCP 工具/)
  assert.match(empty, /看不到、也调不动/, '要说清后果')
  const some = mcpSummaryText(true, 2, 4, 1)
  assert.match(some, /启用 2 个/)
  assert.match(some, /1 个当前不可用/)
  const off = mcpSummaryText(false, 0, 4, 0)
  assert.match(off, /所有已连接的 MCP 工具都可用/)
  assert.match(off, /勾选会被忽略/, '关掉白名单时要说清勾选此刻不生效')
  assert.match(off, /保留在配置文件里/, '同时说明为什么不清空它')
  // 面板是纯文本渲染：Markdown 记号会原样画出来，不得出现在这些文案里。
  const BACKTICK = String.fromCharCode(96)
  for (const s of [empty, some, off]) {
    assert.ok(!s.includes('**'), `说明不得含粗体记号: ${s}`)
    assert.ok(!s.includes(BACKTICK), `说明不得含反引号: ${s}`)
  }
})

t('错误文案优先取后端的 error 字段（与 respond.rs 的 bad_request 同字段）', () => {
  assert.equal(errorMessage(new Error('工作目录不存在: D:\\x')), '工作目录不存在: D:\\x')
  assert.equal(errorMessage({ error: '未知工具名 no_such_tool' }), '未知工具名 no_such_tool')
  assert.equal(errorMessage({}, '保存失败'), '保存失败')
  assert.equal(errorMessage(null, '加载失败'), '加载失败')
})

t('未标注时不得画绿点（绿点=可用，而未标注时没人比对过开关）', () => {
  assert.equal(gateDotClass('on'), 'dot ok')
  assert.equal(gateDotClass('off'), 'dot off')
  assert.equal(gateDotClass(null), 'dot', '未标注只能是中性点')
  assert.ok(!gateDotClass(null).includes('ok'), '未标注不得带 ok 类')
  // 与 toolGateMark 串起来：policy_source 缺失 → mark=null → 中性点
  assert.equal(gateDotClass(toolGateMark({ name: 'run_command', gated: true, enabled: false }, null)), 'dot')
  assert.equal(gateDotClass(toolGateMark({ name: 'run_command', gated: true, enabled: false }, 'project')), 'dot off')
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
