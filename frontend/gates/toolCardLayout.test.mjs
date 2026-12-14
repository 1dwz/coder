// 门禁：工具行的**位置与宽度是钉住的**，不许退回「按内容算」。
//
// 为什么需要（2026-11 操作者两次报「完全不对称」，附截图）：
// 折叠行原先是 `display: flex`，每个子项宽度由内容算出。于是「读数起点」随
// 「这一行碰巧有几个数字」在屏幕上来回跳——一屏 26 张卡片能出七八种起始 x 坐标；
// 同一列里 `1 处 / 1 文件 扫 13` 与 `无匹配` 宽窄差一倍。这类问题**不会**让任何
// 功能用例变红：行照常渲染、数据一个不少，只是不齐，只有人眼能发现。
//
// 2026-11 版式（来自 `frontend/public/preview-layout.html`）：
// 工具行是**密集表格里的一条记录**，五列 = 箭头 / 动词 / 目标 / 读数 / 状态，
// 行与行之间是 1px 分隔线（不是一堆带 gap 的圆角卡片），且**折叠态不显示耗时**。
//
// 判据十条（每条都对应一个会静默失效的机制）：
//   ① 折叠头是栅格，五列各自引用固定令牌（不许 `auto` / `max-content`）；
//   ② 读数区是两个**定宽**格位，不随内容变宽；
//   ③ `ToolCard` 渲染恰好两格读数（缺的补空串占位）；
//   ④ 类型层写清了槽位契约与状态档（后来者改展示器时能看到规则）；
//   ⑤ 展示器不得再往读数格里塞成败（成败归状态胶囊，否则两处会自相矛盾）；
//   ⑥ 折叠态不显示耗时（没有耗时列、也不在读数格里）；
//   ⑦ 行与行之间有分隔线且行间距为 0（否则「一列记录」又变回十几张碎片）；
//   ⑧ 第 2 列（定宽短词）会裁剪：容器 + 文本子都有 `overflow: hidden` 与省略号；
//   ⑨ 列宽装得下词表里最长的短词（`--f-verb` 与展示器里的真实动词对账）；
//   ⑩ 开式标识符不进短词列（MCP server / plugin 名住目标列前缀）。
//
// 反向对照（2026-11 实测，逐条做过）：
//   - 把 `.f-tool__head` 的 `display: grid` 改回 `flex` → ① 点名；
//   - 把 `var(--f-meter-c1)` 改成 `auto` → ① 点名（列宽又变成内容算的）；
//   - 把 `ToolCard.tsx` 的 `STAT_SLOTS` 从两格改成 `[0, 1, 2]` → ③ 点名；
//   - 把 `.f-tool__ms` 那套耗时列加回来 → ⑥ 点名；
//   - 把 `.f-thread__tools` 的 `gap: 0` 改回 `var(--sp-2)` → ⑦ 点名；
//   - 让 `shell.ts` 把「退出 N」push 回读数格 → ⑤ 点名。
//   - 去掉 `.f-tool__verb` 的 `overflow: hidden` → ⑧ 点名；
//   - 把 `--f-verb` 改回裸 `62px`（或把 em 系数调小）→ ⑨ 点名超宽的那条短词；
//   - 把 `external.ts` 的 `verb` 改回 `split.source`（`⇄windows-mcp`）→ ⑩ 点名。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { readFeatureCss } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

const CSS = readFeatureCss()
const CARD = read('frontend/src/features/thread/toolview/ToolCard.tsx')
const TYPES = read('frontend/src/features/thread/toolview/types.ts')
const SHELL = read('frontend/src/features/thread/toolview/presenters/shell.ts')
const SEARCH = read('frontend/src/features/thread/toolview/presenters/search.ts')
const FS = read('frontend/src/features/thread/toolview/presenters/fs.ts')
const PROTOCOL = read('frontend/src/features/thread/toolview/presenters/protocol.ts')
const EXTERNAL = read('frontend/src/features/thread/toolview/presenters/external.ts')
const THREAD = read('frontend/src/features/thread/Thread.tsx')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 剥注释：注释里写着示例声明（本仓踩过多次假绿/假红）。 */
function stripCss(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '')
}
function stripJs(src) {
  // **必须先归一 CRLF**：行注释的正则用 `$` 锚行尾，而源码在本仓里是 CRLF——
  // `.*$` 匹配不到行尾（`.*` 会把末尾的 `\r` 吃进去、锚点失位），整条行注释
  // 一条也剥不掉。本轮实测：这个 bug 让「只存在于注释里的 `text: exit`」被判成
  // 真代码，门禁指着注释报红，而代码本身是对的。
  return src.replace(/\r\n?/g, '\n').replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '')
}

