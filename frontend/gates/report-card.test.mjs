/**
 * 门禁：结论卡（`report-plan.ts` + `ReportCard.tsx`）的两处交互判据。
 *
 * ① `files` 智能折叠（`foldFiles`）：变更行数 < 5 的文件默认收起，恰好 5 算大改动；
 *    全是小改动时不折（否则卡片上只剩按钮、没有一个文件名）。
 * ② `checks` 的可选明细 `detail`：归一后保留（去首尾空白）、空白串当没写。
 * ③ 静态接线：`ReportCard.tsx` 真的用了 `foldFiles` 与 `aria-expanded`（逻辑在、组件不接 = 假绿）。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { registerHooks } from 'node:module'

/**
 * `report-plan.ts` 里是 Vite 风格的无扩展名相对导入（`'../../text/fmt'`），Node ESM 不会自动补 `.ts`。
 * 这道门禁要跑真实实现，所以注册一个只补 `.ts` 的解析钩子（只在解析失败时兜底，不改变其它语义）。
 */
registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context)
    } catch (e) {
      if (specifier.startsWith('.') && !/\.[a-z]+$/i.test(specifier)) {
        return nextResolve(`${specifier}.ts`, context)
      }
      throw e
    }
  },
})

const { foldFiles, planFromTool, planReport, SMALL_CHANGE_LINES } = await import('../src/features/chat/report-plan.ts')
const { diffOf } = await import('../src/features/chat/tool-diff.ts')

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const CARD_SRC = readFileSync(join(ROOT, 'src/features/chat/ReportCard.tsx'), 'utf8')
const TOOL_SRC = readFileSync(join(ROOT, 'src/features/chat/ToolCard.tsx'), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

const f = (path, add, del) => ({ path, add, del })

t('① 阈值是 5：恰好 5 行算大改动，4 行折叠', () => {
  assert.equal(SMALL_CHANGE_LINES, 5)
  const { shown, folded } = foldFiles([f('big.rs', 3, 2), f('small.md', 2, 2)])
  assert.deepEqual(shown.map((x) => x.path), ['big.rs'])
  assert.deepEqual(folded.map((x) => x.path), ['small.md'])
})

t('② 混合列表保留原顺序拆两半（缺 add/del 按 0）', () => {
  const items = [
    f('docs/a.md', 1, 0),
    f('src/a.rs', 8, 2),
    f('config.json', 0, 0),
    { path: 'src/b.rs' },
    f('src/c.rs', 0, 9),
  ]
  const { shown, folded } = foldFiles(items)
  assert.deepEqual(shown.map((x) => x.path), ['src/a.rs', 'src/c.rs'])
  assert.deepEqual(folded.map((x) => x.path), ['docs/a.md', 'config.json', 'src/b.rs'])
  // 原数组不被修改
  assert.equal(items.length, 5)
})

t('③ 全是小改动时不折（否则卡片只剩一个按钮）', () => {
  const items = [f('a.md', 1, 0), f('b.yml', 0, 2)]
  const { shown, folded } = foldFiles(items)
  assert.deepEqual(shown, items)
  assert.deepEqual(folded, [])
})

t('④ 全是大改动时也没有折叠按钮', () => {
  const items = [f('a.rs', 10, 0), f('b.rs', 0, 5)]
  const { shown, folded } = foldFiles(items)
  assert.deepEqual(shown, items)
  assert.deepEqual(folded, [])
})

t('⑤ checks 的 detail 保留（去首尾空白、换行保留），空白当没写', () => {
  const report = planReport({
    status: 'done',
    blocks: [
      {
        t: 'checks',
        items: [
          { label: 'cargo test', value: '1195 passed', ok: true, detail: '  running 1195 tests\n  ok  ' },
          { label: '空明细', detail: '   ' },
          { label: '无明细', ok: false },
        ],
      },
    ],
  })
  const block = report.blocks[0]
  assert.equal(block.kind, 'checks')
  assert.equal(block.items[0].detail, 'running 1195 tests\n  ok')
  assert.equal('detail' in block.items[1], false, '空白 detail 不得保留（会画出点开没内容的按钮）')
  assert.equal('detail' in block.items[2], false)
  assert.equal(block.items[2].ok, false)
})

t('⑥ ReportCard 真的接上了折叠与展开（静态不变量）', () => {
  assert.match(CARD_SRC, /foldFiles\(items\)/, 'ReportCard 必须调用 foldFiles')
  assert.match(CARD_SRC, /expanded \? items : shown/, '展开后按原顺序全列')
  assert.match(CARD_SRC, /aria-expanded=\{isOpen\}/, '带明细的检查项必须有 aria-expanded')
  assert.match(CARD_SRC, /report__checkdetail/, '展开区必须渲染明细')
})

t('⑦ 结论状态徽章只在折叠状态行出现一次（展开区不重复「已完成」）', () => {
  assert.doesNotMatch(CARD_SRC, /className="report__(?:head|status)"/, 'ReportCard 展开区不得再画状态徽章')
  assert.match(
    TOOL_SRC,
    /<span className="report__status" data-status=\{report\.status\}>/,
    '折叠状态行要承接结论状态徽章',
  )
  assert.match(TOOL_SRC, /view !== 'finish_task' \? \(/, 'finish_task 展开区不再重复工具原名')
})

t('⑧ 未知块降级渲染：文本 / 表格两条路，内容不丢', () => {
  const text = planReport({
    status: 'done',
    blocks: [{ t: 'chart', title: '自定义', v: '纵向对比', items: ['一', { label: '二' }] }],
  })
  assert.equal(text.blocks.length, 1, '未知块不得整块消失')
  assert.equal(text.blocks[0].kind, 'text')
  assert.equal(text.blocks[0].title, '自定义')
  assert.match(text.blocks[0].text, /纵向对比/)
  assert.match(text.blocks[0].text, /一/)
  assert.match(text.blocks[0].text, /二/)

  const table = planReport({ blocks: [{ t: 'weird', head: ['项', '值'], rows: [['a', 'b']] }] })
  assert.equal(table.blocks[0].kind, 'table')
  assert.deepEqual(table.blocks[0].head, ['项', '值'])
  assert.deepEqual(table.blocks[0].rows, [['a', 'b']])

  const scalar = planReport({ blocks: [{ t: 'unknown', value: '只写了 value' }] })
  assert.equal(scalar.blocks[0].kind, 'text')
  assert.match(scalar.blocks[0].text, /只写了 value/)

  // 权威结果里的未知块也走同一降级（不是只对 args 预览生效）。
  const fromTool = planFromTool({}, { ok: true, status: 'done', blocks: [{ t: 'chart', v: '结果里的未知块' }] })
  assert.equal(fromTool.blocks[0].kind, 'text')
  assert.match(fromTool.blocks[0].text, /结果里的未知块/)
})

t('⑨ 自然语言回退预览：result / 整串 args 都能出卡', () => {
  const r = planReport({ status: 'done', result: '一句话结论' })
  assert.equal(r.blocks.length, 1)
  assert.equal(r.blocks[0].kind, 'text')
  assert.equal(r.blocks[0].text, '一句话结论')
  assert.equal(r.status, 'done')

  const s = planReport('直接一句')
  assert.equal(s.blocks[0].text, '直接一句')

  const t = planFromTool('直接一句', null)
  assert.equal(t.blocks[0].text, '直接一句')

  const empty = planReport({ status: 'done' })
  assert.equal(empty.blocks.length, 0, '没有 blocks 也没有可回退文本时不得编造内容')
})

t('⑩ edit_file 批量 edits（oldText/newText）与 files[] 也计入 diff 读数', () => {
  // 反向对照：改回只读 old_string/new_string → 本案的批量两条断言全红（原 bug：+0 −0）。
  const batch = diffOf('edit_file', {
    path: 'docs/a.md',
    edits: [{ oldText: 'a\nb', newText: 'a\nB\nC' }],
  })
  assert.ok(batch, '批量 edits 应算出 diff')
  assert.ok(batch.add >= 1 && batch.del >= 1, `批量 edits 不得是 +0 −0: ${JSON.stringify(batch)}`)
  assert.ok(
    batch.rows.some((r) => r.k === 'del' && r.text === 'b'),
    `oldText 的旧行必须进 diff（只读 old_string 会算出一条空 del）: ${JSON.stringify(batch.rows)}`,
  )
  assert.ok(batch.rows.some((r) => r.k === 'add' && r.text === 'B'))

  const files = diffOf('edit_file', {
    files: [
      { path: 'a.ts', edits: [{ oldText: 'x', newText: 'y' }] },
      { path: 'b.ts', edits: [{ oldText: 'p\nq', newText: 'p\nq\nr' }] },
    ],
  })
  assert.ok(files)
  assert.ok(files.add >= 2 && files.del >= 1, `files[] 批量编辑要汇总: ${JSON.stringify(files)}`)
  assert.ok(files.rows.some((r) => r.k === 'del' && r.text === 'x'), 'files[].edits 的 oldText 要进 diff')
  assert.ok(files.rows.some((r) => r.k === 'add' && r.text === 'y'))

  const legacy = diffOf('edit_file', { path: 'x.ts', old_string: 'one', new_string: 'two' })
  assert.ok(legacy && legacy.add >= 1 && legacy.del >= 1)
  assert.ok(legacy.rows.some((r) => r.k === 'del' && r.text === 'one'))
  const alias = diffOf('edit_file', { path: 'x.ts', search: 'foo', replace: 'bar' })
  assert.ok(alias && alias.add >= 1 && alias.del >= 1)
  assert.ok(alias.rows.some((r) => r.k === 'del' && r.text === 'foo'))
  assert.ok(alias.rows.some((r) => r.k === 'add' && r.text === 'bar'))
  assert.equal(diffOf('edit_file', { path: 'x.ts' }), null, '没有可 diff 的编辑时返回 null，不画 +0 −0')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`report-card: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`report-card: 全部 ${cases.length} 个用例通过`)
