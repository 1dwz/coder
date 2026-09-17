// `mention.js` 的单测：补全态识别与候选构造。
//
// 运行：node src/mention.test.mjs

import assert from 'node:assert/strict'
import { detectMention, buildSlashItems, buildAtItems } from './mention.js'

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
  assert.deepEqual(detectMention('/goal', 5), { type: '/', start: 0, query: 'goal' })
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

t('空查询列出全部 Goal 命令与技能', () => {
  const items = buildSlashItems('', SKILLS)
  const keys = items.map((i) => i.key)
  assert.ok(keys.includes('goal'))
  assert.ok(keys.includes('goal-resume'))
  assert.ok(keys.includes('android-frida'))
  assert.ok(keys.includes('pdf-tools'))
  // Goal 命令必须排在技能之前（分数更高）
  assert.equal(items[0].kind, 'Goal')
})

t('按查询过滤：Goal 命令也受过滤约束', () => {
  const items = buildSlashItems('frida', SKILLS)
  assert.equal(items.length, 1)
  assert.equal(items[0].key, 'android-frida')
})

t('名称命中优先于描述命中', () => {
  const items = buildSlashItems('pdf', SKILLS)
  assert.equal(items[0].key, 'pdf-tools')
  assert.equal(items[0].kind, '技能')
})

t('候选数量上限 50', () => {
  const many = Array.from({ length: 200 }, (_, i) => ({ name: `s${i}`, description: 'x' }))
  assert.equal(buildSlashItems('', many).length <= 52, true)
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
