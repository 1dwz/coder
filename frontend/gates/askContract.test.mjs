// 门禁：ask_user_question 的跨端契约。
//
// 为什么必须有：这张卡是**阻塞工具的唯一入口**。任何一处字面量漂移都不会报错，
// 只会让用户看到「工具一直 running / 提交没反应」：
//   · 工具名写错      -> ToolRow 认不出，退回普通工具行，永远没有作答入口；
//   · 保留行标签写错  -> 模型给的「其他」不被滤掉，后端按 ReservedLabel 拒整次提问；
//   · 提交缺 call_id  -> 后端第一件事就判空并 400，阻塞中的工具永远等不到投递。
// 三条都已经在真实使用里踩过或差点踩到（call_id 是 2026-10-28 修 client.ts 时发现的）。
//
// 判据照本仓既有的「读 Rust 源码比对」范式（streamContract）：
// 解析失败必须 FAIL（先断言找到了那些行），否则实现一改名，正则零次匹配、用例永远绿。
// 反向对照（2026-11-15 实测）：把后端 `MAX_QUESTIONS` 从 4 改成 7 → 「问题数上限与后端
// MAX_QUESTIONS 同值」精确变红（报「前端会放过后端必拒的参数」）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const RUST_ASK = join(ROOT, 'crates/app/src/ask.rs')
const RUST_RUNS = join(ROOT, 'crates/app/src/routes/runs.rs')
const TS_MODEL = join(ROOT, 'frontend/src/features/thread/askModel.ts')
const TS_CLIENT = join(ROOT, 'frontend/src/api/client.ts')
const TS_TOOLROW = join(ROOT, 'frontend/src/features/thread/ToolRow.tsx')

const rustAsk = readFileSync(RUST_ASK, 'utf8')
const rustRuns = readFileSync(RUST_RUNS, 'utf8')
const tsModel = readFileSync(TS_MODEL, 'utf8')
const tsClient = readFileSync(TS_CLIENT, 'utf8')
const tsToolRow = readFileSync(TS_TOOLROW, 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 从 Rust 取一个 `pub const X: &str = "…";` 的值。 */
function rustConst(src, name) {
  const m = new RegExp(`pub const ${name}:\\s*&str\\s*=\\s*"([^"]+)";`).exec(src)
  return m ? m[1] : null
}

t('自检：两侧常量都解析到了（解析失配必须 FAIL，不许零次匹配全绿）', () => {
  const tool = rustConst(rustAsk, 'TOOL_NAME')
  const custom = rustConst(rustAsk, 'CUSTOM_LABEL')
  assert.ok(tool, '后端 ask.rs 里找不到 TOOL_NAME —— 正则失配或实现改名')
  assert.ok(custom, '后端 ask.rs 里找不到 CUSTOM_LABEL —— 正则失配或实现改名')

  const tsTool = /export const TOOL_NAME = '([^']+)'/.exec(tsModel)
  const tsCustom = /export const CUSTOM_LABEL = '([^']+)'/.exec(tsModel)
  assert.ok(tsTool, '前端 askModel.ts 里找不到 TOOL_NAME')
  assert.ok(tsCustom, '前端 askModel.ts 里找不到 CUSTOM_LABEL')
})

t('工具名与保留行标签逐字一致（改名会让卡片彻底不出现）', () => {
  assert.equal(
    /export const TOOL_NAME = '([^']+)'/.exec(tsModel)[1],
    rustConst(rustAsk, 'TOOL_NAME'),
    'TOOL_NAME 与后端不一致 —— ToolRow 会认不出这个名字，退回普通工具行，用户永远没有作答入口',
  )
  assert.equal(
    /export const CUSTOM_LABEL = '([^']+)'/.exec(tsModel)[1],
    rustConst(rustAsk, 'CUSTOM_LABEL'),
    'CUSTOM_LABEL 与后端不一致 —— 模型给的「其他」不会被滤掉，后端按 ReservedLabel 拒整次提问',
  )
})

t('问题数上限与后端 MAX_QUESTIONS 同值', () => {
  const be = /pub const MAX_QUESTIONS: usize = (\d+);/.exec(rustAsk)
  assert.ok(be, '后端找不到 MAX_QUESTIONS —— 正则失配')
  const fe = /export const MAX_QUESTIONS = (\d+)/.exec(tsModel)
  assert.ok(fe, '前端找不到 MAX_QUESTIONS')
  assert.equal(Number(fe[1]), Number(be[1]), '问题数上限不一致：前端会放过后端必拒的参数')
})