/** 取某个选择器的**第一条**规则体（CSS 里同一选择器可能出现在断点里）。 */
function rule(selector) {
  const css = stripCss(CSS)
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = new RegExp(`(?:^|[},])\\s*${esc}\\s*\\{([^}]*)\\}`, 'm').exec(css)
  assert.ok(m, `feature 树里找不到 ${selector} 的规则`)
  return m[1]
}

t('自检：读到了足量源码（路径写错会让所有断言对着空串通过）', () => {
  assert.ok(CSS.length > 1000, `feature 树只读到 ${CSS.length} 字符`)
  assert.ok(CARD.length > 1000, `ToolCard.tsx 只读到 ${CARD.length} 字符`)
  assert.ok(/grid-template-columns/.test(CSS), 'CSS 里没有任何 grid-template-columns——文件可能读错了')
})

t('① 折叠行是五列栅格，每列长度都引用固定令牌（不许按内容算宽）', () => {
  const head = rule('.f-tool__head')
  assert.match(
    head,
    /display:\s*grid/,
    '折叠行必须 `display: grid`。改回 flex 后每个子项宽度由内容算出，读数起点会随「这一行有几个数字」跳动——那正是「完全不对称」的机制。',
  )
  const cols = /grid-template-columns:\s*([^;]*);/.exec(head)
  assert.ok(cols, '折叠行的 grid-template-columns 必须以分号结束（判据要能取到完整列定义）')
  // 多行书写：换行与缩进都归一成单空格，再按空格切
  const colDefs = cols[1].replace(/\s+/g, ' ').trim().split(' ').filter(Boolean)
  // 五列：箭头 / 动词 / 目标（弹性）/ 读数 / 状态
  // `minmax(0, 1fr)` 里的空格会让按空格切分把它拆成两段，先还原成单 token 再比
  const joined = cols[1].replace(/\s+/g, ' ').trim()
  for (const token of ['var(--f-caret)', 'var(--f-verb)', 'minmax(0, 1fr)', 'var(--f-meter)', 'var(--f-state)']) {
    assert.ok(joined.includes(token), `折叠行的列定义里缺 ${token}（实际：${joined}）`)
  }
  // 恰好五列：把 `minmax(0, 1fr)` 当成一个整体再数
  const columnCount = joined.replace(/minmax\([^)]*\)/g, 'MINMAX').split(' ').filter(Boolean).length
  assert.equal(columnCount, 5, `列定义应为 5 列，实际：${joined}`)
  assert.doesNotMatch(
    joined,
    /(?:^|[\s,(])(?:auto|max-content|min-content|fit-content)\b/m,
    '折叠行的列定义里出现了内容相关的宽度关键字（auto / *-content）：列宽又变成内容算出来的了',
  )
  // 五档令牌必须在 `.f-tool` 上定义（不是 :root——那是工具行的内部排版）
  const tool = rule('.f-tool')
  for (const k of ['--f-caret', '--f-verb', '--f-meter-c1', '--f-meter-c2', '--f-meter', '--f-state']) {
    assert.ok(tool.includes(`${k}:`), `.f-tool 上缺 ${k} 的定义`)
  }
})

