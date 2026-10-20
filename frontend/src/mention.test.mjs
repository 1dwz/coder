// `mention.js` 的单测：补全态识别与候选构造。
//
// 运行：node src/mention.test.mjs

import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { stripNoise } from '../scripts/stripNoise.mjs'
import {
  detectMention, buildSlashItems, buildAtItems, pushSlashRecent, parseLeadingSlashCommand,
  BUILTIN_SLASH_COMMANDS, SLASH_GROUP_RECENT, SLASH_GROUP_COMMAND, SLASH_GROUP_CMD, SLASH_GROUP_SKILL,
} from './mention.js'

const t = (name, fn) => {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    console.error(`  FAIL ${name}\n     ${e.message}`)
    process.exitCode = 1
  }
}

console.log('mention')

// ---------------- detectMention ----------------

t('@ 在行首命中', () => {
  const m = detectMention('@src', 4)
  assert.deepEqual(m, { type: '@', start: 0, query: 'src' })
})

t('@ 在空格后命中，start 指向 @ 本身', () => {
  const m = detectMention('看下 @src', 7)
  assert.equal(m.type, '@')
  assert.equal(m.query, 'src')
  assert.equal('看下 @src'[m.start], '@')
})

t('@ 紧贴非空白字符（如邮箱）不算补全', () => {
  assert.equal(detectMention('a@b', 3), null)
})

t('/ 只在整行开头命中', () => {
  assert.deepEqual(detectMention('/skill', 6), { type: '/', start: 0, query: 'skill' })
  // 路径里的斜杠不应触发（前缀有非 / 字符）
  assert.equal(detectMention('D:/x', 4), null)
})

// ── `/` 的判据是「当前行行首」+ query 不含 `/`（2026-10-21 实测缺陷的三条症状）─────
//
// 旧判据是 `^\/([^\s]*)$`（`^` = **整串**开头），于是：
//   ① 点「/ 命令」按钮时正文已有内容 → `修复bug/` → 候选框根本不弹（点按钮毫无反应）；
//   ② 先换行再打 `/go`（`第一行\n/go`）→ 也不弹：`^` 仍指向整串开头；
//   ③ 行首写路径 `/api/health` → **误弹菜单**，而 Enter 是「选中候选」的键 →
//      实测 textarea 被替换成 `/apatch-module-dev `（整段路径丢了）。
// 三条同一个根因；下面每条各钉一次。
t('/ 在**当前行**行首命中（不要求整串开头）', () => {
  // 第一行行首（原有行为，不得退化）
  assert.deepEqual(detectMention('/', 1), { type: '/', start: 0, query: '' })
  // 第二行行首：start 必须是 `/` 的真实下标，不是 0
  assert.deepEqual(detectMention('第一行\n/go', 7), { type: '/', start: 4, query: 'go' })
  assert.deepEqual(detectMention('a\n/', 3), { type: '/', start: 2, query: '' })
  // 句中斜杠仍不触发（「看看 /goal 是怎么实现的」不该变成命令菜单）
  assert.equal(detectMention('看看 /goal', 8), null)
  assert.equal(detectMention('修复bug/', 8), null, '正文末尾拼一个 / 不算行首（点按钮必须先补换行）')
  assert.equal(detectMention('修复bug /go', 10), null)
})

t('/ 的 query 含 `/` 时不认作补全（路径不该弹菜单，Enter 必须还是「发送」）', () => {
  // 行首路径：这正是旧判据的误弹面，且 Enter 会把整段文字替换成一条技能名
  assert.equal(detectMention('/api/health', 11), null)
  assert.equal(detectMention('/usr/bin/env', 12), null)
  assert.equal(detectMention('/a/b', 4), null)
  // 第二行行首的路径同样不弹
  assert.equal(detectMention('看下\n/api/health', 14), null)
  // 不含 `/` 的正常命令名照旧命中（别把这条护栏写过头）
  assert.equal(detectMention('/goal', 5).query, 'goal')
  assert.equal(detectMention('/spec_kit-x.y', 14).query, 'spec_kit-x.y', '命令名允许 _ - .')
  assert.equal(detectMention('/go', 3).query, 'go')
})

