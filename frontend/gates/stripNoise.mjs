// 去掉源码里的注释与字符串字面量，得到「只剩标识符与语法」的骨架。
//
// 为什么要这个：`src: App.jsx` 这种写法里 `src` 恰好也是变量名，而注释、界面文案里
// 出现的词会被误当成标识符使用/定义（check-imports / check-unused-imports 都踩过）。
//
// ⚠️ 它对**不成对的裸反引号仍会失步**：一处落单的反引号会让后续整段被当成模板字符串吃掉，
// 下游检查随之静默失效（见 `.coder/memory/代码质量基线.md` 铁律 7）。
// 测试里需要反引号请用 `String.fromCharCode(96)` 拼，别在源码里写落单的反引号。
// （正则字面量里的反引号不再造成失步——正则整体被吞成一个字面量，见下面 scanRegex。）
//
// 为什么是手写扫描器而不是一条正则：有两条结构是正则表达不了的——
// ① 模板串里的 `${…}` 是**代码**，必须留在骨架里（折成空壳会让「只在插值里用到的未导入
//    标识符」彻底查不出来，而那是运行时 ReferenceError 白屏的唯一防线）；
// ② 正则字面量整体是**字面量**，里面的标识符/引号/`//` 都不算代码。
// 改动这里必须做差分验证（新旧两版各跑一遍全仓判定，确认「0 条真问题被新掩盖」）：
// 只看到「现在全绿」证明不了改动无害——它可能只是把该报的都不报了。
//
// 单独成模块的理由：check-imports 与 check-unused-imports 各有一份**逐字节相同**的
// 副本，队列归属检查还要用第三份——同一个「什么算代码」的定义散成三处，改一处就会
// 出现「一个检查过了、另一个不过」的假象。这里保持单一来源。

/// 从 src[i]（必须是反引号）扫描一个模板字符串。
/// 返回 [消费到的位置, 内层 `${…}` 的代码片段数组]。
///
/// 为什么要单独写扫描器而不是继续用正则：正则的 `` `(?:[^`\\]|\\.)*` `` 把整个模板串
/// 当成一段字面量，于是**插值里的代码也一起被抹掉**。而插值里是真代码：
///   - `check-unused-imports` 看不见只写在插值里的导入 → 误报「导了没用」；
///   - `check-imports` 更危险：`x` 只在 `${x}` 里用到时它一条都报不出，而它正是
///     「用了没导入 → 运行时 ReferenceError」这一类唯一防线。
/// 嵌套反引号（`` `${`…`}` ``）也让正则失步，这里按配对处理。
function scanTemplate(src, i) {
  const n = src.length
  let j = i + 1
  const inner = []
  while (j < n) {
    const ch = src[j]
    if (ch === '\\') { j += 2; continue }
    if (ch === '`') return [j + 1, inner]
    if (ch === '$' && src[j + 1] === '{') {
      const [end, text] = scanBraces(src, j + 2)
      inner.push(text)
      j = end
      continue
    }
    j += 1
  }
  return [n, inner] // 未闭合：一路吃到底（与旧版正则的失步同向，但不留错位）
}

/// 从 `${` 之后扫到配对的 `}`，跳过其中的字符串/模板/注释（那些里面的 `}` 不算数）。
/// 返回 [消费到的位置, 大括号内的原始文本]。
function scanBraces(src, start) {
  const n = src.length
  let j = start
  let depth = 1
  const buf = []
  while (j < n) {
    const ch = src[j]
    if (ch === "'" || ch === '"') {
      const e = scanQuoted(src, j)
      buf.push(src.slice(j, e))
      j = e
      continue
    }
    if (ch === '`') {
      const [e, segs] = scanTemplate(src, j)
      buf.push(src.slice(j, e))
      // 嵌套模板的内层插值也要交给上层递归处理，这里原样保留文本
      for (const s of segs) buf.push('\u0000', s)
      j = e
      continue
    }
    if (ch === '/' && src[j + 1] === '*') {
      const e = src.indexOf('*/', j + 2)
      j = e < 0 ? n : e + 2
      continue
    }
    // 与顶层同一条 `(?<!:)` 约束：`http://` 这类裸写地址里的 `//` 不是注释
    if (ch === '/' && src[j + 1] === '/' && src[j - 1] !== ':') {
      const e = src.indexOf('\n', j)
      j = e < 0 ? n : e
      continue
    }
    if (ch === '{') { depth += 1; buf.push(ch); j += 1; continue }
    if (ch === '}') {
      depth -= 1
      if (depth === 0) return [j + 1, buf.join('')]
      buf.push(ch)
      j += 1
      continue
    }
    buf.push(ch)
    j += 1
  }
  return [n, buf.join('')]
}