t('② 读数区是两个定宽格位（宽度全用令牌钉住）', () => {
  const meter = rule('.f-tool__meter')
  // 每格的宽度写在 `.f-tool__stat:first-child` / `:last-child` 上，两格都必须是固定令牌
  assert.match(meter, /grid-column:\s*4/, '读数区必须钉在第 4 列（目标与状态之间）')
  const first = stripCss(CSS).match(/\.f-tool__stat:first-child\s*\{([^}]*)\}/)
  const last = stripCss(CSS).match(/\.f-tool__stat:last-child\s*\{([^}]*)\}/)
  assert.ok(first, '缺 .f-tool__stat:first-child（第一格的定宽定义）')
  assert.ok(last, '缺 .f-tool__stat:last-child（第二格的定宽定义）')
  assert.match(first[1], /width:\s*var\(--f-meter-c1\)/, '第一格必须用 `--f-meter-c1` 定宽')
  assert.match(last[1], /width:\s*var\(--f-meter-c2\)/, '第二格必须用 `--f-meter-c2` 定宽')
  for (const body of [first[1], last[1]]) {
    assert.match(body, /flex:\s*none/, '读数格必须 `flex: none`：允许伸缩就等于让宽度回到内容算')
    assert.doesNotMatch(body, /(?:^|[\s,(])(?:auto|max-content|min-content|fit-content)\b/m, '读数格里出现了内容相关的宽度关键字')
  }
  // 格位文本不换行 + 等宽数字：数值要一眼能比大小
  const stat = rule('.f-tool__stat')
  assert.match(stat, /white-space:\s*nowrap/)
  assert.match(stat, /tabular-nums/, '读数必须用等宽数字（tabular-nums），否则位数不同的数字无法对齐')
})

/**
 * 读数格必须装得下真实读数（不裁字）——2026-11 操作者截图：`err 2 行` 被裁成 `err 2 亍`。
 *
 * 为什么必须有这条：格宽是硬编码的 px，而“够不够”靠眼睛看不出来——屏幕上那个被裁的
 * 字看起来就像一个别字（实测真机 **129 处读数被裁**）。判据不启浏览器：按字符宽度
 * 累加（CJK 2 格 / 其余 1 格，即字符宽度口径），每格 11px 等宽字体下一格字符
 * 约 6.6px，再与 CSS 里声明的格宽比。
 *
 * 反向对照：把 `--f-meter-c2` 改回 `4.7em`（约 54px）→ 本用例点名 `异常 100 行`。
 */
t('⑥ 两个读数格都装得下最宽真实读数（不裁字）', () => {
  const tool = rule('.f-tool')
  const c1 = /--f-meter-c1:\s*(\d+)px/.exec(tool)
  const c2 = /--f-meter-c2:\s*(\d+)px/.exec(tool)
  assert.ok(c1 && c2, '`--f-meter-c1/c2` 必须是 px 常量（`em` 会随字号变，且无法核算）')
  /**
   * 11px 字体下的**真机实测**字宽系数（用同一套字体量 20 个 `0` 与 10 个「行」）：
   * 半角 6.445px、全角 11.0px。不要凭“11px 字体就该是 11px 半角”估算——
   * 等宽字体的半角是 0.586em，第一版按 6.62/13.2 估算把门禁吹肥了 15%，
   * 结果明明装得下的读数被判窄。系数带 ~4% 安全余量（渲染差异 / 回退字体）。
   */
  const PER_ASCII = 6.7
  const PER_CJK = 11.4
  const widthOf = (text) =>
    [...text].reduce((w, ch) => w + ((ch.codePointAt(0) ?? 0) >= 0x2e80 ? PER_CJK : PER_ASCII), 0)
  /** 每格必须装得下的**最坏读数**（与展示器里的文案逐字对应）。 */
  const WORST = [
    [1, '读 4620–4700 行'],
    [1, '100 处 / 100 文件'],
    [1, '100 项进行中'],
    [1, '无编辑内容'],
    [2, '共 4785 行'],
    [2, '异常 100 行'],
    [2, '收到 100 条'],
    [2, '1000 行正文'],
  ]
  const budgets = { 1: Number(c1[1]), 2: Number(c2[1]) }
  const tooNarrow = WORST.filter(([slot, text]) => widthOf(text) > budgets[slot]).map(
    ([slot, text]) => `第 ${slot} 格「${text}」需 ${Math.ceil(widthOf(text))}px > ${budgets[slot]}px`,
  )
  assert.deepEqual(
    tooNarrow,
    [],
    `读数格太窄，这些读数会被裁字（屏幕上看起来像别字）：\n  ${tooNarrow.join('\n  ')}`,
  )
  // 自检：核算器本身不得失真（全角/半角差异必须能区分出来）
  assert.ok(widthOf('共 4785 行') > widthOf('4785'), '宽度核算器没把全角字符算成两格')
})