t('@ 的判据不受 `/` 那两条改动影响（行首与空白后都命中，冒号路径不误判）', () => {
  // `@` 用的是 `(^|\s)@`，`\s` 含换行 → 行首与换行后都成立
  assert.deepEqual(detectMention('@src', 4), { type: '@', start: 0, query: 'src' })
  assert.deepEqual(detectMention('第一行\n@src', 8), { type: '@', start: 4, query: 'src' })
  // 路径里的 @ 不算触发（邮箱形态）
  assert.equal(detectMention('a@b', 3), null)
})

t('光标后方的内容不影响判定', () => {
  const text = '@src 后面的字'
  assert.equal(detectMention(text, 4).query, 'src')
})

t('没有触发符返回 null', () => {
  assert.equal(detectMention('普通输入', 4), null)
  assert.equal(detectMention('', 0), null)
})

t('allowSlash:false 只关掉 / 命令补全，@ 文件引用照常', () => {
  // Goal 输入模式用它：那里输入的是目标描述，`/` 是宿主控制命令、与目标无关；
  // 而「把 src/a.rs 改成 X」这类描述必须能引用文件。
  // 反向对照：把 `if (!allowSlash) return null` 删掉 → 第一条断言红。
  assert.equal(detectMention('/goal', 5, { allowSlash: false }), null, 'Goal 模式下 / 不触发命令补全')
  assert.deepEqual(
    detectMention('看下 @src', 7, { allowSlash: false }),
    { type: '@', start: 3, query: 'src' },
    'Goal 模式下 @ 必须照常触发',
  )
  assert.deepEqual(detectMention('@src', 4, { allowSlash: false }), { type: '@', start: 0, query: 'src' })
  // 缺省（不传 opts）行为不变：/ 仍按行首命中
  assert.deepEqual(detectMention('/skill', 6), { type: '/', start: 0, query: 'skill' })
  assert.deepEqual(detectMention('/skill', 6, { allowSlash: true }), { type: '/', start: 0, query: 'skill' })
  // 入参为 undefined / null 也不抛（宿主可能把 props 漏传）
  assert.deepEqual(detectMention('/x', 2, undefined), { type: '/', start: 0, query: 'x' })
})

// ---------------- buildSlashItems ----------------

const SKILLS = [
  { name: 'android-frida', description: 'frida 动态分析' },
  { name: 'pdf-tools', description: '处理 pdf 文件' },
]

t('空查询：内置命令在前，技能在后，各带分组', () => {
  const items = buildSlashItems('', SKILLS)
  const keys = items.map((i) => i.key)
  assert.ok(keys.includes('goal'))
  assert.ok(keys.includes('android-frida'))
  assert.ok(keys.includes('pdf-tools'))
  const goal = items.find((i) => i.key === 'goal')
  assert.equal(goal.kind, '命令')
  assert.equal(goal.group, SLASH_GROUP_COMMAND)
  assert.equal(goal.builtin, 'goal', '内置命令要带 builtin 标记，供选中时分派')
  assert.ok(
    items.indexOf(goal) < items.findIndex((i) => i.key === 'android-frida'),
    '内置命令排在技能之前'
  )
  // 第一项是命令（不再是技能）
  assert.equal(items[0].group, SLASH_GROUP_COMMAND)
})

t('按查询过滤：只保留命中项（命令与技能同时参与）', () => {
  const items = buildSlashItems('frida', SKILLS)
  assert.deepEqual(items.map((i) => i.key), ['android-frida'])
  const goalHits = buildSlashItems('goal', SKILLS)
  assert.ok(goalHits.some((i) => i.key === 'goal' && i.group === SLASH_GROUP_COMMAND))
  assert.ok(!goalHits.some((i) => i.key === 'android-frida'))
})

t('名称命中优先于描述命中（技能组内按分排序）', () => {
  const items = buildSlashItems('pdf', SKILLS).filter((i) => i.group === SLASH_GROUP_SKILL)
  assert.equal(items[0].key, 'pdf-tools')
  assert.equal(items[0].kind, '技能')
})

