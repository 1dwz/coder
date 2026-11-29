// 门禁：**服务端事实只有一个作者**（`.coder/rules/服务器权威.md` 的机械判据）。
//
// 为什么需要：这条规则过去只是一句散文，而它被违反的方式全部是「看起来正常的绿」——
// 2026-11-25 实测两处：① 通知端点收前端上报的 `status` / `title`，服务端照抄进系统通知；
// ② `live/finalize.ts` 往消息缓存里塞一条负数 id、`new Date()` 的 assistant 占位行。
// 两处都不报错、不被 tsc 拦、也过 clippy——只能靠静态判据。
//
// **2026-12 变更**：原生通知子系统整份删除（`routes/notify.rs` 与 `app/notify.ts` 已不存在，
// 见 `docs/CONFIGURATION.md` §2.12），于是原判据 A / A2 / C / C2 的**守护对象消失了**。
// 它们的处置是删掉、而不是留着对空文件通过——只有 B 这一条还有对象。
//
// 判据（一条，取权威源，不抄实现）：
//   B. 前端 `live/finalize.ts` 不得往 Query 缓存写本地构造的消息行（`setQueryData`）。
//
// 反向对照（2026-11-25 实测，并已于 2026-12 复核本条仍会红）：
//   在 `finalize.ts` 里加回 `qc.setQueryData(` → B 红。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 去掉 `//` 行注释，避免注释里出现的反例把判据带跑（本文件头就举了它们）。
function stripLineComments(src) {
  return src
    .split('\n')
    .map((l) => {
      const i = l.indexOf('//')
      return i >= 0 ? l.slice(0, i) : l
    })
    .join('\n')
}

const FINALIZE_TS = read('frontend/src/live/finalize.ts')

t('自检：源码读到了（路径写错会让判据对着空串通过）', () => {
  assert.ok(FINALIZE_TS.length > 1_000, `finalize.ts 只读到 ${FINALIZE_TS.length} 字节`)
})

t('B. 前端终态收尾不得往消息缓存写本地构造的行', () => {
  const src = stripLineComments(FINALIZE_TS)
  assert.ok(
    !/setQueryData\s*[<(]/.test(src),
    '`live/finalize.ts` 里出现 `setQueryData`：终态收尾必须只做「失效 + 等重拉」，' +
      '不得自造消息行。本地行没有 DB 的 id / `render` 声明 / 时间戳，' +
      '重拉失败时会长期冒充历史（F5 后才消失）。',
  )
})

await runCases(cases)