t('③ ToolCard 渲染固定两个读数格位（下标即列，缺的补空）', () => {
  const code = stripJs(CARD)
  const m = /const\s+STAT_SLOTS\s*=\s*\[([^\]]*)\]/.exec(code)
  assert.ok(m, 'ToolCard.tsx 里找不到 STAT_SLOTS 定义')
  const slots = m[1].split(',').map((s) => s.trim()).filter(Boolean)
  assert.deepEqual(slots, ['0', '1'], `STAT_SLOTS 必须是两个下标，实际是 ${JSON.stringify(slots)}`)
  // 必须渲染空串占位，不许「有读数才渲染」的条件式
  assert.match(
    code,
    /s\?\.text\s*\?\?\s*''/,
    "槽位必须渲染空串占位（`s?.text ?? ''`）。条件渲染会让空槽不占格，后面的槽位随之左移——那正是「不对称」的机制。",
  )
  assert.doesNotMatch(code, /stats\.length\s*>\s*0/, 'ToolCard 里又出现了「有读数才渲染」的条件：空槽必须占位')
  assert.match(code, /STAT_SLOTS\.map/, 'ToolCard 必须真的遍历 STAT_SLOTS 渲染槽位')
})

t('④ 类型层写清了槽位契约、状态档与行范围字段', () => {
  assert.match(TYPES, /槽位约定/, 'types.ts 的 `Stat` 注释里必须写明槽位契约（「没内容也要 push」）')
  assert.match(TYPES, /export type ToolState/, 'types.ts 缺 `ToolState`（状态胶囊的唯一来源）')
  assert.match(TYPES, /targetRange\?/, 'types.ts 缺 `targetRange`（行范围后缀只能由展示器给）')
  assert.match(TYPES, /info\?/, 'types.ts 缺 `info`（命令说明占折叠行第 3 列）')
  assert.match(TYPES, /elapsedMs\?/, 'types.ts 缺 `elapsedMs`（耗时只来自 live 的 block 事件；历史行没有这一列）')
  // 旧的 `summary` / `targetTitle` 开关已随「单行 + 省略号」版式删除，留着会让后来者以为还有两种对齐
  assert.doesNotMatch(TYPES, /summary\?:/, 'types.ts 里 `summary` 字段应已删除（单行化之后不再需要两行限高）')
  assert.doesNotMatch(TYPES, /targetTitle\?:/, 'types.ts 里 `targetTitle` 字段应已删除（目标一律左对齐）')
})

t('⑤ 成败不进读数格（它只属于状态胶囊，否则两处会自相矛盾）', () => {
  /*
   * 反例形态：读数格里出现「失败」/「退出 N」/「已连接」这类成败读数。
   *
   * 判据不用正则、也不用一整句 `push({...})` 字面量——源码里全角标点与模板串很多，
   * 转义一处漏一处就会**静默失联**（本轮实测：`push({ text: exit` 这条字面量在
   * 剥掉注释后仍然不匹配，因为两者之间夹了一段注释被剥掉后留下的空白）。
   * 改成判「有没有一句以成败开头的 `text:`」：失败时能直接看到它在找什么。
   */
  const shellCode = stripJs(SHELL)
  // 「成败」不能在读数格里再写一遍：退出码只归状态胶囊（`state`）与左侧语义条（`sev`）。
  // 判据：`stats` 那一行里出现「退出」就算回归——包括 `stats.push({ text: …退出 })`
  // 与 `stats: [{ text: …退出 }]` 两种写法。用 `/\r?\n/` 断开逐行判，不依赖行尾锚点。
  const statsLines = shellCode.split(/\r?\n/).filter((line) => /\bstats\b/.test(line) && line.includes('退出'))
  assert.deepEqual(
    statsLines,
    [],
    `shell.ts 把成败（退出码）写回读数格了：它必须只在状态胶囊（\`state\`）里出现一次。命中行：\n  ${statsLines.join('\n  ')}`,
  )

  const protocolCode = stripJs(PROTOCOL)
  assert.doesNotMatch(protocolCode, /text:[^\n]*'已连接'/, 'protocol.ts 把「已连接」写回读数格了：成败归状态胶囊')
  for (const [name, src] of [
    ['external.ts', stripJs(EXTERNAL)],
    ['fs.ts', stripJs(FS)],
  ]) {
    assert.doesNotMatch(src, /text:[^\n]*'失败'/, `${name} 把「失败」写回读数格了：成败归状态胶囊`)
  }
  // 展示器必须给左侧语义条档位，组件必须用 `resolveState` 统一算状态胶囊
  assert.match(shellCode, /sev:/, 'shell.ts 必须给左侧语义条档位（非零退出码要亮起来）')
  assert.match(stripJs(CARD), /resolveState/, 'ToolCard 必须用 `resolveState` 统一算状态胶囊')
})

