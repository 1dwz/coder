// 长期目标提示词消息（`messages.kind='goal_round'`）的解析与渲染分派契约。
//   node frontend/src/goalPrompt.test.mjs
//
// 为什么值得钉住：
//   1. **头部形态**是「第几轮 / 上限多少 / 是首轮还是恢复」的唯一来源。三支提示词
//      （首轮 / 续跑 / 恢复）由后端 `goal::{first_round_prompt, continuation_prompt,
//      resume_prompt}` 生成，前两者都写「第 1 轮 / 第 N 轮」，恢复写「恢复执行 · 第 1 轮」——
//      只看轮次会把恢复轮误当首轮（语义完全不同：恢复是同一目标的新周期）。
//   2. **kind 字面量是跨语言契约**：后端 `db::GOAL_ROUND_MESSAGE_KIND` 改名时前端
//      `kind === 'goal_round'` 会静默失效——goal 提示词退回右侧大气泡，任何一边的
//      单测都不红（本仓反复出过的形态）。所以这里直接解析 Rust 常量。
//   3. **默认折叠**是用户明确要求（「这个消息气泡改为一个卡片默认折叠」）。折叠初值改回
//      `true` 时没有任何报错，只有观感退化——必须静态钉住。
//   4. 解析失败必须**退化而不丢内容**：旧格式 / 手改过的历史行不该渲染出坏卡片。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { GOAL_ROUND_KIND, parseGoalPrompt, goalPromptHeading } from './goalPrompt.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 去掉注释后再断言：否则注释里提到的字样会让静态断言假绿（本仓实测过这类假绿）。
function stripComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, ' ').replace(/^[ \t]*\/\/.*$/gm, '')
}

/// 线上真实形态（会话 `8d6aec4f-20261017-170815839-0000` 的第 2 轮消息，id=166118，
/// 头部与分段顺序原样；正文按截断处理，结构不变）。
const REAL_CONTINUE = [
  '【长期目标 · 第 2 轮】（最多 50 轮）',
  '',
  '# 目标',
  '完成 goal.md 目标',
  '',
  '# 上一轮结果',
  '上一轮的收尾总结（截断）：',
  'L0 授权已从磁盘真值上证明完成：在 ro.adb.secure=1 下两条通道都正常。',
  '',
  '# 指令',
  '目标尚未完成（上一轮没有以 complete 收尾）。继续推进：接着上一轮的结果做下一步实际工作。',
].join('\n')

const REAL_FIRST = [
  '【长期目标 · 第 1 轮】（最多 50 轮）',
  '',
  '# 目标',
  '完成 goal.md 目标',
  '',
  '# 运行方式',
  '这是无人值守的长期目标模式：本轮结束后，若目标尚未完成，宿主会自动开启下一轮。',
  '- 本轮结束时正常收尾即可；下一轮会自动开始。',
].join('\n')

const REAL_RESUME = [
  '【长期目标 · 恢复执行 · 第 1 轮】（最多 50 轮）',
  '',
  '用户把上一个已终止的目标恢复执行——你面对的是**同一个目标的新周期**，不是新目标。',
  '',
  '# 目标',
  '完成 goal.md 目标',
  '',
  '# 上一次执行的中断',
  '用户主动停止了这个目标（原因：先放一放）。',
  '',
  '# 指令',
  '从**当前实际状态**出发，接着上一周期的进展做下一步实际工作。',
].join('\n')

/// 暂停后恢复：后端 `resume_prompt` 的 paused 分支标题是「继续暂停的目标」，
/// 轮次沿用被中断的那一轮——与「恢复执行 · 第 1 轮」是**两条不同的分支**。
const REAL_PAUSED = [
  '【长期目标 · 继续暂停的目标 · 第 3 轮】（最多 50 轮）',
  '',
  '用户把暂停的目标继续跑起来——你面对的是**被中断那一轮的继续**（第 3 轮），不是新周期。',
  '',
  '# 目标',
  '完成 goal.md 目标',
  '',
  '# 上一次执行的中断',
  '目标被暂停了（原因：用户停止了当前轮）。',
  '',
  '# 指令',
  '从**当前实际状态**出发，接着上一周期的进展做下一步实际工作。',
].join('\n')

// ---------------------------------------------------------------------------
// 1. 跨语言契约：kind 字面量与后端常量同值
// ---------------------------------------------------------------------------

t('GOAL_ROUND_KIND 必须与后端 db::GOAL_ROUND_MESSAGE_KIND 逐字一致', () => {
  // 后端改名时前端 `kind === 'goal_round'` 会静默失效（提示词退回大气泡），
  // 任何一边的单测都不红 —— 所以直接解析 Rust 源码。
  const rs = readFileSync(new URL('../../crates/app/src/db/mod.rs', import.meta.url), 'utf8')
  const m = /pub const GOAL_ROUND_MESSAGE_KIND: &str = "([^"]+)";/.exec(rs)
  assert.ok(m, '解析不到 db::GOAL_ROUND_MESSAGE_KIND 常量（改名时请同步本用例）')
  assert.equal(GOAL_ROUND_KIND, m[1], 'kind 字面量漂移：前端按 kind 分流，后端改名即静默失效')
})

