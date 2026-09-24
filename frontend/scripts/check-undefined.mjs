// 静态检查：前端模块中「引用了但既未绑定、也非全局」的标识符。
//
// 为什么必须用 AST 而不是正则（本条是踩坑记录，勿退回正则）：
//   先写过一版正则启发式，结果对 JSX 标签（<div>/<main>）、模板串被剥离后的残片、
//   解构简写（({mime,data}) => ...）等大量误报 —— 「宁可漏报不可误报」的取向被破坏，
//   `npm test` 会因此失去可信度并最终被绕过。**不要再退回正则实现。**
//
// 为什么不用 esbuild：esbuild 把未声明的自由标识符当**外部全局**处理，不报错。
//   实测（.tmp 验证脚本）在 App.jsx 里注入 `if (hasContentBogus)` 后
//   esbuild 仍 `exit=0` —— 它抓不到这类缺陷。
//
// 为什么能抓 @babel：本项目实测白屏过一次，根因是编辑时误删
//   `const hasContent = ...` 却保留了 `if (hasContent)`（局部变量，不是跨模块导出，
//   故 check-imports.mjs 也抓不到）→ 渲染首帧
//   `Uncaught ReferenceError: hasContent is not defined` → 整棵 React 树炸掉。
//   该标识符在 AST 里是**未被任何作用域绑定**的 Identifier，正是本脚本要报的。
//
// 用法：node scripts/check-undefined.mjs [dir]
//
// 判定规则（保守优先，宁可漏报不可误报）：
//   1. 解析 `src/` 下所有 .js/.jsx（跳过 *.test.*、*.e2e.*）。
//   2. 建立全局白名单 + 每个文件内的作用域绑定（import/声明/参数/解构/catch/for…of）。
//   3. 只对**没有声明、也没有 import、又不在全局白名单**的 Identifier 报警。
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { parse } from '@babel/parser'
import _traverse from '@babel/traverse'

const traverse = _traverse.default || _traverse
const here = path.dirname(fileURLToPath(import.meta.url))
const frontendDir = path.resolve(here, '..')
const dir = path.resolve(frontendDir, process.argv[2] || 'src')