t('⑥ 折叠态不显示耗时（任何位置都没有）', () => {
  // CSS 侧：不允许存在耗时列
  assert.doesNotMatch(stripCss(CSS), /\.f-tool__ms\b/, '`.f-tool__ms` 又回来了：折叠行不应有耗时列/格')
  // 组件侧：不许渲染 `elapsedMs`
  const code = stripJs(CARD)
  assert.doesNotMatch(code, /elapsedMs/, 'ToolCard 不接收也不渲染耗时（它只留在结论卡与诊断里）')
  // 展示器可以填 `elapsedMs`（数据源保留），但不得把它塞进读数格
  for (const [name, src] of [
    ['fs.ts', stripJs(FS)],
  ]) {
    assert.doesNotMatch(
      src,
      /stats[^\n]*msStat|msStat\([^)]*\)[^\n]*stats/,
      `${name} 把耗时塞回读数格了：时间不是规模，折叠行不显示它`,
    )
  }
})

/* ------------------------------------------------------------------ *
 * ⑧⑨⑩ 定宽短词列：2026-11 操作者截图（`windows-mcp` 压在目标名上）
 *
 * 成因：第 2 列是**定宽**的（当时 `--f-verb: 62px`），而 MCP 展示器把 **server 名**
 * 当动词（`⇄windows-mcp`，真机实测墨迹 89px）。grid 项的默认 `overflow: visible`
 * 让它直接画进下一列——不报错、不影响任何功能用例，屏幕上就是两个词叠在一起
 * （真机读数：目标列 x=373，动词墨迹右缘 x=390，30 行里 28 行重叠）。
 * 短名字（`github` / `web`）时不显眼，新加一个长名字的 server 就露出来。
 *
 * 三条判据分别堵三个口：格子会裁剪、列宽装得下词表、开式标识符不进这一列。
 * ------------------------------------------------------------------ */

/** 动词词表：`verb:` 行的字面量 + `const verb = …` 三元块 + `VERB_OF` 映射表。 */
function verbVocabulary(src) {
  const code = stripJs(src)
  const out = []
  // ① `verb: '读取'` / `verb: X ?? '调用'` —— 只看当行，不跟续行（续行是别人的字段）
  for (const line of code.split('\n')) {
    if (!/\bverb:/.test(line)) continue
    for (const m of line.matchAll(/'([^']*)'/g)) out.push(m[1])
  }
  // ② `const verb = … ? '后台' : …` —— 短词住在三元里，`verb:` 正则取不到。
  // 只取 `?` / `:` 后面的字面量：分支条件里的 `toolName === 'run_background'` 是
  // 工具名，不是动词（第一版把它当动词，四条工具名被当成“超长短词”报红）。
  const block = /const verb =\s*([\s\S]*?)\n\s*\n/.exec(code)
  if (block) for (const m of block[1].matchAll(/[?:]\s*'([^']*)'/g)) out.push(m[1])
  // ③ `VERB_OF` 映射表的取值
  const map = /VERB_OF[^=]*=\s*\{([\s\S]*?)\}/.exec(code)
  if (map) for (const m of map[1].matchAll(/:\s*'([^']*)'/g)) out.push(m[1])
  return out
}

/** 短词的宽度预算（em）：全角字 = 1em，半角 ≈ 0.72em（真机实测 `MCP` 24.5px @ 11.5px）。 */
const verbEm = (s) => [...s].reduce((w, ch) => w + ((ch.codePointAt(0) ?? 0) >= 0x2e80 ? 1 : 0.72), 0)

const PRESENTERS = {
  'fs.ts': FS,
  'shell.ts': SHELL,
  'search.ts': SEARCH,
  'protocol.ts': PROTOCOL,
  'external.ts': EXTERNAL,
}

