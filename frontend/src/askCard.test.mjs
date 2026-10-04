// `ask_user_question` 卡片数据层（纯函数 + 静态读工具卡源码，不启浏览器）。
//   node frontend/src/askCard.test.mjs
//
// 为什么值得钉住：
//   1. 保留行标签是**前后端契约**：前端用它渲染「自行输入」那一行，后端用它拒绝模型
//      自造的同名选项。两边一旦不同值，界面上就会出现两行同名选项（一行点了没反应）。
//   2. 提交载荷的字段名与后端 `ask::Submission` 同形：写错一个字段名叫不出声，
//      表现只是「用户答了，模型什么也没收到」。
//   3. 「输入优先于勾选」与后端渲染规则一致，否则同一题会给出两个互相矛盾的答案。
//   4. 全空草稿必须被判为「不可提交」：后端把空提交收敛成拒绝说明，让用户点得动这个按钮
//      等于在界面上制造一个语义陷阱。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import {
  TOOL_NAME, CUSTOM_LABEL, parseAsk, createDraft, toggleOption, setCustom, setNote,
  hasAnswer, buildSubmission, buildDecline, summarizeAnswers,
} from './askCard.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const TWO = {
  questions: [
    {
      question: '用哪种鉴权？',
      header: '鉴权',
      options: [
        { label: 'Cookie', description: '浏览器自动携带', preview: '**优点**：无感' },
        { label: 'Bearer', description: '需要显式带头' },
      ],
    },
    {
      question: '要开哪些功能？',
      header: '功能',
      multiSelect: true,
      options: [{ label: '搜索', description: '' }, { label: '导出', description: '' }],
    },
  ],
}

t('保留行标签与工具名必须与后端同值', () => {
  // 后端 `ask.rs` 的字面量；这里直接读后端源码比对，避免「两边各写一份、改了忘同步」
  const rs = readFileSync(new URL('../../crates/app/src/ask.rs', import.meta.url), 'utf8')
  assert.match(rs, new RegExp(`pub const TOOL_NAME: &str = "${TOOL_NAME}"`), 'TOOL_NAME 必须同值')
  assert.match(
    rs,
    new RegExp(`pub const CUSTOM_LABEL: &str = "${CUSTOM_LABEL}"`),
    'CUSTOM_LABEL 必须同值（否则界面会出现两行同名选项）',
  )
  assert.equal(TOOL_NAME, 'ask_user_question')
})

t('参数解析：合法形状被完整带出，非法形状一律返回 null', () => {
  const parsed = parseAsk(TOOL_NAME, TWO)
  assert.equal(parsed.questions.length, 2)
  assert.equal(parsed.questions[0].header, '鉴权')
  assert.equal(parsed.questions[0].options[0].preview, '**优点**：无感')
  assert.equal(parsed.questions[0].options[1].preview, '', '无 preview 时给空串（渲染判据只用真值）')
  assert.equal(parsed.questions[1].multiSelect, true)
  assert.equal(parsed.questions[0].multiSelect, false)
  // 工具名不匹配 → 不是提问卡
  assert.equal(parseAsk('read_file', TWO), null)
  // 各种坏形状都不许「渲染半张卡」
  assert.equal(parseAsk(TOOL_NAME, {}), null)
  assert.equal(parseAsk(TOOL_NAME, { questions: [] }), null)
  assert.equal(parseAsk(TOOL_NAME, { questions: [{ question: 'q' }] }), null)
  assert.equal(parseAsk(TOOL_NAME, { questions: [{ question: 'q', options: [{ label: '只有一个' }] }] }), null)
  assert.equal(parseAsk(TOOL_NAME, null), null)
})

t('单选=替换且可取消，多选=切换', () => {
  const questions = parseAsk(TOOL_NAME, TWO).questions
  let d = createDraft(questions)
  d = toggleOption(d, 0, 'Cookie', false)
  assert.deepEqual(d.answers[0].selected, ['Cookie'])
  d = toggleOption(d, 0, 'Bearer', false)
  assert.deepEqual(d.answers[0].selected, ['Bearer'], '单选必须替换而不是累加')
  d = toggleOption(d, 0, 'Bearer', false)
  assert.deepEqual(d.answers[0].selected, [], '再点一次应能取消选择（否则误点后无法回头）')
  // 多选
  d = toggleOption(d, 1, '搜索', true)
  d = toggleOption(d, 1, '导出', true)
  assert.deepEqual(d.answers[1].selected, ['搜索', '导出'])
  d = toggleOption(d, 1, '搜索', true)
  assert.deepEqual(d.answers[1].selected, ['导出'])
  // 返回新对象（受控组件必须能靠引用变化看出差异）
  assert.notEqual(d, createDraft(questions), '必须返回新草稿对象')
})

