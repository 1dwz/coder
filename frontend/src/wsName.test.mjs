// wsName.mjs 的单测（无框架，node 直接跑）：
//   node frontend/src/wsName.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { basename, disambiguateNames, makeDisplayName, samePath } from './wsName.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

t('目录名：取最后一段，兼容斜杠与尾斜杠', () => {
  assert.equal(basename('D:\\MyFiles\\workspace\\rust\\coder'), 'coder')
  assert.equal(basename('D:/MyFiles/workspace/go/coder/'), 'coder')
  assert.equal(basename('D:\\'), 'D:')
})

t('无同名：保持简洁目录名', () => {
  const m = disambiguateNames(['D:\\a\\alpha', 'D:\\b\\beta'])
  assert.equal(m.get('D:\\a\\alpha'), 'alpha')
  assert.equal(m.get('D:\\b\\beta'), 'beta')
})

t('同名：自动补父目录到可区分', () => {
  const m = disambiguateNames(['D:\\MyFiles\\workspace\\rust\\coder', 'D:\\MyFiles\\workspace\\go\\coder'])
  assert.equal(m.get('D:\\MyFiles\\workspace\\rust\\coder'), 'rust / coder')
  assert.equal(m.get('D:\\MyFiles\\workspace\\go\\coder'), 'go / coder')
})

t('三层同名：继续上溯直到唯一', () => {
  const m = disambiguateNames(['D:\\a\\src\\coder', 'D:\\b\\src\\coder'])
  assert.equal(m.get('D:\\a\\src\\coder'), 'a / src / coder')
  assert.equal(m.get('D:\\b\\src\\coder'), 'b / src / coder')
})

t('三个同名：只补到彼此可区分的最小深度', () => {
  const m = disambiguateNames(['D:\\w\\rust\\coder', 'D:\\w\\go\\coder', 'D:\\w\\java\\coder'])
  assert.equal(m.get('D:\\w\\rust\\coder'), 'rust / coder')
  assert.equal(m.get('D:\\w\\go\\coder'), 'go / coder')
  assert.equal(m.get('D:\\w\\java\\coder'), 'java / coder')
})

t('全局段完全相同：退化为完整路径（仍可区分）', () => {
  // 两个不同盘符下相同后缀 —— 补到最后仍需靠盘符区分
  const a = 'D:\\x\\coder'
  const b = 'E:\\x\\coder'
  const m = disambiguateNames([a, b])
  // 段序列都是 [D:, x, coder] vs [E:, x, coder]，补到第 3 级（含盘符）才唯一
  assert.notEqual(m.get(a), m.get(b))
  assert.ok(m.get(a).includes('coder') && m.get(b).includes('coder'))
})

t('大小写不敏感：视为同名并消歧', () => {
  const m = disambiguateNames(['D:\\A\\Coder', 'D:\\B\\coder'])
  assert.notEqual(m.get('D:\\A\\Coder'), m.get('D:\\B\\coder'))
})

t('别名优先：已别名的工作区不参与消歧，也不被补前缀', () => {
  const names = [{ cwd: 'D:\\MyFiles\\workspace\\go\\coder', name: 'Go 后端' }]
  const m = disambiguateNames(
    ['D:\\MyFiles\\workspace\\rust\\coder', 'D:\\MyFiles\\workspace\\go\\coder', 'D:\\MyFiles\\workspace\\py\\coder'],
    new Set(['D:\\MyFiles\\workspace\\go\\coder']),
  )
  // go 被排除后，rust 与 py 仍需彼此区分
  assert.equal(m.get('D:\\MyFiles\\workspace\\rust\\coder'), 'rust / coder')
  assert.equal(m.get('D:\\MyFiles\\workspace\\py\\coder'), 'py / coder')
  const label = makeDisplayName(names, (cwd) => {
    for (const [k, v] of m) if (samePath(k, cwd)) return v
    return null
  })
  assert.equal(label('D:\\MyFiles\\workspace\\go\\coder'), 'Go 后端')
  assert.equal(label('D:\\MyFiles\\workspace\\rust\\coder'), 'rust / coder')
})

