// toolDiff.js 的单测（无框架，node 直接跑）：
//   node frontend/src/toolDiff.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import { parseChangeSets, summarize, splitLines, diffLines, compactDiff, langOf } from './toolDiff.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('splitLines：统一 CRLF/CR，空串为空数组', () => {
  assert.deepEqual(splitLines('a\r\nb\rc\n'), ['a', 'b', 'c', ''])
  assert.deepEqual(splitLines(''), [])
  assert.deepEqual(splitLines(null), [])
})

t('langOf：按扩展名推断，大小写不敏感，含 Windows 反斜杠', () => {
  assert.equal(langOf('a/b/main.rs'), 'rust')
  assert.equal(langOf('D:\\ws\\App.JSX'), 'jsx')
  assert.equal(langOf('styles.css'), 'css')
  assert.equal(langOf('noext'), '')
  assert.equal(langOf('.gitignore'), '')
})

t('diffLines：单行替换 → 一删一增', () => {
  const d = diffLines('hello world', 'hello there')
  assert.deepEqual(d, [
    { type: 'del', text: 'hello world' },
    { type: 'add', text: 'hello there' },
  ])
})

t('diffLines：公共前缀保留为 ctx', () => {
  const d = diffLines('a\nb\nc', 'a\nX\nc')
  assert.deepEqual(d, [
    { type: 'ctx', text: 'a' },
    { type: 'del', text: 'b' },
    { type: 'add', text: 'X' },
    { type: 'ctx', text: 'c' },
  ])
})

t('diffLines：纯新增（old 为空）', () => {
  const d = diffLines('', 'new line')
  assert.deepEqual(d, [{ type: 'add', text: 'new line' }])
})

t('diffLines：纯删除（new 为空）', () => {
  const d = diffLines('gone', '')
  assert.deepEqual(d, [{ type: 'del', text: 'gone' }])
})

t('compactDiff：远离变化的上下文被折叠为 gap', () => {
  const lines = []
  for (let i = 0; i < 20; i++) lines.push({ type: 'ctx', text: `l${i}` })
  lines[10] = { type: 'add', text: 'NEW' }
  const c = compactDiff(lines, 1)
  assert.ok(c.some((x) => x.type === 'gap'), '应有 gap')
  assert.ok(c.some((x) => x.type === 'add' && x.text === 'NEW'), '变化行应保留')
  // 变化行位于第 10 行：其前留 l9、其后留 l11，共保留 3 行；
  // 剩余 17 行分为「变化前」与「变化后」两段 gap（不会合并成一段）。
  const gaps = c.filter((x) => x.type === 'gap')
  assert.equal(gaps.reduce((s, g) => s + g.count, 0), 20 - 3, '折叠总行数应为 17')
  assert.equal(gaps.length, 2, '变化前/后各一段 gap')
  // 保留的上下文行确实是紧邻变化的那两行
  assert.ok(c.some((x) => x.type === 'ctx' && x.text === 'l9'))
  assert.ok(c.some((x) => x.type === 'ctx' && x.text === 'l11'))
})

t('parseChangeSets：write_file 取 path+content 并推断语言', () => {
  const sets = parseChangeSets('write_file', { path: 'src/a.rs', content: 'fn main() {}' })
  assert.equal(sets.length, 1)
  assert.equal(sets[0].kind, 'write')
  assert.equal(sets[0].path, 'src/a.rs')
  assert.equal(sets[0].lang, 'rust')
  assert.equal(sets[0].content, 'fn main() {}')
})

t('parseChangeSets：edit_file 旧式 old_string/new_string', () => {
  const sets = parseChangeSets('edit_file', { path: 'a.txt', old_string: 'x', new_string: 'y' })
  assert.equal(sets.length, 1)
  assert.equal(sets[0].kind, 'edit')
  assert.deepEqual(sets[0].changes, [{ old: 'x', new: 'y' }])
})

t('parseChangeSets：edit_file 批量 edits[]', () => {
  const sets = parseChangeSets('edit_file', {
    path: 'a.txt',
    edits: [
      { oldText: 'x', newText: 'a', occurrence: 2 },
      { oldText: 'y', newText: 'b' },
    ],
  })
  assert.deepEqual(sets[0].changes, [
    { old: 'x', new: 'a' },
    { old: 'y', new: 'b' },
  ])
})

t('parseChangeSets：edit_file 多文件 files[]', () => {
  const sets = parseChangeSets('edit_file', {
    files: [
      { path: 'a.rs', edits: [{ oldText: 'x', newText: 'y' }] },
      { path: 'b.js', edits: [{ oldText: 'p', newText: 'q' }] },
    ],
  })
  assert.equal(sets.length, 2)
  assert.equal(sets[0].path, 'a.rs')
  assert.equal(sets[1].lang, 'js')
})

t('parseChangeSets：无关工具返回空', () => {
  assert.deepEqual(parseChangeSets('run_command', { command: 'ls' }), [])
  assert.deepEqual(parseChangeSets('write_file', {}), [])
})

t('summarize：汇总新增/删除行数与文件数', () => {
  const sets = parseChangeSets('edit_file', {
    path: 'a.txt',
    edits: [{ oldText: 'a\nb', newText: 'a\nc' }],
  })
  const s = summarize(sets)
  assert.equal(s.files, 1)
  assert.equal(s.added, 1) // c
  assert.equal(s.removed, 1) // b
})

t('summarize：write_file 记为新增行', () => {
  const sets = parseChangeSets('write_file', { path: 'a.txt', content: 'x\ny\n' })
  const s = summarize(sets)
  assert.equal(s.added, 3) // x, y, 末尾空行
  assert.equal(s.removed, 0)
})

t('summarize：空输入安全', () => {
  assert.deepEqual(summarize([]), { added: 0, removed: 0, files: 0 })
  assert.deepEqual(summarize(undefined), { added: 0, removed: 0, files: 0 })
})

t('diffLines：超长输入退化为整体删增（不退化性能）', () => {
  const big = Array.from({ length: 900 }, (_, i) => `l${i}`).join('\n')
  const d = diffLines(big, big + '\nextra')
  assert.equal(d.filter((x) => x.type === 'del').length, 900)
  assert.equal(d.filter((x) => x.type === 'add').length, 901)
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
