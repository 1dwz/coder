// definitionNames.js 纯逻辑护栏（不启浏览器）。
//   node frontend/src/definitionNames.test.mjs
//
// 这组用例守住的是「新建时的名字判据」与**后端写侧事实**一致。旧实现两处都错：
// ① 拿全量清单查重 → 拦住了后端合法的「在另一层新建同名」（项目级覆盖全局）；
// ② 内置名复用了「会覆盖同层同名文件」的文案 → 而 PUT 内置名是 400、根本不会覆盖。
// 两者都是「界面说的与后端做的不一致」，且都不报错。
import assert from 'node:assert/strict'
import fs from 'node:fs'
import { definitionNameConflict, scopeKeyOfItem, scopeLabelOf } from './definitionNames.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 一份混合来源的清单：内置 + 全局自定义 + 项目级自定义。
const ITEMS = [
  { name: 'default', source: 'builtin', builtin: true },
  { name: 'minimal', source: 'builtin', builtin: true },
  { name: 'shared', source: 'global' },
  { name: 'mine', source: 'workspace' },
]
const RESERVED = ['default', 'minimal']

t('scopeKeyOfItem：三种来源标记收敛到三个作用域键', () => {
  assert.equal(scopeKeyOfItem({ source: 'workspace' }), 'project')
  assert.equal(scopeKeyOfItem({ source: 'global' }), 'global')
  assert.equal(scopeKeyOfItem({ source: 'builtin' }), 'builtin')
  // 缺字段 / 脏值一律按内置（= 没有文件载体），绝不能算成「本层已有同名」
  assert.equal(scopeKeyOfItem({}), 'builtin')
  assert.equal(scopeKeyOfItem(null), 'builtin')
  assert.equal(scopeKeyOfItem({ source: '随便' }), 'builtin')
  assert.equal(scopeLabelOf('global'), '全局层')
  assert.equal(scopeLabelOf('project'), '项目级')
})

t('内置名 → 硬拦，且文案说「不可改写」而不是「会覆盖」', () => {
  const r = definitionNameConflict('minimal', { items: ITEMS, scope: 'project', reservedNames: RESERVED })
  assert.equal(r.kind, 'reserved')
  assert.equal(r.blocking, true)
  assert.doesNotMatch(r.message, /覆盖/, 'PUT 内置名是 400，说「会覆盖」是假的')
  assert.match(r.message, /不可改写/)
  // 自定义文案可覆盖（两分区的保留名集合与后续动作不同）
  const custom = definitionNameConflict('minimal', {
    items: ITEMS, scope: 'project', reservedNames: RESERVED, reservedMessage: '自定义文案',
  })
  assert.equal(custom.message, '自定义文案')
})

t('同层同名 → 硬拦（保存会整份覆盖它）', () => {
  const p = definitionNameConflict('mine', { items: ITEMS, scope: 'project', reservedNames: RESERVED })
  assert.equal(p.kind, 'taken')
  assert.equal(p.blocking, true)
  assert.match(p.message, /整份覆盖/)
  const g = definitionNameConflict('shared', { items: ITEMS, scope: 'global', reservedNames: RESERVED })
  assert.equal(g.kind, 'taken')
  assert.equal(g.blocking, true)
})

t('另一层同名 → **不拦**（那是后端合法的本层新建，旧实现把它误拦了）', () => {
  // 全局已有 shared，在项目级新建 shared：后端就是写 <cwd>/.coder/modes|agents/shared.md，
  // 项目级优先。旧实现用全量清单查重 → 按钮点不了，用户以为不支持。
  const r = definitionNameConflict('shared', { items: ITEMS, scope: 'project', reservedNames: RESERVED })
  assert.equal(r.kind, 'shadows')
  assert.equal(r.blocking, false, '合法操作不得被拦')
  assert.match(r.message, /全局层/)
  assert.match(r.message, /本层优先/)
  // 反向：项目级已有 mine，在全局新建 mine 同样合法
  const r2 = definitionNameConflict('mine', { items: ITEMS, scope: 'global', reservedNames: RESERVED })
  assert.equal(r2.kind, 'shadows')
  assert.equal(r2.blocking, false)
  // 名字没被占用 → 无冲突（连提示都不该有）
  assert.equal(definitionNameConflict('brand-new', { items: ITEMS, scope: 'project', reservedNames: RESERVED }), null)
  // 空名字不报冲突（「必填」是校验器的职责，不是冲突判据的）
  assert.equal(definitionNameConflict('', { items: ITEMS, scope: 'project', reservedNames: RESERVED }), null)
  assert.equal(definitionNameConflict('   ', { items: ITEMS, scope: 'project', reservedNames: RESERVED }), null)
})

