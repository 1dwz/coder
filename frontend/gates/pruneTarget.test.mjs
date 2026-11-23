// 门禁：`tools/prune-target.ps1` 的**安全边界**——它只能动增量编译会话目录。
//
// 为什么值得一条门禁（2026-11-16）：这个脚本是唯一会 `Remove-Item -Recurse` 构建缓存的东西。
// 边界写错一次（比如把 `deps/` 或 `.fingerprint/` 也纳入）不会让任何测试变红，症状只是
// 「下一次构建从 15s 变成 70s」——一个能忍、因而不会被追究的性能退化。
// 而如果它误删 `target/release/coder.exe` 或 `dist/coder/`，症状更隐蔽：
// 构建产物没了、部署分发点空了，但脚本本身退出码 0。
//
// 判据分两类：
//   ① **静态**（读源码，验边界声明）：只允许出现 `incremental` 前缀的目标路径，
//      不得出现 `deps` / `.fingerprint` / `dist` / `coder.exe` 这些危险目标；
//   ② **动态**（真跑 dry-run，验行为）：默认就不删东西，且报告的是可回收量。
//      动态这条才是关键——静态只能证明「有人写过某个字符串」，
//      而 `reverseControl.test.mjs` 的文件头已经说明：文本判据不能当验证凭证。
//
// 反向对照（2026-11-16 实测）：
//   · 往 `$targets` 里加一条 `'target/release/deps'` → ① 精确点名该路径并变红；
//   · 把 `if ($Apply -and ...)` 改成无条件 `Remove-Item` → ② 变红（dry-run 之后
//     `target/debug/incremental` 里少了一个手工造的、mtime 很旧的假会话目录）。
//
// 为什么不去真造一个假目录再跑 `-Apply`：那会真的删掉构建缓存（本机单会话自迭代，
// 每次全量重编 70s 是实打实的代价）。② 用 dry-run + 目录计数就足以证明「默认不删」，
// 而「真删时只删该删的」由 ① 的路径白名单守住——两者合起来覆盖了失效方向。
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const REPO = fileURLToPath(new URL('../..', import.meta.url))
const SCRIPT = join(REPO, 'tools/prune-target.ps1')

/** 允许被本脚本当成删除目标的路径前缀（只这两个）。 */
const ALLOWED_TARGETS = ['target/debug/incremental', 'target/release/incremental']

/**
 * 绝不允许出现在删除目标里的片段。
 * 每一条都对应一种「删了不会报错、只会变慢或丢产物」的失效。
 */
const FORBIDDEN = [
  { frag: 'deps', why: 'deps/ 是已编译产物，删了等于全量重编（实测 16s → 58s）' },
  { frag: '.fingerprint', why: 'cargo 靠它判 Fresh，删了会触发全部依赖重编' },
  { frag: 'target/debug/build', why: 'build/ 是依赖的构建脚本产物，删了要重跑全部 build.rs' },
  { frag: 'dist', why: 'dist/coder 是部署分发点，看门狗从那里取产物' },
  { frag: 'coder.exe', why: '那是构建产物本体' },
]

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('① 脚本存在且默认是 dry-run（不写 -Apply 就不删）', () => {
  assert.ok(existsSync(SCRIPT), `回收脚本不见了：${SCRIPT}。它是磁盘有界的唯一出口。`)
  const src = readFileSync(SCRIPT, 'utf8')
  // 默认值必须是「不删」：`[switch]$Apply` 而不是 `[switch]$Apply = $true`
  assert.match(src, /\[switch\]\$Apply\b(?!\s*=)/, '`$Apply` 必须是默认关闭的 switch')
  // 删除动作必须被 `$Apply` 守卫
  assert.match(
    src,
    /if\s*\(\s*\$Apply[^)]*\)\s*\{[\s\S]{0,400}?Remove-Item/,
    '`Remove-Item` 必须在 `if ($Apply ...)` 块内——否则 dry-run 会真的删东西',
  )
})

