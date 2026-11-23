// 在线门禁入口：带 `GATES_ONLINE=1` 跑一遍 `run-all.mjs`。
//
// 为什么单独一个脚本而不是 `"test:online": "GATES_ONLINE=1 node ..."`：
// 那个前缀是 POSIX shell 语法，**Windows 的 npm 用 cmd.exe** 会把它当成命令名而失败。
// 在 Node 里设环境变量再 spawn，两个平台一致（本项目开发机是 Windows、门禁在 npm 下跑）。
import { spawnSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const HERE = dirname(fileURLToPath(import.meta.url))
// 参数原样透传：`node gates/run-online.mjs --only=npmAudit.test.mjs` 只跑那一个联网门禁。
// 不透传的话，想单跑联网门禁就只能绕过汇总器直接 `node gates/xxx.test.mjs`，
// 而那会丢掉「空壳门禁检测」（校验『真的跑了用例』），是最不该丢的一层。
const r = spawnSync(process.execPath, [join(HERE, 'run-all.mjs'), ...process.argv.slice(2)], {
  stdio: 'inherit',
  env: { ...process.env, GATES_ONLINE: '1' },
})
process.exit(r.status ?? 1)
