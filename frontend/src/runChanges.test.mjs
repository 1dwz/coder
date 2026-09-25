// `runChanges.js` 的行为契约（无框架，node 直接跑）：
//   node frontend/src/runChanges.test.mjs
//
// 为什么值得单独测：撤销是**覆盖磁盘**的动作，界面上「会波及哪些文件」这句话必须
// 出自后端登记行。这里出错有两种后果，且都不抛异常——
//   1) 把 `skipped_large` / `failed` 也算进「可撤销」→ 用户以为能恢复，实际什么都没发生；
//   2) 文件名从混合分隔符的路径里切错（Windows 会话 cwd 常见 `D:/x\\y`）→ 清单上一片空白。
import assert from 'node:assert/strict'
import { summarizeChanges, splitByDrift, undoSummaryText } from './runChanges.js'
import { getRunChanges, getSessionLastChanges, undoRun } from './api.js'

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

// ---------------- will_change / 摘要文案 ----------------

t('will_change 三态原样透出，缺字段不得默认成「不会改动」', () => {
  const r = summarizeChanges([
    { path: 'a.txt', kind: 'overwrite', will_change: true },
    { path: 'b.txt', kind: 'overwrite', will_change: false },
    { path: 'c.txt', kind: 'overwrite' },                       // 旧服务：没有该字段
    { path: 'd.txt', kind: 'overwrite', will_change: null },    // 后端说判不了
  ])
  assert.deepEqual(r.files.map((f) => f.willChange), [true, false, null, null])
  assert.equal(r.drifted, 1)
  assert.equal(r.unchanged, 1)
})

t('没镜像成的行不参与 will_change 计数（撤销本来就碰不到它们）', () => {
  const r = summarizeChanges([
    { path: 'a.txt', kind: 'skipped_large', will_change: true },
    { path: 'b.txt', kind: 'failed', will_change: true },
    { path: 'c.txt', kind: 'overwrite', will_change: true },
  ])
  assert.equal(r.mirrored, 1)
  assert.equal(r.drifted, 1, '只有 overwrite 那行算')
})

t('摘要文案跟着事实走：全未变时说「不会改动任何文件」', () => {
  const sum = summarizeChanges([
    { path: 'a.txt', kind: 'overwrite', will_change: false },
    { path: 'b.txt', kind: 'create', will_change: false },
  ])
  const text = undoSummaryText(sum)
  assert.match(text, /与任务开始前一致/)
  assert.match(text, /不会改动任何文件/)
  assert.doesNotMatch(text, /覆盖掉/, '没有任何文件被改动过时不许吓用户')
})

t('有文件此后又被改过时，必须把后果写在按下之前', () => {
  const sum = summarizeChanges([
    { path: 'a.txt', kind: 'overwrite', will_change: true },
    { path: 'b.txt', kind: 'overwrite', will_change: false },
  ])
  const text = undoSummaryText(sum)
  assert.match(text, /其中 1 个此后又被改过/)
  assert.match(text, /撤销会覆盖掉那些改动/)
})

t('判不了时不假装安全：明说「判不了」并给出可能的后果', () => {
  const sum = summarizeChanges([{ path: 'a.txt', kind: 'overwrite' }])
  const text = undoSummaryText(sum)
  assert.match(text, /判不了/)
  assert.doesNotMatch(text, /一致|不会改动任何文件/, '没比较过就不许说撤销安全')
  // 兜底文案必须与「有偏离」那条不同形：新旧 bundle 撞出同一串字符时，
  // 缓存问题会被误读成功能问题（真踩过，见 .coder/memory/文件快照与撤销.md）。
  assert.doesNotMatch(text, /^上一条任务改动了 1 个文件$/)
})

