// 门禁：**门禁清单本身不能悄悄变少**（防「门禁被删了而没人发现」）。
//
// 为什么需要（不是洁癖，是本仓真实踩过的形态）：
// `run-all.mjs` 只跑 `frontend/gates/*.test.mjs`，少一个文件它就只是「少跑一文件」——
// 退出码照样 0，汇总行照样说「全部通过」。于是删掉或改名一个门禁等于**静默取消一项保护**，
// 而没有任何读数提示发生了这件事。项目已记过同族事故：「门禁说有成百上千用例、
// 实际一个都没执行」。
//
// 判据两条：
// 1. **清单固定**：`gates/` 下的 `*.test.mjs` 集合必须等于下面这张登记表（增删都要改这里）。
// 2. **每个门禁至少 1 个用例**：`run-all.mjs` 已按「报告 0 个用例」判红，但那只覆盖
//    「文件在、用例没了」；这里补上「文件本身没了」。
//
// 为什么用**白名单**而不是「至少 N 个」：数目判据挡不住「删一个老的、加一个小的」。
// 白名单逼人每次增删门禁都来改一行——这是有意的摩擦（与 `NON_CODE_UPPER` 同思路）。
// 反向对照（2026-11-15 实测，两个方向）：① 从白名单里删掉 `schemaVersion.test.mjs` →
// 「门禁清单不得悄悄变少」点名它；② 从磁盘移走该文件 → 「登记过的门禁必须真的在磁盘上」点名它。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const GATES_DIR = fileURLToPath(new URL('.', import.meta.url))

/** 已登记的门禁。**新增/删除门禁时必须同步这张表**。 */
const REGISTERED = new Set([
  'apiContract.test.mjs',
  'archAcyclic.test.mjs',
  'archBoundary.test.mjs',
  'archEdges.test.mjs',
  'architectureDoc.test.mjs',
  'askContract.test.mjs',
  'bodyFieldContract.test.mjs',
  'buildId.test.mjs',
  'builtinRuleScope.test.mjs',
  'chatEventCoverage.test.mjs',
  'checkpointEnvelope.test.mjs',
  'compactContract.test.mjs',
  'contextBudget.test.mjs',
  'contrast.test.mjs',
  'cssContrast.test.mjs',
  'dbWriteDiscipline.test.mjs',
  'docLinks.test.mjs',
  'eventFieldContract.test.mjs',
  'feedbackVisibility.test.mjs',
  'fileSize.test.mjs',
  'gateFingerprint.test.mjs',
  'gateInventory.test.mjs',
  'finishBlockContract.test.mjs',
  'idle-ui-check.mjs', // 不是 *.test.mjs（浏览器验收脚本），列在这里只为与目录对照
  'imeGuard.test.mjs',
  'instructionDedup.test.mjs',
  'layoutContract.test.mjs',
  'modalEsc.test.mjs',
  'memoryConstClaims.test.mjs',
  'moduleDocs.test.mjs',
  'narrowLayout.test.mjs',
  'newSessionDialog.test.mjs',
  'noBareUnwrap.test.mjs',
  'noticeUsage.test.mjs',
  'npmAudit.test.mjs',
  'pluginManifestContract.test.mjs',
  'polishContract.test.mjs',
  'pruneTarget.test.mjs',
  'refIntegrity.test.mjs',
  'refScope.test.mjs',
  'reverseControl.test.mjs',
  'routeCoverage.test.mjs',
  'schemaVersion.test.mjs',
  'serverAuthority.test.mjs',
  'settingsContract.test.mjs',
  'settingsVisualCheck.mjs',
  'stripNoise.test.mjs',
  'toolCardLayout.test.mjs',
  'toolView.test.mjs',
  'tokens.test.mjs',
  'ui-polish-check.mjs',
  'uiCopy.test.mjs',
  'versionSync.test.mjs',
  'visualPolish.test.mjs',
  'dom-check.mjs',
  'e2e-smoke.mjs',
])

const cases = []
const t = (name, fn) => cases.push([name, fn])