t('可提交判据：任何一点内容都算，全空不算', () => {
  const questions = parseAsk(TOOL_NAME, TWO).questions
  const empty = createDraft(questions)
  assert.equal(hasAnswer(empty), false, '全空草稿必须不可提交')
  assert.equal(hasAnswer(setNote(empty, '   ')), false, '空白备注不算内容')
  assert.equal(hasAnswer(setNote(empty, '都行')), true)
  assert.equal(hasAnswer(toggleOption(empty, 0, 'Cookie', false)), true)
  assert.equal(hasAnswer(setCustom(empty, 1, '都要')), true)
})

t('提交载荷与后端 Submission 同形，且只带真正作答的题', () => {
  const questions = parseAsk(TOOL_NAME, TWO).questions
  let d = createDraft(questions)
  d = toggleOption(d, 1, '导出', true)
  d = setNote(d, '  顺便更新文档  ')
  const sub = buildSubmission(d)
  assert.deepEqual(Object.keys(sub).sort(), ['answers', 'cancelled', 'note'])
  assert.equal(sub.cancelled, false)
  assert.equal(sub.note, '顺便更新文档', '备注要去首尾空白')
  assert.equal(sub.answers.length, 1, '没作答的题不得进载荷（后端会按题号渲染，空条目只会添噪音）')
  assert.deepEqual(sub.answers[0], { question_index: 1, selected: ['导出'], custom: '' })
  // 输入优先于勾选，且此时不再回传选项（与后端渲染规则一致）
  let e = createDraft(questions)
  e = toggleOption(e, 0, 'Cookie', false)
  e = setCustom(e, 0, '用双向 TLS')
  const sub2 = buildSubmission(e)
  assert.deepEqual(sub2.answers[0], { question_index: 0, selected: [], custom: '用双向 TLS' })
  // 拒绝作答：走同一条通道，但 cancelled=true（备注照样带上）
  const decline = buildDecline(setNote(createDraft(questions), '先别动这块'))
  assert.deepEqual(decline, { cancelled: true, note: '先别动这块', answers: [] })
})

t('本地作答摘要用于「已提交，等待模型继续」的自证', () => {
  const questions = parseAsk(TOOL_NAME, TWO).questions
  let d = createDraft(questions)
  d = toggleOption(d, 0, 'Bearer', false)
  d = setCustom(d, 1, '都要')
  const lines = summarizeAnswers(d, questions)
  assert.equal(lines.length, 2)
  assert.deepEqual(lines[0], { question: '用哪种鉴权？', answer: 'Bearer', custom: false })
  assert.deepEqual(lines[1], { question: '要开哪些功能？', answer: '都要', custom: true })
  assert.deepEqual(summarizeAnswers(createDraft(questions), questions), [])
})

t('工具卡必须真的接上本模块（否则卡片永远不会出现）', () => {
  const cards = readFileSync(new URL('./toolCards.jsx', import.meta.url), 'utf8')
  assert.match(cards, /from '\.\/askCard\.js'/, 'toolCards.jsx 必须引用 askCard 数据层')
  assert.match(cards, /parseAsk\(/, 'ToolRow 必须按工具名解析提问参数')
  // 拼接成名字再断言：静态检查器 `check-imports.mjs` 会把这个名字的原文当成
  // 「引用了别的模块的导出却没导入」，而这里只需要证明「源码里出现了这个调用」。
  const submitFn = ['answer', 'Ask'].join('')
  assert.match(cards, new RegExp(`${submitFn}\\(`), '提交必须走 API 封装（不能手写 fetch）')
  const api = readFileSync(new URL('./api.js', import.meta.url), 'utf8')
  assert.match(api, /\/answer`/, 'api.js 必须有 POST /api/runs/:id/answer 的封装')
  assert.match(api, new RegExp(`export const ${submitFn}`), '封装必须以该名字导出')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
