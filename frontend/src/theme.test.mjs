// 主题偏好纯逻辑的回归测试（无框架，node 直接跑）：
//   node frontend/src/theme.test.mjs
import assert from 'node:assert/strict'
import {
  THEME_KEY, THEMES, normalizeThemePref, readThemePref, writeThemePref,
  resolveTheme, nextQuickPref,
} from './theme.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

function memStorage(init = {}) {
  const m = new Map(Object.entries(init))
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, String(v)), store: m }
}

t('合法偏好三态', () => {
  assert.deepEqual(THEMES, ['system', 'dark', 'light'])
  for (const v of THEMES) assert.equal(normalizeThemePref(v), v)
})

t('脏值/缺省一律回落 system（不抛异常）', () => {
  for (const v of ['', 'DARK', 'blue', null, undefined, 42]) {
    assert.equal(normalizeThemePref(v), 'system')
  }
})

t('readThemePref：无存储 / 无键 / 存储抛错都回落 system', () => {
  assert.equal(readThemePref(null), 'system')
  assert.equal(readThemePref(memStorage()), 'system')
  assert.equal(readThemePref(memStorage({ [THEME_KEY]: 'light' })), 'light')
  assert.equal(readThemePref(memStorage({ [THEME_KEY]: 'garbage' })), 'system')
  assert.equal(readThemePref({ getItem: () => { throw new Error('denied') } }), 'system')
})

t('writeThemePref：规范化落盘；存储抛错静默', () => {
  const s = memStorage()
  writeThemePref('dark', s)
  assert.equal(s.store.get(THEME_KEY), 'dark')
  writeThemePref('blue', s)
  assert.equal(s.store.get(THEME_KEY), 'system')
  assert.doesNotThrow(() => writeThemePref('dark', { setItem: () => { throw new Error('x') } }))
})

t('resolveTheme：显式偏好不看系统；system 跟随系统明暗', () => {
  assert.equal(resolveTheme('dark', true), 'dark')
  assert.equal(resolveTheme('dark', false), 'dark')
  assert.equal(resolveTheme('light', false), 'light')
  assert.equal(resolveTheme('system', true), 'light')
  assert.equal(resolveTheme('system', false), 'dark')
})

t('nextQuickPref：永远给出显式的相反明暗（不返回 system）', () => {
  assert.equal(nextQuickPref('light'), 'dark')
  assert.equal(nextQuickPref('dark'), 'light')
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