/// 从 src[i]（引号）扫到配对的闭合引号，返回消费到的位置（未闭合则到行尾/文末）。
function scanQuoted(src, i) {
  const quote = src[i]
  const n = src.length
  let j = i + 1
  while (j < n) {
    if (src[j] === '\\') { j += 2; continue }
    if (src[j] === quote) return j + 1
    // 单双引号字符串不跨行：真源码里的引号不成对时（JSX 文本里的裸 apostrophe，
    // `don't` 那种），旧版正则会把整行乃至更远的内容当字符串吃掉。这里同样停在行尾，
    // 让失步范围不超过一行。
    if (src[j] === '\n') return j
    j += 1
  }
  return n
}

/// 正则字面量起止判定：`/` 前面那个**有效字符**决定它是除法还是正则开头。
/// 标识符/数字/`)`/`]`/`}`/`<`/`>` 之后不是正则；`( , = : [ ! & | ? + - * % ~ ^ { ;`
/// 与行首/文件首才是「表达式开头」。
///
/// 为什么 `<` 和 `>` 必须排除（第一版踩过）：JSX 里 `</code>`、`</p>` 满天飞，
/// 把 `</code></p>` 当成正则一路吃到下一个 `/`，就把同行的标签文本吃掉了 ——
/// 那是**漏报**方向的失守（真标识符从骨架里消失），比误报严重。
/// 而 `assert.match(APP, /<CatalogSection/, …)` 这种「正则以 `<` 开头」的写法
/// 仍然识别，因为它前一个有效字符是 `,`。
/// `}` 两边都可能，这里取「不是正则」：`if (x) {} /re/` 在本项目不存在，
/// 而误判成正则只会漏检，不会误报。
const REGEX_ALLOWED_BEFORE = new Set(['', '\n', '(', ',', '=', ':', '[', '!', '&', '|', '?', '+', '-', '*', '%', '~', '^', '{', ';'])

/// 从 src[i]（`/`）扫一个正则字面量，返回消费到的位置；不是正则或未闭合则返回 -1。
/// 正则字面量里可以出现 `'` `` ` `` `//`，不剥掉就会：① 把其中的标识符（`fmtToken`、
/// `CatalogSection`）当成本文件的用法，造成 `check-imports` **误报**；② 其中的引号/反引号
/// 打乱配对手感，让后续真代码被当成字符串吃掉（**漏报**，更严重）。
function scanRegex(src, i, prev) {
  if (src[i + 1] === '/' || src[i + 1] === '*') return -1 // 是注释
  if (!REGEX_ALLOWED_BEFORE.has(prev)) return -1
  const n = src.length
  let j = i + 1
  let inClass = false
  while (j < n) {
    const ch = src[j]
    if (ch === '\n' || ch === '\r') return -1 // 正则字面量不跨行：不闭合就当不是正则
    if (ch === '\\') { j += 2; continue }
    if (inClass) { if (ch === ']') inClass = false; j += 1; continue }
    if (ch === '[') { inClass = true; j += 1; continue }
    if (ch === '/') {
      let k = j + 1
      while (k < n && /[a-z]/i.test(src[k])) k += 1 // flags
      return k
    }
    j += 1
  }
  return -1
}

export function stripNoise(src) {
  let out = ''
  let i = 0
  const n = src.length
  /// 最近的**有效**字符（跳过空白），用于判定 `/` 的语义。
  let prev = ''
  const emit = (text, last) => {
    out += text
    if (last !== undefined && last !== ' ') prev = last
  }
  while (i < n) {
    const ch = src[i]
    if (ch === '/' && src[i + 1] === '*') {
      const e = src.indexOf('*/', i + 2)
      i = e < 0 ? n : e + 2
      emit(' ')
      continue
    }
    if (ch === '/' && src[i + 1] === '/' && src[i - 1] !== ':') {
      const e = src.indexOf('\n', i)
      i = e < 0 ? n : e
      emit(' ')
      continue
    }
    if (ch === '/') {
      const e = scanRegex(src, i, prev)
      if (e > 0) {
        emit(' ', '') // 正则整体视为一个字面量：内部什么都不算标识符
        i = e
        continue
      }
    }
    if (ch === '`') {
      const [end, segs] = scanTemplate(src, i)
      emit('``', '')
      // 插值里的代码递归剥离后**留在骨架里**：这是本次改动的实质
      for (const seg of segs) emit(' ' + stripNoise(seg), ')')
      i = end
      continue
    }
    if (ch === "'" || ch === '"') {
      const e = scanQuoted(src, i)
      emit(ch === "'" ? "''" : '""', '')
      i = e
      continue
    }
    if (!/\s/.test(ch)) prev = ch
    emit(ch)
    i += 1
  }
  return out
}