t('最近使用：置顶分组、按记录顺序、不去重原分组', () => {
  const items = buildSlashItems('', SKILLS, ['pdf-tools', 'goal'])
  assert.equal(items[0].key, 'pdf-tools')
  assert.equal(items[0].group, SLASH_GROUP_RECENT)
  assert.equal(items[1].key, 'goal')
  assert.equal(items[1].group, SLASH_GROUP_RECENT)
  // 原分组里仍然存在（最近区是快捷入口，不是移走）
  assert.ok(items.some((i) => i.key === 'goal' && i.group === SLASH_GROUP_COMMAND))
  assert.ok(items.some((i) => i.key === 'pdf-tools' && i.group === SLASH_GROUP_SKILL))
})

t('最近使用：指向已删除技能的记录被跳过，且仍受查询过滤', () => {
  const items = buildSlashItems('', SKILLS, ['ghost-skill'])
  assert.ok(!items.some((i) => i.key === 'ghost-skill'))
  const filtered = buildSlashItems('frida', SKILLS, ['pdf-tools'])
  assert.ok(!filtered.some((i) => i.group === SLASH_GROUP_RECENT), '查询不命中时不进最近区')
})

t('候选数量上限 50（技能组）', () => {
  const many = Array.from({ length: 200 }, (_, i) => ({ name: `s${i}`, description: 'x' }))
  const skillCount = buildSlashItems('', many)
    .filter((i) => i.group === SLASH_GROUP_SKILL).length
  assert.equal(skillCount <= 50, true)
})

// ---------------- 流程命令（/api/commands）----------------

const COMMANDS = [
  { name: 'specify', description: '把需求写成规范', when: '用户提出新功能或行为变更时' },
  { name: 'bugfix', description: '缺陷修复三段', when: '用户报告 xxx 坏了/报错时' },
]

t('流程命令进候选，单成一组（与输入区自接管的内置命令分开）', () => {
  const items = buildSlashItems('', SKILLS, [], COMMANDS)
  const specify = items.find((i) => i.key === 'specify')
  assert.ok(specify, '流程命令必须出现在候选里')
  assert.equal(specify.group, SLASH_GROUP_CMD)
  assert.equal(specify.kind, '流程')
  assert.equal(specify.flow, 'specify', '要带 flow 标记以便分派（选中后按普通文本发送）')
  // 与「命令」组（/goal 这类输入区自接管的）分开：混在一组会让人分不清点哪个
  const goal = items.find((i) => i.key === 'goal')
  assert.equal(goal.group, SLASH_GROUP_COMMAND)
  assert.notEqual(specify.group, goal.group)
  // 组顺序：最近使用 → 命令 → 流程命令 → 技能
  assert.ok(
    items.findIndex((i) => i.group === SLASH_GROUP_CMD) <
      items.findIndex((i) => i.group === SLASH_GROUP_SKILL),
  )
})

t('触发条件进副标题（人才能在选中前看出这条命令干什么用）', () => {
  const specify = buildSlashItems('', [], [], COMMANDS).find((i) => i.key === 'specify')
  assert.ok(specify.sub.includes('把需求写成规范'), `副标题应含说明: ${specify.sub}`)
  assert.ok(specify.sub.includes('用户提出新功能'), `副标题应含触发条件: ${specify.sub}`)
})

t('流程命令参与查询过滤（名称与触发条件都能命中）', () => {
  assert.deepEqual(
    buildSlashItems('specify', [], [], COMMANDS).filter((i) => i.group === SLASH_GROUP_CMD).map((i) => i.key),
    ['specify'],
  )
  // 按触发条件里的词也能搜到
  const byWhen = buildSlashItems('报错', [], [], COMMANDS).filter((i) => i.group === SLASH_GROUP_CMD)
  assert.deepEqual(byWhen.map((i) => i.key), ['bugfix'])
})

t('commands 缺省为空：旧调用点（不传第四个参数）行为不变', () => {
  const items = buildSlashItems('', SKILLS)
  assert.ok(items.some((i) => i.key === 'goal'))
  assert.ok(items.some((i) => i.key === 'android-frida'))
  assert.equal(items.some((i) => i.group === SLASH_GROUP_CMD), false)
})

