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

// ---- 模板字符串的插值：`${…}` 里面是**代码**，不是字面量 ----
//
// 这一组是 2026-10-05 补的。旧版一条正则把整个模板串折成空壳，插值里的标识符一并消失，
// 造成两个方向同时失守：
//   ① `check-unused-imports` 误报「导了没用」（凡只在插值里用到的导入）；
//   ② `check-imports` 对「只在插值里用到的未导入标识符」**完全不报** —— 而那正是
//      运行时 ReferenceError、整棵 React 树白屏的唯一防线。②比①严重得多：①只是吵，
//      ②是漏。当时的真实触发点是 `compactContext.js` 里 `${fmtK(b)}`。

t('插值里的标识符必须留在骨架里（否则「用了没导入」查不出来）', () => {
  const src = 'const s = ' + BT + '合计 ${fmtTotal(x)} 条' + BT + '\n'
  const out = stripNoise(src)
  assert.match(out, /fmtTotal/, '插值里的函数名被抹掉了 = 它没导入时检查一片安静')
  assert.match(out, /\bx\b/, '插值里的变量名同理')
})

t('插值的文案部分仍要剥掉（只留代码，别把中文当标识符）', () => {
  const src = 'const s = ' + BT + '已折叠 ${n} 条早期消息' + BT + '\n'
  const out = stripNoise(src)
  assert.match(out, /\bn\b/)
  assert.doesNotMatch(out, /已折叠/, '字面文本没被剥掉')
  assert.doesNotMatch(out, /早期消息/)
})

t('嵌套模板与插值里的字符串都要配对正确（不得失步吃掉后续代码）', () => {
  // 目标源码：const s = `${a}${`b ${c}`}`   —— 模板串里再套一个模板串
  const src = 'const s = ' + BT + '${a}' + '${`b ${c}`}' + BT + '\nconst after = 1\n'
  const out = stripNoise(src)
  assert.match(out, /const after = 1/, '嵌套模板失步后把后面的代码吃掉了')
  for (const id of ['a', 'c']) assert.match(out, new RegExp(`\\b${id}\\b`), `插值 ${id} 应可见`)
  assert.doesNotMatch(out, /\bb\b/, '嵌套模板的字面文本不该露出来')
})

t('插值里的 `//` 与 `/*` 不得开启注释（http:// 同理）', () => {
  const src = 'const s = ' + BT + '地址 ${u} // 不是注释' + BT + '\nconst after = 1\n'
  const out = stripNoise(src)
  assert.match(out, /const after = 1/, '插值里的 // 把下一行吃掉了')
  assert.match(out, /\bu\b/)
})

t('插值里不成对的引号不得跨行吞掉代码', () => {
  // JSX 文本里的裸撇号（don't）是真实形态：引号扫描必须停在行尾
  const src = "const s = 'abc\ndef ${v}\nconst after = 1\n"
  const out = stripNoise(src)
  assert.match(out, /const after = 1/, '不成对引号跨行吞掉了后面的代码')
})

t('纯字面模板串（无插值）行为不变：整体折成空壳', () => {
  const out = stripNoise('const s = ' + BT + '没有插值' + BT + '\nconst after = 1\n')
  assert.match(out, /const s = ``/)
  assert.doesNotMatch(out, /没有插值/)
  assert.match(out, /const after = 1/)
})

// ---- 正则字面量：里面的文本**不是**代码 ----
//
// 旧版从不剥正则，于是两个方向的错都发生：
//   ① `assert.match(CATALOG, /export function CatalogSection/)` 里的 `CatalogSection`
//      被当成本文件的用法 → `check-imports` **误报**（本项目实测：修好插值盲区后
//      立刻暴露出 catalogTab.test.mjs 这一条，此前被模板折空壳的错觉掩盖）；
//   ② 正则里的 `'` / 反引号 / `//` 会打乱后续配对，把真代码当字符串吃掉 → **漏报**。

t('正则里的标识符不得进骨架（否则断言文本被当成引用，误报缺导入）', () => {
  const src = 'assert.match(APP, /<CatalogSection/, ' + BT + '必须渲染新组件' + BT + ')\n'
  const out = stripNoise(src)
  assert.doesNotMatch(out, /CatalogSection/, '正则正文里的名字被当成了本文件的用法')
  assert.doesNotMatch(out, /必须渲染新组件/, '文案没被剥掉')
})

t('正则里的引号与 `//` 不得打乱后续配对（漏报方向）', () => {
  const src = 'const re = /a["\x27]b\/\/c/g\nconst after = 1\n'
  const out = stripNoise(src)
  assert.match(out, /const after = 1/, '正则后的代码被吃掉了')
  assert.doesNotMatch(out, /abc/, '正则正文不得残留')
})

t(`JSX 闭合标签 </code> 不得被当成正则开头（吃掉同行内容）`, () => {
  const src = '<p>地址：<code>http://1.2.3.4:7610</code></p>\nconst after = 1\n'
  const out = stripNoise(src)
  assert.match(out, /<\/code>/, '闭合标签被当成正则吃掉了')
  assert.match(out, /const after = 1/)
})

t('字符类里的 `]` 与转义斜杠不得提前结束正则', () => {
  // /[/]*x/ 里的 `/` 在字符类内，不算结束；`\/` 是转义。判错会把后面的代码当正则吞掉。
  const src = 'const re = /[/]*x\\//g\nconst after = 1\n'
  const out = stripNoise(src)
  assert.match(out, /const after = 1/)
  assert.doesNotMatch(out, /x/, '正则正文不得残留')
})

t('除法与路径里的 `/` 不得被当成正则（否则吃掉两个操作数）', () => {
  const out = stripNoise('const half = total / 2\nconst b = a / c\n')
  assert.match(out, /\btotal\b/)
  assert.match(out, /\bhalf\b/)
  assert.match(out, /\ba\b/)
  assert.match(out, /\bc\b/)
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