t('⑧ 短词格会裁剪：溢出不可能画到目标列上（定宽 + 开式内容 = 重叠）', () => {
  const cell = rule('.f-tool__verb')
  assert.match(
    cell,
    /overflow:\s*hidden/,
    '`.f-tool__verb` 必须有 `overflow: hidden`：本列是定宽的，grid 项默认 `visible` 会把超长内容画到下一列（2026-11 `windows-mcp` 压在目标名上就是这么来的）。',
  )
  const text = rule('.f-tool__verb-text')
  assert.match(text, /overflow:\s*hidden/, '短词文本子必须自己裁剪（省略号要能生效）')
  assert.match(text, /text-overflow:\s*ellipsis/, '截断必须有省略号：半个字比不显示更像别字')
  assert.match(
    text,
    /min-width:\s*0/,
    '文本子必须 `min-width: 0`：flex 项的自动最小尺寸是 `min-content`（nowrap 文本 = 整串宽），不给它就不肯缩、也就没有省略号',
  )
  assert.match(stripJs(CARD), /f-tool__verb-text/, 'ToolCard 必须把短词包进 `.f-tool__verb-text`（否则裁剪层接不上）')
})

t('⑨ 短词列装得下词表里最长的词（列宽与词表对账）', () => {
  const tool = rule('.f-tool')
  const m = /--f-verb:\s*calc\(\s*([\d.]+)em\s*\+\s*([\d.]+)px\s*\)/.exec(tool)
  assert.ok(
    m,
    '`--f-verb` 必须是 `calc(<n>em + <m>px)`：em 跟着字号走（密度档改 11 / 11.5 / 12.5px），写成裸 px 会在宽松档裁掉末字',
  )
  const emBudget = Number(m[1])
  const pxBudget = Number(m[2])
  assert.ok(pxBudget >= 16, `图标（11px）+ 间隙（5px）至少要 16px，实际 ${pxBudget}px`)
  const verbs = Object.values(PRESENTERS).flatMap(verbVocabulary)
  assert.ok(verbs.length >= 12, `只取到 ${verbs.length} 个短词，判据可能失联（展示器改名 / 搬家要同步这里）`)
  // 哨兵：解析器真的读到了**全角**短词。只取到 ASCII 时（例如正则退化成只认单词边界），
  // 下面的宽度对账会全部通过而实际一个中文词都没量到——那正是假绿形态。
  // 判据不写死某个词（词表会随工具增删而变），改为量「最长那条至少 4em」：
  // 4em ≈ 5.5 个全角字，纯 ASCII 的短词（`调用` 之外的最长的也是 3 个字符）到不了这个量级。
  const longest = [...new Set(verbs)].sort((a, b) => verbEm(b) - verbEm(a))[0] ?? ''
  assert.ok(
    verbEm(longest) >= 4,
    `取到的最长短词是「${longest}」（${verbEm(longest).toFixed(2)}em），像是没读到全角词——词表解析失效`,
  )
  const tooLong = [...new Set(verbs)]
    .filter((v) => verbEm(v) > emBudget + 1e-6)
    .map((v) => `「${v}」（${verbEm(v).toFixed(2)}em > ${emBudget}em）`)
  assert.deepEqual(
    tooLong,
    [],
    `这些短词超出了定宽列（会被省略号裁掉，或在不裁剪时盖住目标列）：\n  ${tooLong.join('\n  ')}`,
  )
})

t('⑩ 开式标识符不进短词列（server / plugin 名住弹性目标列）', () => {
  const ext = stripJs(EXTERNAL)
  // 动词只能取族名；server 名（`split.source`）一旦回到 `verb` 就又变成“内容算宽”
  const verbLines = ext.split('\n').filter((l) => /\bverb:/.test(l))
  const leaked = verbLines.filter((l) => /split\.(?:source|tool)/.test(l))
  assert.deepEqual(
    leaked,
    [],
    `external.ts 把 server / tool 名放回短词列了（定宽列装不下开式标识符）：\n  ${leaked.join('\n  ')}`,
  )
  assert.match(ext, /verb:\s*(?:familyOf\(name\)|FAMILY)/, '外部工具的动词必须取**族名**（MCP / 插件），不是 server 名')
  assert.match(
    ext,
    /detail:\s*split\s*\?\s*`\$\{split\.source\}\/`/,
    'server / plugin 名必须住目标列前缀（`detail: `${split.source}/``），与 fs 的「目录 + 文件名」同构',
  )
  // 族名必须在场（改前缀集合时要同步改这里，否则新一族会退化成「调用」）
  for (const fam of ['MCP', '插件']) assert.ok(ext.includes(`'${fam}'`), `external.ts 里缺族名「${fam}」`)
})

