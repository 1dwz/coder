// 门禁：**压缩上下文**这个按钮的跨端超时契约（服务端先到期、客户端后到期、超时映射 504）。
//
// 为什么必须有（2026-11-22 实测，用户原话「请求超时：服务在期限内没有响应（它可能正忙，
// 或上游模型太慢） 压缩上下文超时？」）：
//   · 前端 `api.compactNow` **没传 `timeoutMs`** → 落回 `DEFAULT_TIMEOUT_MS = 20s`；
//   · 后端 `compact_session` **没有任何总时限**，只靠下层「单请求 300s × 重试阶梯」。
// 而同一会话（485k token）的摘要调用本身就要 **19.1s**（日志 `elapsed_ms=19108`），
// 再加重建 400 条历史与装配工具 —— 先到期的必然是浏览器。用户于是看到
// 「服务在期限内没有响应」，而服务一直在正常摘要；那次压缩整份作废
// （库里 `compactions` 没有对应行），5 分钟后自动压缩才做了同一件事。
//
// 这条判据的**实现**在 `timeoutContract.mjs`（与 `polishContract` 共用一份）：
// 两处各抄一遍「客户端必须更大」就会改一处漏一处，而漏掉的那侧正是用户看到的假故障。
//
// 反向对照（2026-11-22 实测，四个方向，逐条确认变红并点名）：
//   ① 把 `client.ts` 里 `compactNow` 的 `timeoutMs: COMPACT_TIMEOUT_MS` 删掉
//      → 「执行端点必须显式传 COMPACT_TIMEOUT_MS」变红；
//   ② 把 `COMPACT_DEADLINE_SECS` 改成 200 → 「客户端超时必须大于服务端总时限」变红
//      并打印 `150000ms 必须大于 200s`；
//   ③ 改成 300 → 「服务端时限必须小于单请求上限」变红（硬墙此时已无意义）；
//   ④ 把 `routes/settings.rs` 里的 `GATEWAY_TIMEOUT` 全换成 `BAD_REQUEST`
//      → 「超时映射成 504」变红并点名该文件。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { assertClientOutlastsServer } from './timeoutContract.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

const RUST_MC = read('crates/app/src/agent/manual_compaction.rs')
const RUST_ROUTE = read('crates/app/src/routes/settings.rs')
const RUST_TABLE = read('crates/app/src/routes/table.rs')
const TS_CLIENT = read('frontend/src/api/client.ts')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 取 `client.ts` 里某个端点的定义段：到下一个同级方法定义或对象结尾为止。
 *
 * 为什么不按 `\n  }),` 切：`compactPreview` 是 `request<…>(…)` 直接收尾（没有
 * options 对象），按那个切会一路吃到 `compactNow`——于是「预览不该传 timeoutMs」
 * 这条判据会被执行端点的常量**假红灯**（实测踩到）。按「下一个 `name: (`」切对两种形态都成立。
 */