// ---------------------------------------------------------------------------
// 2. 三种头部形态
// ---------------------------------------------------------------------------

t('首轮：phase=first，轮次与上限解析正确，目标取 # 目标 段', () => {
  const p = parseGoalPrompt(REAL_FIRST)
  assert.ok(p, '首轮提示词必须解析成功')
  assert.equal(p.phase, 'first')
  assert.equal(p.turns, 1)
  assert.equal(p.maxTurns, 50)
  assert.equal(p.objective, '完成 goal.md 目标')
  assert.deepEqual(p.sections.map((s) => s.title), ['目标', '运行方式'])
})

t('续跑：phase=continue，摘要取「上一轮结果」首行（用户扫一眼就知道上轮做到哪）', () => {
  const p = parseGoalPrompt(REAL_CONTINUE)
  assert.ok(p)
  assert.equal(p.phase, 'continue')
  assert.equal(p.turns, 2)
  assert.equal(p.maxTurns, 50)
  assert.equal(p.objective, '完成 goal.md 目标')
  assert.equal(
    p.digest,
    '上一轮的收尾总结（截断）：',
    '折叠态摘要取「上一轮结果」段的首行非空文本',
  )
  assert.deepEqual(p.sections.map((s) => s.title), ['目标', '上一轮结果', '指令'])
})

t('暂停后恢复：phase=paused，且轮次沿用被中断的那一轮', () => {
  const p = parseGoalPrompt(REAL_PAUSED)
  assert.ok(p, 'paused 恢复轮的标题必须被解析（否则整张卡退化成通用 Markdown）')
  assert.equal(p.phase, 'paused')
  assert.equal(p.turns, 3, '原地续跑：轮次不是 1')
  assert.equal(p.maxTurns, 50)
  assert.equal(p.objective, '完成 goal.md 目标')
  assert.deepEqual(p.sections.map((s) => s.title), ['目标', '上一次执行的中断', '指令'])
})

t('恢复：phase=resume（不能只看轮次——恢复轮也写「第 1 轮」）', () => {
  const p = parseGoalPrompt(REAL_RESUME)
  assert.ok(p)
  assert.equal(p.phase, 'resume', '恢复轮必须与首轮区分开（语义完全不同）')
  assert.equal(p.turns, 1)
  assert.equal(p.maxTurns, 50)
  assert.equal(p.objective, '完成 goal.md 目标')
  assert.deepEqual(p.sections.map((s) => s.title), ['目标', '上一次执行的中断', '指令'])
})

// ---------------------------------------------------------------------------
// 3. 标题文案（不编造数字）
// ---------------------------------------------------------------------------

t('标题带轮次/上限；恢复轮显式标「恢复执行」', () => {
  assert.equal(goalPromptHeading(parseGoalPrompt(REAL_FIRST)), '长期目标 · 第 1/50 轮')
  assert.equal(goalPromptHeading(parseGoalPrompt(REAL_CONTINUE)), '长期目标 · 第 2/50 轮')
  assert.equal(
    goalPromptHeading(parseGoalPrompt(REAL_RESUME)),
    '长期目标 · 恢复执行 · 第 1/50 轮',
  )
  assert.equal(
    goalPromptHeading(parseGoalPrompt(REAL_PAUSED)),
    '长期目标 · 继续暂停的目标 · 第 3/50 轮',
  )
})

t('拿不到轮次/上限时不编造数字（与 goalProgressText 同一取向）', () => {
  assert.equal(goalPromptHeading({ phase: 'continue', turns: 3, maxTurns: null }), '长期目标 · 第 3 轮')
  assert.equal(goalPromptHeading({ phase: 'continue', turns: null, maxTurns: 50 }), '长期目标 · 最多 50 轮')
  assert.equal(goalPromptHeading(null), '长期目标')
  for (const p of [
    { phase: 'continue', turns: null, maxTurns: null },
    { phase: 'continue', turns: 3, maxTurns: null },
  ]) {
    assert.doesNotMatch(goalPromptHeading(p), /undefined|NaN/, '标题里不得出现 undefined/NaN')
  }
})

// ---------------------------------------------------------------------------
// 4. 退化输入（不丢内容、不渲染坏卡片）
// ---------------------------------------------------------------------------