t('未镜像的补充说明在四种文案里都不丢', () => {
  const cases = [
    // 有偏离
    [
      { path: 'a.txt', kind: 'overwrite', will_change: true },
      { path: 'b.txt', kind: 'skipped_large' },
    ],
    // 全部与镜像一致
    [
      { path: 'a.txt', kind: 'overwrite', will_change: false },
      { path: 'b.txt', kind: 'failed' },
    ],
    // 判不了
    [
      { path: 'a.txt', kind: 'overwrite' },
      { path: 'b.txt', kind: 'skipped_large' },
    ],
    // 一条都没改动（只有未镜像登记）
    [{ path: 'b.txt', kind: 'skipped_large' }],
  ]
  for (const rows of cases) {
    const text = undoSummaryText(summarizeChanges(rows))
    assert.match(text, /另有 1 处未镜像/, `${JSON.stringify(rows)} → ${text}`)
  }
})

t('脏输入下摘要也不炸', () => {
  assert.match(undoSummaryText(summarizeChanges(null)), /没有改动文件/)
  assert.match(undoSummaryText({}), /没有改动文件/)
  assert.match(undoSummaryText(undefined), /没有改动文件/)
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

// 撤销是覆盖磁盘的动作，请求体就是它的「作用范围声明」。这一条钉三件事：
// 路径要转义、省略 paths 必须是全量、给了 paths 必须逐字带上去。
t('undo 请求体：省略 paths = 全量，给 paths = 子集（且 id 转义）', async () => {
  const sent = []
  globalThis.fetch = async (path, init) => {
    sent.push([path, init?.body])
    return { ok: true, status: 200, json: async () => ({ results: [], scope: 'all' }) }
  }
  await undoRun('r/1')
  assert.equal(sent[0][0], '/api/runs/r%2F1/undo')
  assert.equal(sent[0][1], '{}', '不带子集时必须发空对象（后端据此判为全量）')

  await undoRun('r1', ['D:/w\\a.txt', 'b.txt'])
  assert.deepEqual(JSON.parse(sent[1][1]), { paths: ['D:/w\\a.txt', 'b.txt'] })

  // 空数组语义不明（撤 0 个？撤全部？），而且若退化成全量就等于把「安全子集」点成最危险的那种
  await assert.rejects(() => undoRun('r1', []), /不等于撤全部/)
  assert.equal(sent.length, 2, '空列表必须就地拒绝，一个请求都不该发出去')
})

// ---------------- 子集撤销的分堆 ----------------

t('分堆只收 willChange 明确的行，判不了的两堆都不进', () => {
  const sum = summarizeChanges([
    { path: 'a.txt', kind: 'overwrite', will_change: false },   // 未变 → 可安全撤
    { path: 'b.txt', kind: 'overwrite', will_change: true },    // 被改过 → 要留着
    { path: 'c.txt', kind: 'overwrite' },                        // 判不了 → 两边都不进
    { path: 'd.txt', kind: 'create', will_change: false },      // 新建且已不在 → 未变
    { path: 'e.txt', kind: 'skipped_large', will_change: false }, // 没镜像成 → 撤销碰不到
  ])
  const { ok, keep } = splitByDrift(sum.files)
  assert.deepEqual(ok, ['a.txt', 'd.txt'])
  assert.deepEqual(keep, ['b.txt'])
})

t('全空/脏输入下分堆也不炸', () => {
  assert.deepEqual(splitByDrift(null), { ok: [], keep: [] })
  assert.deepEqual(splitByDrift([]), { ok: [], keep: [] })
})

t('子集按钮的条件是「既有被改过的、又有未变的」', () => {
  // 只有一种状态时按钮没有意义：全被改过 → 没有安全子集；全未变 → 全撤本身就是安全的。
  const onlyDrift = summarizeChanges([{ path: 'a', kind: 'overwrite', will_change: true }])
  const onlySame = summarizeChanges([{ path: 'a', kind: 'overwrite', will_change: false }])
  const both = summarizeChanges([
    { path: 'a', kind: 'overwrite', will_change: true },
    { path: 'b', kind: 'overwrite', will_change: false },
  ])
  const show = (s) => s.drifted > 0 && s.unchanged > 0
  assert.equal(show(onlyDrift), false)
  assert.equal(show(onlySame), false)
  assert.equal(show(both), true)
})

// ---------------- 跨语言契约：后端的 kind 是唯一事实源 ----------------

// 快照的 `kind` 取值一共有四份副本：`snapshots.rs` 的常量、`is_recoverable` 的判据、
// 本模块的 `RECOVERABLE`/`KIND_LABEL`、以及 `docs/CONFIGURATION.md` 的措辞。
// 此前靠注释里一句「改一处必须改另一处」维系 —— 那是人工约定，后端新增一种 kind 时
// 前端只会把它的 `recoverable` 判成 false（撤销按钮安静地消失）而测试全绿。
// 这里改成从 Rust 源码解析出真实集合，让不同步变成一条会 FAIL 的断言。
import { readFileSync } from 'node:fs'

const SNAPSHOTS_RS = new URL('../../crates/app/src/snapshots.rs', import.meta.url)
const CONFIG_MD = new URL('../../docs/CONFIGURATION.md', import.meta.url)

/** 解析 `pub const KIND_X: &str = "y"`，并在解析不出时直接失败（静默空集合 = 假护栏）。 */
function backendKinds() {
  const src = readFileSync(SNAPSHOTS_RS, 'utf8')
  const byName = new Map()
  for (const m of src.matchAll(/pub const (KIND_[A-Z_]+): &str = "([^"]+)"/g)) {
    byName.set(m[1], m[2])
  }
  assert.ok(byName.size >= 4, `后端 kind 常量解析异常（只找到 ${byName.size} 个），断言已无意义`)
  const fn = src.match(/fn is_recoverable[\s\S]*?matches!\(\s*kind,\s*([^)]+?)\s*\)/)
  assert.ok(fn, '解析不到 is_recoverable 的 matches! 判据，后端写法变了要同步改这里')
  const recoverable = new Set(
    fn[1]
      .split('|')
      .map((t) => t.trim())
      .map((name) => {
        const v = byName.get(name)
        assert.ok(v, `is_recoverable 里的 ${name} 没有对应的 KIND_ 常量`)
        return v
      }),
  )
  return { all: [...byName.values()], recoverable }
}

