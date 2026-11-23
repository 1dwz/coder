// 门禁：**外部库引用的两种合法写法**——refIntegrity 判据 ② 的射程校准。
//
// 为什么需要独立一条（2026-11-16 实测缺陷）：我在记忆里写「词表取自 rig-core 的
// `error/retry.rs::OVERFLOW`」，refIntegrity 判红「模块不存在」。当时唯一的出路是把整句
// 改写得模糊（「溢出判定表」）——**精度丢了**，后来人想查上游原文就查不到了。
//
// 根因不是判据错（它无法区分「本仓模块忘写前缀」与「上游路径」），而是**约定没写下来**：
// `MODULE_SYMBOL` 的 `.rs` 分支允许路径形态，`EXTERNAL_MODULES` 只比对**首段**，
// 于是 `crate名/路径.rs::符号` 天然可通行，但没人知道。
//
// 本门禁守三件事（都是「一条命令就能跑」的实证，不是文本匹配）：
//   ① **正向**：`rig_core/error/retry.rs::OVERFLOW` 必须被 refIntegrity 放行；
//   ② **反向**：去掉 crate 前缀的 `error/retry.rs::OVERFLOW` 必须判红并点名
//      ——否则任何人都能绕开约定而不被拦；
//   ③ **反向**：本仓真实模块里的假符号必须判红
//      ——否则判据 ② 被整体架空也无人知晓（这是「门禁静默失效」的形态）。
//
// 为什么真跑子进程而不是读源码断言：判据的行为（放行/不放行）只有跑一遍才知道；
// 读源码只能证明「有人写过某个正则」，那是 `reverseControl.test.mjs` 自己写明的边界。
//
// 反向对照（2026-11-16 实测，两个方向都验过）：
//   · 把 `rig_core` 从 `EXTERNAL_MODULES` 里删掉 → ① 立刻变红（精确点名该项）；
//   · 把判据 ② 的 `moduleFiles` 结果改成恒真 → ③ 变红（假符号不再被拦）。
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const REPO = fileURLToPath(new URL('../..', import.meta.url))
const GATE = join(REPO, 'frontend/gates/refIntegrity.test.mjs')

// 注入点选 `docs/`：它同样在 refIntegrity 的符号扫描面上，但不受判据 ⑨
// （记忆索引覆盖）约束——用记忆做临时靶子会让装置问题混进判据读数。
const TMP_DOC = join(REPO, 'docs/zz-refscope-probe.md')

/** 跑一次 refIntegrity，返回 `{ code, out }`。 */
function runRefIntegrity() {
  const r = spawnSync(process.execPath, [GATE], { encoding: 'utf8' })
  return { code: r.status, out: (r.stdout ?? '') + (r.stderr ?? '') }
}

/** 往临时靶子注入一行正文，跑一次门禁，再删靶子（删不掉就让用例红，不静默忽略）。 */
function probeWith(body) {
  writeFileSync(TMP_DOC, `# 射程校准临时靶子（用完即删）\n\n${body}\n`, 'utf8')
  try {
    return runRefIntegrity()
  } finally {
    if (existsSync(TMP_DOC)) rmSync(TMP_DOC)
  }
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('⓪ 基线：靶子不存在时 refIntegrity 全绿（后面两条红才能归因到注入）', () => {
  assert.ok(!existsSync(TMP_DOC), `上次残留的靶子还在：${TMP_DOC}——先删掉再跑`)
  const r = runRefIntegrity()
  assert.equal(r.code, 0, `refIntegrity 本来就红，本用例无法归因。输出：\n${r.out.slice(-1500)}`)
})

t('① 正向：`rig_core/路径::符号` 必须被放行（外部库内部路径的合法写法）', () => {
  const r = probeWith('词表来源：`rig_core/error/retry.rs::OVERFLOW`（上游源码位置）。')
  assert.equal(
    r.code,
    0,
    '`crate名/路径.rs::符号` 应当被当成外部库引用放行，却判红了。\n' +
      '修法：检查 `EXTERNAL_MODULES` 里是否有该 crate 名（首段比对）。\n' +
      `输出：\n${r.out.slice(-1500)}`,
  )
})

t('② 反向：丢失 crate 前缀时必须判红并点名（否则约定可被绕过）', () => {
  const r = probeWith('词表来源：`error/retry.rs::OVERFLOW`（这里故意丢了 crate 前缀）。')
  assert.notEqual(r.code, 0, '`error/retry.rs::OVERFLOW` 首段不是本仓模块，应当判红；现在放行了。')
  assert.ok(
    r.out.includes('error/retry.rs::OVERFLOW'),
    `判红但没点名目标引用——无法定位就等于没有门禁。输出：\n${r.out.slice(-1500)}`,
  )
})

t('③ 反向：本仓真实模块里的假符号必须判红（防判据被整体架空）', () => {
  const r = probeWith('`llm/http.rs::this_symbol_does_not_exist_zz` 是个不存在的符号。')
  assert.notEqual(r.code, 0, '本仓模块里的假符号应当判红；现在放行了（判据 ② 可能已被架空）。')
  assert.ok(
    r.out.includes('this_symbol_does_not_exist_zz'),
    `判红但没点名假符号。输出：\n${r.out.slice(-1500)}`,
  )
})

t('④ 收尾：靶子已清理，refIntegrity 恢复全绿', () => {
  assert.ok(!existsSync(TMP_DOC), `靶子没删干净：${TMP_DOC}——它会污染下一次门禁运行`)
  const r = runRefIntegrity()
  assert.equal(r.code, 0, `清理后 refIntegrity 仍红，说明靶子有残留。输出：\n${r.out.slice(-1500)}`)
})

await runCases(cases)
