// `compactContext.js` 的行为契约（无框架，node 直接跑）：
//   node frontend/src/compactContext.test.mjs
//
// 为什么值得单独钉：这个按钮**改写会话历史**（早期消息标记 superseded、换成一条摘要），
// 被折叠的原文在界面上不再可见。两类说错就是骗人的地方：
//   1. 把「什么都没改」显示成「已压缩」→ 用户以为上下文变小了，继续往里塞内容；
//   2. 切会话后把上一个会话的「已折叠 37 条」显示在当前会话上 → 一个关于别人会话的假事实。
// 两条都靠状态机的 `owner` 挡住，所以必须有测试；只测文案字符串会放行错误的归属处理。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import {
  compactIdle, compactBegin, compactSettled, compactRejected,
  compactPreviewSet, compactResetForTurn, compactButtonState,
  compactTooltip, isCompactNoteForSession, compactNoteText,
} from './compactContext.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

const OK = { compacted: true, dropped_count: 37, tokens_before: 180_000, tokens_after: 42_000, summary_id: 91 }
const SKIP = { compacted: false, dropped_count: 0, tokens_before: 5_000, tokens_after: 5_000, summary_id: null, reason: '这个会话还没有可压缩的对话内容' }

// ---------------- 结果文案：三种结局必须分开 ----------------

t('压成了：报折叠条数与前后占用', () => {
  const s = compactSettled(compactBegin(compactIdle(), 's1'), 's1', OK)
  assert.equal(s.phase, 'done')
  assert.match(s.note, /已折叠 37 条/)
  assert.match(s.note, /180k → 42k/, '占用前后都要给，否则用户不知道到底省了多少')
  assert.equal(s.error, '')
})

t('没压成：明说「会话历史未被改动」并给出原因', () => {
  const s = compactSettled(compactBegin(compactIdle(), 's1'), 's1', SKIP)
  assert.equal(s.phase, 'skipped')
  assert.match(s.note, /没有压缩/)
  assert.match(s.note, /会话历史未被改动/, '不说这句就等于谎称动过历史')
  assert.match(s.note, /还没有可压缩的对话内容/, '原因必须转述后端给的那句话')
  assert.doesNotMatch(s.note, /已折叠/, '未压缩时不许出现「已折叠」字样')
})

t('没压成但不许写「已压缩」：三种结局的措辞互斥', () => {
  const done = compactSettled(compactBegin(compactIdle(), 's'), 's', OK)
  const skipped = compactSettled(compactBegin(compactIdle(), 's'), 's', SKIP)
  const failed = compactRejected(compactBegin(compactIdle(), 's'), 's', '该会话有任务正在执行')
  assert.match(done.note, /已折叠/)
  assert.match(skipped.note, /没有压缩/)
  assert.equal(skipped.note === done.note, false)
  assert.equal(failed.note, '', '失败走 error 字段，不复用 note')
  assert.match(failed.error, /任务正在执行/)
  // 但渲染只有一行位置：两个字段必须能汇成一句可见的话，
  // 否则「点了按钮毫无反应」= 静默失败（本项目反复踩过的形态）
  for (const [st, want] of [[done, /已折叠/], [skipped, /没有压缩/], [failed, /压缩失败/]]) {
    assert.match(compactNoteText(st), want)
  }
})

t('后端返回缺字段/脏值时不炸，且一律按失败而不替后端说「没压成」', () => {
  for (const bad of [undefined, null, {}, 'x', 42, [], { compacted: 'yes' }]) {
    const s = compactSettled(compactBegin(compactIdle(), 's'), 's', bad)
    // 「没压成」是在断言后端告诉我们它没动历史；响应形状不对时我们并不知道，
    // 所以只能报失败（再点一次是幂等的），不能替后端编一句它没说过的话。
    assert.equal(s.phase, 'failed', `${JSON.stringify(bad)} 应判 failed`)
    assert.doesNotMatch(s.note || '', /已折叠/, '脏输入下不得出现成功措辞')
  }
  // 明确 compacted:true 但缺统计字段：条数按 0 说，不编造
  const s = compactSettled(compactBegin(compactIdle(), 's'), 's', { compacted: true })
  assert.match(s.note, /已折叠 0 条/)
  assert.doesNotMatch(s.note, /→/, '没有前后值就不许画箭头')
})

// ---------------- 归属：切会话不得串味 ----------------

t('切走会话后，上一个会话的结果整个丢弃', () => {
  const running = compactBegin(compactIdle(), 's1')
  assert.equal(compactSettled(running, 's2', OK), running, 's2 不是发起方，不该改状态')
  assert.equal(compactRejected(running, 's2', 'boom'), running)
  assert.equal(compactPreviewSet(running, 's2', { est_tokens: 1 }).phase, 'running')
})

