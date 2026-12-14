/**
 * 门禁汇总：`npm test` 的入口。逐个跑 `gates/*.test.mjs`，任一失败即整体失败。
 *
 * 为什么不用测试框架：这些判据都是纯文本/纯计算（扫源码、算对比度、核对路由表），
 * 一次全跑 ~0.3s。引框架只多一层配置，不会让判据更强。
 */
import { readdirSync } from 'node:fs'
import { spawnSync } from 'node:child_process'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const DIR = fileURLToPath(new URL('.', import.meta.url))

const files = readdirSync(DIR)
  .filter((f) => f.endsWith('.test.mjs'))
  .sort()

if (files.length === 0) {
  console.error('gates: 没有找到任何 .test.mjs')
  process.exit(1)
}

const failed = []
for (const f of files) {
  const r = spawnSync(process.execPath, [join(DIR, f)], { stdio: 'inherit' })
  if (r.status !== 0) failed.push(f)
}

if (failed.length > 0) {
  console.error(`\ngates: ${failed.length}/${files.length} 个文件失败\n  ${failed.join('\n  ')}`)
  process.exit(1)
}
console.log(`\ngates: ${files.length}/${files.length} 个文件全绿`)
