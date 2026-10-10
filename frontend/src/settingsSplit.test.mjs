// 设置页「子代理 / 模式」分区重设计的护栏（纯逻辑 + 静态读源，不启浏览器）。
//   node frontend/src/settingsSplit.test.mjs
//
// 本次重设计把两栏骨架、清单条目、编辑器卡片抽成 `settingsSplit.jsx`，并把
// **作用域切换从 220px 侧栏移到编辑器顶部**、给清单加**纯前端筛选**。这类改动不会报错，
// 只会以三种方式静默退化：
//   ① 某个分区悄悄换回自己拼的两栏/条目 DOM —— 两页再次分叉（本项目的既成漂移形态）；
//   ② 筛选框渲染了但没接线（输入没反应）或筛选后不提「一条都没匹配」（用户以为清单空了）；
//   ③ 作用域切换又回到侧栏，与它真正影响的保存/删除隔着一条列表。
// 因此本文件分两层断言：**共享件属性**扫唯一实现，**接线**扫两个分区。
//
// 反向对照（已实测会红，改坏后还原字节一致）：
//   - 把 `settingsModes.jsx` 的 `<SplitLayout` 换成自拼的 `<div className="modes-layout">`；
//   - 删掉 `visibleGroups` 的 filter 作用（直接返回 `modeGroups`）；
//   - 把 `<ScopeSwitch` 从 editor 分支挪回 list 分支。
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
  for (const fn of ['SplitLayout', 'ListToolbar', 'ListItem', 'ListGroup', 'EditorBlock', 'EditorHead']) {
    assert.match(SPLIT, new RegExp(`export function ${fn}\\(`), `settingsSplit.jsx 必须导出 ${fn}`)
  }
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(
      src,
      /import \{ SplitLayout, ListToolbar, ListItem, ListGroup, EditorBlock, EditorHead \} from '\.\/settingsSplit\.jsx'/,
      `${why}必须导入整套共享骨架（各拼一份必然漂移）`,
    )
    for (const comp of ['SplitLayout', 'ListToolbar', 'ListGroup', 'EditorBlock', 'EditorHead']) {
      // 边界匹配：`<SplitLayoutX` 这种改名/占位不得算「已渲染」（同 catalogTab 的假绿坑）。
      assert.match(
        src, new RegExp(`<${comp}(?![A-Za-z0-9_])`),
        `${why}必须真的渲染 ${comp}（只导入不渲染 = 骨架又退回自拼）`,
      )
    }
    // 「搬走的那份不得复活」：两栏/条目的旧自拼 DOM 不得再出现。
    assert.doesNotMatch(
      src, /<div className="modes-layout">/,
      `${why}不得再自拼两栏容器（已由 SplitLayout 取代）`,
    )
    assert.doesNotMatch(
      src, /className=\{`modes-list-item/,
      `${why}不得再自拼清单条目（已由 ListItem 取代）`,
    )
  }
})

t('共享骨架自身不重复实现分区特有能力（它只提供结构）', () => {
  // 骨架里不得出现任何「类型 / 模式」专有词——一旦出现，就说明有人把某一侧的逻辑塞进来了，
  // 而另一侧会拿到一段与它无关的文案。
  // **只看代码，不看注释**：头部注释本来就要点名这两个分区（否则读者不知道它服务于谁）。
  const code = SPLIT
    .split('\n')
    .map((l) => l.replace(/\/\/.*$/, ''))
    .join('\n')
  for (const word of ['子代理', '模式名', '工具白名单', 'instructions', 'prompt']) {
    assert.doesNotMatch(code, new RegExp(word), `共享骨架不得含分区专有词「${word}」（注释外）`)
  }
})

// ---------------- ② 筛选：纯前端、真的作用到清单、空结果有出口 ----------------

t('两个分区的筛选都是纯前端 useMemo，且真的作用在清单上', () => {
  for (const [src, why, groupsVar] of [[MODES, '模式分区', 'modeGroups'], [AGENTS, '子代理分区', 'agentGroups']]) {
    assert.match(src, /const \[filter, setFilter\] = useState\(''\)/, `${why}必须有筛选状态`)
    // 未筛选时返回完整分组（filter 为空不得把清单清空）
    assert.match(
      src, new RegExp(`if \\(!q\\) return ${groupsVar}`),
      `${why}筛选为空时必须原样返回完整清单`,
    )
    // 真判据：筛选后必须**逐条过滤**（`items: ....filter(...)`），而不是只把分组原样返回。
    // 只断言「有 filter.trim()」会放过「算了个 q 却没用它」这种实测出现过的假绿。
    assert.match(
      src,
      new RegExp(
        `if \\(!q\\) return ${groupsVar}[\\s\\S]{0,400}?items:\\s*g\\.items\\.filter\\(`,
      ),
      `${why}筛选必须真的过滤条目（算了 q 却不作用于 items 等于筛选没接线）`,
    )
    assert.match(
      src, /\.toLowerCase\(\)\.includes\(q\)/,
      `${why}筛选判据必须忽略大小写地匹配`,
    )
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

t('styles.css：筛选框可收缩（不写死宽度），否则会顶破 220px 侧栏', () => {
  const box = /\.modes-filter \{([^}]*)\}/.exec(CSS)
  assert.ok(box, '筛选框样式必须存在')
  assert.match(box[1], /min-width:\s*0/, '筛选框必须允许收缩')
  assert.match(box[1], /flex:\s*1 1 auto/, '筛选框必须可伸缩（与新建按钮同行）')
})

// ---------------- ③ 作用域切换位于编辑器栏，不与保存/删除隔着一条列表 ----------------

t('作用域切换渲染在 editor 分支内（紧邻保存/删除），不在 list 分支', () => {
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    // 取 `<SplitLayout` 之后、`list={` 与 `editor={` 两段，断言 ScopeSwitch 只在 editor 段里。
    const idx = src.indexOf('<SplitLayout')
    assert.ok(idx > 0, `${why}必须用 SplitLayout`)
    const tail = src.slice(idx)
    const listSeg = tail.slice(tail.indexOf('list={'), tail.indexOf('editor={'))
    const editorSeg = tail.slice(tail.indexOf('editor={'))
    assert.doesNotMatch(listSeg, /<ScopeSwitch/, `${why}：作用域切换不得留在列表栏（它决定保存/删除写哪层）`)
    assert.match(editorSeg, /<ScopeSwitch/, `${why}：作用域切换必须放在编辑器栏顶部`)
  }
})

t('清单条目的层徽标类名仍是 scope-project / scope-global（分色守卫依赖它）', () => {
  // `scopeGroups.test.mjs` 断言这两个类名出现；共享 ListItem 只渲染传入的 badges，
  // 因此判据必须留在两个分区里（搬进骨架会让那条守卫假绿）。
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /badge scope-project/, `${why}的项目级徽标必须用 scope-project 类`)
    assert.match(src, /badge scope-global/, `${why}的全局徽标必须用 scope-global 类`)
  }
})

t('styles.css：选中态有可辨识的多处变化（边框 + 底色 + 左侧竖条）', () => {
  const sel = /\.modes-list-item\.selected \{([^}]*)\}/.exec(CSS)
  assert.ok(sel, '选中态样式必须存在')
  assert.match(sel[1], /border-color:/)
  assert.match(sel[1], /background:/)
  assert.match(sel[1], /box-shadow:/, '选中态必须有第三处变化（左侧竖条），只改底色时相邻条目分辨不出')
})

t('styles.css：两行条目的副标题可收缩（否则长描述把徽标挤出可视区）', () => {
  const main = /\.modes-list-main \{([^}]*)\}/.exec(CSS)
  assert.ok(main, '两行容器样式必须存在')
  assert.match(main[1], /min-width:\s*0/)
  const sub = /\.modes-list-sub \{([^}]*)\}/.exec(CSS)
  assert.ok(sub, '副标题样式必须存在')
  assert.match(sub[1], /text-overflow:\s*ellipsis/)
  const name = /\.modes-list-name \{([^}]*)\}/.exec(CSS)
  assert.ok(name, '名字样式必须存在')
  assert.match(name[1], /text-overflow:\s*ellipsis/)
})

t('styles.css：编辑器卡片有独立样式（否则三类字段又混成一屏纵向表单）', () => {
  assert.ok(/\.modes-card \{/.test(CSS), '卡片容器样式必须存在')
  assert.ok(/\.modes-card-title \{/.test(CSS), '卡片标题必须有自己的样式')
  assert.ok(/\.modes-editor-title \{/.test(CSS), '编辑器标题样式必须存在')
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
