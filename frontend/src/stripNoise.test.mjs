// `stripNoise` 的**剥除优先级**护栏（不启浏览器）。
//
// 为什么值得钉：它是四道前端静态检查共同的「什么算代码」定义。它一旦把生产代码误判成
// 注释/字符串，整段代码就从检查视野里消失，而且**没有任何提示**：
// `check-unused-imports` 凭空多报「导了没用」，`check-imports`（用了没导入）一条都报不出。
// 2026-10-04 实测到这一形态：App.jsx 里一句 `// … 定义在 .coder/agents/*.md` 的 `/*`
// 被块注释规则先命中，一路吞到远处才出现的下一个 `*/`，把 openSettings 一整段吃掉。
// 它长期没被发现，只因为紧随其后的函数里恰好有一个 `/* … */` 注释替它收了尾。
//
// 判据是「一次扫描、最左匹配」：位置在前的构造先赢，被剥掉的区间不再参与后续判别。
import assert from 'node:assert/strict'

import { stripNoise } from '../scripts/stripNoise.mjs'

const cases = []
const t = (name, fn) => cases.push([name, fn])

// 反引号一律这样拼：源码里不写落单的反引号（见 `.coder/memory/代码质量基线.md` 铁律 7）
const BT = String.fromCharCode(96)

t('行注释里的 /* 不得吞掉后面的代码', () => {
  const src = [
    'const a = 1 // 定义在 .coder/agents/*.md',
    'const b = 2',
    '/* 真正的块注释 */',
    'const c = 3',
    '',
  ].join('\n')
  const out = stripNoise(src)
  for (const id of ['a', 'b', 'c']) {
    assert.match(out, new RegExp(`const ${id} = `), `const ${id} 那一行被当成注释吃掉了`)
  }
  assert.doesNotMatch(out, /agents/, '注释正文没有被剥掉')
  assert.doesNotMatch(out, /真正的块注释/, '块注释正文没有被剥掉')
})

t('字符串里的 // 不得被当成行注释（否则字符串内容会露成代码）', () => {
  const out = stripNoise('const url = "a//b"\nconst next = 2\n')
  assert.match(out, /const url = ""/, '字符串应整体替换成空字面量')
  assert.match(out, /const next = 2/, '下一行不得被行注释规则吃掉')
  assert.doesNotMatch(out, /a\/\/b/, '字符串内容不得残留')
})

t('裸写在 JSX 文本里的 http:// 地址不得被当成行注释', () => {
  // 界面里到处是这种地址（设备访问地址、二维码说明），没有 `(?<!:)` 前置约束就会从
  // `//` 起吃掉整行剩余内容 —— 同行的 `</code>` 与后面的表达式会一起消失。
  const out = stripNoise('<p>设备访问地址：<code>http://192.168.1.5:7610</code></p>\nconst after = 1\n')
  assert.match(out, /\(\/code\)|<\/code>/, '地址后面的标签不得被吃掉')
  assert.match(out, /const after = 1/)
})

t('块注释里的 // 不得被当成行注释', () => {
  const out = stripNoise('/* 说明 // 不是行注释 */\nconst a = 1\n')
  assert.match(out, /const a = 1/)
  assert.doesNotMatch(out, /不是行注释/)
})

t('模板串里的 // 不得被当成行注释（否则反引号配对错位，后续整段消失）', () => {
  const src = 'const s = ' + BT + 'a//b' + BT + '\nconst after = 1\n'
  const out = stripNoise(src)
  assert.match(out, /const after = 1/, '模板串后面的代码必须还在')
  assert.doesNotMatch(out, /a\/\/b/, '模板串内容必须被剥掉')
})

t('模板串里的 /* 不得被当成块注释', () => {
  const src = 'const s = ' + BT + 'x/*y' + BT + '\nconst after = 1\n'
  const out = stripNoise(src)
  assert.match(out, /const after = 1/)
  assert.doesNotMatch(out, /x/, '模板串内容必须被剥掉')
})

t('字符串里的 /* 不得被当成块注释（否则会吞到很远的 */）', () => {
  const src = 'const re = "a/*b"\nconst mid = 1\n/* 真注释 */\nconst after = 2\n'
  const out = stripNoise(src)
  assert.match(out, /const mid = 1/, '字符串里的 /* 不得开启块注释')
  assert.match(out, /const after = 2/)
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