t('头部对不上时返回 null（调用方退化为通用卡片，正文原样可见）', () => {
  // 用户真的手打了同类开头但形状不同 → 不该被当宿主提示词解析（否则会显示半张卡）
  assert.equal(parseGoalPrompt('【长期目标 · 我自己写的标题】'), null)
  assert.equal(parseGoalPrompt('【长期目标 · 第 3 轮】没有「最多 N 轮」那段'), null)
  assert.equal(parseGoalPrompt('普通的一行提问'), null)
  assert.equal(parseGoalPrompt(''), null)
  assert.equal(parseGoalPrompt(undefined), null)
  assert.equal(parseGoalPrompt(null), null)
})

t('头部之后没有分段时 sections 为空、objective 为空（渲染层退回整段正文）', () => {
  const p = parseGoalPrompt('【长期目标 · 第 1 轮】（最多 5 轮）\n没有任何分段标题的正文')
  assert.ok(p, '头部合法就必须解析成功（正文缺分段是另一件事）')
  assert.deepEqual(p.sections, [])
  assert.equal(p.objective, '')
  assert.equal(p.digest, '', '拿不到任何素材时摘要为空串（渲染层只显示轮次）')
})

t('行中的 `# ` 不算分段标题（与 contextNotice 的行首约定一致）', () => {
  const body = [
    '【长期目标 · 第 1 轮】（最多 5 轮）',
    '',
    '# 目标',
    '第一行',
    '这一行里提到 # 但不是标题',
    '  # 缩进的也不算',
    '# 指令',
    '做点什么',
  ].join('\n')
  const p = parseGoalPrompt(body)
  assert.deepEqual(p.sections.map((s) => s.title), ['目标', '指令'])
  assert.match(p.sections[0].body, /这一行里提到 # 但不是标题/)
})

// ---------------------------------------------------------------------------
// 5. 渲染分派（静态读源码）
// ---------------------------------------------------------------------------

t('MessageView 按 kind 分流到 GoalPromptCard，且卡片**默认折叠**', () => {
  const src = stripComments(readFileSync(new URL('./messages.jsx', import.meta.url), 'utf8'))
  // ① 必须真的按 kind 分流（不能按正文前缀 —— 那会把用户自己打的同样开头也折起来）
  assert.match(
    src,
    /msg\.kind === GOAL_ROUND_KIND/,
    'MessageView 必须按 kind 分流（kind 是后端的结构化判据）',
  )
  assert.match(src, /<GoalPromptCard/, '必须渲染 GoalPromptCard')
  // ② 折叠初值必须是 false（用户明确要求「默认折叠」）
  const at = src.indexOf('function GoalPromptCard(')
  assert.ok(at > 0, '找不到 GoalPromptCard（改名时请同步本用例）')
  const body = src.slice(at, src.indexOf('\n})', at))
  assert.match(body, /useState\(false\)/, 'GoalPromptCard 必须默认折叠（useState(false)）')
  assert.doesNotMatch(body, /useState\(true\)/, '不得默认展开（用户要求默认折叠）')
  // ③ 展开态必须按分段渲染，否则 3000 字连排读不下去
  assert.match(body, /parsed\.sections\.map/, '展开态必须按 sections 分段渲染')
  // ④ 解析失败必须退化而不是返回 null —— 内容不许丢
  assert.match(body, /parseGoalPrompt\(msg\.content\)/, '必须用纯函数解析')
  assert.match(
    body,
    /:\s*<Markdown text=\{msg\.content \|\| ''\} \/>/,
    '解析失败必须退化为整段正文（宁可少信息，不可丢内容）',
  )
})

t('goalPrompt.js 是纯模块（可被 node 单测导入，不含 JSX/React）', () => {
  // 抄实现是本仓的硬红线：解析若内联在 .jsx 里，.mjs 测试就导不进来、只能抄一份
  // （抄的副本拦不住线上回归）。这条钉住「解析住在 .js 纯模块」。
  const src = readFileSync(new URL('./goalPrompt.js', import.meta.url), 'utf8')
  assert.doesNotMatch(src, /from 'react'/, 'goalPrompt.js 必须纯逻辑，不得依赖 React')
  assert.doesNotMatch(src, /<[A-Z]/, 'goalPrompt.js 不得含 JSX')
  assert.match(src, /export function parseGoalPrompt/, '必须导出 parseGoalPrompt')
})

t('CSS 里折叠体有界且可滚动（展开后不该把会话流顶出视野）', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')
  const at = css.indexOf('.grc-body {')
  assert.ok(at > 0, 'styles.css 里找不到 .grc-body（改名时请同步本用例）')
  const body = css.slice(at, css.indexOf('}', at))
  assert.match(body, /display:\s*none/, '折叠态必须 display:none')
  assert.match(body, /max-height:/, '.grc-body 必须限高（与 .ctx-notice-body 同口径）')
  assert.match(body, /overflow:\s*(auto|scroll)/, '.grc-body 必须可滚动')
  assert.match(
    css,
    /\.goal-round-card\.open \.grc-body \{ display: block; \}/,
    '展开态必须真的显示正文',
  )
})

await runCases(cases)