t('保留名清单缺省为空时不得凭空拦（由调用方传入）', () => {
  const r = definitionNameConflict('minimal', { items: ITEMS, scope: 'project' })
  // 没有 reservedNames 时 'minimal' 仍是内置项 → 不构成同层同名 → 不拦
  assert.equal(r, null, '保留名必须由调用方显式传入（子代理四类 / 模式内置名各不相同）')
})

t('两个分区共用同一份判据（各写一份必然分叉）', () => {
  for (const [file, why] of [
    ['./settingsModes.jsx', '模式分区'],
    ['./settingsAgents.jsx', '子代理分区'],
  ]) {
    const src = fs.readFileSync(new URL(file, import.meta.url), 'utf8')
    assert.match(
      src, /import \{ definitionNameConflict \} from '\.\/definitionNames\.js'/,
      `${why}必须导入共享判据`,
    )
    assert.match(src, /definitionNameConflict\(/, `${why}必须真的用它`)
    // 旧写法：拿全量名字数组查重（inv 是错的判据，且丢了作用域维度）
    assert.doesNotMatch(
      src, /existingNames\.includes\(/,
      `${why}不得退回「全量清单查重」——那会拦住后端合法的跨层同名新建`,
    )
    assert.doesNotMatch(src, /const existingNames =/, `${why}不该再有 existingNames 这个中间值`)
    // 保留名必须由清单的 builtin 标记带出，不得硬编码
    assert.match(src, /\.filter\(\([a-z]\) => [a-z]\.builtin\)/, `${why}的保留名必须来自清单的 builtin 标记`)
  }
})

t('模板入口必须真的复制行为字段、且不复制身份字段', () => {
  const ae = fs.readFileSync(new URL('./agentEditor.js', import.meta.url), 'utf8')
  assert.match(ae, /export function agentDraftFrom\(/, '子代理侧必须有模板草稿构造器')
  assert.match(ae, /description: ''/, '模板草稿不得复制 description（它是模型选型依据）')
  assert.match(ae, /whenToUse: ''/, '模板草稿不得复制 when_to_use')
  const me = fs.readFileSync(new URL('./modeEditor.js', import.meta.url), 'utf8')
  assert.match(me, /export function modeDraftFrom\(/, '模式侧必须有模板草稿构造器')
  // 模式侧必须取详情（清单不含正文）——由「面板调用 onLoadTemplate 且失败时明说」钉住。
  // 断言带 `\(templateName` 前缀即可：调用签名后来加了第二个参数（模板**自己那一层**），
  // 而这条断言的语义是「必须真的去取详情」，不是「必须只传一个参数」。
  const sm = fs.readFileSync(new URL('./settingsModes.jsx', import.meta.url), 'utf8')
  assert.match(sm, /onLoadTemplate\(templateName/, '模式侧必须取模板详情（清单不含 prompt 正文）')
  // 两层同名时模板必须按**它自己那一层**取：只传名字会让「以全局那份为模板」复制到项目级的内容。
  assert.match(sm, /onLoadTemplate\(templateName, templateScope\)/,
    '模板必须按它自己所在的层取（两层同名时按名取会拿到另一层的内容）')
  assert.match(sm, /已改为从零开始新建/, '取模板失败必须如实提示，不得静默生成空正文副本')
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
