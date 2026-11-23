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
import { readdirSync } from 'node:fs'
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
  'npmAudit.test.mjs',
  'pluginManifestContract.test.mjs',
  'polishContract.test.mjs',
  'pruneTarget.test.mjs',
  'refIntegrity.test.mjs',
  'refScope.test.mjs',
  'reverseControl.test.mjs',
  'routeCoverage.test.mjs',
  'schemaVersion.test.mjs',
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

await runCases(cases)