t('⑪ 折叠行的增/删读数分占两格、各自上色（`+3` 绿 / `−3` 红）', () => {
  /**
   * 2026-11-18 操作者要求：折叠态直接看到「+3 绿 / −3 红」。
   *
   * 旧形态把两个数字写进**同一个** `<span>`（`+3 −3`），颜色只能取父级，屏幕上是两个
   * 一样亮的数字——而读数区的基调色是 `--text-faint`（最淡的一档）。拆成两格后两个数字
   * 各带 `f-tool__add` / `f-tool__del`，与展开体的红绿对得上。
   *
   * 判据（同时满足才算过）：
   *   ① `fs.ts` 产出的两个槽 `tone` 分别是 `add` / `del`，文案分别是 `+N` / `−M`；
   *   ② `ToolCard` 真的把 `tone` 拼成类名（否则槽位有了、颜色没上）；
   *   ③ `features.css` 里这两个类名真的把色相换成了绿/红 —— 而且是 **`--diff-*-text`**
   *      而不是 `--ok` / `--err`：后者在深色底上只有 1.5:1（对比度门禁 ⑦ 的实测值）。
   *
   * 反向对照（实测）：把 `fs.ts` 改回 `{ text: `+${add} −${del}` }` → ① 点名；
   * 把 `.f-tool__add` 改回 `color: var(--ok)` → ③ 点名。
   */
  const fs = stripJs(FS)
  assert.match(
    fs,
    /tone:\s*'add'/,
    '`edit_file` 的增行槽必须给 `tone: \'add\'`（否则折叠行上 `+N` 没有颜色通道）',
  )
  assert.match(fs, /tone:\s*'del'/, '`edit_file` 的删行槽必须给 `tone: \'del\'')
  assert.match(
    fs,
    /text:\s*`\+\$\{add\}`/,
    '增行槽的文案必须是 `+N`，而且**单独一格**——把加减写回同一个 span 就等于取消这个改动',
  )
  assert.match(fs, /text:\s*`−\$\{del\}`/, '删行槽的文案必须是 `−M`，单独一格')
  assert.doesNotMatch(
    fs,
    /text:\s*`\+\$\{add\}\s+−\$\{del\}`/,
    '增删又被合回同一格了（`+N −M`）：同一格里的两段文字取不到两种颜色',
  )
  // ② 组件把 tone 拼成类名
  assert.match(
    stripJs(CARD),
    /s\?\.tone\s*\?\s*`\s*f-tool__\$\{s\.tone\}`/,
    'ToolCard 必须把 `stat.tone` 拼进类名（`f-tool__add` / `f-tool__del`）',
  )
  // ③ 两个类名真的上色，而且用的是行文墨而不是原色
  for (const [cls, token] of [
    ['.f-tool__add', '--diff-add-text'],
    ['.f-tool__del', '--diff-del-text'],
  ]) {
    const body = rule(cls)
    assert.match(body, /color:\s*var\(--(?:diff-(?:add|del)-text)\)/, `${cls} 必须用 diff 行文墨色（${token}）`)
    assert.match(body, new RegExp(`color:\\s*var\\(${token}\\)`), `${cls} 的颜色必须是 ${token}`)
  }
})