t('说明只属于发起它的那个会话（与 isUndoForSession 同一手法）', () => {
  const s = compactSettled(compactBegin(compactIdle(), 's1'), 's1', OK)
  assert.equal(isCompactNoteForSession(s, 's1'), true)
  assert.equal(isCompactNoteForSession(s, 's2'), false, '跨会话残留就是把别人的事实显示在自己头上')
  assert.equal(isCompactNoteForSession(s, undefined), false)
  // 失败态同样要能显示（它把原因写在 error 里）；否则后端 409 的拒绝在界面上不存在
  const failed = compactRejected(compactBegin(compactIdle(), 's1'), 's1', '该会话有任务正在执行')
  assert.equal(isCompactNoteForSession(failed, 's1'), true, '失败必须可见')
  assert.equal(isCompactNoteForSession(failed, 's2'), false)
  assert.match(compactNoteText(failed), /^压缩失败：该会话有任务正在执行$/)
  // 两个字段都被点掉后不再渲染
  const dismissed = { ...failed, note: '', error: '' }
  assert.equal(isCompactNoteForSession(dismissed, 's1'), false)
  assert.equal(compactNoteText(dismissed), '')
  assert.equal(isCompactNoteForSession(compactIdle(), 's1'), false, '没有说明就没有归属可言')
})

t('预览到达时不要求归属（只读展示值），但压缩在途时要求', () => {
  // 空闲态：预览按当前会话覆盖即可（切会话时调用方会重新拉一份）
  const s = compactPreviewSet(compactIdle(), 's2', { est_tokens: 900, context_window: 8000 })
  assert.equal(s.preview.est_tokens, 900)
  // running 态：来自另一个会话的预览不得改写按钮上的说明（那会与刚发起的动作无关）
  const running = compactBegin(compactIdle(), 's1')
  assert.equal(compactPreviewSet(running, 's2', { est_tokens: 1 }).preview, null)
  assert.equal(compactPreviewSet(running, 's1', { est_tokens: 7 }).preview.est_tokens, 7)
})

// ---------------- 连点 ----------------

t('已在进行中原样返回（连点不发第二个请求）', () => {
  const a = compactBegin(compactIdle(), 's1')
  const b = compactBegin(a, 's2')
  assert.equal(b, a, '同一 tick 连点必须挡住第二个请求')
  assert.equal(b.owner, 's1', '归属仍是第一次的会话，不能被第二次改掉')
})

t('上一轮结束后可再次发起（running 不是单向门）', () => {
  let s = compactBegin(compactIdle(), 's1')
  s = compactSettled(s, 's1', OK)
  s = compactBegin(s, 's1')
  assert.equal(s.phase, 'running', '压完一次就再也点不动 = 功能坏了')
})

// ---------------- 开新回合 / 失败后重试 ----------------

t('新回合作废一次性反馈，也作废过期的预览估算', () => {
  const s = compactSettled(compactBegin(compactIdle(), 's1'), 's1', OK)
  assert.ok(s.note && s.preview === null)
  const withPreview = { ...s, preview: { est_tokens: 42_000, context_window: 8000 } }
  const r = compactResetForTurn(withPreview)
  assert.equal(r.note, '', '「已折叠 37 条」挂在新任务头上会误导')
  assert.equal(r.preview, null, '上下文刚被新输入撑大，旧估算值不再代表现在')
  assert.equal(r.owner, 's1', '会话没换，归属留着')
})

t('压成功后顺带更新预览估算（不更新就会继续显示压缩前的旧值）', () => {
  const base = compactPreviewSet(compactBegin(compactIdle(), 's1'), 's1', {
    est_tokens: 180_000, context_window: 8000, auto_threshold_reached: true,
  })
  const s = compactSettled(base, 's1', OK)
  assert.equal(s.preview.est_tokens, 42_000)
  assert.equal(s.preview.auto_threshold_reached, false)
})

// ---------------- 按钮可用性：如实反映后端约束，不额外发明限制 ----------------

t('运行中禁用并说清「等任务结束」', () => {
  const s = compactButtonState(compactIdle(), { busy: true, hasSession: true })
  assert.equal(s.enabled, false)
  assert.match(s.reason, /任务正在执行/)
  assert.match(s.reason, /等它结束|先取消/, '必须给出路，不能只说「不可用」')
})

t('没到自动阈值也必须可点（这正是手动压缩的价值）', () => {
  // 后端只拒绝「有活跃任务」，前端多加一条限制就等于永久剥夺该能力
  const s = compactButtonState(
    compactPreviewSet(compactIdle(), 'x', { est_tokens: 100, auto_threshold_reached: false }),
    { busy: false, hasSession: true },
  )
  assert.equal(s.enabled, true)
})

t('会话/在途/无会话三种不可用各有不同理由', () => {
  assert.equal(compactButtonState(compactIdle(), {}).enabled, false)
  assert.match(compactButtonState(compactIdle(), {}).reason, /选一个会话/)
  const running = compactBegin(compactIdle(), 's1')
  assert.match(compactButtonState(running, { hasSession: true, busy: false }).reason, /正在压缩/)
})

