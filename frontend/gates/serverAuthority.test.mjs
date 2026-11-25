// 门禁：**服务端事实只有一个作者**（`.coder/rules/服务器权威.md` 的机械判据）。
//
// 为什么需要：这条规则过去只是一句散文，而它被违反的方式全部是「看起来正常的绿」——
// 2026-11-25 实测两处：
//   ① `POST /api/notify/event` 收前端上报的 `status` / `title`，服务端照抄进系统通知。
//      于是前端缓存里一句过期的「任务完成」会被播成既定事实，而库里那条是 error。
//   ② `live/finalize.ts` 往消息缓存里塞一条负数 id、`new Date()` 的 assistant 占位行，
//      只为盖住「终态到重拉之间」那一瞬。一次重拉失败，它就长期冒充历史，F5 后才消失。
// 两处都不报错、不被 tsc 拦、也过 clippy——只能靠静态判据。
//
// 判据（三条，都取权威源，不抄实现）：
//   A. 通知端点的请求体结构体**不得**含服务端查得到的字段（`status`/`title`/`session_id`），
//      且必须挂 `deny_unknown_fields`（否则旧客户端多报会被静默忽略）。
//   B. 前端 `live/finalize.ts` 不得往 Query 缓存写本地构造的消息行（`setQueryData`）。
//   C. 前端 `app/notify.ts` 不得重新长出终态文案表（`status → 中文标签` 的映射住服务端）。
//
// 反向对照（2026-11-25 实测，三条各做一次）：
//   ① 从 `NotifyEventReq` 删掉 `deny_unknown_fields` → A 红，点名它；
//   ② 在 `finalize.ts` 里加回 `qc.setQueryData(` → B 红；
//   ③ 在 `notify.ts` 里加回 `const STATUS_LABEL` → C 红。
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

const NOTIFY_RS = read('crates/app/src/routes/notify.rs')
const FINALIZE_TS = read('frontend/src/live/finalize.ts')
const NOTIFY_TS = read('frontend/src/app/notify.ts')
const CLIENT_TS = read('frontend/src/api/client.ts')

t('自检：三份源码都读到了（路径写错会让判据对着空串通过）', () => {
  assert.ok(NOTIFY_RS.length > 2_000, `notify.rs 只读到 ${NOTIFY_RS.length} 字节`)
  assert.ok(FINALIZE_TS.length > 1_000, `finalize.ts 只读到 ${FINALIZE_TS.length} 字节`)
  assert.ok(NOTIFY_TS.length > 1_000, `notify.ts 只读到 ${NOTIFY_TS.length} 字节`)
  assert.ok(CLIENT_TS.length > 10_000, `client.ts 只读到 ${CLIENT_TS.length} 字节`)
})

/// 取 `NotifyEventReq` 结构体正文（到下一个顶层 `}` 为止）。
function notifyReqBody() {
  const i = NOTIFY_RS.indexOf('struct NotifyEventReq')
  assert.ok(i > 0, '找不到 `struct NotifyEventReq`——它改名了，判据已失联')
  const open = NOTIFY_RS.indexOf('{', i)
  assert.ok(open > 0, '`NotifyEventReq` 后面找不到 `{`')
  let depth = 0
  for (let p = open; p < NOTIFY_RS.length; p++) {
    if (NOTIFY_RS[p] === '{') depth++
    else if (NOTIFY_RS[p] === '}') {
      depth--
      if (depth === 0) return NOTIFY_RS.slice(open + 1, p)
    }
  }
  return ''
}

t('A. 通知请求体不得含服务端查得到的字段（终态/标题/会话）', () => {
  const body = notifyReqBody()
  assert.ok(body.trim().length > 0, '`NotifyEventReq` 正文解析为空——判据会假绿')
  const forbidden = ['status', 'title', 'session_id']
  // 只判「作为字段声明出现」：形如 `status: String` / `title: Option<String>`。
  const found = forbidden.filter((f) => new RegExp(`\\b${f}\\s*:`).test(body))
  assert.deepEqual(
    found,
    [],
    '这些字段服务端能从库里查（`runs.status` / `sessions.title` / `runs.session_id`），' +
      '让客户端再报一份就是把权威交给它：\n  ' +
      found.join(', ') +
      '\n修法：请求体只留 `run_id` + `foreground`，其余在 handler 里查。',
  )
})