/** 允许的全局：ECMAScript 内建 + 浏览器/Web API + 构建/JSX 运行时。 */
const GLOBALS = `
globalThis Object Function Array Number String Boolean Symbol BigInt Math Date JSON RegExp Error
TypeError RangeError SyntaxError EvalError ReferenceError URIError AggregateError Promise Proxy
Reflect Map Set WeakMap WeakSet WeakRef FinalizationRegistry ArrayBuffer SharedArrayBuffer DataView
Int8Array Uint8Array Uint8ClampedArray Int16Array Uint16Array Int32Array Uint32Array Float32Array
Float64Array BigInt64Array BigUint64Array Atomics Intl NaN Infinity undefined eval isNaN isFinite
parseInt parseFloat decodeURI decodeURIComponent encodeURI encodeURIComponent structuredClone
queueMicrotask arguments undefined

window document navigator location history screen console fetch Headers Request Response Notification
AbortController AbortSignal URL URLSearchParams Blob File FileReader FormData TextEncoder TextDecoder
EventSource WebSocket Worker SharedWorker MutationObserver IntersectionObserver ResizeObserver
requestAnimationFrame cancelAnimationFrame requestIdleCallback cancelIdleCallback setTimeout
clearTimeout setInterval clearInterval setImmediate clearImmediate localStorage sessionStorage
indexedDB caches crypto performance CustomEvent Event EventTarget Node Element HTMLElement
HTMLInputElement HTMLTextAreaElement HTMLDivElement HTMLCanvasElement CSS DOMParser XMLHttpRequest
Image Audio matchMedia getComputedStyle alert confirm prompt open close postMessage addEventListener
removeEventListener dispatchEvent btoa atob self top parent frames speechSynthesis
FormData ClipboardEvent DataTransfer DragEvent KeyboardEvent MouseEvent PointerEvent TouchEvent
WheelEvent FileList HTMLFormElement HTMLSelectElement HTMLOptionElement HTMLButtonElement
HTMLAnchorElement HTMLImageElement HTMLLabelElement HTMLTableElement HTMLPreElement HTMLCodeElement
requestAnimationFrame SVGElement CustomElementRegistry documentElement structuredClone
ReadableStream WritableStream TransformStream TextStreamBase BroadcastChannel MessageChannel
MessagePort ImageData Path2D OffscreenCanvas WorkerGlobalScope
WeakMap finalizationRegistry

React Fragment process global Buffer require module exports __dirname __filename
JSX jsx jsxs jsxDEV createElement
`.trim().split(/\s+/).filter(Boolean).reduce((s, n) => s.add(n), new Set())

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
const report = (file, line, name) => {
  console.error(`UNDEFINED  ${path.relative(frontendDir, file).replace(/\\/g, '/')}:${line}  ->  ${name}`)
  problems++
}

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
  } catch (e) {
    report(file, e.loc?.line || 0, `解析失败: ${e.message}`)
    continue
  }

  // ---- 收集模块级绑定（跨作用域可见）----
  const moduleBound = new Set()
  for (const node of ast.program.body) {
    switch (node.type) {
      case 'ImportDeclaration':
        for (const sp of node.specifiers) moduleBound.add(sp.local.name)
        break
      case 'FunctionDeclaration':
      case 'ClassDeclaration':
        if (node.id) moduleBound.add(node.id.name)
        break
      case 'VariableDeclaration':
        for (const d of node.declarations) for (const n of patternNames(d.id)) moduleBound.add(n)
        break
      case 'ExportNamedDeclaration':
      case 'ExportDefaultDeclaration': {
        const d = node.declaration
        if (!d) break
        if (d.type === 'FunctionDeclaration' || d.type === 'ClassDeclaration') {
          if (d.id) moduleBound.add(d.id.name)
        } else if (d.type === 'VariableDeclaration') {
          for (const decl of d.declarations) for (const n of patternNames(decl.id)) moduleBound.add(n)
        }
        break
      }
    }
  }

  // ---- 用 traverse 检查每个 Identifier 引用是否有绑定 ----
  traverse(ast, {
    ReferencedIdentifier(p) {
      const name = p.node.name
      if (moduleBound.has(name) || GLOBALS.has(name)) return
      // ⚠️ **不要**用 `p.scope.hasGlobal(name)` 判「是全局」：babel 对**任何**未绑定的
      // 名字都返回 true（它把未知名字一律当全局处理），加了这一句整个检查就变成空操作
      // —— 实测注入 `hasContentBogus` 后仍然 exit=0。判定全局只认上面的 GLOBALS 白名单。
      if (p.scope.hasBinding(name, true)) return
      // JSX 标签名（<div>）在 jsx 插件下是小写/大写 Identifier，React 运行时会处理
      if (p.parentPath.isJSXOpeningElement() || p.parentPath.isJSXClosingElement()) return
      if (p.parentPath.isJSXAttribute()) return
      report(file, p.node.loc?.start?.line || 0, name)
    },
  })
}

console.log(`---- 未声明引用数: ${problems} ----`)
process.exit(problems > 0 ? 1 : 0)

/** 从绑定模式里取全部标识符名（含解构与默认值、rest）。 */
function patternNames(node, out = []) {
  if (!node) return out
  switch (node.type) {
    case 'Identifier': out.push(node.name); break
    case 'ObjectPattern':
      for (const pr of node.properties) {
        if (pr.type === 'RestElement') patternNames(pr.argument, out)
        else patternNames(pr.value, out)
      }
      break
    case 'ArrayPattern':
      for (const el of node.elements) patternNames(el, out)
      break
    case 'AssignmentPattern': patternNames(node.left, out); break
    case 'RestElement': patternNames(node.argument, out); break
  }
  return out
}
