// 设置页「模式 / 子代理」三层导航与列表行的护栏（纯逻辑 + 静态读源，不启浏览器）。
//   node frontend/src/settingsSplit.test.mjs
//
// 形态（2026-10-10 二次重做，按用户确认的三层导航）：
//   主界面 → 设置页（列表视图）→ 编辑页（**全屏**、左上角返回）
// 设置页里是**一个扁平列表**，每行右边「编辑 / 删除」两个按钮（与「模型」分区同形）。
//
// 这类改动不会报错，只会以四种方式静默退化：
//   ① 某个分区悄悄换回自己拼的列表 / 编辑页 DOM —— 两页再次分叉（本项目的既成漂移形态）；
//   ② 筛选框渲染了但没接线（输入没反应）或筛后不提「一条都没匹配」；
//   ③ 编辑页没有退出口 / 返回不生效 —— 全屏页进去出不来；
//   ④ 列表行把「删除」也做成整行可点 —— 「点行」与「点删除」语义打架，误点的后果不对称。
// 因此分两层断言：**共享件属性**扫唯一实现，**接线**扫两个分区。
//
// 反向对照（已实测会红，改坏后还原字节一致）：
//   - 把过滤逻辑改成算了 q 却不作用于 items；
//   - 把 `<ScopeSwitch` 从编辑页挪进列表视图；
//   - 列表行删掉「编辑」按钮（只剩删除）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const read = (rel) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8')
const SPLIT = read('./settingsSplit.jsx')
const MODES = read('./settingsModes.jsx')
const AGENTS = read('./settingsAgents.jsx')
const CSS = read('./styles.css')

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- ① 共享骨架：唯一实现 + 两个分区都接线 ----------------

t('共享骨架导出全部原语，且两个分区都导入并使用它', () => {
  const prims = [
    'SectionShell', 'ListToolbar', 'ListRow', 'ListGroup',
    'EditorTopBar', 'EditorBlock', 'EditorActions',
  ]
  for (const fn of prims) {
    assert.match(SPLIT, new RegExp(`export function ${fn}\\(`), `settingsSplit.jsx 必须导出 ${fn}`)
  }
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(
      src,
      /import \{\s*SectionShell, ListToolbar, ListRow, ListGroup,\s*EditorTopBar, EditorBlock, EditorActions,\s*\} from '\.\/settingsSplit\.jsx'/,
      `${why}必须导入整套共享骨架（各拼一份必然漂移）`,
    )
    for (const comp of prims) {
      // 边界匹配：`<SectionShellX` 这种改名/占位不得算「已渲染」。
      assert.match(
        src, new RegExp(`<${comp}(?![A-Za-z0-9_])`),
        `${why}必须真的渲染 ${comp}（只导入不渲染 = 骨架又退回自拼）`,
      )
    }
    // 「搬走的那份不得复活」：旧的两栏骨架 / 旧清单条目不得再出现。
    assert.doesNotMatch(src, /<SplitLayout\b/, `${why}不得再用旧的两栏骨架 SplitLayout`)
    assert.doesNotMatch(src, /className="modes-layout"/, `${why}不得再自拼两栏容器`)
    assert.doesNotMatch(src, /className="modes-sidebar"/, `${why}不得再自拼侧栏`)
    assert.doesNotMatch(src, /<ListItem\b/, `${why}不得再用旧的整行可点 ListItem（已改 ListRow）`)
  }
})

t('共享骨架自身不重复实现分区特有能力（它只提供结构）', () => {
  // **只看代码，不看注释**：头部注释本来就要点名这两个分区。
  const code = SPLIT.split('\n').map((l) => l.replace(/\/\/.*$/, '')).join('\n')
  for (const word of ['子代理', '模式名', '工具白名单', 'instructions', 'prompt']) {
    assert.doesNotMatch(code, new RegExp(word), `共享骨架不得含分区专有词「${word}」（注释外）`)
  }
})

// ---------------- ② 列表行：编辑 / 删除两个按钮，行不是按钮 ----------------