t('② 删除目标只允许 incremental 会话目录（不得扩到 deps / .fingerprint / dist）', () => {
  const src = readFileSync(SCRIPT, 'utf8')
  // 抓 `$targets = @( ... )` 块里的字符串字面量
  const block = /\$targets\s*=\s*@\(([\s\S]*?)\)\s*\|/.exec(src)
  assert.ok(block, '解析不到 `$targets = @(...)` 块（写法变了要同步改这里）')
  const literals = [...block[1].matchAll(/'([^']+)'/g)].map((m) => m[1])
  assert.ok(literals.length >= 2, `只解析到 ${literals.length} 个删除目标——解析可能失联`)

  const illegal = literals.filter((p) => !ALLOWED_TARGETS.includes(p))
  assert.deepEqual(
    illegal,
    [],
    '这些路径被加进了删除目标，但它们不是增量会话目录：\n  ' +
      illegal.map((p) => `${p}（允许的只有：${ALLOWED_TARGETS.join('、')}）`).join('\n  '),
  )

  for (const { frag, why } of FORBIDDEN) {
    const hit = literals.filter((p) => p.includes(frag))
    assert.deepEqual(hit, [], `删除目标里出现了 ${frag}：${why}。命中项：${hit.join(', ')}`)
  }
})

t('③ 真跑 dry-run：退出码 0、报告可回收量、且目录数不变', () => {
  const dir = join(REPO, 'target/debug/incremental')
  const before = existsSync(dir) ? readdirSync(dir, { withFileTypes: true }).filter((e) => e.isDirectory()).length : 0

  const r = spawnSync('pwsh', ['-NoProfile', '-File', SCRIPT], {
    cwd: REPO,
    encoding: 'utf8',
    timeout: 120_000,
  })
  assert.equal(r.status, 0, `dry-run 退出码 ${r.status}。输出：\n${(r.stdout ?? '') + (r.stderr ?? '')}`)
  const out = (r.stdout ?? '') + (r.stderr ?? '')
  assert.match(out, /dry-run/, 'dry-run 必须在输出里明确说「没删任何东西」——否则误用不会被发现')

  const after = existsSync(dir) ? readdirSync(dir, { withFileTypes: true }).filter((e) => e.isDirectory()).length : 0
  assert.equal(after, before, `dry-run 竟然改变了会话目录数（${before} → ${after}）：默认就不能删东西`)
})

t('④ 维护规程里登记了这个出口（否则没人会想到去跑它）', () => {
  const rule = readFileSync(join(REPO, '.coder/rules/长期维护规程.md'), 'utf8')
  assert.match(
    rule,
    /prune-target\.ps1/,
    '「长期维护规程」里没有这条出口——增量缓存会无界增长，而没有任何地方告诉人怎么回收',
  )
})

t('⑤ 回收有驱动：build.ps1 成功后会提示，但**绝不自动删**', () => {
  const build = readFileSync(join(REPO, 'build.ps1'), 'utf8')
  assert.match(build, /prune-target\.ps1/, 'build.ps1 没接入回收提示——工具存在但没人记得跑，等于没有')

  // 调用必须带 -Quiet（否则每次构建都打 12 行，会把「部署已生效」淹掉）
  const call = /& pwsh -NoProfile -File \$PruneScript([^\n]*)/.exec(build)
  assert.ok(call, '解析不到对 prune-target.ps1 的调用行（写法变了要同步改这里）')
  assert.match(call[1], /-Quiet/, '调用必须带 `-Quiet`：没有可回收量时应当完全沉默')

  // 命门：绝不能在这段里出现 -Apply。一旦出现，构建成功后就自动删缓存，
  // 下次改一行变全量重编（实测 16s → 58s），而构建本身不会报任何错。
  assert.ok(
    !/-Apply/.test(call[1]),
    '`build.ps1` 的收尾调用里出现了 `-Apply`：构建刚成功就删缓存，下一次改一行会变成全量重编。' +
      '回收必须是人的显式决定。',
  )

  // 失败隔离：`& pwsh -File` 是子进程，try/catch 捕不到它的 throw（实测结论），
  // 必须用 $LASTEXITCODE 判。这里守着「确实判了」。
  assert.match(
    build,
    /\$LASTEXITCODE/,
    '收尾调用必须判 `$LASTEXITCODE`：`& pwsh -File` 是子进程，它内部 throw 不会被 try/catch 捕到',
  )
})

await runCases(cases)
