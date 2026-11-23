// 界面文案的安全断言（静态读源码，不启浏览器）。
//
// 为什么值得钉住：界面曾两处写「工作目录即执行隔离边界」，而
// `tools/fs/mod.rs` 的 `resolve_path` 从不做越界判定、`resolve_path_rules` 单测又断言绝对路径
// 原样使用、`run_command` 是 shell。那句话会让人放心把服务开到局域网 ——
// 文案承诺了一个代码里不存在的安全属性，比少写一句话严重得多。
// （设置页曾有一个可选的写路径限制 `write_sandbox`，只管两个写工具、缺省关闭，
//  已于 2026-11-06 整体移除；这条断言继续有效：写路径可收紧≠工作目录是沙箱。）
// 这类漂移不会有任何测试变红（文案不是逻辑），所以只能这样钉。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { parse } from '@babel/parser'

import { runCases } from './testRunner.mjs'
const SRC = new URL('../src/', import.meta.url)
const DOC = new URL('../../docs/CONFIGURATION.md', import.meta.url)

// 扫**全部** .tsx（不只是主视图）：这些文案会随着组件拆分在文件间搬家，
// 而按文件名写死路径的守卫会在搬家当轮静默失效（实测：新建任务弹窗搬到另一个
// 文件后，只读主视图的旧守卫直接找不到那两句话）。
const JSX_FILES = (() => {
  const out = []
  const walk = (dir, prefix) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      if (e.isDirectory()) walk(new URL(`${prefix}${e.name}/`, SRC), `${prefix}${e.name}/`)
      else if (e.name.endsWith('.tsx') && !e.name.endsWith('.test.tsx')) out.push(`${prefix}${e.name}`)
    }
  }
  walk(SRC, '')
  return out
})()

const cases = []
const t = (name, fn) => cases.push([name, fn])

/**
 * 只留**给人看的文案**：剥掉注释与字符串以外的代码噪音。
 *
 * 要扫的是界面文字，而解释「为什么改」的注释里必然会出现被禁的那句话
 * （不剥掉它就会自己绊自己）。字符串保留 —— 文案就住在字符串里。
 */
