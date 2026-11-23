// 门禁：**每个门禁都必须写明它的反向对照**（改坏了会怎样变红）。
//
// 为什么需要（这是本仓反复踩过的形态，不是洁癖）：
// 「写完就绿」不构成证据。项目规则要求「新增/修改门禁必须先做反向对照」，但没有任何
// 机制在事后检查这件事——于是一条从未被验证过的断言可以永久躺在那里报绿，
// 而它守的东西早已失守。2026-11-15 实测就抓到过一条：早已删除的门禁 `runChanges`
// 曾声称守「可撤销判据与文档一致」，实际只做**单向包含**，把 `skipped_large` 改成可撤销后仍然全绿。
//
// 判据：每个 `*.test.mjs` 的文件头注释里必须出现可辨认的「反向对照」记录
// （含该词，或写明「改坏 X → 变红」）。这是**文本判据**，只能证明「有人写过」，
// 不能证明「写的是真的」——所以判据的定位是**提醒**，真正的保证仍是真去跑一次。
// 这条边界必须写清，否则会变成另一种假护栏（见 `.coder/memory/代码质量基线.md`）。
//
// 反向对照（2026-11-15 实测）：把 `toolView.test.mjs` 里所有含「反向对照」的注释行删掉
// → 本门禁精确点名 `toolView.test.mjs` 并变红。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const GATES_DIR = fileURLToPath(new URL('.', import.meta.url))

const cases = []
const t = (name, fn) => cases.push([name, fn])

const files = readdirSync(GATES_DIR)
  .filter((f) => f.endsWith('.test.mjs'))
  .sort()

t('自检：扫到了足量门禁文件', () => {
  assert.ok(files.length >= 30, `只扫到 ${files.length} 个 *.test.mjs`)
})

t('每个门禁都写明了反向对照（改坏了会怎样变红）', () => {
  const missing = []
  for (const f of files) {
    const src = readFileSync(join(GATES_DIR, f), 'utf8')
    // 扫**注释行**，不扫全文。
    //
    // 为什么不是「前 40 行」：实测有 5 道门禁把反向对照写在用例旁边（第 64~225 行），
    // 那才是它真正相关的位置——强制挪到文件头只会让人为了过门禁而抄一遍。
    // 为什么不是「全文」：那样一句无关的「这里不用反向对照」也会算数。
    // 折中：只看以 `//` / `*` 开头的行（含块注释里的续行），以及含「反向对照」的整行。
    const commentLines = src
      .split('\n')
      .filter((l) => /^\s*(\/\/|\*|\/\*)/.test(l) || l.includes('反向对照'))
      .join('\n')
    const has =
      /反向对照/.test(commentLines) || /改坏[\s\S]{0,80}?(变红|红)/.test(commentLines)
    if (!has) missing.push(f)
  }
  assert.deepEqual(
    missing,
    [],
    '这些门禁没有写反向对照记录：\n  ' +
      missing.join('\n  ') +
      '\n修法：真去改坏一次它守护的东西，确认变红并点名，再把「改坏什么 → 报什么」\n' +
      '写进文件头注释。**不要凭空编一句**——这条判据只查有没有写，真假靠你做。',
  )
})

await runCases(cases)
