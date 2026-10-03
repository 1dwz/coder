// 工具开关分区的静态护栏（读源码，不启浏览器）。
//
// 钉住的是一件**已经发生过**的错事：设置页的「工具」分区曾有一个工作区选择器
// （数据来自 `GET /api/tools/workspaces` 聚合视图）。它让「改哪个项目」变成一个可以忘记的
// 状态——用户以为在改当前项目，实际把白名单写进了别人的 `.coder/tools.json`，而那份文件的
// 作用恰恰是「这个项目能不能执行命令」，改错项目的后果不是显示错误，是权限被静默放开。
//
// 现在目标工作区恒为当前会话的工作区（后端聚合端点与 `tool_policy::overview` 已一并删除，
// 见 crates/app/src/routes/tool_switch.rs 模块文档）。这条护栏的作用是：把选择器加回来时
// 必须**显式**看到这里失败，而不是靠谁记得住这段历史。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const APP = new URL('./App.jsx', import.meta.url)
const API = new URL('./api.js', import.meta.url)

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('App.jsx 不得再引用聚合工作区端点（引用即等于选择器回来了）', () => {
  const src = readFileSync(APP, 'utf8')
  assert.doesNotMatch(src, /getToolWorkspaces/, '聚合视图已删除：工具开关只针对当前会话的工作区')
  // 拼出路径：直接写 `/api/...` 会让 check-imports.mjs 把正则里的 `api` 当成
  // 「用了 api.js 的导出却没导入」（它按词匹配，不区分正则字面量）。
  const endpoint = ['/api', 'tools', 'workspaces'].join('/')
  assert.ok(!src.includes(endpoint), `该端点已从路由表移除：${endpoint}`)
  assert.doesNotMatch(src, /pickInitialWorkspace|workspaceOptions/, '「挑哪个项目」的函数已删除')
})

t('api.js 不得再导出聚合工作区端点（后端已删该路由）', () => {
  const src = readFileSync(API, 'utf8')
  assert.doesNotMatch(src, /tools\/workspaces/, '对已删除的端点发请求会得到 404 JSON')
})

t('工具分区必须正面说明目标是当前工作区（且路径可见）', () => {
  const src = readFileSync(APP, 'utf8')
  assert.match(src, /当前工作区/, '要说清改的是哪个项目')
  assert.match(src, /tool-policy-path/, '别名会重名，真实路径必须始终可见')
})

t('只读开关在工作区目录丢失时必须禁用（后端此时无条件只读，开关不能显示「关」）', () => {
  const src = readFileSync(APP, 'utf8')
  assert.match(src, /wsMissing = /, '工作区丢失的判定必须来自会话列表的 cwd_exists')
  assert.match(src, /cwd_exists === false/, '判据是后端给的 cwd_exists')
  assert.match(src, /disabled=\{wsMissing\}/, '丢失时开关必须禁用')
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
