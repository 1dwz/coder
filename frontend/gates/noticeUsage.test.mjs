// 门禁：提示 / 错误条**只许一个写入通道、一个渲染位置**。
//
// 为什么需要（2026-12 审查）：`state/notify.ts` 的文档写着「组件里不得有裸 `setError`，
// 由 `gates/noticeUsage.test.mjs` 静态把守」，而这个文件**从来不存在**——那条约束靠注释
// 自我担保了半年。同一族的失效形态本仓记过：注释指着一件不存在的事，等于无人把守。
//
// 判据两条，都有真实守护对象（不是对着空集通过）：
//
//   A. **写**：`useNotice.setState(` 只允许出现在 `state/notify.ts`。
//      绕过 `nextNotice` 直写会同时破坏两件事——「同一句重复写入不续期」（失联轮询连报
//      几十次，info 提示被无限续期永不消失）与「info 不得顶掉常驻的 error」。
//   B. **读**：`notice` 字段只在 `features/panels/NoticeHost.tsx` 渲染。
//      两处渲染同一条提示 = 用户看到两条一模一样的条子，而关掉一条另一条还在。
//
// 反向对照（2026-12 实测）：
//   ① 在 `features/panels/TodoPanel.tsx` 里加一行 `useNotice.setState({ notice: null })` → A 红；
//   ② 在 `state/actions.ts` 里加 `const n = useNotice((s) => s.notice)` → B 红。
//
// 不把「组件里不得有 `setError`」也做成判据：那是**就地可见的错误条**（输入区、新建会话
// 弹窗各有一处，失败文案渲染在控件旁边），与本条的两级提示互补，不是违规。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const SRC = join(ROOT, 'frontend', 'src')

/** 前端测试文件判据（与门禁文件自己的 `*.test.mjs` 无关）。 */
const isTest = (rel) => /\.test\.(ts|tsx)$/.test(rel)

/** 递归收集 `frontend/src` 下的生产 `.ts` / `.tsx`。 */
function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.name === 'node_modules' || e.name.startsWith('.')) continue
    const p = join(dir, e.name)
    if (e.isDirectory()) {
      walk(p, out)
      continue
    }
    if (!/\.(ts|tsx)$/.test(e.name)) continue
    const rel = relative(SRC, p).split('\\').join('/')
    if (!isTest(rel)) out.push({ rel, path: p })
  }
  return out
}

/** 去掉注释行，避免本文件头里的反例把判据带跑。 */
function stripLineComments(src) {
  return src
    .split('\n')
    .filter((l) => {
      const t = l.trim()
      return !t.startsWith('//') && !t.startsWith('*') && !t.startsWith('/*')
    })
    .join('\n')
}

const files = walk(SRC)

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：扫描确实覆盖到源码（路径写错会让下面两条对着空集通过）', () => {
  assert.ok(files.length > 100, `只扫到 ${files.length} 个源文件——目录路径可能不对`)
  assert.ok(
    files.some((f) => f.rel === 'state/notify.ts'),
    '没扫到 state/notify.ts：扫描根或过滤规则不对',
  )
})

t('A. useNotice.setState 只允许出现在 state/notify.ts', () => {
  const bad = []
  for (const f of files) {
    if (f.rel === 'state/notify.ts') continue
    const src = stripLineComments(readFileSync(f.path, 'utf8'))
    if (src.includes('useNotice.setState')) bad.push(f.rel)
  }
  assert.deepEqual(
    bad,
    [],
    `这些文件绕过 nextNotice 直写提示条（会破坏「同句不续期」与「info 不顶掉 error」）：${bad.join(', ')}`,
  )
})

t('B. notice 字段只在 NoticeHost 渲染', () => {
  const allowed = new Set(['features/panels/NoticeHost.tsx'])
  const bad = []
  for (const f of files) {
    if (allowed.has(f.rel) || f.rel === 'state/notify.ts') continue
    const src = stripLineComments(readFileSync(f.path, 'utf8'))
    // 两种读法都算：选择器 `(s) => s.notice` 与命令式 `getState().notice`
    if (/=>\s*s\.notice\b/.test(src) || /getState\(\)\.notice\b/.test(src)) {
      bad.push(f.rel)
    }
  }
  assert.deepEqual(
    bad,
    [],
    `同一条提示会被渲染两遍（关掉一条另一条还在）：${bad.join(', ')}`,
  )
})

await runCases(cases)