t('最近使用可包含流程命令（选中后置顶）', () => {
  const items = buildSlashItems('', [], ['specify'], COMMANDS)
  assert.equal(items[0].key, 'specify')
  assert.equal(items[0].group, SLASH_GROUP_RECENT)
  // 原分组里仍在（最近区是快捷入口，不是移走）
  assert.ok(items.some((i) => i.key === 'specify' && i.group === SLASH_GROUP_CMD))
})

// ---------------- pushSlashRecent ----------------

t('最近记录：最新在前、去重、截断上限 5', () => {
  assert.deepEqual(pushSlashRecent([], 'goal'), ['goal'])
  assert.deepEqual(pushSlashRecent(['a', 'goal'], 'goal'), ['goal', 'a'])
  const six = pushSlashRecent(['a', 'b', 'c', 'd', 'e'], 'f')
  assert.equal(six.length, 5)
  assert.deepEqual(six, ['f', 'a', 'b', 'c', 'd'])
})

// ---------------- parseLeadingSlashCommand ----------------

t('手打 /goal 直接发送也能识别为内置命令', () => {
  assert.deepEqual(parseLeadingSlashCommand('/goal'), { command: 'goal', rest: '' })
  assert.deepEqual(parseLeadingSlashCommand('/goal 把登录修好'), { command: 'goal', rest: '把登录修好' })
  assert.equal(parseLeadingSlashCommand('/android-frida 分析一下'), null, '技能命令不拦截')
  assert.equal(parseLeadingSlashCommand('普通文本 /goal'), null)
  assert.equal(parseLeadingSlashCommand('/unknown-cmd'), null, '未知内置命令不拦截')
})

t('内置命令清单含 goal 且描述非空（菜单要显示说明）', () => {
  const goal = BUILTIN_SLASH_COMMANDS.find((c) => c.key === 'goal')
  assert.ok(goal, '必须有 goal 命令')
  assert.ok(goal.description && goal.description.includes('目标'))
})

// ---------------- buildAtItems ----------------

t('@ 候选按子串过滤，最多 50 条', () => {
  const files = ['src/a.js', 'src/b.js', 'docs/c.md']
  const items = buildAtItems('src/', files)
  assert.deepEqual(items.map((i) => i.key), ['src/a.js', 'src/b.js'])
  assert.equal(items[0].kind, '文件')
})

t('@ 过滤不区分大小写', () => {
  assert.equal(buildAtItems('SRC', ['src/a.js']).length, 1)
})

t('空查询返回前 50 条', () => {
  const many = Array.from({ length: 80 }, (_, i) => `f${i}`)
  assert.equal(buildAtItems('', many).length, 50)
})

t('files 为 null 时返回空数组（不抛）', () => {
  assert.deepEqual(buildAtItems('x', null), [])
})