t('A2. 通知请求体必须 `deny_unknown_fields`（否则旧客户端多报被静默忽略）', () => {
  const i = NOTIFY_RS.indexOf('struct NotifyEventReq')
  assert.ok(i > 0, '找不到 `NotifyEventReq`')
  // **只认属性行**，不认注释。
  //
  // 第一版写的是「结构体前 400 字节里出现 `deny_unknown_fields`」，反向对照实测是**假绿**：
  // 该结构体的文档注释里就有「`deny_unknown_fields` 是有意的」这句话，删掉真正的
  // `#[serde(...)]` 属性后判据仍然通过。这正是本仓记过的形态——判据命中的是解释文字，
  // 而不是被守护的那件事。
  //
  // 回溯窗口跨越「属性 + 文档注释」两种行，遇到空行停：结构体的形态是
  //   /// 文档若干行
  //   #[derive(Deserialize)]
  //   #[serde(deny_unknown_fields)]
  //   pub(in crate::routes) struct NotifyEventReq {
  // 文档注释夹在属性中间（本仓的写法），只跳过连续属性行会一个属性都收不到——
  // 那会让判据变成「永远报缺」的假红。
  const lines = NOTIFY_RS.slice(0, i).split('\n')
  // 最后一格是**半行**（`pub(in crate::routes) `，切片正好切在 `struct` 前），
  // 它既不是属性也不是注释——先丢掉，否则回溯第一步就 break、一个属性也收不到。
  lines.pop()
  const attrs = []
  for (let p = lines.length - 1; p >= 0; p--) {
    const raw = lines[p].trim()
    if (!raw) break
    if (raw.startsWith('///') || raw.startsWith('//')) continue
    if (raw.startsWith('#[')) {
      attrs.unshift(raw)
      continue
    }
    break
  }
  const hasAttr = attrs.some((l) => l.startsWith('#[') && l.includes('deny_unknown_fields'))
  assert.ok(
    hasAttr,
    '`NotifyEventReq` 缺 `#[serde(deny_unknown_fields)]`（当前属性区：' +
      (attrs.join(' ') || '空') +
      '）。serde 默认忽略未知字段，于是仍按旧契约上报 `status` 的客户端会 200，' +
      '而那个值被丢掉——「上报了却没生效」是最难查的一类。',
  )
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

t('C. 前端通知模块不得重新长出终态文案表', () => {
  const src = stripLineComments(NOTIFY_TS)
  assert.ok(
    !/STATUS_LABEL/.test(src),
    '`app/notify.ts` 里出现 `STATUS_LABEL`：`status → 中文标签` 的映射住服务端' +
      '（`toast.rs::status_label`）。前端再存一份，改一处漏一处会让通知播报与真实终态不一致。',
  )
})

t('C2. 前端上报通知时只发 run_id 与 foreground', () => {
  const i = CLIENT_TS.indexOf('notifyEvent:')
  assert.ok(i > 0, '在 `client.ts` 里找不到 `notifyEvent:` 定义——正则失配')
  const block = CLIENT_TS.slice(i, i + 500)
  const bodyMatch = /body:\s*\{([^}]*)\}/.exec(block)
  assert.ok(bodyMatch, '`notifyEvent` 的 `body` 不是对象字面量——判据需要跟着改')
  const keys = [...bodyMatch[1].matchAll(/(\w+)\s*:/g)].map((m) => m[1]).sort()
  assert.deepEqual(
    keys,
    ['foreground', 'run_id'],
    '通知上报的 body 只允许 `run_id` 与 `foreground`（实得：' + keys.join(', ') + '）',
  )
})

await runCases(cases)