t('ListRow 右侧是动作槽，行本身不是按钮（避免「点行」与「点删除」语义打架）', () => {
  // 骨架里 ListRow 根元素必须是 div（不是 button）——两个真实动作并存时，
  // 整行按钮会让误点删除与误点编辑不可区分。
  assert.match(SPLIT, /export function ListRow\(/, 'ListRow 必须存在')
  assert.match(SPLIT, /className=\{`modes-row /, 'ListRow 根元素用 .modes-row')
  assert.match(SPLIT, /className="modes-row-actions"/, '动作槽必须存在')
  // 骨架自身不写死「编辑 / 删除」文案（那是调用方的事，两个分区的确认语义不同）。
  assert.doesNotMatch(SPLIT, />编辑</, '骨架不得写死「编辑」按钮（由调用方给）')
})

t('两个分区的行都给出「编辑 / 删除」，且内置条目两个按钮都禁用', () => {
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, />编辑</, `${why}的行必须有「编辑」按钮`)
    assert.match(src, />删除</, `${why}的行必须有「删除」按钮`)
    // 内置（无文件载体）禁用：后端 PUT/DELETE 同样 400，给能点但报错的按钮更差。
    assert.match(
      src, /disabled=\{locked\}/,
      `${why}内置条目的动作按钮必须按 locked 禁用`,
    )
    assert.match(src, /const locked = /, `${why}必须有 locked 判据（内置 + 无文件）`)
  }
})

t('列表行的删除是行内二次确认（记住是哪一行），不是立即删', () => {
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /setConfirmRow\(/, `${why}必须先进入「待确认」而不是直接删`)
    assert.match(src, /confirmRow === /, `${why}确认框必须只对被点的那一行出现`)
    assert.match(src, /className="modes-row-confirm"/, `${why}确认块必须有独立类名`)
  }
})

// ---------------- ③ 三层导航：编辑页全屏 + 左上角返回 ----------------

t('编辑页顶栏给出「返回」与面包屑（主界面 › 设置 › 名字）', () => {
  assert.match(SPLIT, /export function EditorTopBar\(/, 'EditorTopBar 必须存在')
  assert.match(SPLIT, /className="modes-back"/, '返回按钮必须有类名（形态守卫依赖它）')
  assert.match(SPLIT, /onClick=\{onBack\}/, '返回必须接上回调')
  assert.match(SPLIT, /className="modes-crumbs"/, '面包屑必须存在')
  for (const seg of ['主界面', '设置']) {
    assert.match(SPLIT, new RegExp(`>${seg}<`), `面包屑必须含「${seg}」（三层导航的可读性）`)
  }
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /<EditorTopBar(?![A-Za-z0-9_])/, `${why}必须渲染 EditorTopBar`)
    assert.match(src, /onBack=\{backToList\}/, `${why}返回必须切回列表视图`)
  }
})

t('分区内有列表 / 编辑页两个视图态，且都经 SectionShell 收口', () => {
  assert.match(SPLIT, /export function SectionShell\(/, 'SectionShell 必须存在')
  assert.match(SPLIT, /view === 'editor'/, 'SectionShell 必须按 view 二选一')
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /const \[view, setView\] = useState\('list'\)/, `${why}必须有视图状态（默认列表）`)
    assert.match(src, /setView\('editor'\)/, `${why}点编辑必须切到编辑页`)
    assert.match(
      src, /const backToList = \(\) => \{[\s\S]{0,200}?setView\('list'\)/,
      `${why}返回必须切回列表视图`,
    )
    assert.match(src, /view=\{view\}/, `${why}必须把视图态传给 SectionShell`)
  }
})

// ---------------- ④ 筛选：纯前端、真的作用到清单、空结果有出口 ----------------

t('两个分区的筛选都是纯前端 useMemo，且真的作用在清单上', () => {
  for (const [src, why, groupsVar] of [[MODES, '模式分区', 'modeGroups'], [AGENTS, '子代理分区', 'agentGroups']]) {
    assert.match(src, /const \[filter, setFilter\] = useState\(''\)/, `${why}必须有筛选状态`)
    assert.match(
      src, new RegExp(`if \\(!q\\) return ${groupsVar}`),
      `${why}筛选为空时必须原样返回完整清单`,
    )
    // 真判据：筛选后必须**逐条过滤**（`items: ....filter(...)`），而不是只把分组原样返回。
    assert.match(
      src,
      new RegExp(`if \\(!q\\) return ${groupsVar}[\\s\\S]{0,400}?items:\\s*g\\.items\\.filter\\(`),
      `${why}筛选必须真的过滤条目（算了 q 却不作用于 items 等于筛选没接线）`,
    )
    assert.match(src, /\.toLowerCase\(\)\.includes\(q\)/, `${why}筛选判据必须忽略大小写地匹配`)
    assert.match(src, /visibleGroups\.length === 0/, `${why}必须单独处理「筛完一条都没有」`)
    assert.match(src, /setFilter\(''\)/, `${why}「一条都没匹配」必须给出清除筛选的出口`)
  }
})

t('筛选框在 ListToolbar 里受控，且两个分区都将它接到 setFilter', () => {
  assert.match(SPLIT, /value=\{filter\}/, '筛选框必须是受控输入（value 由调用方给）')
  assert.match(SPLIT, /onChange=\{\(e\) => onFilter\(e\.target\.value\)\}/, 'onChange 必须回传输入值')
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /onFilter=\{setFilter\}/, `${why}必须把筛选回调接上（不接 = 输入没反应）`)
    assert.match(src, /filter=\{filter\}/, `${why}必须把当前筛选值传回（回显）`)
  }
})

// ---------------- ⑤ 作用域切换：在编辑页，紧邻保存 / 删除 ----------------

t('作用域切换渲染在编辑页（editor）里，不在列表视图', () => {
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    const idx = src.indexOf('<SectionShell')
    assert.ok(idx > 0, `${why}必须用 SectionShell`)
    const tail = src.slice(idx)
    const listStart = tail.indexOf('list={')
    const editorStart = tail.indexOf('editor={')
    assert.ok(listStart >= 0 && editorStart > listStart, `${why}必须分别给 list 与 editor 两个槽`)
    const listSeg = tail.slice(listStart, editorStart)
    const editorSeg = tail.slice(editorStart)
    assert.doesNotMatch(listSeg, /<ScopeSwitch/, `${why}：作用域切换不得留在列表视图（它决定保存/删除写哪层）`)
    assert.match(editorSeg, /<ScopeSwitch/, `${why}：作用域切换必须在编辑页里`)
  }
})

// ---------------- ⑥ 视觉：列表行与编辑页卡片都有样式 ----------------

t('styles.css：列表行样式齐备（两行 + 动作槽 + 收缩），否则又退回挤成一团', () => {
  const row = /\.modes-row \{([^}]*)\}/.exec(CSS)
  assert.ok(row, '列表行 .modes-row 样式必须存在')
  assert.match(row[1], /display:\s*flex/, '行是横向排布（左信息 + 右动作）')
  assert.match(row[1], /align-items:\s*center/, '行内垂直居中')
  const main = /\.modes-row-main \{([^}]*)\}/.exec(CSS)
  assert.ok(main, '行主信息容器样式必须存在')
  assert.match(main[1], /min-width:\s*0/, '主信息必须可收缩（否则长名字顶开动作按钮）')
  const title = /\.modes-row-title \{([^}]*)\}/.exec(CSS)
  assert.ok(title, '行标题样式必须存在')
  assert.match(title[1], /text-overflow:\s*ellipsis/)
  const sub = /\.modes-row-sub \{([^}]*)\}/.exec(CSS)
  assert.ok(sub, '行副标题样式必须存在')
  assert.match(sub[1], /text-overflow:\s*ellipsis/)
  const act = /\.modes-row-actions \{([^}]*)\}/.exec(CSS)
  assert.ok(act, '动作槽样式必须存在')
  assert.match(act[1], /flex:\s*none/, '动作槽不得被压缩（否则按钮被挤没）')
})

t('styles.css：编辑页顶栏与动作条样式齐备（返回按钮可辨识、动作条有分隔）', () => {
  const bar = /\.modes-editorbar \{([^}]*)\}/.exec(CSS)
  assert.ok(bar, '编辑页顶栏样式必须存在')
  assert.match(bar[1], /flex-wrap:\s*wrap/, '顶栏在所有宽度必须可换行（窄屏守卫）')
  const back = /\.modes-back \{([^}]*)\}/.exec(CSS)
  assert.ok(back, '返回按钮样式必须存在')
  assert.match(back[1], /border:/, '返回按钮要有可见边框（它是全屏页的唯一退出口）')
  const actions = /\.modes-actions \{([^}]*)\}/.exec(CSS)
  assert.ok(actions, '动作条样式必须存在')
  assert.match(actions[1], /flex-wrap:\s*wrap/, '动作条必须在所有宽度可换行')
  assert.match(actions[1], /border-top:/, '动作条要与正文有可见分隔')
})

t('styles.css：编辑页主体两栏可折行，卡片有独立样式', () => {
  const cols = /\.modes-editorcols \{([^}]*)\}/.exec(CSS)
  assert.ok(cols, '编辑页两栏样式必须存在')
  assert.match(cols[1], /flex-wrap:\s*wrap/, '窄屏必须折成上下排布')
  const aside = /\.modes-editoraside \{([^}]*)\}/.exec(CSS)
  assert.ok(aside, '只读侧栏样式必须存在')
  assert.ok(/\.modes-card \{/.test(CSS), '编辑器卡片容器样式必须存在')
  assert.ok(/\.modes-card-title \{/.test(CSS), '卡片标题必须有自己的样式')
})

t('styles.css：筛选框可收缩（不写死宽度）', () => {
  const box = /\.modes-filter \{([^}]*)\}/.exec(CSS)
  assert.ok(box, '筛选框样式必须存在')
  assert.match(box[1], /min-width:\s*0/, '筛选框必须允许收缩')
  assert.match(box[1], /flex:\s*1 1 auto/, '筛选框必须可伸缩（与新建按钮同行）')
})

t('styles.css：旧的「左选右改」两栏类不得复活（留死规则会让接手者以为它还在）', () => {
  for (const dead of ['.modes-layout', '.modes-sidebar {', '.modes-editor {', '.modes-list-item']) {
    assert.ok(!CSS.includes(dead), `styles.css 不得再有 ${dead}（旧两栏形态已删除）`)
  }
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`FAIL  ${name}\n      ${e.message}`)
  }
}
console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
process.exit(failed ? 1 : 0)
