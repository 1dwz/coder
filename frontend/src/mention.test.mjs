// `mention.js` 的单测：补全态识别与候选构造。
//
// 运行：node src/mention.test.mjs

import assert from 'node:assert/strict'
import {
  detectMention, buildSlashItems, buildAtItems, pushSlashRecent, parseLeadingSlashCommand,
  BUILTIN_SLASH_COMMANDS, SLASH_GROUP_RECENT, SLASH_GROUP_COMMAND, SLASH_GROUP_SKILL,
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

t('光标后方的内容不影响判定', () => {
  const text = '@src 后面的字'
  assert.equal(detectMention(text, 4).query, 'src')
})

t('没有触发符返回 null', () => {
  assert.equal(detectMention('普通输入', 4), null)
  assert.equal(detectMention('', 0), null)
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