function endpointBlock(name) {
  const start = TS_CLIENT.indexOf(`  ${name}: (`)
  assert.ok(start >= 0, `在 client.ts 里找不到 \`${name}: (\` 定义——正则失配`)
  const rest = TS_CLIENT.slice(start + 1)
  const next = rest.search(/\n  [a-zA-Z_$][\w$]*: \(/)
  const body = next > 0 ? rest.slice(0, next) : rest
  assert.ok(body.includes(`${name}: (`), `切出来的段落不含 ${name} 定义——切分判据失配`)
  return body
}

t('自检：两侧都解析到合理读数（解析失配必须 FAIL，不许拿 NaN 互相比）', () => {
  assert.ok(RUST_MC.length > 3_000, `manual_compaction.rs 只有 ${RUST_MC.length} 字节——读错文件？`)
  assert.match(
    RUST_MC,
    /pub const COMPACT_DEADLINE_SECS: u64 = [\d_]+/,
    '在 manual_compaction.rs 里找不到 COMPACT_DEADLINE_SECS——正则失配或常量被改名',
  )
  assert.match(
    TS_CLIENT,
    /export const COMPACT_TIMEOUT_MS = [\d_]+/,
    '在 client.ts 里找不到 COMPACT_TIMEOUT_MS——正则失配或常量被改名',
  )
})

t('超时口径：服务端先到期，客户端后到期（倒过来就把「上游慢」报成「服务没响应」）', () => {
  const serverSecs = Number(
    /pub const COMPACT_DEADLINE_SECS: u64 = ([\d_]+)/.exec(RUST_MC)?.[1]?.replace(/_/g, ''),
  )
  const clientMs = Number(
    /export const COMPACT_TIMEOUT_MS = ([\d_]+)/.exec(TS_CLIENT)?.[1]?.replace(/_/g, ''),
  )
  assertClientOutlastsServer({ label: '压缩上下文', serverSecs, clientMs })
})

t('执行端点必须显式传 COMPACT_TIMEOUT_MS（不传就是默默用 20s 默认值，正是本次缺陷）', () => {
  const block = endpointBlock('compactNow')
  assert.match(
    block,
    /timeoutMs: COMPACT_TIMEOUT_MS/,
    'compactNow 必须传 `timeoutMs: COMPACT_TIMEOUT_MS`：不传就走 DEFAULT_TIMEOUT_MS(20s)，' +
      '而这个端点会发一次真实的上游摘要调用（485k 上下文实测 19.1s）',
  )
  // 另写字面量同样不可接受：那会让两侧契约失去把守（改常量而测试照绿）。
  assert.ok(
    !/timeoutMs: \d/.test(block),
    'compactNow 的超时必须引用常量，不得写死数字',
  )
})

t('预览端点保持默认短超时（它不发模型调用，长超时只会让「卡住」晚 130 秒才显形）', () => {
  const block = endpointBlock('compactPreview')
  assert.match(block, /\/compact`/, 'compactPreview 的路径变了？')
  assert.ok(
    !/timeoutMs:/.test(block),
    'compactPreview 不该传 timeoutMs：它只读库 + 估算，20s 默认值足够；' +
      '给它 150s 意味着一次真的卡住要让用户干等两分半',
  )
})

t('后端必须有硬墙（没有它，前端等多久都可能被下游重试阶梯拖死）', () => {
  // 判据是**结构**而不是「文件里出现过 timeout 字样」：必须真的把摘要调用包进
  // `tokio::time::timeout`，并且传的是算出来的剩余时间（写死常量 = 参数化失效，
  // 那条 `摘要调用超时` 用例会红，而这里先拦一道）。
  assert.match(
    RUST_MC,
    /tokio::time::timeout\(\s*remain,/,
    '摘要调用必须包在 `tokio::time::timeout(remain, …)` 里（remain = 时限 - 已用）',
  )
  // 本地准备（读历史 + 装配 system/tools）也可能吃掉整个预算：超了要就地报错，
  // 不再发一个注定越墙的上游请求（那既费钱又只会换来更难归因的超时）。
  assert.match(
    RUST_MC,
    /if spent >= deadline \{/,
    '本地准备耗尽预算时必须先报错（`if spent >= deadline`）',
  )
})

t('超时映射成 504（落进 400 会被 describeError 说成「改改输入再试」）', () => {
  // 文案是前后端的连接点：后端 bail 的子串、路由分档的匹配串、前端 describeError 的
  // 504 分支三者必须对得上。改任一处都要同时改另外两处。
  assert.match(
    RUST_MC,
    /本次压缩超时/,
    '超时文案必须含「本次压缩超时」——路由层按这个子串判 504（见 routes/settings.rs）',
  )
  assert.match(
    RUST_ROUTE,
    /本次压缩超时[\s\S]{0,80}GATEWAY_TIMEOUT/,
    'routes/settings.rs 必须把「本次压缩超时」映射成 504（GATEWAY_TIMEOUT）',
  )
})

t('端点：前端调的路径在后端 router 里注册过，且方法没挂错', () => {
  const path = /`(\/api\/[^`]+)`/.exec(endpointBlock('compactNow'))
  assert.ok(path, '在 client.ts 的 compactNow 组里找不到 /api/… 模板串——正则失配')
  const norm = path[1].replace(/\$\{[^}]+\}/g, ':id')
  assert.ok(
    RUST_TABLE.includes(`"${norm}"`),
    `client.ts 调的是 ${norm}，但 routes/table.rs 里没有这条路由`,
  )
  // 同一路径两个方法：GET 预览、POST 执行。挂反了就是「点按钮只估不压」。
  assert.match(
    RUST_TABLE.replace(/\s+/g, ' '),
    /"\/api\/sessions\/:id\/compact",\s*get\(compact_preview\)\.post\(compact_now\)/,
    '同一路径必须 GET→compact_preview、POST→compact_now（挂反即「点了没反应」）',
  )
})

await runCases(cases)
