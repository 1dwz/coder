// 设置页「模式 / 子代理」两节组织与层判据的护栏（纯逻辑 + 静态读源，不启浏览器）。
//   node frontend/src/scopeGroups.test.mjs
//
// 钉住三件已经真实发生过的事故形态：
//   ① 层徽标曾经同色（`.badge ok` → `.badge.ok` 在 styles.css 里**没有规则**），
//      用户看不出某条属于哪一层 —— 断言编辑页用的两个徽标类 color 值必须不同；
//   ② 两个分区各写一份作用域切换 / 一份可编辑判据，随后文案与形态漂移 —— 断言两处都
//      import 共用件，且 `editableInScope` 两个转发层与唯一实现**同引用**；
//   ③ 旧的「按层三组」已改为「自定义 / 内置」两节（2026-10-11 用户拍板）——
//      断言分组判据是两节、内置项不进自定义节。
//
// 反向对照（改坏后应红）：删 `.badge.scope-global` 规则；把分组判据改回三组；
// 把共享组件换回各分区自己拼的按钮。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { groupItemsBySection, scopeNameOfItem, SECTION_KEYS, isEditableInScope, scopeViewState, itemKeyOf } from './scopeGroups.js'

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

// ---------------- groupItemsBySection（两节：自定义 / 内置） ----------------

const ITEMS = [
  { name: 'default', source: 'builtin', file: null, builtin: true },
  { name: 'minimal', source: 'builtin', file: null, builtin: true },
  { name: 'rust', source: 'workspace', file: 'D:/w/.coder/modes/rust.md' },
  { name: 'review', source: 'global', file: 'C:/d/modes/review.md' },
  { name: 'minimal', source: 'workspace', file: 'D:/w/.coder/modes/minimal.md', builtin: true },
]

t('groupItemsBySection：按「自定义 / 内置」两节分组，顺序固定', () => {
  const groups = groupItemsBySection(ITEMS)
  assert.deepEqual(groups.map((g) => g.key), SECTION_KEYS)
  assert.deepEqual(SECTION_KEYS, ['custom', 'builtin'], '两节：自定义在前、内置在后')
  const by = Object.fromEntries(groups.map((g) => [g.key, g.items.map((i) => i.name)]))
  // 自定义节收项目级 + 全局（含覆盖内置名那份——它有文件载体，可编辑）；
  // 内置节只收无文件载体的纯内置定义。
  assert.deepEqual(by.custom, ['rust', 'review', 'minimal'])
  assert.deepEqual(by.builtin, ['default', 'minimal'], '仅内置表（无文件）进内置节')
})

t('groupItemsBySection：非数组（清单未读回）与空项不炸', () => {
  for (const bad of [undefined, null, 'x', 42, {}]) {
    assert.deepEqual(groupItemsBySection(bad).map((g) => g.items.length), [0, 0])
  }
  assert.equal(groupItemsBySection([null, undefined, ITEMS[2]]).find((g) => g.key === 'custom').items.length, 1)
})

t('groupItemsBySection：来源字面值不认识时归内置节（不静默丢条目）', () => {
  const groups = groupItemsBySection([{ name: 'weird', source: 'builtin', file: null }])
  assert.equal(groups.reduce((n, g) => n + g.items.length, 0), 1)
})

t('scopeNameOfItem：三种来源给出人读层名（行内小徽标用）', () => {
  assert.equal(scopeNameOfItem({ source: 'workspace' }), '项目级')
  assert.equal(scopeNameOfItem({ source: 'global' }), '全局')
  assert.equal(scopeNameOfItem({ source: 'builtin' }), '内置')
  assert.equal(scopeNameOfItem(null), '内置')
})

// ---------------- 层判据（不变：编辑器按定义自己所在的层判定） ----------------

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

t('scopeViewState：编辑器按定义自己所在的层判定；新建草稿恒可写', () => {
  const glob = { name: 'b', source: 'global', file: 'C:/d/modes/b.md' }
  const s1 = scopeViewState(glob, 'global', false)
  assert.equal(s1.layer, 'global')
  assert.equal(s1.layerName, '全局')
  assert.equal(s1.fileInScope, true, '在它自己那一层里就是可写的')
  assert.equal(s1.editableHere, true)
  assert.equal(s1.offScope, false)
  const s2 = scopeViewState(glob, 'project', false)
  assert.equal(s2.fileInScope, false)
  assert.equal(s2.offScope, false, 'offScope 恒为 false——界面已不再有「当前作用域」概念')
  const s3 = scopeViewState(null, 'project', true)
  assert.equal(s3.fileInScope, true, '新建草稿尚未落盘，不影响任何一层的文件')
  assert.equal(s3.offScope, false)
  const s4 = scopeViewState(null, 'project', false)
  assert.equal(s4.fileInScope, false)
  assert.equal(s4.layerName, '')
})

