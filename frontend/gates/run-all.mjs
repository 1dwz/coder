// 新树门禁汇总器：逐个执行同目录下的 `*.test.mjs`，透传子进程输出，核对「真的跑了用例」，再汇总退出码。
//
// 为什么不用 `node --test`：这些门禁用的是本仓自带的 `testRunner.mjs` 约定（收尾打印
// `全部 N 个用例通过`，失败即 `process.exit(1)`），不是 `node:test`。换成 `node --test`
// 会把每个文件的断言全部当成「没有测试」静默跳过——退出码仍是 0，门禁从此形同不存在。
//
// 为什么必须校验「用例数 ≥ 1」：一个被误改成空壳的门禁（只 import 不注册用例、或在
// 注册前就 `process.exit`）退出码同样是 0。用例数是这里唯一能证明「它真的执行了」的读数。
import { spawnSync } from 'node:child_process'
import { readdirSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const HERE = dirname(fileURLToPath(import.meta.url))

/**
 * 需要**网络**的门禁：默认不跑。
 *
 * 与 `cargo audit` / `-E2E` 同一原则——「环境没准备好」和「代码坏了」必须分开判定，
 * 否则离线时整条 `npm test` 变红，会训练出「这条门禁偶尔红，忽略它」的习惯。
 * 用 `GATES_ONLINE=1 npm test` 或 `npm run test:online` 显式打开。
 *
 * 为什么不用「让门禁自己 SKIP」：那段判断要复制到每个联网门禁里，且 `run-all`
 * 仍会为它付进程启动与超时等待；在汇总器里排除是零成本且只有一处。
 */
const NEEDS_NETWORK = new Set(['npmAudit.test.mjs'])
const ONLINE = process.env.GATES_ONLINE === '1'

/**
 * `--only=a.test.mjs,b.test.mjs`：只跑点名的这几个门禁。
 *
 * 为什么需要（2026-11-16 实测缺陷）：`gates.ps1` 里「供应链漏洞（npm audit）」这一步
 * 原本走 `npm run test:online`，而它跑的是**全部 37 个门禁**。后果有两条，都是实测到的：
 *   ① 整份前端门禁在 `check.ps1` 里跑两遍（「前端契约测试」一遍、这一步又一遍），
 *      这一步耗时 10.9～18.2s，而单跑 npmAudit 只要 ~2s；
 *   ② **归因错位**：任一本不相干的门禁红了（实测是 `refIntegrity`），红会挂在
 *      「供应链漏洞（npm audit）」名下——报告会说「audit 失败」，而 audit 其实 SKIP/通过。
 *      这与本仓「环境没准备好和代码坏了必须分开判」的原则直接冲突：红了却不知道红在哪。
 *
 * 点名跑的时候**必须绕过 `NEEDS_NETWORK` 的默认排除**——显式点名 = 我就是要跑它，
 * 否则 `--only=npmAudit.test.mjs` 会被自己的排除规则滤成 0 个文件。
 */
const onlyArgs = process.argv.slice(2).filter((a) => a.startsWith('--only='))
// 多次 `--only` **合并**而不是取第一个：实测 `npm run test:audit -- --only=xxx` 会把用户参数
// **追加**在 script 自带的那个后面，取第一个等于静默忽略用户输入（他指定了 A，跑的却是 B）。
const ONLY = onlyArgs.length
  ? new Set(
      onlyArgs
        .flatMap((a) => a.slice('--only='.length).split(','))
        .map((s) => s.trim())
        .filter(Boolean),
    )
  : null

const allTestFiles = readdirSync(HERE).filter((f) => f.endsWith('.test.mjs'))

// 点名的门禁必须真的存在：拼错文件名时若不报错，就会退化成「跑了 0 个文件、退出码 0」——
// 那是最坏的一种假绿（这一步看起来通过了，实际什么都没检查）。
if (ONLY) {
  const unknown = [...ONLY].filter((f) => !allTestFiles.includes(f))
  if (unknown.length) {
    console.error(
      `FAIL  --only 点名的门禁不存在：${unknown.join(', ')}\n` +
        `      目录里现有的：${allTestFiles.sort().join(', ')}`,
    )
    process.exit(1)
  }
}

const files = allTestFiles
  .filter((f) => (ONLY ? ONLY.has(f) : ONLINE || !NEEDS_NETWORK.has(f)))
  .sort()

if (!ONLY && !ONLINE) {
  const skipped = [...NEEDS_NETWORK]
  if (skipped.length) console.log(`（跳过需要网络的门禁：${skipped.join(', ')}；用 GATES_ONLINE=1 打开）`)
}
if (ONLY) console.log(`（--only：本次只跑 ${files.join(', ')}）`)

if (files.length === 0) {
  console.error('FAIL  门禁目录下没有任何 *.test.mjs——汇总器成了空转')
  process.exit(1)
}

let failed = 0
let cases = 0
for (const f of files) {
  const r = spawnSync(process.execPath, [join(HERE, f)], { encoding: 'utf8' })
  process.stdout.write(r.stdout ?? '')
  process.stderr.write(r.stderr ?? '')
  const m = /全部 (\d+) 个用例通过/.exec(r.stdout ?? '')
  const n = m ? Number(m[1]) : 0
  if (r.status !== 0) {
    failed++
    console.error(`FAIL  ${f}（exit=${r.status}）`)
  } else if (n < 1) {
    failed++
    console.error(`FAIL  ${f} 报告了 0 个用例——空壳门禁检测：退出码 0 不代表它检查过任何东西`)
  } else {
    cases += n
  }
}

console.log(`\ngates: ${files.length - failed}/${files.length} files, ${failed} failed, ${cases} cases`)
process.exit(failed ? 1 : 0)
