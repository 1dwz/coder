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
const TOOL_POLICY = new URL('./toolPolicy.js', import.meta.url)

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

t('工作区目录丢失时不得留下可拨的「只读」开关（后端此时无条件只读）', () => {
  const src = readFileSync(APP, 'utf8')
  assert.match(src, /wsMissing = /, '工作区丢失的判定必须来自会话列表的 cwd_exists')
  assert.match(src, /cwd_exists === false/, '判据是后端给的 cwd_exists')
  // 只读胶囊已删除：后端此时会无条件把任务判成只读（`RunMode::effective`），
  // 但那个状态**不是用户可选项**（`plan` 已转为内部模式，不在选择器里）。
  // 界面只负责如实告知（`ws-missing-flag`），不再提供一个按不动的开关。
  assert.ok(
    !/planMode|aria-pressed=\{planMode/.test(src),
    '只读快捷开关已删除（plan 是内部模式，不由用户选）；若它回来了，必须同时解释它为何在强制只读时不会骗人',
  )
  assert.match(src, /ws-missing-flag/, '丢失工作区必须有常驻告警条（不能只靠一个按不动的开关）')
  // 模式选择器的禁用只由「会话已锁定」驱动（身份文件不再禁用模式）。
  assert.match(src, /disabled=\{!modeState\.selectable\}/, '锁定后选择器必须禁用')
  assert.match(src, /modeState\.selectable/, '会话锁定模式的判据必须参与禁用')
})

t('保存必须同时提交 MCP 轴（漏传等于让后端按默认处理 = 静默清空勾选）', () => {
  const src = readFileSync(APP, 'utf8')
  // 断言的是「保存调用把 MCP 草稿一起送出去了」，**不写函数名**（模块导出名一旦出现在源码里，
  // `check-imports.mjs` 会把它当成「用了却没导入」——包括正则字面量里的那次出现）。
  assert.match(src, /\(mcpChecked, mcpStatic\)/, '保存必须带上 MCP 草稿')
  assert.match(
    src,
    /setMcpChecked\([^)]*mcp_enabled/,
    'MCP 草稿要来自「已保存清单」（含当前不可用的名字），否则 server 断连时保存会抹掉勾选',
  )
})

t('MCP 区块的勾选框在静态关闭时必须禁用（此时勾选不生效，可点等于骗人）', () => {
  const src = readFileSync(APP, 'utf8')
  assert.match(src, /disabled=\{toolBusy \|\| !mcpStatic\}/, '静态关闭时勾选/按钮必须禁用')
  assert.match(src, /mcp-policy-summary/, '要有状态说明（当前启用数 / 不可用数）')
  assert.match(src, /mcp-policy-warn/, '「已配置但当前不可用」要有独立提示区')
  assert.match(src, /mcp-policy-missing-item/, '每个不可用的名字都要能单独移除')
  // 展示模型必须同时拿到两个草稿：只传清单时，关掉开关会出现「勾选框已置灰、说明仍写
  // 『静态白名单已开启』」的自相矛盾一屏（真实出现过）。
  assert.match(
    src,
    /\(toolPolicy, mcpChecked, mcpStatic\)/,
    '开关位置也要进展示模型（否则说明文字与勾选框状态会打架）',
  )
})

t('MCP 状态说明不得把「关掉白名单」说成安全（那是放开全部 MCP 能力）', () => {
  const src = readFileSync(TOOL_POLICY, 'utf8')
  assert.match(src, /所有已连接的 MCP 工具都可用/, '要如实说清关掉之后的后果')
  assert.match(src, /未启用任何 MCP 工具/, '默认空清单要说清后果')
  assert.match(src, /看不到、也调不动/, '要说清默认态的后果，而不是只说「未勾选」')
  assert.doesNotMatch(src, /默认可用所有/, '不得用「默认可用」这种含糊说法描述默认态')
})

t('「已配置但当前不可用」的提示必须说清保存不会丢（否则用户不敢保存）', () => {
  const src = readFileSync(TOOL_POLICY, 'utf8')
  assert.match(src, /保存不会丢掉/, '要明确打消「保存会丢」的顾虑')
  assert.match(src, /仍会保留在白名单里/, '要说明它只是当前不可用')
  // 这些说明以**纯文本**渲染在 <p> 里，Markdown 记号会被原样画给用户看（真实踩过一次）
  assert.doesNotMatch(src, /保存\*\*不会\*\*/, '不得把粗体记号写进面向用户的文案')
})

t('前端 MCP 全名解析必须与后端同口径（首个 __ 切分）', () => {
  const src = readFileSync(TOOL_POLICY, 'utf8')
  assert.match(src, /indexOf\('__'\)/, '按首个分隔符切分')
  assert.match(src, /mcp__/, '要认 MCP 前缀')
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