t('itemKeyOf：条目身份是 (层, 名字)——两层同名必须能同时列出且各自定位', () => {
  // 两层同名是合法且常见的用法。列表要同时列出它们，选中态/删除确认/React key
  // 都必须按 (层,名字) 定位，否则「点全局那行的删除」会删掉项目级那份。
  const proj = { name: 'dup', source: 'workspace', file: 'D:/w/.coder/modes/dup/mode.md' }
  const glob = { name: 'dup', source: 'global', file: 'C:/d/modes/dup/mode.md' }
  const kp = itemKeyOf(proj)
  const kg = itemKeyOf(glob)
  assert.notEqual(kp, kg, '两层同名必须给出不同的身份键')
  assert.ok(kp.includes('dup') && kg.includes('dup'), '身份键里要能看出是哪个名字')
  // 两层同名在两节形态下都落自定义节（它们都有文件载体），都被列出。
  const groups = groupItemsBySection([proj, glob])
  assert.equal(groups.find((g) => g.key === 'custom').items.length, 2)
})

t('settingsModes.jsx / settingsAgents.jsx：清单为空时只给一句总说明，不渲染空节', () => {
  // 空清单是异常态（后端至少会返回内置模式 / 两个内置类型）。
  for (const f of ['./settingsModes.jsx', './settingsAgents.jsx']) {
    const src = read(f)
    assert.match(
      src,
      /length === 0\s*\n?\s*\?\s*<p className="hint">/,
      `${f} 必须在分节之前先接住空清单（先判 length === 0 给一句总说明，否则再渲染分节）`,
    )
  }
})

t('styles.css：编辑页的项目级 / 全局徽标类都有规则，且颜色不同', () => {
  const css = read('./styles.css')
  const proj = cssBlock(css, '.badge.scope-project')
  const glob = cssBlock(css, '.badge.scope-global')
  const colorOf = (b) => (/color:\s*([^;]+)/.exec(b) || [])[1]?.trim()
  assert.ok(colorOf(proj), '.badge.scope-project 必须给出 color（否则与全局同色）')
  assert.ok(colorOf(glob), '.badge.scope-global 必须给出 color')
  assert.notEqual(colorOf(proj), colorOf(glob), '项目级与全局的徽标颜色不得相同——同色就看不出这条属于哪层')
})

t('styles.css：作用域切换的选中态必须有底色与文字颜色（紧凑分段按钮仍要看得出当前项）', () => {
  const css = read('./styles.css')
  const on = cssBlock(css, '.modes-scope-btn.on')
  assert.match(on, /background:/)
  assert.match(on, /color:/)
  assert.match(cssBlock(css, '.modes-scope-btn'), /display:\s*inline-flex/, '作用域必须是紧凑分段按钮，而不是两张竖向卡片')
  assert.match(cssBlock(css, '.modes-group-head'), /display:\s*flex/, '节标题需要样式，否则节头与模式名分不开')
})

t('settingsModes.jsx / settingsAgents.jsx：层呈现共用同一份组件，不再各拼一份', () => {
  for (const f of ['./settingsModes.jsx', './settingsAgents.jsx']) {
    const src = read(f)
    assert.match(
      src,
      /import \{ LayerTag, ScopePicker, TemplatePicker \} from '\.\/settingsScope\.jsx'/,
      `${f} 必须 import 共用的层呈现件与模板选择器`,
    )
    assert.match(src, /<ScopePicker\b/, `${f} 新建时必须用共用的层选择器`)
    assert.match(src, /<TemplatePicker\b/, `${f} 新建时必须用共用的深色模板选择器`)
    assert.match(src, /<LayerTag\b/, `${f} 已有定义必须用共用的只读层标签`)
    // **不得退回常驻开关**：旧实现把层做成编辑器顶部一个恒显示的开关。
    assert.ok(
      !/<ScopeSwitch\b/.test(src),
      `${f} 不得退回常驻的作用域开关（层是定义自己的属性，不是每次都要重答的选择题）`,
    )
    assert.ok(
      !/<ScopeMismatchNotice\b/.test(src),
      `${f} 「它在另一层」的提示块已随该语义整份删除，不得复活`,
    )
    assert.match(src, /groupItemsBySection/, `${f} 的清单必须按「自定义 / 内置」两节分组`)
    // 行内层小徽标必须用轻量类（两节形态下它从分组依据降级为辅助信息）。
    assert.match(src, /modes-tier/, `${f} 的行内层徽标必须用 .modes-tier 类`)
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
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
