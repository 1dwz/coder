// toolsCatalog.js 的单测（无框架，node 直接跑）：
//   node frontend/src/toolPolicy.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import {
  GROUP_ORDER,
  FALLBACK_GROUP,
  normalizeNames,
  groupCatalog,
  briefDescription,
  splitTools,
  errorMessage,
} from './toolsCatalog.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const cat = (name, group) => ({ name, group, description: `${name} 的第一句。后面是给模型看的长文，界面不该铺开。` })

t('从 catalog 分组：分组顺序固定、组内按名字排序、乱序输入稳定', () => {
  const shuffled = [
    cat('spawn_subagent', '扩展能力'),
    cat('run_command', '命令'),
    cat('write_file', '文件'),
    cat('list_dir', '文件'),
    cat('edit_file', '文件'),
    cat('wait_task', '命令'),
    cat('use_skill', '扩展能力'),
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

t('名字数组归一：去空白、丢空项、去重、排序', () => {
  assert.deepEqual(normalizeNames(['write_file', 'read_file', 'read_file', '  list_dir  ', '']),
    ['list_dir', 'read_file', 'write_file'])
  assert.deepEqual(normalizeNames(['b', 'a']), ['a', 'b'])
  assert.deepEqual(normalizeNames(null), [])
  assert.deepEqual(normalizeNames(undefined), [])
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

t('工具清单按来源拆分：内置 / MCP / 插件 三类互不重叠，空输入兜底返回空数组', () => {
  const all = [
    { name: 'read_file', mcp: false, plugin: false },
    { name: 'mcp__github__list_issues', mcp: true, plugin: false },
    { name: 'ex__myplugin__doit', mcp: false, plugin: true },
  ]
  const { builtin, mcp, plugin } = splitTools(all)
  assert.equal(builtin.length, 1)
  assert.equal(mcp.length, 1)
  assert.equal(plugin.length, 1)
  assert.equal(builtin[0].name, 'read_file')
  assert.equal(mcp[0].name, 'mcp__github__list_issues')
  assert.equal(plugin[0].name, 'ex__myplugin__doit')
  // 非对象条目直接丢弃，不会抛错
  const bad = splitTools([null, undefined, 123, 'string', {}])
  assert.equal(bad.builtin.length, 1, '空对象被保留')
  assert.equal(bad.mcp.length, 0)
  assert.equal(bad.plugin.length, 0)
  // 空输入兜底
  const empty = splitTools([])
  assert.deepEqual(empty.builtin, [])
  assert.deepEqual(empty.mcp, [])
  assert.deepEqual(empty.plugin, [])
})

t('错误文案优先取后端的 error 字段（与 respond.rs 的 bad_request 同字段）', () => {
  assert.equal(errorMessage(new Error('工作目录不存在: D:\\x')), '工作目录不存在: D:\\x')
  assert.equal(errorMessage({ error: '未知工具名 no_such_tool' }), '未知工具名 no_such_tool')
  assert.equal(errorMessage({}, '保存失败'), '保存失败')
  assert.equal(errorMessage(null, '加载失败'), '加载失败')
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
