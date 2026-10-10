// 音效系统的契约（纯逻辑 + 静态接线检查，不启浏览器）。
//   node frontend/src/sound.test.mjs
//
// 为什么值得钉住：这几条都不是「风格偏好」，每条对应一个真实后果：
//   1. 两种音效必须**明显不同** —— 相同会让用户分不清「没事了」与「在等你」，比不响更糟；
//   2. 必须节流 —— 终态信号可能连续到达（done 后紧跟标题刷新、重连重放），没有节流会连响成故障；
//   3. 开关**默认开** —— 它不需要授权，默认关等于这个功能不存在；
//   4. 同一 call_id 的提问只在**首次出现**时响 —— 否则 F5/重连重放会把旧提问又响一遍；
//   5. `playCue` 的失败必须静默 —— 它跑在事件处理链上，抛错会打断终端收尾。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import {
  CUE, CUES, CUE_GAIN, MIN_GAP_MS, SOUND_STORAGE_KEY,
  cueDuration, shouldPlay, soundEnabled,
} from './sound.js'

let n = 0
const t = (msg, fn) => {
  fn()
  n++
  console.log(`  ok  ${msg}`)
}

const NOW = 1_000_000

t('两种音效的音符序列不同（相同就等于只有一种音）', () => {
  assert.ok(CUES[CUE.DONE]?.length >= 1, '完成音必须有音符')
  assert.ok(CUES[CUE.ASK]?.length >= 1, '提问音必须有音符')
  const shape = (cue) => CUES[cue].map((x) => `${x.freq}@${x.at}`).join('|')
  assert.notEqual(shape(CUE.DONE), shape(CUE.ASK), '两种音效的音符序列不得相同')
  // 完成音是**上行**（后一个音更高）——收束/明亮；提问音是**同音反复**——催促。
  const done = CUES[CUE.DONE]
  assert.ok(done[done.length - 1].freq > done[0].freq, '完成音应为上行')
  const ask = CUES[CUE.ASK]
  assert.equal(ask[0].freq, ask[1].freq, '提问音应为同音反复')
})

t('音符参数合法（正频率、非负起点、正时值、音量在 0-1）', () => {
  for (const cue of Object.values(CUE)) {
    for (const note of CUES[cue]) {
      assert.ok(note.freq > 0, `${cue} 频率必须为正: ${note.freq}`)
      assert.ok(note.at >= 0, `${cue} 起点必须非负: ${note.at}`)
      assert.ok(note.dur > 0, `${cue} 时值必须为正: ${note.dur}`)
    }
  }
  assert.ok(CUE_GAIN > 0 && CUE_GAIN <= 1, `音量越界: ${CUE_GAIN}`)
})

t('cueDuration 取最晚结束点（用于兜底排程，不是首音时长）', () => {
  assert.equal(cueDuration(CUE.ASK), Math.max(...CUES[CUE.ASK].map((x) => x.at + x.dur)))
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
  assert.match(appCode, /SOUND_STORAGE_KEY/, '开关必须持久化到 localStorage')
  assert.match(appCode, /soundEnabled\(localStorage\.getItem\(SOUND_STORAGE_KEY\)\)/, '初值必须走 soundEnabled')
  assert.match(appCode, /unlockAudio\(\)/, '必须调 unlockAudio 解锁（自动播放策略）')
  assert.match(
    appCode,
    /addEventListener\('pointerdown', unlock/,
    '解锁必须挂在用户手势事件上（任务完成常发生在很久没交互之后）',
  )
  // 设置页必须有开关控件，否则用户无从关闭
  assert.match(appCode, /toggleSound/, '设置页必须有提示音开关')
})

t('playCue 的失败一律静默（它跑在事件处理链上，抛错会打断收尾）', () => {
  const fn = /export function playCue\([\s\S]*?\n\}/.exec(sound)
  assert.ok(fn, '找不到 playCue（函数名或结构变了，同步改这里）')
  assert.match(fn[0], /catch\s*\{/, 'playCue 必须捕获异常')
  assert.doesNotMatch(fn[0], /throw\b/, 'playCue 不得向上抛错')
  // suspended 时如实返回「没响」，不得盲目 resume（非手势栈的 resume 不生效）
  assert.match(fn[0], /state !== 'running'/, '必须检查 AudioContext 状态')
})

console.log(`\n全部 ${n} 个用例通过`)