t('⑦ 工具行归成密集列表：行间距为 0，相邻行之间有 1px 分隔线', () => {
  const stack = rule('.f-thread__tools')
  assert.match(stack, /gap:\s*0/,'`.f-thread__tools` 的 `gap` 必须是 0——空隙会把一列记录拆成十几张碎片')
  assert.match(
    stack,
    /border:\s*1px solid|border-bottom:\s*1px solid/,
    '`.f-thread__tools` 必须有边框（列表的收口 / 包围）',
  )
  // 分隔线：行与行之间必须有 1px 线。2026-12 重做后写成 `+ .f-tool` 邻接选择器
  // （首行不画线、组内嵌套行也画），判据跟着改成「存在一条给相邻工具行加边线的规则」。
  const divider = stripCss(CSS).match(
    /\.f-thread__tools\s*>\s*\.f-tool[^{]*\{([^}]*)\}/,
  )
  assert.ok(divider, '缺 `.f-thread__tools > .f-tool …` 规则：行与行之间的分隔线没有实现')
  assert.match(divider[1], /border-top:\s*1px solid/, '行与行之间必须有 1px 分隔线')
  // 渲染侧必须真的把连续工具行收进这个容器（判据不能只证明样式写对了）
  assert.match(stripJs(THREAD), /f-thread__tools/, 'Thread.tsx 必须把连续工具行收进 `.f-thread__tools`')
  assert.match(stripJs(THREAD), /groupToolRows/, 'Thread.tsx 必须按「连续工具行」分组（否则每条都是一个独立容器，分隔线会首尾相接成双线）')
})

/*
 * ⑫⑬ 只读折叠组（2026-12-05）：连续的低风险只读调用折成一行摘要 + 点开逐条。
 *
 * 两个必须守住的口子：
 * ① **复用**五列栅格那一条（`ToolHead`）。自己拼一份 `.f-tool__head` 会让组头与
 *    普通工具行的读数竖线对不齐——而这类偏差没有任何功能用例会红；
 * ② 可折集合里**不得混入有副作用的工具**。折叠一条写/命令，等于把「它做了什么」
 *    藏进一次点击；同理「有失败不折」这条判据必须真的存在（它是用户唯一能看见
 *    「哪个文件读失败了」的途径）。
 *
 * 反向对照（真跑过）：给 `toolGroup.ts` 的 `READ_ONLY_VIEWS` 加上 `'write_file'`
 * → ⑬ 红；把 `ReadOnlyRun.tsx` 的 `<ToolHead` 换成自己拼的 `.f-tool__head` → ⑫ 红。
 * ⑬ 的第三条（失败不折）把 `if (s.failed > 0) return 'expanded'` 删掉即红。
 */
const READ_ONLY_RUN = read('frontend/src/features/thread/ReadOnlyRun.tsx')
const TOOL_GROUP = read('frontend/src/features/thread/toolGroup.ts')

t('⑫ 只读折叠组复用工具行外壳（不另造第二份五列栅格）', () => {
  assert.match(
    READ_ONLY_RUN,
    /import\s*\{[^}]*\bToolHead\b[^}]*\}\s*from\s*'@\/features\/thread\/toolview\/ToolCard'/,
    '折叠组必须从 ToolCard 引 `ToolHead`：五列栅格只能有一份实现',
  )
  const code = stripJs(READ_ONLY_RUN)
  assert.match(code, /<ToolHead/, '折叠组必须真的用 `ToolHead` 渲染折叠行')
  assert.doesNotMatch(
    code,
    /f-tool__head/,
    '折叠组自己拼了 `.f-tool__head`：那是第二份五列栅格，组头与工具行的列会对不齐',
  )
  assert.doesNotMatch(
    READ_ONLY_RUN,
    /grid-template/,
    '折叠组自己写栅格：列宽只能住在 feature 树里 `.f-tool__head`（手机端回落也在那里）',
  )
})

t('⑬ 可折集合只含只读展示器；「有失败不折叠」的判据在', () => {
  const code = stripJs(TOOL_GROUP)
  const m = /READ_ONLY_VIEWS\s*=\s*\[([^\]]*)\]/.exec(code)
  assert.ok(m, 'toolGroup.ts 里找不到 `READ_ONLY_VIEWS`')
  const views = [...m[1].matchAll(/'([^']+)'/g)].map((x) => x[1]).sort()
  assert.deepEqual(
    views,
    ['list_dir', 'read_file', 'search_code'],
    '可折集合变了。新增项前先问「这次调用会不会改到工作区」——会改的不许折（折起来等于把它做了什么藏进一次点击）',
  )
  assert.match(
    code,
    /if\s*\(\s*s\.failed\s*>\s*0\s*\)\s*return\s*'expanded'/,
    '「有失败不折叠」这条判据没了：失败行会被折进摘要，用户再也看不到哪个文件读失败了',
  )
})

await runCases(cases)
