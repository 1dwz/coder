// `dialogs.jsx` 的 Esc 契约（无框架，node 直接跑）：
//   node frontend/src/modalEsc.test.mjs
//
// 守的东西：模态框的 Esc 关闭是**每个模态各自挂一次**的约定（钩子 `useEscapeToClose`）。
// 少挂一个，那个对话框就只剩鼠标两条出口（「取消」按钮、点遮罩），键盘用户被留在原地。
//
// 实测缺陷（2026-10-21，部署版 7610，真实 CDP 键事件）：
//   新建任务 → Esc 不关（仍打开）；选择工作区目录 → Esc 不关；两条「取消」按钮都能关。
//   同页阳性对照：侧栏重命名 → Esc 取消改名，说明键事件确实送达并被页面处理。
//   原因不是「Esc 没被处理」，而是**焦点仍在 BODY**（`document.activeElement === body`），
//   挂在遮罩上的 `onKeyDown` 永远收不到 —— 所以这里连「别用 onKeyDown」一起守。
//
// 反向对照记录：把某个模态里的 `useEscapeToClose(...)` 注掉 → 本文件那条按名字断言即红；
// 恢复后逐字节相同。真实浏览器那半在 `scripts/dom-check.mjs`（Esc 关对话框、叠层只关栈顶）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { stripNoise } from '../scripts/stripNoise.mjs'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

const RAW = readFileSync(new URL('./dialogs.jsx', import.meta.url), 'utf8')
// 判据是**标识符**（钩子名、栈顶比较），所以扫剥壳后的骨架（铁律 10′）；
// 只有「捕获阶段」那条要看字符串字面量与逗号，必须扫原文。
const CODE = stripNoise(RAW)

/// 按 `export function` 切出每个模态的函数体（骨架版，注释已被剥掉，
/// 否则注释里提一句钩子名就能让断言假绿）。
const modalBodies = () =>
  CODE.split(/export\s+function\s+/)
    .slice(1)
    .map((chunk) => ({ name: (chunk.match(/^(\w+)/) || [])[1] || '?', body: chunk }))
    .filter((x) => x.name.endsWith('Modal'))

t('dialogs.jsx 里的每个模态都挂了 useEscapeToClose（新增模态忘挂即红）', () => {
  const modals = modalBodies()
  // 解析失配 = 假护栏：文件里明明有 NewSessionModal / DirPickerModal
  assert.ok(modals.length >= 2, `没解析到模态组件（正则/文件结构变了）：${modals.map((m) => m.name)}`)
  const missing = modals.filter((m) => !/useEscapeToClose\s*\(/.test(m.body)).map((m) => m.name)
  assert.deepEqual(missing, [], `这些模态没挂 Esc：${missing.join(', ')} —— 键盘用户只能靠鼠标点「取消」`)
})

t('Esc 只关栈顶那一层（叠了两层时不许一按退到底）', () => {
  assert.match(
    CODE,
    /escStack\[escStack\.length - 1\] !== token/,
    '钩子里少了「不是栈顶就不处理」的判据：目录选择器叠在新建任务之上，一次 Esc 会关掉两层',
  )
})

t('Esc 监听在 document 捕获阶段并 stopPropagation（不许漏给输入区）', () => {
  // 输入区也在 document 上听 Esc（关 `@`/`/` 补全、退出目标模式）：模态在场时那两件事
  // 不该同时发生，所以必须捕获阶段拦下。第三个参数 true 是这件事唯一的外部特征。
  assert.match(
    RAW,
    /document\.addEventListener\(\s*'keydown'\s*,\s*\w+\s*,\s*true\s*\)/,
    'Esc 监听不在捕获阶段：模态开着按 Esc 会连带关掉输入区的补全/退出目标模式',
  )
  assert.match(CODE, /stopPropagation\s*\(/, '没有 stopPropagation：Esc 会同时被输入区处理')
})

t('Esc 栈是模块级共享的（不许做成组件内 state）', () => {
  // 两个模态各自一份栈就永远只有自己是栈顶：叠在一起时一次 Esc 会关掉两层。
  assert.match(
    CODE,
    /^const escStack = \[\]/m,
    'escStack 不再是模块级常量：叠层语义（只关栈顶）失效',
  )
})

await runCases(cases)
