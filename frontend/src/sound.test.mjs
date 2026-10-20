// 音效系统的契约（纯逻辑 + 静态接线检查，不启浏览器）。
//   node frontend/src/sound.test.mjs
//
// 为什么值得钉住：这几条都不是「风格偏好」，每条对应一个真实后果：
//   1. 两种音效必须**明显不同** —— 相同会让用户分不清「没事了」与「在等你」，比不响更糟；
//   2. 必须节流 —— 终态信号可能连续到达（done 后紧跟标题刷新、重连重放），没有节流会连响成故障；
//   3. 开关**默认开** —— 它不需要授权，默认关等于这个功能不存在；
//   4. 同一 call_id 的提问只在**首次出现**时响 —— 否则 F5/重连重放会把旧提问又响一遍；
//   5. `playCue` 的失败必须静默 —— 它跑在事件处理链上，抛错会打断终端收尾。
//   6. （2026-10-15 新增）音源必须是**真实音频文件**且声学上够响 —— 旧实现用 0.18 增益的
//      正弦短音，用户实测反馈「太小了 没有感觉」；这条回归护栏钉住「不退回合成音 + 音量不回退」。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import {
  CUE, CUES, CUE_GAIN, CUE_DURATION_SECS, MIN_GAP_MS, SOUND_STORAGE_KEY,
  cueDuration, shouldPlay, soundEnabled,
} from './sound.js'

let n = 0
const t = (msg, fn) => {
  fn()
  n++
  console.log(`  ok  ${msg}`)
}

const NOW = 1_000_000

t('两种音效指向不同的真实音频文件（相同就等于只有一种音）', () => {
  assert.ok(CUES[CUE.DONE], '完成音必须有音源')
  assert.ok(CUES[CUE.ASK], '提问音必须有音源')
  assert.notEqual(CUES[CUE.DONE], CUES[CUE.ASK], '两种音效的音源不得相同')
  // 必须是**静态音频文件**（不是 data: URI、也不回退到合成音）：
  // 旧实现用 Web Audio 合成正弦波，用户实测「太小了没有感觉」，这条钉住不回退。
  for (const cue of Object.values(CUE)) {
    assert.match(
      CUES[cue],
      /^\/[\w-]+\.(mp3|ogg|wav)$/,
      `${cue} 音源应为站点根下的音频文件: ${CUES[cue]}`,
    )
  }
})