t('多选键名必须与后端手工解析用的键一致（camelCase）', () => {
  // ★ 这条是本轮真实事故的护栏。后端 AskQuestion **没有 Deserialize**，
  // 参数是手工解析的：`multi_select: item.get("multiSelect")...`。
  // 结构体字段叫 multi_select，但**跨端传的键是 multiSelect**。
  // 我第一版按结构体字段名写成 snake_case，真实数据全部解析失败 →
  // 卡片退化成裸工具行 → 用户看到「工具一直 running、没有作答入口」。
  const beKey = /\.get\("([A-Za-z_]+)"\)\s*\n?\s*\.and_then\(\|v\| v\.as_bool\(\)\)/.exec(rustAsk)
  assert.ok(beKey, '在 ask.rs 里找不到「取 bool 的那个手工解析键」—— 正则失配或实现改动')
  const backendKey = beKey[1]
  assert.equal(backendKey, 'multiSelect', `后端解析用的键变了（现在是 ${backendKey}），请同步前端 parseAsk`)

  // 前端必须读同一个键
  assert.match(
    tsModel,
    /multiSelect:\s*o\.multiSelect === true/,
    `前端 parseAsk 必须读 args 里的 "${backendKey}"（与后端手工解析同键）`,
  )
  // 反向：不得同时读 snake_case（两处都读 = 契约含糊，改名时会漏掉一侧）
  assert.ok(
    !/multi_select:\s*o\.multi_select/.test(tsModel),
    'parseAsk 不得读 o.multi_select —— 后端手工解析读的是 multiSelect',
  )
})

t('提交载荷必须带 call_id（后端 AnswerReq 的第一个字段就是它）', () => {
  // 后端侧：确认 AnswerReq 里确实有 call_id，且它是 String（不是 Option）
  const reqBody = /struct AnswerReq \{([\s\S]*?)\n\}/.exec(rustRuns)
  assert.ok(reqBody, '后端找不到 routes/runs.rs::AnswerReq —— 正则失配')
  assert.match(
    reqBody[1],
    /call_id:\s*String/,
    '后端 AnswerReq 不再要求 call_id（String）—— 本门禁的前提变了，请核对前端是否还需要传',
  )

  // 前端侧：answerRun 的 body 类型里必须有 call_id，且实现里真的把它放进请求体
  const sig = /answerRun:\s*\([\s\S]*?\)\s*=>/.exec(tsClient)
  assert.ok(sig, '前端 client.ts 里找不到 answerRun 定义 —— 正则失配')
  assert.match(sig[0], /call_id:\s*string/, 'answerRun 的入参类型里没有 call_id —— 调用方无从传入')

  // 函数体边界：从 `answerRun:` 到下一个**缩进 4 空格**的 `}),`
  // （它是对象属性，收尾不是 `  }` 而是 `    }),`；用错边界会切到整个对象的结尾，
  //  那会让下面的断言在「别处出现 call_id」时假绿）。
  const start = tsClient.indexOf('answerRun:')
  assert.ok(start >= 0, '前端 client.ts 里找不到 answerRun —— 正则失配')
  const endIdx = tsClient.indexOf('\n    }),', start)
  assert.ok(endIdx > start, '切不到 answerRun 的函数体边界 —— 正则失配')
  const bodyPart = tsClient.slice(start, endIdx + 8)
  assert.ok(bodyPart.length < 1200, `切到的片段过长（${bodyPart.length} 字符），边界判据失效`)
  assert.match(
    bodyPart,
    /call_id:\s*body\.call_id/,
    'answerRun 没把 call_id 放进请求体 —— 后端会 400「call_id 不能为空」，阻塞中的工具永远等不到投递',
  )
  // 正面对照：另外三个字段也必须真的发出去（否则「只发 call_id」也能过上面那条）
  for (const k of ['cancelled', 'note', 'answers']) {
    assert.match(bodyPart, new RegExp(`${k}:\\s*body\\.${k}`), `answerRun 没把 ${k} 放进请求体`)
  }
})

t('ToolRow 必须把 ask_user_question 接到 AskCard（否则卡片等于没实现）', () => {
  // 判据是「ToolRow 里出现按名字分派到 AskCard 的分支」。
  // 只断言 AskCard 组件存在是不够的 —— 组件写好了但没接进去，
  // 用户看到的仍然是那个永远 running 的工具行（本轮实测过这种假绿）。
  //
  // 分派键接受 `key` 与 `name`：2026-11 起按**后端声明的**展示器键分派
  // （`key = view ?? name`），前端不再自己归一化工具名。写死 `name === …`
  // 会在实现按契约搬家时产生假红；漏接线仍然会红（分支没了，字面量一起消失）。
  assert.match(
    tsToolRow,
    /(?:key|name) === 'ask_user_question'/,
    'ToolRow 里没有 ask_user_question 的分派分支 —— 提问卡不会被渲染',
  )
  assert.match(tsToolRow, /<AskCard\b/, 'ToolRow 没有渲染 <AskCard> —— 分派分支是空的')
})

t('提交按钮的判据用 hasAnswer（空提交语义是拒绝，必须走独立按钮）', () => {
  const card = readFileSync(join(ROOT, 'frontend/src/features/thread/AskCard.tsx'), 'utf8')
  assert.match(card, /hasAnswer\(draft\)/, 'AskCard 的提交按钮没有用 hasAnswer 判据')
  assert.match(card, /buildDecline\(/, 'AskCard 没有实现「暂不回答」（拒绝通道）')
})

await runCases(cases)
