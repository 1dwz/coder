// 门禁：分层边界（ADR-11）。四条 import 规则，违反即红。
//
// 为什么必须有：`App.jsx` 长到 217 KB 的根因不是「写得慢」，而是**没有边界**——
// 组件直接 fetch、ui 读全局状态、api 里塞 React。这类结构退化不会让任何测试变红，
// 只会让下一次改动越来越难。边界只能静态检查。
//
// 规则（ARCHITECTURE §5 的依赖方向）：
//   ① ui/**     不得 import state/**、api/**、features/**（含 app/**）
//   ② features/** 不得直接 import api/**（只能经 state/ 的 hooks）
//   ③ api/**    不得 import react（纯数据层，可被 node 单测直接跑）
//   ④ state/**  不得 import .tsx（状态层不认识组件）
//
// 反向对照（实测）：在 `ui/Box.tsx` 里加一行 `import { useConnection } from '@/state/connection'`
// → ① 立刻红；还原即绿。
import assert from 'node:assert/strict'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')

const cases = []
const t = (name, fn) => cases.push([name, fn])

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name)
    if (e.isDirectory()) walk(p, out)
    else if (/\.(ts|tsx)$/.test(e.name)) out.push(p)
  }
  return out
}

const files = walk(SRC).filter((p) => !/\.test\.(ts|tsx)$/.test(p) && !p.endsWith('.d.ts'))
const rel = (p) => relative(SRC, p).replace(/\\/g, '/')

/** 抽出该文件所有 import 的模块说明符（含 `import type`）。 */
function importsOf(path) {
  const src = readFileSync(path, 'utf8')
  const specs = []
  for (const m of src.matchAll(/^\s*import\s+(?:type\s+)?[^'\n]*?from\s+'([^']+)'/gm)) specs.push(m[1])
  for (const m of src.matchAll(/^\s*import\s+'([^']+)'/gm)) specs.push(m[1])
  // 动态 import 也算（懒加载不能绕过边界）
  for (const m of src.matchAll(/\bimport\(\s*'([^']+)'\s*\)/g)) specs.push(m[1])
  return specs
}

/** 把 '@/x/y' 归一成 'x/y'。 */
const norm = (spec) => (spec.startsWith('@/') ? spec.slice(2) : spec)

t('ui/** 不 import state/api/features/app（ui 只接受 props）', () => {
  const bad = []
  for (const f of files.filter((p) => rel(p).startsWith('ui/'))) {
    for (const s of importsOf(f).map(norm)) {
      if (/^(state|api|features|live|app)\//.test(s)) bad.push(`${rel(f)} → ${s}`)
    }
  }
  assert.deepEqual(bad, [], `ui/ 层只能有 props：\n  ${bad.join('\n  ')}`)
})

t('features/** 不直接 import api/** 的运行期值（只经 state 的 hooks / actions）', () => {
  // 类型不算：`import type { ChatMessage } from '@/api/types'` 编译后被擦除，不产生运行时依赖，
  // 也不构成「组件自己发请求」。被判红的是**值**导入（含动态 import）。
  const bad = []
  for (const f of files.filter((p) => rel(p).startsWith('features/'))) {
    const src = readFileSync(f, 'utf8')
    for (const m of src.matchAll(/^\s*import\s+(?!type\b)[^'\n]*?from\s+'([^']+)'/gm)) {
      const s = norm(m[1])
      if (s.startsWith('api/')) bad.push(`${rel(f)} → ${s}（运行期值）`)
    }
    for (const m of src.matchAll(/\bimport\(\s*'([^']+)'\s*\)/g)) {
      const s = norm(m[1])
      if (s.startsWith('api/')) bad.push(`${rel(f)} → ${s}（动态 import）`)
    }
  }
  assert.deepEqual(bad, [], `features 只能通过 state/ 取数据与写动作：\n  ${bad.join('\n  ')}`)
})

t('api/** 不 import react（纯数据层，node 可直接跑）', () => {
  const bad = []
  for (const f of files.filter((p) => rel(p).startsWith('api/'))) {
    for (const s of importsOf(f).map(norm)) {
      if (s === 'react' || s === 'react-dom' || s.startsWith('@testing-library/')) {
        bad.push(`${rel(f)} → ${s}`)
      }
    }
  }
  assert.deepEqual(bad, [], `api 层不得依赖 React：\n  ${bad.join('\n  ')}`)
})

t('state/** 不 import .tsx（状态层不认识组件）', () => {
  const bad = []
  for (const f of files.filter((p) => rel(p).startsWith('state/'))) {
    for (const s of importsOf(f).map(norm)) {
      if (s.endsWith('.tsx')) bad.push(`${rel(f)} → ${s}`)
    }
  }
  assert.deepEqual(bad, [], `state 不得 import 组件：\n  ${bad.join('\n  ')}`)
})

t('自检：四个层目录都存在且扫到足量文件（目录缺失会让对应规则空转）', () => {
  // 判据是「目录存在」而不是「目录里有文件」：M3 阶段 features/api/state 还是空壳，
  // 若按文件数断言，自检会在每个早期阶段红一次；而目录被改名/删除才是真的要抓的形态
  // （那会让该层的规则全都对着空集通过——静默失效）。
  for (const dir of ['ui', 'features', 'api', 'state']) {
    assert.ok(existsSync(join(SRC, dir)), `缺少 ${dir}/ 目录：对应规则会对着空集假绿`)
  }
  assert.ok(files.length >= 10, `只扫到 ${files.length} 个源文件——路径写错会让规则全部空转`)
  assert.ok(files.filter((p) => rel(p).startsWith('ui/')).length >= 5, 'ui/ 层文件过少')
})

await runCases(cases)