t('音源文件真实存在且非空（路径写错会让提示音静默消失）', () => {
  // 静态资源放 `frontend/public/`，构建后进 dist 并被打进 exe（`frontend/dist` 由 rust-embed 嵌入）。
  // 这里只验证**源目录**里存在：构建产物由 `npm run build` 负责拷贝。
  const pubDir = fileURLToPath(new URL('../public/', import.meta.url))
  for (const cue of Object.values(CUE)) {
    const rel = CUES[cue].replace(/^\//, '')
    const buf = readFileSync(pubDir + rel)
    assert.ok(buf.length > 1024, `${cue} 音源过小（${buf.length} 字节），可能是个占位文件`)
  }
})

t('音量足以听清（不是 0.18 那种听不见的值）', () => {
  // 旧值 0.18 配合正弦短音实测在笔记本扬声器上基本听不见（用户反馈「太小了 没有感觉」）。
  // 下限定在 0.5：低于它就必须重新审视是否又回到听不见的状态。
  assert.ok(CUE_GAIN >= 0.5, `音量过低（${CUE_GAIN}），会退回「听不见」的老问题`)
  assert.ok(CUE_GAIN <= 1, `音量越界: ${CUE_GAIN}`)
})

t('每段音频的声明时长与素材一致（改文件必须同步常量表）', () => {
  // 时长表与音频文件是**两个来源**，对不上会让节流窗口失去依据。
  // 这里的值来自生成脚本的 `-t`（见 .tmp/make-cues.ps1）；改素材时这里会红，提醒同步。
  assert.equal(CUE_DURATION_SECS[CUE.DONE], 1.4, 'cue-done.mp3 应为 1.4s')
  assert.equal(CUE_DURATION_SECS[CUE.ASK], 0.8, 'cue-ask.mp3 应为 0.8s')
  // 完成音比提问音长：前者要「听到结束」，后者只需「足够引起注意」。
  assert.ok(
    cueDuration(CUE.DONE) > cueDuration(CUE.ASK),
    '完成音应长于提问音（钟声有衰减尾，弹响极短）',
  )
})

t('cueDuration 取音频文件时长（未知 cue → 0）', () => {
  assert.equal(cueDuration(CUE.DONE), CUE_DURATION_SECS[CUE.DONE])
  assert.equal(cueDuration(CUE.ASK), CUE_DURATION_SECS[CUE.ASK])
  assert.equal(cueDuration('不存在'), 0)
})

t('开关默认开：缺省/脏值一律当开启，只有显式 0 才算关', () => {
  assert.equal(soundEnabled(null), true, '未设置时应为开启（默认开）')
  assert.equal(soundEnabled(undefined), true)
  assert.equal(soundEnabled(''), true)
  assert.equal(soundEnabled('1'), true)
  assert.equal(soundEnabled('垃圾'), true, '脏值不得意外关掉提示音')
  assert.equal(soundEnabled('0'), false, '只有显式的 0 才是关闭')
})

t('shouldPlay：开关关闭 / 未知 cue / 节流窗口内 一律不响', () => {
  assert.equal(shouldPlay({ cue: CUE.DONE, enabled: true, now: NOW }), true, '首次应响')
  assert.equal(shouldPlay({ cue: CUE.DONE, enabled: false, now: NOW }), false, '关了就绝不响')
  assert.equal(shouldPlay({ cue: 'nope', enabled: true, now: NOW }), false, '未知 cue 不响')
  // 节流：窗口内不响，窗口外响
  assert.equal(
    shouldPlay({ cue: CUE.DONE, enabled: true, now: NOW + MIN_GAP_MS - 1, lastAt: NOW }),
    false,
    '节流窗口内不得重复响（终态信号会连续到达）',
  )
  assert.equal(
    shouldPlay({ cue: CUE.DONE, enabled: true, now: NOW + MIN_GAP_MS, lastAt: NOW }),
    true,
    '超过窗口必须能再响',
  )
  // 从未播放过（lastAt 缺省）：不受节流影响
  assert.equal(shouldPlay({ cue: CUE.ASK, enabled: true, now: NOW }), true)
})

t('MIN_GAP_MS 是正数且足够吞掉相邻重复（但不至于吞掉两次真实事件）', () => {
  assert.ok(MIN_GAP_MS > 0)
  assert.ok(MIN_GAP_MS >= 100, '太小拦不住重放/重连造成的相邻重复')
  assert.ok(MIN_GAP_MS <= 1000, '太大会把用户的两次真实操作合并成一次')
})

// ---------------------------------------------------------------------------
// 静态接线：这些是「改了 App 忘了接另一处」的高发处（本仓最高频的真实事故）。
// ---------------------------------------------------------------------------

const read = (f) => readFileSync(fileURLToPath(new URL(`./${f}`, import.meta.url)), 'utf8')
/** 剥注释与字符串，避免把注释里的词当成代码。 */
function stripComments(src) {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/(^|[^:'"`\\])\/\/[^\n]*$/gm, '$1 ')
}
const app = read('App.jsx')
const appCode = stripComments(app)
// 「声音 / 桌面通知」两个开关的状态簇 2026-10-20 从 App.jsx 搬到 useSoundNotify.js。
// 开关本身的接线（持久化 / 初值 / 解锁）现在住那边；App 只负责渲染开关与在 SSE 里读 soundOnRef。
// 两边都断言，否则「搬走后没人用」与「搬走后逻辑丢了」两种破坏都会静默通过。
const soundNotifyCode = stripComments(read('useSoundNotify.js'))
const sound = read('sound.js')

t('App 必须 import 音效模块并使用它（不得自己搓 AudioContext）', () => {
  assert.match(appCode, /from '\.\/sound\.js'/, 'App 必须从 sound.js 导入')
  assert.match(appCode, /playCue\(/, 'App 必须调用 playCue')
  assert.doesNotMatch(
    appCode,
    /new\s+(?:window\.)?AudioContext/,
    'AudioContext 的创建只允许在 sound.js 里（唯一副作用层）',
  )
})

t('任务完成时响一次（handleRunEnd 里接上 DONE 提示音）', () => {
  // 判据必须落在 handleRunEnd 内部：接在别处（如 done 事件分支）会漏掉 cancelled/error 终态。
  const fn = /function handleRunEnd\([\s\S]*?\n  \}/.exec(appCode)
  assert.ok(fn, '找不到 handleRunEnd（函数名或结构变了，同步改这里）')
  assert.match(fn[0], /playCue\(\s*CUE\.DONE/, 'handleRunEnd 必须播放完成提示音')
})

t('推进中的长期目标轮不得响：提示音在 goalCtl.refresh 的 .then 内且被 goalRoundContinues 门控', () => {
  // 用户报的缺陷（2026-10-17）：「goal模式 没有完成目标情况下 不要发出提示音」。
  // 一个 goal 轮 = 一个普通 run，而 handleRunEnd 原本无条件 playCue —— 50 轮的目标响 50 次。
  //
  // 这里钉两件**互相依赖**的事，缺任一条都会退化且都不报错：
  //   ① 时序：判据必须在后端 `supervise` 之后求值。后端顺序是
  //      `emit(Done)` → `runs.finish` → `goal::supervise`，前端收到 done 那一刻 goals 行
  //      还是本轮开始前的快照 —— 用它求值会把「目标达成的最后一轮」判成「还会继续」而静音；
  //   ② 门控：必须真的调用 `goalRoundContinues(goal, runId)`（唯一判据，在 goalCard.js）。
  //      只引入不调用、或拿别的条件凑，都会让「静音」或「每轮都响」回来。
  //
  // 反向对照：把 playCue 挪到 goalCtl.refresh 之前 → ① 红；删掉 goalRoundContinues 调用
  // → ② 红（两条都已实测）。
  const fn = /function handleRunEnd\([\s\S]*?\n  \}/.exec(appCode)
  assert.ok(fn, '找不到 handleRunEnd（函数名或结构变了，同步改这里）')
  const body = fn[0]
  const refreshAt = body.indexOf('goalCtl.refresh(')
  const playAt = body.indexOf('playCue(')
  assert.ok(refreshAt > 0, 'handleRunEnd 必须调 goalCtl.refresh（目标条与提示音判据都要它）')
  assert.ok(playAt > 0, 'handleRunEnd 必须播放完成提示音（普通对话不许静音）')
  assert.ok(
    playAt > refreshAt,
    '提示音必须**晚于** goalCtl.refresh：用刷新前的 goal 快照求值会把「目标达成的最后一轮」判成继续而静音',
  )
  // 必须在 refresh 的 .then 回调里（而不是同一个同步块里排在它后面——那样拿到的仍是旧值）
  const between = body.slice(refreshAt, playAt)
  assert.match(between, /\.then\(/, 'playCue 必须落在 goalCtl.refresh(...).then(...) 的回调里')
  assert.match(
    between,
    /goalRoundContinues\(/,
    '提示音必须被 goalRoundContinues 门控（唯一判据在 goalCard.js，见其文档）',
  )
  assert.match(
    between,
    /goalRoundContinues\([^)]*endedRunId[^)]*\)/,
    '必须把「刚结束的 run id」传给判据（目标别的轮次结束时要照常响）',
  )
})

t('提问卡出现时响一次，且同一 call_id 只响一次（防重放重复响）', () => {
  assert.match(
    appCode,
    /ev\.tool === 'ask_user_question'[\s\S]{0,200}playCue\(\s*CUE\.ASK/,
    'tool_start 的 ask_user_question 分支必须播放提问提示音',
  )
  assert.match(
    appCode,
    /seenAskCallsRef\.current\.has\(ev\.call_id\)/,
    '提问提示音必须按 call_id 去重（否则 F5/重连重放会把旧提问又响一遍）',
  )
  assert.match(
    appCode,
    /seenAskCallsRef\.current\.clear\(\)/,
    '去重集合必须有清理路径（长跑下它是长期存活集合，只增不删会无界）',
  )
})

t('开关与解锁接线齐备（默认开 + 首次手势解锁音频上下文）', () => {
  // 接线住在 useSoundNotify.js（App 只解构使用）。
  // ⚠ 判据必须盯**具体语句**，不能只找常量名：`SOUND_STORAGE_KEY` 在初值行也会出现，
  // 只断言常量在场时「删掉持久化语句」仍然绿（实测的假护栏）。
  assert.match(
    soundNotifyCode,
    /localStorage\.removeItem\(SOUND_STORAGE_KEY\)/,
    '开着时必须移除「显式关闭」标记（否则关了之后就再也开不回来）',
  )
  assert.match(
    soundNotifyCode,
    /localStorage\.setItem\(SOUND_STORAGE_KEY,\s*'0'\)/,
    '关着时必须写入显式 0（soundEnabled 把缺省当开启，不写就等于没关）',
  )
  assert.match(soundNotifyCode, /soundEnabled\(localStorage\.getItem\(SOUND_STORAGE_KEY\)\)/, '初值必须走 soundEnabled')
  assert.match(soundNotifyCode, /unlockAudio\(\)/, '必须调 unlockAudio 解锁（自动播放策略）')
  assert.match(
    soundNotifyCode,
    /addEventListener\('pointerdown', unlock/,
    '解锁必须挂在用户手势事件上（任务完成常发生在很久没交互之后）',
  )
  assert.match(soundNotifyCode, /toggleSound/, '必须有提示音开关处理器')
  // 桌面通知的持久化方向与提示音**相反**（写 '1' / 移除），两个方向都要钉，
  // 否则「两边写成一样」这种手滑不会变红。
  assert.match(
    soundNotifyCode,
    /localStorage\.setItem\('coder:notifyDesktop',\s*'1'\)/,
    '通知开着时要写 1（与提示音的"开着移除"方向相反）',
  )
  assert.match(
    soundNotifyCode,
    /localStorage\.removeItem\('coder:notifyDesktop'\)/,
    '通知关着时要移除键',
  )
  // App 侧：必须真的用的是这个 hook 且把开关渲染出来，
  // 否则「搬走了但没人接」/「开关从设置页消失」都会静默通过。
  assert.match(appCode, /useSoundNotify\(\)/, 'App 必须调用 useSoundNotify')
  assert.match(appCode, /toggleSound/, '设置页必须有提示音开关')
  assert.match(appCode, /toggleDesktopNotify/, '设置页必须有桌面通知开关')
})

t('playCue 的失败一律静默（它跑在事件处理链上，抛错会打断收尾）', () => {
  const fn = /export function playCue\([\s\S]*?\n\}/.exec(sound)
  assert.ok(fn, '找不到 playCue（函数名或结构变了，同步改这里）')
  assert.match(fn[0], /catch\s*\{/, 'playCue 必须捕获异常')
  assert.doesNotMatch(fn[0], /throw\b/, 'playCue 不得向上抛错')
  // play() 的 Promise 必须挂 catch：被自动播放策略拦下时不能产生未处理拒绝
  // （未处理的 Promise 拒绝会打到 window.onerror 上，被前端验收当成真错误）。
  assert.match(fn[0], /p\.catch\(/, 'play() 的 Promise 必须挂 catch')
})

t('解锁音频要覆盖每个音效元素（HTMLAudio 的解锁凭证是按元素的）', () => {
  const fn = /export function unlockAudio\([\s\S]*?\n\}/.exec(sound)
  assert.ok(fn, '找不到 unlockAudio（函数名或结构变了，同步改这里）')
  assert.match(fn[0], /for \(const cue of Object\.values\(CUE\)\)/, '解锁必须遍历全部 cue')
  assert.match(fn[0], /el\.volume = 0/, '解锁时的 play 必须是静音的（用户不该听到两次提示）')
})

console.log(`\n全部 ${n} 个用例通过`)