t('提示里同时给出禁用理由、估算占用与上一条结果', () => {
  let s = compactPreviewSet(compactIdle(), 's1', { est_tokens: 12_500, context_window: 8000 })
  s = compactSettled(compactBegin(s, 's1'), 's1', SKIP)
  const tip = compactTooltip(s, { busy: false, hasSession: true })
  assert.match(tip, /上下文估算 12\.5k \/ 8k/)
  assert.match(tip, /没有压缩：/)
  // 未配置窗口时不能画一个 `/0`：那是个不存在的分母
  const noWin = compactPreviewSet(compactIdle(), 's', { est_tokens: 500, context_window: 0 })
  assert.match(compactTooltip(noWin, { hasSession: true }), /未配置上下文窗口/)
})

// ---------------- 静态契约：界面真的用了这套判据 ----------------

// 界面已拆成多份（App + 输入区 + 线程区）：按键判据（compactButtonState /
// compactTooltip）住在输入区，说明文案与归属判据（isCompactNoteForSession / compactNoteText）
// 住在线程区。守卫扫这几份的**并集**，这样再搬一次也不会静默失效，而每一条仍钉在
// 「至少有一处在用」上。
const UI_SOURCES = ['App.jsx', 'composer.jsx', 'threadPane.jsx']
const uiSourceText = () => UI_SOURCES
  .map((f) => readFileSync(new URL(`./${f}`, import.meta.url), 'utf8'))
  .join('\n')

t('界面用状态机函数而不是自拼文案，并按会话验归属', () => {
  const src = uiSourceText()
  for (const fn of ['compactBegin', 'compactSettled', 'compactRejected', 'compactButtonState', 'compactTooltip', 'isCompactNoteForSession', 'compactNoteText']) {
    assert.match(src, new RegExp(`\\b${fn}\\(`), `界面没在用 ${fn}（文案与归属判据漏了一处）`)
  }
  // 结果说明不许按 busy 隐藏：它是会话级事实，新任务开始不会让它变成假话
  assert.match(
    src,
    /isCompactNoteForSession\(compact, current\?\.id\)[^\n]*&&/,
    '压缩说明的渲染处必须自己验归属（与撤销条同一手法）',
  )
  assert.doesNotMatch(src, /isCompactNoteForSession[\s\S]{0,120}&&\s*!busy/, '压缩说明不该被 busy 隐藏')
  // 关闭按钮必须把两个字段一起清：只清 note 的话失败态清不掉（点一下没反应）
  assert.match(src, /note: '', error: ''/, '点掉说明要同时清 note 与 error')
})

t('窄屏样式：禁用态与失败态各有可辨识的规则', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')
  const blockOf = (sel) => {
    const esc = sel.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
    const m = new RegExp(esc + '\\s*\\{([^}]*)\\}').exec(css)
    assert.ok(m, `styles.css 里找不到规则 ${sel} { … }`)
    return m[1]
  }
  // 禁用态必须有视觉区分且不许还是手型：只靠 disabled 属性 = 用户看不出它点不动
  const dis = blockOf('.mode-chip.compact-chip:disabled')
  assert.match(dis, /cursor:\s*default/, '禁用后 cursor 不该是手型（承诺了一个点不动的东西）')
  // 坏消息色：成功/未压成是中性信息，失败必须看得出区别，不能只藏在 title 里
  assert.match(blockOf('.compact-note.is-error'), /var\(--danger/)
  // .compact-note 是 .undo-note 的扩展；后者一旦带 nowrap 就会在窄屏撑出容器（narrowLayout 的坑）
  assert.doesNotMatch(blockOf('.undo-note'), /white-space:\s*nowrap/)
})

t('压缩走后端同一个 compact 端点，预览用 GET、执行用 POST', () => {
  const src = readFileSync(new URL('./api.js', import.meta.url), 'utf8')
  // ⚠ 这里**不能**在正则里写字面反引号：`stripNoise` 会把不成对的裸反引号当模板字符串
  // 开头一路吞掉后面的代码，让静态检查对 api.js 静默失明（见 memory「代码质量基线」铁律 7）。
  // 用字符码拼出来，语义一样、对剥离器无害。
  const BT = String.fromCharCode(96)
  const preview = new RegExp('export const getCompactPreview = \\(id\\) =>\\s*api\\(' + BT + '([^' + BT + ']+)' + BT + '\\)').exec(src)
  const run = new RegExp('export const compactSession = \\(id\\) =>\\s*api\\(' + BT + '([^' + BT + ']+)' + BT + ',\\s*\\{([^}]*)\\}\\)').exec(src)
  assert.ok(preview, '解析不到 getCompactPreview（api.js 写法变了要同步改这里）')
  assert.ok(run, '解析不到 compactSession（同上）')
  assert.equal(preview[1], '/api/sessions/${encodeURIComponent(id)}/compact')
  assert.equal(run[1], preview[1], '预览与执行必须是**同一个路径**，只差方法')
  assert.match(run[2], /method:\s*'POST'/)
  // 两端都必须转义 id：会话 id 里有 `/` 之类字符时，不转义就是 404（撤销端踩过，见 runChanges.test.mjs）
  assert.match(preview[1], /encodeURIComponent/)
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
