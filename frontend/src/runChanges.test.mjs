// `runChanges.js` 的行为契约（无框架，node 直接跑）：
//   node frontend/src/runChanges.test.mjs
//
// 为什么值得单独测：撤销是**覆盖磁盘**的动作，界面上「会波及哪些文件」这句话必须
// 出自后端登记行。这里出错有两种后果，且都不抛异常——
//   1) 把 `skipped_large` / `failed` 也算进「可撤销」→ 用户以为能恢复，实际什么都没发生；
//   2) 文件名从混合分隔符的路径里切错（Windows 会话 cwd 常见 `D:/x\\y`）→ 清单上一片空白。
import assert from 'node:assert/strict'
import { summarizeChanges } from './runChanges.js'
import { getRunChanges, getSessionLastChanges } from './api.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('四种 kind 的标签与可撤销性都与后端一致', () => {
  const r = summarizeChanges([
    { path: 'D:/w/a.txt', kind: 'overwrite' },
    { path: 'D:/w/b.txt', kind: 'create' },
    { path: 'D:/w/big.bin', kind: 'skipped_large' },
    { path: 'D:/w/c.txt', kind: 'failed' },
  ])
  assert.equal(r.mirrored, 2, '只有 overwrite/create 算镜像成功')
  assert.equal(r.unmirrored, 2, '超限与失败都必须显式露出来')
  assert.equal(r.undoable, true)
  assert.deepEqual(r.files.map((f) => f.label), ['改写', '新建', '未镜像（超限）', '未镜像'])
  assert.deepEqual(r.files.map((f) => f.recoverable), [true, true, false, false])
})

t('全都没镜像成时 undoable=false（不显示一个点了没用的按钮）', () => {
  const r = summarizeChanges([
    { path: 'D:/w/big.bin', kind: 'skipped_large' },
    { path: 'D:/w/c.txt', kind: 'failed' },
  ])
  assert.equal(r.mirrored, 0)
  assert.equal(r.undoable, false)
})

t('混合分隔符与反斜杠都能切出文件名（后端返回的就是混合形态）', () => {
  const r = summarizeChanges([
    { path: 'D:/tmp/undo-verify\\note.txt', kind: 'overwrite' },
    { path: 'C:\\repo\\src\\main.rs', kind: 'create' },
  ])
  assert.equal(r.files[0].name, 'note.txt')
  assert.equal(r.files[0].dir, 'D:/tmp/undo-verify')
  assert.equal(r.files[1].name, 'main.rs')
})

t('无目录的相对路径与裸文件名不会崩', () => {
  const r = summarizeChanges([
    { path: 'README.md', kind: 'create' },
    { path: 'sub/dir/x.rs', kind: 'overwrite' },
  ])
  assert.equal(r.files[0].name, 'README.md')
  assert.equal(r.files[0].dir, '')
  assert.equal(r.files[1].name, 'x.rs')
  assert.equal(r.files[1].dir, 'sub/dir')
})

t('脏输入一律降级为空清单而不是抛（前端拿不到 rows 是常态）', () => {
  for (const bad of [undefined, null, {}, 'x', 42]) {
    const r = summarizeChanges(bad)
    assert.deepEqual(r.files, [])
    assert.equal(r.undoable, false)
    assert.equal(r.mirrored, 0)
  }
  // 行内字段缺失也不能炸
  const r = summarizeChanges([{ kind: 'overwrite' }, {}])
  assert.equal(r.files[0].name, '')
  assert.equal(r.files[1].label, '未知')
  assert.equal(r.files[1].recoverable, false)
})

t('未知 kind 原样显示为它自己，不当成可撤销', () => {
  const r = summarizeChanges([{ path: 'a.txt', kind: 'deleted_by_hand' }])
  assert.equal(r.files[0].label, 'deleted_by_hand')
  assert.equal(r.undoable, false)
})

t('顺序保持后端登记顺序（撤销按逆序应用，清单要能对着看）', () => {
  const r = summarizeChanges([
    { path: 'D:/w/1.txt', kind: 'create' },
    { path: 'D:/w/2.txt', kind: 'overwrite' },
    { path: 'D:/w/3.txt', kind: 'create' },
  ])
  assert.deepEqual(r.files.map((f) => f.name), ['1.txt', '2.txt', '3.txt'])
})

// 两个端点的路径必须与后端注册逐字一致：撤销条在「刚结束」与「重开会话」两条路径上
// 走的是不同端点，写错一个就是入口永远不出现（而且不会报错，只是安静地没有按钮）。
t('run 级与会话级端点的路径与后端注册一致（id 需转义）', async () => {
  const seen = []
  globalThis.fetch = async (path) => {
    seen.push(path)
    return { ok: true, status: 200, json: async () => ({}) }
  }
  await getSessionLastChanges('s/1')
  await getRunChanges('r 1')
  assert.equal(seen[0], '/api/sessions/s%2F1/last-changes')
  assert.equal(seen[1], '/api/runs/r%201/changes')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
