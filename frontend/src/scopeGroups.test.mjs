// 设置页「模式 / 子代理」分层呈现的护栏（纯逻辑 + 静态读源，不启浏览器）。
//   node frontend/src/scopeGroups.test.mjs
//
// 钉住三件已经真实发生过的事故形态：
//   ① 两层条目混在一起平铺、来源徽标又同色（`.badge ok` → `.badge.ok` 在 styles.css 里
//      **没有规则**），用户看不出某条属于哪一层 —— 静态断言「项目级 / 全局」两个徽标类的
//      color 值必须不同，且分组标题必须存在；
//   ② 两个分区各写一份作用域切换 / 一份可编辑判据，随后文案与形态漂移 —— 断言两处都 import
//      共用件 `settingsScope.jsx`，且 `editableInScope` 两个转发层与唯一实现**同引用**；
//   ③ 清单为空时把三个空组连同三句「本层还没有条目」一起渲染 —— 断言空清单先被接住。
//
// 反向对照（已实测会红，改坏后还原字节一致）：删 `.badge.scope-global` 规则；
// 把共享组件换回各分区自己拼的按钮；删掉选中态 `border-color`。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { groupItemsByScope, scopeNameOfItem, SCOPE_GROUP_KEYS, isEditableInScope, scopeViewState } from './scopeGroups.js'

const read = (rel) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8')

