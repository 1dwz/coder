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
  pickInitialWorkspace,
  workspaceOptions,
  errorMessage,
} from './toolPolicy.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const cat = (name, group) => ({ name, group, description: `${name} 的第一句。后面是给模型看的长文，界面不该铺开。`, enabled: false, in_default: false })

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
  ]
  const groups = groupCatalog(shuffled)
  assert.deepEqual(groups.map((g) => g.group), GROUP_ORDER, '分组顺序固定')
  assert.deepEqual(groups[0].items.map((i) => i.name), ['edit_file', 'list_dir', 'write_file'])
  assert.deepEqual(groups[1].items.map((i) => i.name), ['run_command', 'wait_task'])
  assert.deepEqual(groups[2].items.map((i) => i.name), ['spawn_subagent', 'use_skill'])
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

t('默认选中当前会话的 cwd，没有会话时用聚合列表首行', () => {
  const rows = [{ cwd: 'D:\\a' }, { cwd: 'D:\\b' }]
  assert.equal(pickInitialWorkspace(rows, 'D:\\b'), 'D:\\b')
  assert.equal(pickInitialWorkspace(rows, ''), 'D:\\a')
  assert.equal(pickInitialWorkspace([], ''), '')
  assert.equal(pickInitialWorkspace(null, undefined), '')
})

t('当前工作区不在聚合列表里时必须补一行（否则改的是别的项目）', () => {
  const rows = [{ cwd: 'D:\\a', name: '甲' }]
  const withCur = workspaceOptions(rows, 'D:\\new', '新项目')
  assert.equal(withCur.length, 2)
  assert.equal(withCur[0].cwd, 'D:\\new')
  assert.equal(withCur[0].fallback, true, '兜底行要可辨认：它的 enabled 是未知而非为空集')
  // 已在列表里（含斜杠/大小写差异）不重复补行
  assert.equal(workspaceOptions([{ cwd: 'D:\\a\\b' }], 'D:/a/b/').length, 1)
  assert.equal(workspaceOptions(rows, '').length, 1)
})

t('错误文案优先取后端的 error 字段（与 respond.rs 的 bad_request 同字段）', () => {
  assert.equal(errorMessage(new Error('工作目录不存在: D:\\x')), '工作目录不存在: D:\\x')
  assert.equal(errorMessage({ error: '未知工具名 no_such_tool' }), '未知工具名 no_such_tool')
  assert.equal(errorMessage({}, '保存失败'), '保存失败')
  assert.equal(errorMessage(null, '加载失败'), '加载失败')
})

t('未标注时不得画绿点（绿点=可用，而默认白名单只有三个工具）', () => {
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