// ---------------- App.jsx::ensureFiles 的缓存口径（静态接线断言）----------------
//
// 2026-10-21 实测缺陷：`@` 的文件清单缓存被**失败**毒化。
// 旧实现 `catch { allFilesRef.current = [] }` + 守卫 `if (allFilesRef.current || …) return`
// —— 空数组是**真值**，于是「一次拉取失败」被当成「已知结果：这个会话没有文件」永久缓存。
// 无头 Chrome 实测（注入 1 次 `/api/files` 失败）：`@` 0 条候选，网络恢复后再打一个字符
// 仍是 0 条，`/api/files` 请求次数**停在 1**（没再重试）——用户看到的是「这个会话没有文件」，
// 只能切会话或 F5 才能恢复。
//
// 这里守的是「失败不得写成真值」这一条：它是**一个 token 的改动**（`null` → `[]`），
// 而后果是整段补全静默失效，所以值得钉住。真实浏览器的另一半守卫在
// `scripts/dom-check.mjs`（注入一次失败 → 看是否还能重试出候选）。
t('App.jsx::insertTrigger 的分隔符：`/` 补换行、`@` 补空格（两者判据不同，不得共用一个「要不要补」）', () => {
  // 2026-10-21 实测缺陷：`/` 直接拼在正文末尾 → `修复bug/` → `/` 补全判据不成立 →
  // 点「/ 命令」按钮**什么都不弹**。修法是按「当前行是否已空」补换行。
  // 而 `@` 的判据是 `(^|\s)@`，只需一个空格。
  //
  // 这条断言存在的直接原因：修 `/` 的第一版把两者的分隔符合并成一个
  // `const atLineStart = ch !== '/' || …` —— `@` 于是永远算「已在行首」，补空串，
  // `修复bug@` 退化成不弹（探针当场抓到 pop=false n=0）。两个分支**必须分开**。
  // 反向对照：把 gap 改回 `ch === '@' && …` 的旧写法（`/` 只补空格）→ 本条红。
  //
  // ⚠ 这里必须扫**原文**、不能扫 `stripNoise` 剥壳后的代码（铁律 10′）：判据要看的是
  // **字符串字面量**（`'\n'` / `' '`），而剥壳会把它们整段抹成 `''` → 断言恒红。
  // 注释里不出现下面这两组片段（`endsWith('\n') ? '\n'`、`/\s$/.test(input) ? ' '`），
  // 所以扫原文不会把注释误判成实现。
  const app = readFileSync(fileURLToPath(new URL('./App.jsx', import.meta.url)), 'utf8')
  const at = app.indexOf('function insertTrigger(ch)')
  assert.ok(at > 0, '找不到 App.jsx::insertTrigger（写法变了请同步本用例）')
  const open = app.indexOf('{', at)
  let depth = 0
  let end = -1
  for (let i = open; i < app.length; i++) {
    if (app[i] === '{') depth++
    else if (app[i] === '}') { depth--; if (depth === 0) { end = i; break } }
  }
  assert.ok(end > open, 'insertTrigger 花括号没配平（取样失败，先修取样别改断言）')
  const body = app.slice(open + 1, end)

  assert.match(body, /ch === '\/'/, '必须按触发符分支算分隔符（`/` 与 `@` 的判据不同）')
  // `/` 分支：当前行已有内容 → 补 `\n`
  assert.match(
    body,
    /endsWith\('\\n'\)\s*\?\s*'\\n'/,
    '`/` 必须按「当前行是否已有内容」补**换行**（补空格没用：`/` 的判据是行首）',
  )
  // `@` 分支：末尾非空白才补空格
  assert.match(
    body,
    /\/\\s\$\/\.test\(input\)\s*\?\s*' '/,
    '`@` 必须补**空格**（判据是 `(^|\\s)@`）：与 `/` 的分支分开写，不得共用一个判据',
  )
  // 触发符仍落在判据认的位置之后，并且真的调了 detectMention
  assert.match(body, /detectMention\(next, next\.length, \{ allowSlash: !goalMode \}\)/, '插入后必须重算补全态')
})