/// 取 styles.css 里某个选择器的声明块（选择器按字面量匹配）。
function cssBlock(css, selector) {
  const re = new RegExp(selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\s*\\{([^}]*)\\}')
  const m = re.exec(css)
  assert.ok(m, `styles.css 里找不到规则 ${selector} { … }`)
  return m[1]
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- groupItemsByScope ----------------

const ITEMS = [
  { name: 'default', source: 'builtin', file: null, builtin: true },
  { name: 'minimal', source: 'builtin', file: null, builtin: true },
  { name: 'rust', source: 'workspace', file: 'D:/w/.coder/modes/rust.md' },
  { name: 'review', source: 'global', file: 'C:/d/modes/review.md' },
  { name: 'minimal', source: 'workspace', file: 'D:/w/.coder/modes/minimal.md', builtin: true },
]

t('groupItemsByScope：按「定义所在层」分组，顺序固定为 项目级 → 全局 → 内置', () => {
  const groups = groupItemsByScope(ITEMS)
  assert.deepEqual(groups.map((g) => g.key), SCOPE_GROUP_KEYS)
  const by = Object.fromEntries(groups.map((g) => [g.key, g.items.map((i) => i.name)]))
  assert.deepEqual(by.builtin, ['default', 'minimal'], '仅内置表（无文件）进内置组')
  assert.deepEqual(by.project, ['rust', 'minimal'], '工作区文件进项目级组（含覆盖内置名那份）')
  assert.deepEqual(by.global, ['review'], '全局文件进全局组')
})

t('groupItemsByScope：空组也返回（否则「新建写到哪一层」在界面里没有落脚点）', () => {
  const groups = groupItemsByScope([{ name: 'x', source: 'global', file: 'g/x.md' }])
  assert.equal(groups.length, 3)
  assert.deepEqual(groups.find((g) => g.key === 'project').items, [])
  assert.deepEqual(groups.find((g) => g.key === 'builtin').items, [])
})

t('groupItemsByScope：非数组（清单未读回）与空项不炸', () => {
  for (const bad of [undefined, null, 'x', 42, {}]) {
    assert.deepEqual(groupItemsByScope(bad).map((g) => g.items.length), [0, 0, 0])
  }
  assert.equal(groupItemsByScope([null, undefined, ITEMS[2]]).find((g) => g.key === 'project').items.length, 1)
})

t('groupItemsByScope：来源字面值不认识时归内置组（不静默丢条目）', () => {
  const groups = groupItemsByScope([{ name: 'weird', source: 'builtin', file: null }])
  assert.equal(groups.reduce((n, g) => n + g.items.length, 0), 1)
})

t('scopeNameOfItem：三种来源给出人读层名', () => {
  assert.equal(scopeNameOfItem({ source: 'workspace' }), '项目级')
  assert.equal(scopeNameOfItem({ source: 'global' }), '全局')
  assert.equal(scopeNameOfItem({ source: 'builtin' }), '内置')
  assert.equal(scopeNameOfItem(null), '内置')
})

// ---------------- 静态守卫：分层的可视区分 ----------------

t('isEditableInScope：只有定义所在层可编辑，内置无文件哪层都不可编（两个分区的唯一判据）', () => {
  const proj = { name: 'a', source: 'workspace', file: 'D:/w/.coder/modes/a.md' }
  const glob = { name: 'b', source: 'global', file: 'C:/d/modes/b.md' }
  const builtin = { name: 'default', source: 'builtin', file: null, builtin: true }
  const overridden = { name: 'minimal', source: 'global', file: 'C:/d/modes/minimal.md', builtin: true }
  assert.equal(isEditableInScope(proj, 'project'), true)
  assert.equal(isEditableInScope(proj, 'global'), false)
  assert.equal(isEditableInScope(glob, 'global'), true)
  assert.equal(isEditableInScope(glob, 'project'), false)
  assert.equal(isEditableInScope(builtin, 'project'), false)
  assert.equal(isEditableInScope(builtin, 'global'), false)
  assert.equal(isEditableInScope(overridden, 'global'), true, '手写覆盖内置的层仍按它所在层判定')
  assert.equal(isEditableInScope(overridden, 'project'), false)
  assert.equal(isEditableInScope(null, 'project'), false)
})

t('isEditableInScope：模式侧的 editableInScope / 子代理侧的 agentEditableInScope 都指向这一份', async () => {
  // 两份转发层必须与唯一实现同引用：不同引用就说明又有人写了第三份副本。
  const m = await import('./modeEditor.js')
  const a = await import('./agentEditor.js')
  assert.equal(m.editableInScope, isEditableInScope)
  assert.equal(a.agentEditableInScope, isEditableInScope)
})

t('scopeViewState：新建草稿恒算在当前层；另一层定义给出 offScope 与层名', () => {
  const glob = { name: 'b', source: 'global', file: 'C:/d/modes/b.md' }
  const s1 = scopeViewState(glob, 'project', false)
  assert.equal(s1.layer, 'global')
  assert.equal(s1.layerName, '全局')
  assert.equal(s1.fileInScope, false)
  assert.equal(s1.editableHere, false)
  assert.equal(s1.offScope, true, '另一层的详情要提示「非当前层」')
  const s2 = scopeViewState(glob, 'global', false)
  assert.equal(s2.fileInScope, true)
  assert.equal(s2.offScope, false)
  const s3 = scopeViewState(null, 'project', true)
  assert.equal(s3.fileInScope, true, '新建草稿尚未落盘，不影响任何一层的文件')
  assert.equal(s3.offScope, false)
  const s4 = scopeViewState(null, 'project', false)
  assert.equal(s4.fileInScope, false)
  assert.equal(s4.layerName, '')
})

t('settingsModes.jsx / settingsAgents.jsx：清单为空时只给一句总说明，不渲染三个空组', () => {
  // 空清单是异常态（后端至少会返回内置模式 / 两个内置类型）。把三个空组都渲染出来
  // 等于同一件事说四遍，而真正的原因（读不到清单）反而看不出来。
  for (const f of ['./settingsModes.jsx', './settingsAgents.jsx']) {
    const src = read(f)
    assert.match(
      src,
      /length === 0\s*\n?\s*\?\s*<p className="hint">/,
      `${f} 必须在分组之前先接住空清单（先判 length === 0 给一句总说明，否则再渲染分组）`,
    )
    assert.ok(
      !/<p className="hint">（[^）]*）<\/p>\}\s*\n\s*\{[a-zA-Z]+Groups\.map/.test(src),
      `${f} 不得退回「先渲染一句说明、再照样分组」的旧写法`,
    )
  }
})

t('styles.css：项目级 / 全局 / 非当前层 三个徽标类都有规则，且项目级与全局的颜色不同', () => {
  const css = read('./styles.css')
  const proj = cssBlock(css, '.badge.scope-project')
  const glob = cssBlock(css, '.badge.scope-global')
  const other = cssBlock(css, '.badge.scope-other')
  const colorOf = (b) => (/color:\s*([^;]+)/.exec(b) || [])[1]?.trim()
  assert.ok(colorOf(proj), '.badge.scope-project 必须给出 color（否则与全局同色）')
  assert.ok(colorOf(glob), '.badge.scope-global 必须给出 color')
  assert.notEqual(colorOf(proj), colorOf(glob), '项目级与全局的徽标颜色不得相同——同色就看不出这条属于哪层')
  assert.ok(colorOf(other), '.badge.scope-other 必须给出 color')
})

t('styles.css：作用域切换的选中态必须有边框与底色（旧形态只差渐变背景，实测看不出）', () => {
  const css = read('./styles.css')
  const on = cssBlock(css, '.modes-scope-btn.on')
  assert.match(on, /border-color:/)
  assert.match(on, /background:/)
  assert.match(cssBlock(css, '.modes-scope-btn'), /flex-direction:\s*column/, '两个选项各带一行层范围说明')
  assert.match(cssBlock(css, '.modes-group-head'), /display:\s*flex/, '分组标题需要样式，否则组头与模式名分不开')
})

t('settingsModes.jsx / settingsAgents.jsx：都使用共用的 ScopeSwitch，不再各拼一份按钮', () => {
  for (const f of ['./settingsModes.jsx', './settingsAgents.jsx']) {
    const src = read(f)
    assert.match(
      src,
      /import \{ ScopeSwitch, ScopeMismatchNotice \} from '\.\/settingsScope\.jsx'/,
      `${f} 必须 import 共用的 ScopeSwitch（另一层提示块也要用共用的 ScopeMismatchNotice）`,
    )
    assert.match(src, /<ScopeSwitch\b/, `${f} 必须渲染 ScopeSwitch`)
    assert.match(src, /<ScopeMismatchNotice\b/, `${f} 必须用共用的「它在另一层」提示块`)
    assert.ok(
      !/className=\{`btn small \$\{scope === '/.test(src),
      `${f} 又自己拼了一份作用域按钮（两处必然漂移）`,
    )
    assert.match(src, /groupItemsByScope/, `${f} 的清单必须按层分组`)
    assert.match(src, /badge scope-project/, `${f} 的项目级徽标必须用 scope-project 类`)
    assert.match(src, /badge scope-global/, `${f} 的全局徽标必须用 scope-global 类`)
    assert.ok(!/badge ok"/.test(src), `${f} 不得再用没有样式规则的 .badge ok`)
  }
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\\n      ${e.message}`)
  }
}
console.log(failed ? `\\n${failed} 个用例失败` : `\\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
