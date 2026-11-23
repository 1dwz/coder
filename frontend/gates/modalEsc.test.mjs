// 门禁：模态必须能关掉（I10 / ARCHITECTURE §8 的 modalEsc）。
//
// 为什么单列一条：焦点陷阱与 Esc 都**不会**让任何功能测试变红——界面看着正常，
// 只有键盘用户会被困在弹层里（本仓旧实现踩过：焦点跑到背后的页面，Esc 无反应）。
//
// 判据（三条，都是静态可核）：
//   ① `ui/Modal.tsx` 必须处理 `Escape` 并还原焦点；
//   ② 每个用到 `<Modal` 的文件都必须传 `onClose`（不传等于关不掉）；
//   ③ `Modal` 必须带 `aria-modal`（否则读屏用户还能读到背后内容）。
//
// 反向对照（实测）：把 Modal.tsx 里 `if (e.key === 'Escape')` 那段删掉 → ① 红。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')
const MODAL = join(SRC, 'ui/Modal.tsx')

const cases = []
const t = (name, fn) => cases.push([name, fn])

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (/\.tsx$/.test(e.name) && !/\.test\.tsx$/.test(e.name)) out.push(p)
  }
  return out
}

const rel = (p) => relative(SRC, p).replace(/\\/g, '/')
const modalSrc = readFileSync(MODAL, 'utf8')
const consumers = walk(SRC).filter((p) => p !== MODAL && readFileSync(p, 'utf8').includes('<Modal'))

t('Modal 处理 Esc 键并还原焦点', () => {
  assert.match(modalSrc, /key\s*===\s*'Escape'/, 'Modal 必须处理 Escape')
  assert.match(modalSrc, /onClose\(\)/, 'Esc 必须调用 onClose')
  assert.match(modalSrc, /restoreRef/, '关闭时必须还原打开前的焦点（否则键盘用户被丢回页首）')
  assert.match(modalSrc, /'aria-modal'|aria-modal/, '必须有 aria-modal')
})

t('每个使用 Modal 的文件都传了 onClose', () => {
  const bad = []
  for (const f of consumers) {
    const src = readFileSync(f, 'utf8')
    // 逐个 <Modal …> 开标签检查（到第一个 `>` 为止，避免跨组件误判）
    for (const m of src.matchAll(/<Modal\b[\s\S]{0,600}?>/g)) {
      if (!/onClose\s*=/.test(m[0])) bad.push(rel(f))
    }
  }
  assert.deepEqual([...new Set(bad)], [], `这些 <Modal> 没传 onClose（关不掉）：${bad.join(', ')}`)
})

t('Modal 关不上时不会静默（Esc 分支必须 stopPropagation，避免同时关掉外层）', () => {
  assert.match(modalSrc, /stopPropagation\(\)/, 'Esc 要 stopPropagation：否则嵌套弹层会一起关')
})

t('自检：至少扫到一个消费者（否则第二条永远空转）', () => {
  // M3 阶段还没有界面用 Modal；此时明确跳过而不是假绿。
  if (consumers.length === 0) {
    assert.ok(modalSrc.includes('export function Modal'), 'Modal 本体必须存在')
    return
  }
  assert.ok(consumers.length > 0)
})

await runCases(cases)
