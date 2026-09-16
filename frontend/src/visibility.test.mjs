// visibility.js 的单测（无框架，node 直接跑）：
//   node frontend/src/visibility.test.mjs
// 断言失败即非零退出。
import assert from 'node:assert/strict'
import { isForeground, isPageHidden, shouldTreatAsForegroundChange, watchActivation, watchForeground, watchVisibility } from './visibility.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 极简 document/window 桩：只实现被测代码用到的接口。 */
function makeEnv({ hidden = false, focus = true } = {}) {
  const listeners = { doc: new Map(), win: new Map() }
  const doc = {
    hidden,
    visibilityState: hidden ? 'hidden' : 'visible',
    hasFocus: () => focus,
    addEventListener(type, fn) { listeners.doc.set(type, fn) },
    removeEventListener(type, fn) { if (listeners.doc.get(type) === fn) listeners.doc.delete(type) },
  }
  const win = {
    addEventListener(type, fn) { listeners.win.set(type, fn) },
    removeEventListener(type, fn) { if (listeners.win.get(type) === fn) listeners.win.delete(type) },
  }
  const fire = (where, type) => listeners[where].get(type)?.()
  const set = ({ hidden: h, focus: f }) => {
    if (h !== undefined) { doc.hidden = h; doc.visibilityState = h ? 'hidden' : 'visible' }
    if (f !== undefined) doc.hasFocus = () => f
  }
  return { doc, win, fire, set }
}

t('无 document：视为前台（SSR/单测安全）', () => {
  assert.equal(isForeground(null), true)
})

t('隐藏 → 后台；可见且有焦点 → 前台', () => {
  const env = makeEnv({ hidden: true, focus: false })
  assert.equal(isForeground(env.doc), false)
  env.set({ hidden: false, focus: true })
  assert.equal(isForeground(env.doc), true)
})

t('可见但失焦 → isForeground 仍为 false（焦点判定保留，但不是同步判据）', () => {
  const env = makeEnv({ hidden: false, focus: false })
  assert.equal(isForeground(env.doc), false)
})

// ---- isPageHidden：唯一决定「要不要继续轮询/同步」的判据 ----
// 回归护栏：可见但未聚焦时**不得**被视为隐藏，否则会重现「用户看着窗口却不同步」的缺陷
// （旧实现用 hasFocus 做同步判据，已实测复现：此时所有轮询与心跳全部停摆）。

t('isPageHidden：仅 hidden 为真', () => {
  assert.equal(isPageHidden(makeEnv({ hidden: true, focus: false }).doc), true)
  assert.equal(isPageHidden(makeEnv({ hidden: false, focus: true }).doc), false)
})

t('isPageHidden：可见但未聚焦 => false（这正是修复点）', () => {
  const env = makeEnv({ hidden: false, focus: false })
  assert.equal(isPageHidden(env.doc), false, '可见但未聚焦必须继续同步，不能判为隐藏')
})

t('isPageHidden：无 document => false（SSR 安全）', () => {
  assert.equal(isPageHidden(null), false)
})

t('isPageHidden：visibilityState=hidden 也算隐藏（hidden 属性缺失时）', () => {
  const doc = { hidden: undefined, visibilityState: 'hidden' }
  assert.equal(isPageHidden(doc), true)
})

t('watchVisibility：隐藏→可见触发一次', () => {
  const env = makeEnv({ hidden: true, focus: false })
  let n = 0
  watchVisibility(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ hidden: false })
  env.fire('doc', 'visibilitychange')
  assert.equal(n, 1)
})

t('watchVisibility：可见但失焦→获得焦点**不得**触发（同步未被中断，无需对齐）', () => {
  const env = makeEnv({ hidden: false, focus: false })
  let n = 0
  watchVisibility(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ focus: true })
  env.fire('win', 'focus')
  assert.equal(n, 0, '失焦/得焦不改变可见性，不应触发重新对齐')
})

t('watchVisibility：初始可见时不得凭空白触发', () => {
  const env = makeEnv({ hidden: false, focus: true })
  let n = 0
  watchVisibility(() => { n++ }, { doc: env.doc, win: env.win })
  env.fire('doc', 'visibilitychange')
  env.fire('win', 'focus')
  assert.equal(n, 0)
})

t('watchVisibility：切走（visible→hidden）不触发，切回才触发', () => {
  const env = makeEnv({ hidden: false, focus: true })
  let n = 0
  watchVisibility(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ hidden: true })
  env.fire('doc', 'visibilitychange')
  assert.equal(n, 0, '变为隐藏不应触发对齐')
  env.set({ hidden: false })
  env.fire('doc', 'visibilitychange')
  assert.equal(n, 1)
})

t('watchVisibility：pageshow（bfcache 恢复且此前隐藏）触发；取消监听后不触发', () => {
  const env = makeEnv({ hidden: true, focus: false })
  let n = 0
  const stop = watchVisibility(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ hidden: false })
  env.fire('win', 'pageshow')
  assert.equal(n, 1)
  stop()
  env.set({ hidden: true }); env.fire('doc', 'visibilitychange')
  env.set({ hidden: false }); env.fire('win', 'pageshow')
  assert.equal(n, 1, '取消后不得再触发')
})

// ---- watchActivation：口径 A「未激活 → 激活」（含可见但失焦→得焦）----
// 回归护栏：这正是用户要的「窗口从未激活到前台激活强制刷新」。
// 必须覆盖 watchVisibility 覆盖不到的那一档：可见性全程 visible、只有焦点变化。

