// 工作区上下文卡（`kind='context'`）的解析契约。
//
// 为什么值得钉住（真实缺陷，见 specs/008-context-card-summary/bugs/context-card-summary.md）：
// `ContextCard` 的摘要此前用一份**硬编码的已知段名清单**再 filter，清单在
// 2026-10-11「四段整份删除」之后没跟着改 —— 老的三个名字永不命中（死项），
// 而正文里真实存在的三段一个都不在清单里。线上实测该会话的 ctx 消息共 8307 B，
// 摘要只覆盖 3238 B（39%），`可用命令`（2924 B，35.2%）与
// `spec-kit 参考快照`（1304 B，15.7%）在摘要里完全不可见。
//
// 这类漂移**不会报错、不会变红**：名字不在清单里就是「不显示」。
// 因此只能靠断言「摘要 = 正文里实际存在的分段」来钉。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { parseContextNotice, contextSectionTitles } from './contextNotice.js'

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 线上真实形态（会话 e6559724-20261015-183458248-0002 的 ctx 消息，四段顺序与标题原样）。
const REAL_BODY = [
  '## 可用技能',
  '当任务命中下列技能的适用场景时，先调用 use_skill(name=技能名) 加载完整工作流程：',
  '- autohotkey-v2: Author, review, and fix AutoHotkey v2 scripts.',
  '',
  '## 可按需加载的 MCP 服务器',
  '下列外部 MCP server 已配置但**尚未连接**：',
  '- browser（stdio）：需要真实浏览器操作时',
  '',
  '## 可用命令',
  '命中下列任一命令的**触发条件**时，先 `use_command(name=命令名)` 读取它的完整指引：',
  '- triage：（先判断任务属于哪一类）触发条件：任务刚下来、还不确定该走完整流程还是快路径时',
  '',
  '## spec-kit 参考快照',
  '默认模式的规范驱动开发用它的模板与流程细则。本机副本目录：`<数据目录>/spec-kit`。',
].join('\n')

t('未带标记的普通消息不被当成上下文卡', () => {
  assert.equal(parseContextNotice('帮我改代码'), null)
  assert.equal(parseContextNotice(''), null)
  assert.equal(parseContextNotice(undefined), null)
  // 标记必须在**开头**：正文中间提到它不是这张卡
  assert.equal(parseContextNotice('先说一件事 ⟦ctx⟧ 后面'), null)
})

t('剥掉标记与紧随的换行', () => {
  const p = parseContextNotice('⟦ctx⟧\n## 可用技能\n正文')
  assert.equal(p.body, '## 可用技能\n正文')
})

t('摘要列举正文里实际存在的全部分段（四段一个不少）', () => {
  const p = parseContextNotice(`⟦ctx⟧\n${REAL_BODY}`)
  assert.deepEqual(contextSectionTitles(p.body), [
    '可用技能',
    '可按需加载的 MCP 服务器',
    '可用命令',
    'spec-kit 参考快照',
  ])
})

t('陈旧段名不得出现在摘要里（它们此后已不在这个位置）', () => {
  const titles = contextSectionTitles(REAL_BODY)
  for (const dead of ['子代理协作', 'MCP 连接状态', '工具插件', '工作区记忆']) {
    assert.ok(!titles.includes(dead), `${dead} 已不是现行分段，不应出现在摘要: ${titles}`)
  }
})

t('正文里的 `## ` 行才当标题，行中的不算', () => {
  const body = [
    '## 可用技能',
    '这一行正文里提到 ## 但不是标题行',
    '  ## 缩进的也不算（后端只在行首拼接）',
    '## 可用命令',
  ].join('\n')
  assert.deepEqual(contextSectionTitles(body), ['可用技能', '可用命令'])
})

t('只有 `## ` 而标题为空时不产生条目', () => {
  assert.deepEqual(contextSectionTitles('## \n## 可用技能'), ['可用技能'])
})

t('无分段时返回空数组（不是 null/undefined）', () => {
  assert.deepEqual(contextSectionTitles('纯文本没有分段'), [])
  assert.deepEqual(contextSectionTitles(''), [])
  assert.deepEqual(contextSectionTitles(undefined), [])
})

// ---- 与后端输出格式同源：段标题的拼接约定必须与 system_prompt.rs 一致 ----
//
// 这条是「摘要为何能自动跟上后端」的依据：只要后端仍以 `## {title}\n{body}` 拼接，
// 行首提取就成立。后端若改了渲染格式，这里必须一起改（否则摘要会静默变空）。
t('后端的分段渲染格式仍是 `## 标题\\n正文`（摘取的依据）', () => {
  const rs = readFileSync(new URL('../../crates/app/src/system_prompt.rs', import.meta.url), 'utf8')
  assert.match(
    rs,
    /format!\("## \{\}\\n\{\}", self\.title, self\.body\)/,
    'Section::render 的格式变了：contextNotice.js 的行首 `## ` 提取需要同步',
  )
  assert.match(
    rs,
    /const CONTEXT_SECTION_SEPARATOR: &str = "\\n\\n"/,
    '段间分隔符变了：标题不再只可能出现在行首',
  )
})

// ---- 卡片组件不得再退回硬编码段名清单 ----
t('ContextCard 的摘要来自 contextNotice.js，不得再硬编码段名清单', () => {
  const src = readFileSync(new URL('./messages.jsx', import.meta.url), 'utf8')
  assert.match(src, /contextSectionTitles/, 'ContextCard 应调用 contextSectionTitles 生成摘要')
  assert.doesNotMatch(
    src,
    /const KNOWN = \[/,
    '硬编码段名清单会静默过期（这就是本次修复的那个缺陷），不要加回来',
  )
  // 内联的解析实现同理：应 import，不应在 jsx 里再写一份（否则两处会漂移）
  assert.doesNotMatch(
    src,
    /const CTX_MARK = /,
    'CTX_MARK 的判定应住在 contextNotice.js（唯一实现），messages.jsx 只 import',
  )
})

// ---- 把守 import 存在（否则上面那条会因符号未定义而假绿）----
t('messages.jsx 已从 contextNotice.js 导入所需符号', () => {
  const src = readFileSync(new URL('./messages.jsx', import.meta.url), 'utf8')
  assert.match(src, /from '\.\/contextNotice\.js'/, '缺少 contextNotice.js 的 import')
})

// ---- 全前端不得再有第二份「已知分段名」清单（同根因的其它落点）----
t('全前端不再有第二份上下文段名清单', () => {
  const files = readdirSync(new URL('./', import.meta.url)).filter((f) => /\.(js|jsx|mjs)$/.test(f))
  for (const f of files) {
    if (f.endsWith('.test.mjs')) continue   // 本文件自己会提到那些名字（断言它们不在摘要里）
    const src = readFileSync(new URL(f, import.meta.url), 'utf8')
    assert.doesNotMatch(
      src,
      /KNOWN\s*=\s*\[[^\]]*'可用技能'/,
      `${f} 里又出现了一份已知段名清单`,
    )
  }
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