t('后端每种 kind 在前端都有标签，且可撤销判据与 is_recoverable 逐字一致', () => {
  const { all, recoverable } = backendKinds()
  const seen = summarizeChanges(all.map((k) => ({ path: `D:/w/${k}.txt`, kind: k })))
  const labels = new Set()
  for (const f of seen.files) {
    // 「未知」是兜底、原样显示 kind 也是兜底：后端新增一种 kind 时界面必须给出真措辞，
    // 否则清单上会出现一行用户看不懂的英文内部值（而测试仍会全绿）。
    assert.ok(
      f.label && f.label !== '未知' && f.label !== f.kind,
      `kind ${f.kind} 没有界面措辞（当前显示为「${f.label}」）`,
    )
    assert.ok(!labels.has(f.label), `kind ${f.kind} 的标签「${f.label}」与另一种重名，界面上分不出来`)
    labels.add(f.label)
    assert.equal(
      f.recoverable,
      recoverable.has(f.kind),
      `kind ${f.kind} 的可撤销判据与后端 is_recoverable 不一致`,
    )
  }
  // 集合双向相等：前端数出的 mirrored 必须正好是后端认为可撤销的那几种。
  assert.equal(seen.mirrored, recoverable.size, 'mirrored 与后端可撤销种类数不符')
})

t('文档把每种后端 kind 都写了出来（新增 kind 不许只改代码）', () => {
  const { all } = backendKinds()
  const doc = readFileSync(CONFIG_MD, 'utf8')
  for (const k of all) {
    assert.ok(doc.includes(`\`${k}\``), `docs/CONFIGURATION.md 未提及 kind ${k}`)
  }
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
