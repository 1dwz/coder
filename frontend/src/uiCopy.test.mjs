// 界面文案的安全断言（静态读源码，不启浏览器）。
//
// 为什么值得钉住：界面曾两处写「工作目录即执行隔离边界」，而
// `tools/fs/mod.rs` 顶部明写「不做路径沙箱限制」、`resolve_path_rules` 单测断言绝对路径
// 原样使用、`run_command` 是 shell。那句话会让人放心把服务开到局域网 ——
// 文案承诺了一个代码里不存在的安全属性，比少写一句话严重得多。
// 这类漂移不会有任何测试变红（文案不是逻辑），所以只能这样钉。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'

const SRC = new URL('./', import.meta.url)
const DOC = new URL('../../docs/CONFIGURATION.md', import.meta.url)

// 扫**全部** .jsx（不只是 App.jsx）：这些文案会随着组件拆分在文件间搬家，
// 而按文件名写死路径的守卫会在搬家当轮静默失效（实测：新建任务弹窗搬到
// `dialogs.jsx` 后，只读 App.jsx 的旧守卫直接找不到那两句话）。
const JSX_FILES = readdirSync(SRC).filter((f) => f.endsWith('.jsx'))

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

t('新建任务处必须正面说明工作区的实际作用', () => {
  const src = shellCopy()
  assert.match(src, /相对路径的基准/, '要说清工作区管的是相对路径基准')
  assert.match(src, /命令的起始目/, '要说清工作区也是命令的起始目录')
})

// 名字输入处的引导不得把人引向会被后端拒的名字（2026-10-15 实测缺陷）。
//
// 背景：定义名校验曾是**黑名单**（只拒 `/ \ : * ? " < > |`），于是前端放行中文与空格、
// 后端一律 400；而两处输入框的 placeholder 恰好**建议**了中文名（「分析员」「只读复核」）、
// 说明文案也写的是黑名单措辞（「不得含路径分隔符或特殊字符」）——文案、代码、后端三者
// 互相矛盾，用户按提示填就会被拒。详见 specs/008-context-card-summary/bugs/name-validation-blacklist.md。
t('定义名输入处的引导必须与后端的白名单口径一致', () => {
  const src = shellCopy()
  // ① 不得把中文当示例（后端白名单只收 ASCII 字母数字与 - _ .）
  for (const bad of ['分析员', '只读复核', '我的收窄模式']) {
    assert.ok(!src.includes(bad), `placeholder/文案里不该出现中文示例「${bad}」（后端会 400）`)
  }
  // ② 不得再用黑名单时代的措辞（它暗示「只要不含那几个字符就行」）
  assert.doesNotMatch(
    src, /不得含路径分隔符/,
    '这是黑名单措辞：真正的要求是「只能用字母数字与 - _ .」，写法会让用户以为中文可以',
  )
  // ③ 必须正面写出白名单与「不支持中文」
  assert.match(src, /只能用字母、数字与/, '要正面说明白名单字符集')
  assert.match(src, /不支持中文与空格/, '要明确排除中文与空格（用户最容易先试的就是中文）')
})

t('文档 §1.5 里有一节写明真正的边界（没有沙箱、口令才是措施）', () => {
  const doc = readFileSync(DOC, 'utf8')
  assert.match(doc, /工作目录\*\*不是\*\*沙箱/, '§1.5 需要那一节')
  assert.match(doc, /不做路径沙箱限制/, '要指到 tools/fs 的实际行为')
  assert.match(doc, /唯一的安全措施是访问口令/, '别把口令写成多层防御之一')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    await fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