t('watchActivation：可见但失焦 → 取得焦点即触发（口径 A 的核心场景）', () => {
  const env = makeEnv({ hidden: false, focus: false })   // 可见但未激活
  let n = 0
  watchActivation(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ focus: true })                                // 激活
  env.fire('win', 'focus')
  assert.equal(n, 1, '可见但失焦→得焦必须触发一次对齐')
})

t('watchActivation：隐藏在→可见且得焦（切标签页回来）也触发', () => {
  const env = makeEnv({ hidden: true, focus: false })
  let n = 0
  watchActivation(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ hidden: false, focus: true })
  env.fire('doc', 'visibilitychange')
  assert.equal(n, 1)
})

t('watchActivation：focus + visibilitychange 同时到达只触发一次（去重）', () => {
  const env = makeEnv({ hidden: false, focus: false })
  let n = 0
  watchActivation(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ focus: true })
  env.fire('win', 'focus')             // 同一次激活的第一个来源
  env.fire('doc', 'visibilitychange')  // 第二个来源
  assert.equal(n, 1, '同一次激活不得触发两次')
})

t('watchActivation：初始已激活不得空触发；持续激活时重复 focus 也不触发', () => {
  const env = makeEnv({ hidden: false, focus: true })
  let n = 0
  watchActivation(() => { n++ }, { doc: env.doc, win: env.win })
  env.fire('win', 'focus')
  env.fire('doc', 'visibilitychange')
  env.fire('win', 'pageshow')
  assert.equal(n, 0)
})

t('watchActivation：失焦（激活→未激活）本身不触发，再次取得焦点才触发', () => {
  const env = makeEnv({ hidden: false, focus: true })
  let n = 0
  watchActivation(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ focus: false })
  env.fire('doc', 'visibilitychange')   // 失焦
  assert.equal(n, 0, '失去激活不应触发对齐')
  env.set({ focus: true })
  env.fire('win', 'focus')              // 再次激活
  assert.equal(n, 1)
})

t('watchActivation：来回切两次各触发一次', () => {
  const env = makeEnv({ hidden: false, focus: true })
  let n = 0
  watchActivation(() => { n++ }, { doc: env.doc, win: env.win })
  for (let i = 0; i < 2; i++) {
    env.set({ focus: false }); env.fire('win', 'focus')
    env.set({ focus: true }); env.fire('win', 'focus')
  }
  assert.equal(n, 2)
})

t('watchActivation：取消监听后不再触发', () => {
  const env = makeEnv({ hidden: false, focus: false })
  let n = 0
  const stop = watchActivation(() => { n++ }, { doc: env.doc, win: env.win })
  stop()
  env.set({ focus: true })
  env.fire('win', 'focus')
  env.fire('doc', 'visibilitychange')
  env.fire('win', 'pageshow')
  assert.equal(n, 0)
})

t('hasFocus 抛错时兜底为有焦点，不把异常抛给调用方', () => {
  const doc = { hidden: false, visibilityState: 'visible', hasFocus: () => { throw new Error('nope') } }
  assert.equal(isForeground(doc), true)
})

t('跳变判定：只在 false → true 时为真', () => {
  assert.equal(shouldTreatAsForegroundChange(false, true), true)
  assert.equal(shouldTreatAsForegroundChange(true, true), false)
  assert.equal(shouldTreatAsForegroundChange(true, false), false)
  assert.equal(shouldTreatAsForegroundChange(false, false), false)
})

t('切回标签页：visibilitychange + focus 重复触发只回调一次', () => {
  const env = makeEnv({ hidden: true, focus: false })
  let n = 0
  watchForeground(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ hidden: false, focus: true })
  env.fire('doc', 'visibilitychange')
  env.fire('win', 'focus')          // 同一次切换的第二个来源
  assert.equal(n, 1)
})

t('同屏窗口切换：只有 focus 事件（可见性不变）也要触发', () => {
  const env = makeEnv({ hidden: false, focus: false })
  let n = 0
  watchForeground(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ focus: true })
  env.fire('win', 'focus')
  assert.equal(n, 1)
})

t('bfcache 恢复：pageshow 触发', () => {
  const env = makeEnv({ hidden: true, focus: false })
  let n = 0
  watchForeground(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ hidden: false, focus: true })
  env.fire('win', 'pageshow')
  assert.equal(n, 1)
})

t('初始就在前台：不得凭空白触发一次回调', () => {
  const env = makeEnv({ hidden: false, focus: true })
  let n = 0
  watchForeground(() => { n++ }, { doc: env.doc, win: env.win })
  env.fire('doc', 'visibilitychange')
  env.fire('win', 'focus')
  assert.equal(n, 0)
})

t('切走再切回：两次跳变各触发一次', () => {
  const env = makeEnv({ hidden: false, focus: true })
  let n = 0
  watchForeground(() => { n++ }, { doc: env.doc, win: env.win })
  env.set({ hidden: true, focus: false })
  env.fire('doc', 'visibilitychange')
  env.set({ hidden: false, focus: true })
  env.fire('doc', 'visibilitychange')
  assert.equal(n, 1)
  assert.equal(isForeground(env.doc), true)
})

t('取消监听后不再触发', () => {
  const env = makeEnv({ hidden: true, focus: false })
  let n = 0
  const stop = watchForeground(() => { n++ }, { doc: env.doc, win: env.win })
  stop()
  env.set({ hidden: false, focus: true })
  env.fire('doc', 'visibilitychange')
  env.fire('win', 'focus')
  env.fire('win', 'pageshow')
  assert.equal(n, 0)
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