function copyText(src) {
  return src
    .replace(/\{\/\*[\s\S]*?\*\/\}/g, ' ')   // JSX 块注释
    .replace(/\/\*[\s\S]*?\*\//g, ' ')        // 普通块注释
    .replace(/(^|[^:'"`\\])\/\/[^\n]*$/gm, '$1 ') // 行注释（不碰 `://` 与字符串里的 //）
}

/// 全部界面文件的「给人看的文案」（逐文件剥注释后拼接）。
function shellCopy() {
  return JSX_FILES.map((f) => copyText(readFileSync(new URL(f, SRC), 'utf8'))).join('\n')
}

/**
 * 只留**会进 DOM 的文本**（JSXText 节点）。
 *
 * 与 `copyText` 的分工（**别合并**，两者判的是两回事）：
 * - `copyText` 保留字符串 —— 「文案住在字符串里」，查文案措辞要用它；
 * - `jsxText` 只取 JSXText —— 查的是「这串字符会不会被用户看见」，
 *   而 `` `/api/sessions/${id}` `` 这类模板串不是界面文字。
 *
 * **不能用「剥字符串」的手写状态机代替**（实测教训）：模板串与 JSX 文本里的反引号
 * 是同一个字符，状态机遇到反引号必然把它当模板串起点吞掉——而反引号正是要查的记号之一，
 * 于是该判据恒真（反向对照：把 `<code>x</code>` 改回反引号，用状态机时用例仍全绿）。
 * 用 `@babel/parser`（已在 devDependencies，vite 依赖链里就有）拿到真正的 JSXText 节点，
 * 反引号在 JSX 文本里就是普通字符，不再有歧义。
 */
function jsxText(src) {
  const out = []
  const ast = parse(src, { sourceType: 'module', plugins: ['jsx', 'typescript'], errorRecovery: true })
  const walk = (node) => {
    if (!node || typeof node !== 'object') return
    if (Array.isArray(node)) { node.forEach(walk); return }
    if (node.type === 'JSXText') out.push({ line: node.loc.start.line, text: node.value })
    for (const k of Object.keys(node)) {
      if (k === 'loc' || k === 'leadingComments' || k === 'trailingComments' || k === 'innerComments') continue
      walk(node[k])
    }
  }
  walk(ast.program)
  return out
}

t('界面不得声称工作目录是隔离边界 / 沙箱', () => {
  const src = shellCopy()
  assert.doesNotMatch(src, /隔离边界/, '工作目录不是沙箱，见 docs/CONFIGURATION.md §1.5')
  // 允许出现「不是沙箱」这类否定式说明，禁止把沙箱当成已有能力
  for (const m of src.matchAll(/[^\n《【]{0,24}沙箱[^\n]{0,40}/g)) {
    const line = m[0]
    assert.match(
      line,
      /(不是|不做|并非|未|没有)\s*沙箱|不是\*?\*?\s*沙箱/,
      `出现「沙箱」但没否定它，等于宣称存在沙箱：${line}`,
    )
  }
})

t('新建处必须正面说明工作区的实际作用', () => {
  const src = shellCopy()
  // 判据：工作区的两个实际作用都要被说出来（否则用户会把「工作目录」误当成隔离边界）。
  // 新树的措辞在 `NewSessionDialog.tsx` 的 hint 里；这里只判「有没有说到」，
  // 不锁具体句式（句式会随文案修正而变，锁死会变成一碰就红的脆弱断言）。
  assert.match(src, /相对路径/, '要说清工作区管的是相对路径的基准')
  assert.match(src, /起始目/, '要说清工作区也是命令的起始目录')
})

t('文档 §1.5 里有一节写明真正的边界（没有沙箱、口令才是措施）', () => {
  const doc = readFileSync(DOC, 'utf8')
  assert.match(doc, /工作目录\*\*不是\*\*沙箱/, '§1.5 需要那一节')
  // 写路径限制已整体移除，这一句重新指向 `resolve_path` 的实际行为——
  // 断言本身不删：它守的是「文档必须指到代码的实际行为」。
  assert.match(doc, /`resolve_path` 不做越界判定/, '要指到 tools/fs 的实际行为')
  assert.match(doc, /唯一的安全措施是访问口令/, '别把口令写成多层防御之一')
})

t('界面文案不得把 markdown 记号当正文（JSX 不解析 markdown）', () => {
  // 真实缺陷（实测 3 处，均已修）：JSX 文本里的 `**加粗**` 与反引号是**字面字符**，
  // 用户看到的是满屏星号与反引号。同段落的既有写法是 `<strong>` / `<code>`，属漏改。
  // 反向对照：把任一处记号写回去，本条即红并点名文件与行号。
  const bad = []
  let chars = 0
  for (const f of JSX_FILES) {
    for (const { line, text } of jsxText(readFileSync(new URL(f, SRC), 'utf8'))) {
      chars += text.length
      if (/\*\*[^\s*][^*\n]{0,60}\*\*/.test(text)) {
        bad.push(`${f}:${line} 成对加粗记号 → 改用 <strong>`)
      } else if (/\*\*/.test(text) && /[\u4e00-\u9fff]/.test(text)) {
        // 落单/跨行的 **（含中文的行不可能是幂运算，故不会误报代码）
        bad.push(`${f}:${line} 孤立加粗记号 → 改用 <strong>`)
      }
      if (text.includes('`')) bad.push(`${f}:${line} 反引号 → 改用 <code>`)
    }
  }
  // 覆盖率下限：AST 解析若失效（如 parser 升级 / 文件语法错误被 errorRecovery 吞掉），
  // 上面的断言会恒真——本仓反复出过的假绿形态。
  // 实测（2026-10-29 新树）：取到 17693 字符的 JSXText，故 15000 是安全下限
  // （旧树当时是 28 个 .jsx / 33445 字符，两个数字不可互串——树变了就要重新量）。
  assert.ok(chars > 15000, `JSXText 只取到 ${chars} 字符，AST 解析可能失效，断言会假绿`)
  assert.deepEqual(bad, [], `JSX 文本里的 markdown 记号会原样显示给用户：\n${bad.join('\n')}`)
})


/**
 * 同一段小工具函数不得在多个 `.tsx` 里各抄一份（**一处判据一处实现**）。
 *
 * 2026-11 实测：`errText`（异常 → 一行可读文案）在六个设置分区里逐字相同地抄了六份。
 * 这份重复从不报错，只表现为「一处把「未知原因」改了、另一处没改」，而故障文案正是
 * 用户唯一能照抄去搜索的那句话。现已收敛到 `features/settings/ui.tsx::errText`。
 *
 * 判据：以**函数名 + 函数体归一后逐字相同**为准（不是「名字相同」——同名不同体是
 * 不同实现，合法的重载）。函数体取到匹配的收尾花括号为止，容忍嵌套。
 *
 * 反向对照：把 `settings/ui.tsx` 里的 `errText` 函数体复制回任一分区 → 本条点名两处文件。
 */
t('同一段小函数不得在多个 .tsx 里重复实现（一处判据一处实现）', () => {
  /** @type {Map<string, {sig: string, files: string[]}>} */
  const seen = new Map()
  let scanned = 0
  for (const f of JSX_FILES) {
    const raw = readFileSync(new URL(f, SRC), 'utf8')
    // 剥行注释与块注释：注释里贴示例函数体不算实现
    const src = raw.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '')
    const re = /(?:export\s+)?function\s+([A-Za-z0-9_]+)\s*(?:<[^>]*>)?\s*\([^)]*\)[^{]*\{/g
    for (const m of src.matchAll(re)) {
      const name = m[1]
      let depth = 0
      let i = src.indexOf('{', m.index)
      const start = i
      let end = -1
      for (; i < src.length; i++) {
        if (src[i] === '{') depth++
        else if (src[i] === '}') {
          depth--
          if (depth === 0) {
            end = i
            break
          }
        }
      }
      if (end < 0) continue
      const body = src.slice(start, end + 1).replace(/\s+/g, ' ').trim()
      // 太短的包装函数（一行转发）不判：它们本就是零散的粘合层。
      // 短于 60 字符的是零散粘合层（一行转发），不判——它们本就是一次性胶水。
      if (body.length < 60) continue
      scanned++
      const sig = `${name}|${body}`
      const hit = seen.get(sig)
      if (hit) hit.files.push(f)
      else seen.set(sig, { sig, files: [f] })
    }
  }
  // 覆盖率下限：2026-11 实测 42 个 .tsx 里 155 个具名函数，其中 50 个函数体 ≥ 60 字符。
  // 门槛钉在 40（低于实测 50，留重构余量）；取不到就是解析失效，断言会恒真。
  // **边界**：本判据只看 `function name() {}` 具名声明，不看箭头函数赋值
  // （`const f = () => …`）——箭头体的收尾识别在 JSX 里容易误判，宁可在文档里写明缺口，
  // 也不写一条会静默失配的判据。新增共享函数时优先用 `function` 声明。
  assert.ok(scanned > 40, `只扫到 ${scanned} 个函数体（实测应约 50），正则在 JSX 上可能失配，断言会假绿`)
  const dups = [...seen.values()].filter((v) => v.files.length > 1)
  assert.deepEqual(
    dups.map((d) => `${d.sig.split('|')[0]} → ${d.files.join(', ')}`),
    [],
    '同一段函数在多个 .tsx 里逐字重复（收敛到一处共享模块）：',
  )
})

await runCases(cases)
