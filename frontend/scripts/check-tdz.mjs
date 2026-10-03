// 静态检查：「先引用后声明」的 let/const —— 渲染期的 TDZ，整棵 React 树白屏。
//
// 为什么必须单独做一个脚本（这条是 2026-10-04 真实摔过的坑）：
//   App.jsx 里新加的 `const wsMissing = ...` 被放在了一个 `useEffect` 的**依赖数组**里引用，
//   而声明在它下面几十行。依赖数组是立即求值的（只有回调被推迟），于是首帧就抛
//   `ReferenceError: Cannot access 'wsMissing' before initialization`，
//   `#root` 直接是空的（白屏）。而三道既有防线全都放行：
//     - `vite build` 成功（语法合法）；
//     - `check-imports.mjs` 放行（标识符确实「有导入」）；
//     - `check-undefined.mjs` 放行（标识符确实「有声明」——它只查有没有绑定，不看时序）。
//   只有真实浏览器会红。所以这里补一条**只看时序**的静态检查，把「必须在浏览器里点一遍」
//   从「纪律」变成「门禁」。
//
// 判定规则（保守优先，宁可漏报不可误报）：
//   1. 只报**立即求值**的位置：引用不在任何嵌套函数/方法体内（`() => x` 这种延迟执行的不算，
//      它合法：`const f = () => x; const x = 1`）。
//   2. 绑定的种类必须是 `let` / `const`（`var` 有变量提升，值为 undefined，不抛 TDZ）。
//   3. 绑定的作用域 = 引用所在函数作用域，且声明位置在引用之后。
//   已知漏报（有意接受）：IIFE、函数默认参数、`let` 的赋值（非读取）。
//
// 用法：node scripts/check-tdz.mjs [dir]
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { parse } from '@babel/parser'
import _traverse from '@babel/traverse'

const traverse = _traverse.default || _traverse
const here = path.dirname(fileURLToPath(import.meta.url))
const frontendDir = path.resolve(here, '..')
const dir = path.resolve(frontendDir, process.argv[2] || 'src')

/** 会「推迟执行」的边界：进了这些节点，引用就不是立即求值。 */
const FUNCTION_TYPES = new Set([
  'FunctionDeclaration', 'FunctionExpression', 'ArrowFunctionExpression',
  'ObjectMethod', 'ClassMethod', 'ClassPrivateMethod',
])

const files = []
;(function walk(d) {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    const p = path.join(d, e.name)
    if (e.isDirectory()) { walk(p); continue }
    if (!/\.(js|jsx)$/.test(e.name)) continue
    if (/\.(test|e2e)\.(js|jsx)$/.test(e.name)) continue
    files.push(p)
  }
})(dir)

let problems = 0

for (const file of files) {
  const src = fs.readFileSync(file, 'utf8')
  let ast
  try {
    ast = parse(src, {
      sourceType: 'unambiguous',
      plugins: ['jsx', 'classProperties', 'classPrivateProperties', 'classPrivateMethods',
        'objectRestSpread', 'optionalChaining', 'nullishCoalescingOperator', 'topLevelAwait',
        'dynamicImport', 'importMeta', 'numericSeparator', 'logicalAssignment'],
      errorRecovery: false,
    })
  } catch {
    continue // 解析失败由 check-undefined.mjs 报，这里不重复
  }
  traverse(ast, {
    ReferencedIdentifier(p) {
      const name = p.node.name
      const binding = p.scope.getBinding(name)
      if (!binding) return
      if (binding.kind !== 'let' && binding.kind !== 'const') return
      const decl = binding.identifier
      // 声明必须在引用之后（文件内字节序即可：同一文件里 start 单调）
      if (!(decl.start > p.node.start)) return
      // 引用必须与声明处于同一函数作用域：跨作用域的引用不可能是同一段顺序问题
      const fnScope = p.getFunctionParent()
      if (!fnScope || fnScope.scope !== binding.scope) {
        // 顶层模块作用域的声明与引用：binding.scope 是 Program
        if (!(binding.scope.path.isProgram() && !fnScope)) return
      }
      // 立即求值：从引用往上走到**它自己那个函数作用域的边界**为止；
      // 中途若穿过任何嵌套函数/方法，说明引用在延迟执行体里，合法（`() => x` 之后再声明 x）。
      for (let q = p.parentPath; q && q.node !== fnScope?.node; q = q.parentPath) {
        if (FUNCTION_TYPES.has(q.node.type)) return
      }
      const line = p.node.loc?.start?.line || 0
      const declLine = decl.loc?.start?.line || 0
      console.error(
        `TDZ  ${path.relative(frontendDir, file).replace(/\\/g, '/')}:${line}  ` +
        `->  ${name} 在声明（第 ${declLine} 行）之前被立即求值`,
      )
      problems++
    },
  })
}

console.log(`---- 先引用后声明的 let/const: ${problems} ----`)
process.exit(problems > 0 ? 1 : 0)