t('别名清除后回落消歧名', () => {
  const label = makeDisplayName([], () => 'rust / coder')
  assert.equal(label('D:\\MyFiles\\workspace\\rust\\coder'), 'rust / coder')
})

t('生产代码真的在用 makeDisplayName（不得在 App.jsx 里再手写一份）', () => {
  // 这条守的是「共享实现存在、测试也测了，但**没人调用它**」这种形态——
  // 2026-10-17 实测到：`makeDisplayName` 有两条用例，而 App.jsx 里另写了一份等价逻辑
  // （`hit?.name || wsLabelOf(cwd) || wsBasename(cwd)`）。判据是「函数对了」不成立的场景，
  // 所以必须另外钉住「调用点真的走它」。
  //
  // ⚠ 三条断言的强度都是实测校准过的（初版第 ③ 条用 `if (false) makeDisplayName(...)`
  //    仍照绿——裸文本匹配证明不了它在调用路径上）：
  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  // ① 必须 import
  assert.match(app, /import \{[^}]*\bmakeDisplayName\b[^}]*\} from '\.\/wsName\.js'/,
    'App.jsx 必须 import 共享实现')
  // ② 必须在 `wsDisplayName` 函数体内**无条件**调用它（前面不得有 if(false)/死分支）
  const fn = /function wsDisplayName\(cwd\) \{([\s\S]{0,400}?)\n  \}/.exec(app)
  assert.ok(fn, '解析不到 wsDisplayName 的函数体 —— 改名后先修这条守卫')
  assert.match(fn[1], /makeDisplayName\(wsNames, wsLabelOf\)/,
    'wsDisplayName 必须真的调用 makeDisplayName（不是只在别处提一句）')
  assert.doesNotMatch(fn[1], /if\s*\(\s*(false|0)\s*\)/,
    '不得用死分支假装调用（`if (false) makeDisplayName(...)` 骗不过真实渲染）')
  // ③ 手写副本不得复活：`wsDisplayName` 体内不得再出现「别名 → 消歧 → 目录名」整条链。
  //    注意 `beginRenameWs` 里的 `…?.name || wsBasename(cwd)` 是**另一件事**
  //    （重命名输入框的预填值，改之前给个初值），不是显示名判据，不能一并禁掉。
  assert.doesNotMatch(fn[1], /wsBasename\(cwd\)/,
    'wsDisplayName 不得再手写「别名 → 消歧 → 目录名」这条回落链（它只该住在 makeDisplayName 里）')
})

t('samePath：正反斜杠 / 大小写 / 尾斜杠 均视为同一工作区', () => {
  // 回归：DB 里同一工作区可能同时存 `D:\a\b` 与 `D:/a/b`（不同入口写入），
  // 若不统一正反斜杠，该工作区会被拆成「置顶组 + 工作区组」两组，侧栏出现重复分组。
  assert.equal(samePath('D:\\MyFiles\\workspace\\rust\\coder', 'D:/MyFiles/workspace/rust/coder'), true)
  assert.equal(samePath('D:\\MyFiles\\workspace\\rust\\coder', 'D:/MyFiles/workspace/rust/coder/'), true)
  assert.equal(samePath('D:\\A\\B', 'd:\\a\\b'), true)
  assert.equal(samePath('D:/A/B', 'd:\\a\\b'), true)
  // 不同路径不得误判为同一处
  assert.equal(samePath('D:\\a\\b', 'D:\\a\\bc'), false)
  // 空值不得互相判等（否则会凭空合并出不存在的工作区）
  assert.equal(samePath('', ''), false)
  assert.equal(samePath('', 'D:\\a'), false)
})

t('空输入安全', () => {
  assert.equal(disambiguateNames([]).size, 0)
  assert.equal(disambiguateNames(undefined).size, 0)
  assert.equal(basename(''), '')
})

await runCases(cases)