const onDisk = readdirSync(GATES_DIR, { withFileTypes: true })
  .filter((e) => e.isFile() && e.name.endsWith('.mjs'))
  .map((e) => e.name)
  .sort()

t('自检：目录里确实有足量门禁文件（路径写错会让判据对着空集通过）', () => {
  assert.ok(onDisk.length >= 30, `只扫到 ${onDisk.length} 个 .mjs——目录路径可能不对`)
})

t('门禁清单不得悄悄变少（每个 *.test.mjs 都已登记）', () => {
  const unregistered = onDisk.filter((f) => f.endsWith('.test.mjs') && !REGISTERED.has(f))
  assert.deepEqual(
    unregistered,
    [],
    '这些门禁文件在磁盘上但没登记进 REGISTERED：\n' +
      '  ' +
      unregistered.join('\n  ') +
      '\n修法：确认它真的该跑（`run-all.mjs` 会自动执行全部 *.test.mjs），然后把它加进本文件的白名单。',
  )
})

t('登记过的门禁必须真的在磁盘上（删掉门禁 = 静默取消保护）', () => {
  const missing = [...REGISTERED].filter((f) => !onDisk.includes(f)).sort()
  assert.deepEqual(
    missing,
    [],
    '这些登记过的门禁文件不见了：\n  ' +
      missing.join('\n  ') +
      '\n如果是**有意删除**（保护已由别处承接），把本文件里的那一行删掉并在提交信息里写明' +
      '「哪条保护由谁承接」；否则恢复文件。',
  )
})


/**
 * 每个门禁文件都必须**真的调用** `runCases(cases)`，且它必须是最后一条语句。
 *
 * 为什么需要（2026-11-24 我自己踩到）：往 `fileSize.test.mjs` 追加用例时用 `head`
 * 截断原文件，把末尾的 `await runCases(cases)` 一起切掉了。结果那个文件**一条用例
 * 都没跑**，却因为进程正常退出而**退出码 0**——门禁"静默通过"。这比报错危险得多：
 * `run-all.mjs` 数的是它报告的用例数，文件根本没报告就什么都不算。
 *
 * `testRunner.mjs` 的注释原先写「`check-imports.mjs` 有一条静态检查守着这一点」，
 * 而那个文件**早已不存在**（`check-imports` / `check-unused-imports` 都不在磁盘上，
 * 也没有任何地方调用它们）。所以这条约束此前**无人把守**，注释在指一件不存在的事。
 *
 * 判据两条，都可机械判定：
 *   ① 文件里必须有 `await runCases(cases)`；
 *   ② 它之后只能有空白/注释（否则后面的用例注册永不执行——`runCases` 末尾 `process.exit`）。
 *
 * 反向对照（2026-11-24 实测）：
 *   · 删掉 `fileSize.test.mjs` 的 `await runCases(cases)` → 红并点名它；
 *   · 在它之后加一行用例注册 → 红并点名「runCases 之后还有代码」。
 */
t('每个门禁都真的调用 runCases，且它是最后一条语句', () => {
  const CALL = 'await runCases(cases)'
  const bad = []
  for (const f of onDisk.filter((n) => n.endsWith('.test.mjs'))) {
    const src = readFileSync(join(GATES_DIR, f), 'utf8')
    const at = src.lastIndexOf(CALL)
    if (at < 0) {
      bad.push(`${f}：找不到 \`${CALL}\`——本文件一条用例都不会跑，而退出码是 0`)
      continue
    }
    // 取该调用之后的内容，去掉注释与空行后必须为空。
    const after = src
      .slice(at + CALL.length)
      .split('\n')
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith('//') && !l.startsWith('/*') && !l.startsWith('*'))
      .join('\n')
    if (after) {
      bad.push(`${f}：\`${CALL}\` 之后还有代码——它末尾 process.exit，后面注册的用例永不执行`)
    }
  }
  assert.deepEqual(bad, [], bad.join('\n  '))
})

await runCases(cases)