t('命令清单必须带 cwd 请求（项目级那一层只由 cwd 决定，缺它就永远不加载）', () => {
  // 2026-10-21 实测缺陷：`refreshCommands()` 只被 `ensureBaseData()` 调用，而后者在启动 effect
  // 里**同步**执行 —— 此刻 `currentCwdRef.current` 还是 null（会话要等 getSessions 的 promise
  // 落地后由 openSession 设置）→ 请求恒为 `/api/commands`（**不带 cwd**），此后打开/切换会话
  // 都不再拉。无头 Chrome 抓到的实际请求：启动后 `["/api/skills","/api/commands"]`；
  // 打开会话后多出 `/api/modes?cwd=…`，唯独命令清单没带 cwd。
  // 取证（同一后端直打 HTTP）：无 cwd → 11 条；`?cwd=<有项目级命令的工作区>` → 12 条，
  // 差集正好是那个工作区级命令。后果：工作区自己的 `.coder/commands/*.md` 永不进 `/` 候选。
  //
  // 判据：① `refreshCommands` 必须接受 cwd 参数并透传给 `getCommands`；
  //       ② 工作区级清单的刷新点 `refreshToolsForSession`（工具 + 模式都在那里）必须也刷命令，
  //          且用 `session.cwd` 而不是可能为空的 `currentCwdRef`。
  // 反向对照：删掉 refreshToolsForSession 里那行 refreshCommands → ② 红。
  // 判据扫**剥壳后**的代码（铁律 10′）：这里判的是函数调用（标识符），必须排除注释 ——
  // 否则把 `refreshCommands(session.cwd)` 注掉（或写进注释）时断言照样绿，
  // 那就是一条**假护栏**（本轮反向对照当场抓到：注掉后静态断言仍然通过）。
  const app = stripNoise(readFileSync(fileURLToPath(new URL('./App.jsx', import.meta.url)), 'utf8'))
  const sig = /const refreshCommands = \(cwd = currentCwdRef\.current \|\| ''\) => getCommands\(cwd\)/
  assert.match(app, sig, 'refreshCommands 必须接受 cwd 参数并真的把它传给 getCommands（缺省回落到当前会话）')

  const at = app.indexOf('function refreshToolsForSession(')
  assert.ok(at > 0, '找不到 refreshToolsForSession（写法变了请同步本用例）')
  const open = app.indexOf('{', at)
  let depth = 0
  let end = -1
  for (let i = open; i < app.length; i++) {
    if (app[i] === '{') depth++
    else if (app[i] === '}') { depth--; if (depth === 0) { end = i; break } }
  }
  assert.ok(end > open, 'refreshToolsForSession 花括号没配平（取样失败，先修取样别改断言）')
  const body = app.slice(open + 1, end)
  assert.match(body, /getModes\(session\.cwd\)/, '前提：模式清单在这里按 session.cwd 取值')
  assert.match(
    body, /refreshCommands\(session\.cwd\)/,
    '命令清单与工具/模式一样是按 cwd 取值的工作区级清单，必须在这里带 session.cwd 刷新；' +
      '漏在它外面 = 项目级命令永不加载（`/` 菜单里只有内置与全局那两层）',
  )
})

t('App.jsx::ensureFiles 失败时不得把空数组写进缓存（空数组是真值，会让守卫永久短路）', () => {
  const src = readFileSync(fileURLToPath(new URL('./App.jsx', import.meta.url)), 'utf8')
  // 用锚点 + 大括号配平切出函数体（不用正则截到下一个 function：体内有箭头函数与对象字面量）
  const at = src.indexOf('async function ensureFiles()')
  assert.ok(at >= 0, '前提变了：App.jsx 里找不到 async function ensureFiles()，此守卫要重新评估')
  const open = src.indexOf('{', at)
  let depth = 0
  let end = -1
  for (let i = open; i < src.length; i++) {
    if (src[i] === '{') depth++
    else if (src[i] === '}') { depth--; if (depth === 0) { end = i; break } }
  }
  assert.ok(end > open, 'ensureFiles 的函数体没配平，取样失败（先修取样，别改断言）')
  // 判据扫**剥壳后**的代码：上面那段注释里写着反例 `allFilesRef.current = []`，
  // 不剥注释会把「注释里提了一句」判成「代码真的这么写」而假红（铁律 10′）。
  const body = stripNoise(src.slice(open + 1, end))

  assert.ok(/getFiles\(/.test(body), 'ensureFiles 必须真的去拉文件清单')
  assert.ok(
    /allFilesRef\.current\s*=\s*list/.test(body),
    '成功路径必须把结果写进缓存（否则每次补全都重新请求）',
  )
  assert.ok(
    !/allFilesRef\.current\s*=\s*\[\s*\]/.test(body),
    '失败路径不得写 `allFilesRef.current = []`：空数组是真值，守卫 `if (allFilesRef.current …) return` ' +
      '会永久短路 —— 一次瞬时失败就废掉该会话的 @ 补全，直到切会话或 F5。失败应保持缓存为 null 以便重试。',
  )
  // 切会话竞态：在途请求的结果只能写进它自己的会话（否则新会话的 @ 会列出旧会话的文件）
  assert.ok(
    /sessionEpochRef\.current\s*!==\s*epoch/.test(body) && /currentIdRef\.current\s*!==\s*sid/.test(body),
    '在途文件请求写入缓存前必须核对「代际 + 会话 id」：否则切会话后旧会话的清单会盖掉新会话的缓存。',
  )
})
