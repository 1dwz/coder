// 设置页「模式 / 子代理」两节列表 + 单栏编辑页的护栏（纯逻辑 + 静态读源，不启浏览器）。
//   node frontend/src/settingsSplit.test.mjs
//
// 形态（2026-10-11 第四次重写，用户拍板：扁平列表 + 单栏紧凑编辑页）：
//   列表 = 「自定义 / 内置 · 只读」两节，层（项目级 / 全局）降级为行内小徽标；
//   编辑页 = 单栏：描述 → 行为开关 → 技能下拉 → 工具白名单（默认收成摘要条）→
//   指令正文全宽 → 页底默认折叠的生效预览。
//
// 这类改动不会报错，只会以四种方式静默退化：
//   ① 某个分区悄悄换回自己拼的列表 / 编辑页 DOM —— 两页再次分叉（本项目的既成漂移形态）；
//   ② 筛选框渲染了但没接线（输入没反应）或筛完不提「一条都没匹配」；
//   ③ 编辑页没有退出口 / 返回不生效 —— 全屏页进去出不来；
//   ④ 列表行把「删除」也做成整行可点 —— 「点行」与「点删除」语义打架，误点的后果不对称。
// 因此分两层断言：**共享件属性**扫唯一实现，**接线**扫两个分区。
//
// 反向对照（改坏后应红，还原字节一致）：
//   - 把过滤逻辑改成算了 q 却不作用于 items；
//   - 把 `<ScopePicker` 从新建表单挪进编辑页；
//   - 在切换新建层的回调里加回 `setShowNew(false)`；
//   - 列表行删掉「编辑」按钮（只剩删除）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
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
    'NoMatchHint', 'ConfirmDeleteRow',
    'EditorTopBar', 'EditorBlock', 'EditorActions',
  ]
  for (const fn of prims) {
    assert.match(SPLIT, new RegExp(`export function ${fn}\\(`), `settingsSplit.jsx 必须导出 ${fn}`)
  }
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(
      src,
      /import \{\s*SectionShell, ListToolbar, ListRow, ListGroup,\s*NoMatchHint, ConfirmDeleteRow,\s*EditorTopBar, EditorBlock, EditorActions,\s*\} from '\.\/settingsSplit\.jsx'/,
      `${why}必须导入整套共享骨架（各拼一份必然漂移）`,
    )
    for (const comp of prims) {
      // 边界匹配：`<SectionShellX` 这种改名/占位不得算「已渲染」。
      assert.match(
        src, new RegExp(`<${comp}(?![A-Za-z0-9_])`),
        `${why}必须真的渲染 ${comp}（只导入不渲染 = 骨架又退回自拼）`,
      )
    }
    // 「搬走的那份不得复活」：旧的三组分组头 / 旧两栏编辑页不得再出现。
    assert.doesNotMatch(src, /<SplitLayout\b/, `${why}不得再用旧的两栏骨架 SplitLayout`)
    assert.doesNotMatch(src, /className="modes-layout"/, `${why}不得再自拼两栏容器`)
    assert.doesNotMatch(src, /className="modes-editorcols"/, `${why}不得再自拼两栏编辑页容器`)
    assert.doesNotMatch(src, /<ListItem\b/, `${why}不得再用旧的整行可点 ListItem（已改 ListRow）`)
    assert.doesNotMatch(src, /className="modes-crumbs"/, `${why}不得再用旧面包屑（已删：返回按钮 + 顶栏名字已够）`)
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
  assert.match(SPLIT, /export function ListRow\(/, 'ListRow 必须存在')
  assert.match(SPLIT, /className="modes-row"/, 'ListRow 根元素用 .modes-row')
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
  // 确认块本身是**共享件**（`ConfirmDeleteRow`）：两处原先各写一份，
  // 而删除不可逆——「点了没反应」（没接 onConfirm）与
  // 「连点两次发两遍请求」（漏了 disabled）都不会报错，所以逐项钉住共享件。
  const block = /export function ConfirmDeleteRow\([\s\S]*?\n\}/.exec(SPLIT)
  assert.ok(block, 'ConfirmDeleteRow 必须仍以具名函数导出（解析不到 = 本条会退化成摆设）')
  assert.match(block[0], /className="modes-row-confirm"/, '确认块必须有独立类名')
  assert.match(block[0], /disabled=\{deleting\}/, '确认按钮必须按 deleting 禁用（否则连点会发两遍删除请求）')
  assert.match(block[0], /不可撤销/, '确认文案必须写明后果不可撤销')
  assert.match(block[0], /onClick=\{onCancel\}/, '「取消」必须接上回调（否则用户出不了确认态）')

  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /setConfirmRow\(/, `${why}必须先进入「待确认」而不是直接删`)
    assert.match(src, /confirmRow === /, `${why}确认框必须只对被点的那一行出现`)
    assert.match(src, /<ConfirmDeleteRow(?![A-Za-z0-9_])/, `${why}必须渲染共享确认块`)
    assert.match(src, /onCancel=\{\(\) => setConfirmRow\(null\)\}/, `${why}「取消」必须清掉待确认行`)
    assert.match(src, /deleting=\{deleting\}/, `${why}必须把删除中状态传下去`)
    // 旧的自拼确认块不得复活
    assert.doesNotMatch(src, /<div className="modes-row-confirm"/, `${why}不得再自拼确认块（已收口到共享件）`)
  }
})

t('「筛完一条不剩」的出口是共享件，两个分区都接上清除回调', () => {
  const hint = /export function NoMatchHint\([\s\S]*?\n\}/.exec(SPLIT)
  assert.ok(hint, 'NoMatchHint 必须仍以具名函数导出')
  assert.match(hint[0], /onClick=\{onClear\}/, '「清除筛选」必须接上回调（它是用户从这个状态里走出来的唯一入口）')
  assert.match(hint[0], /className="btn small modes-filter-clear"/, '按钮形态必须一致（两个分区共用同一套样式）')
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /<NoMatchHint(?![A-Za-z0-9_])/, `${why}必须渲染共享空态提示`)
    assert.match(src, /onClear=\{\(\) => setFilter\(''\)\}/, `${why}必须接上清除回调（不接 = 按钮点了没反应）`)
  }
})

// ---------------- ③ 编辑页：返回出口 + 单栏形态 ----------------

t('编辑页顶栏给出「返回」与定义名', () => {
  assert.match(SPLIT, /export function EditorTopBar\(/, 'EditorTopBar 必须存在')
  assert.match(SPLIT, /className="modes-back"/, '返回按钮必须有类名（形态守卫依赖它）')
  assert.match(SPLIT, /onClick=\{onBack\}/, '返回必须接上回调')
  assert.match(SPLIT, /className="modes-editorbar-name"/, '顶栏必须有定义名（面包屑已删，名字是唯一标识）')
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

// ---------------- ④ 单栏编辑页：工具白名单默认收起 + 生效预览在页底 ----------------

t('工具白名单默认收成摘要条，点开才渲染选择器（几百条工具行不能默认铺开）', () => {
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    assert.match(src, /const \[toolsOpen, setToolsOpen\] = useState\(false\)/,
      `${why}必须有展开态且默认收起（false）`)
    // 摘要条按钮必须常显已选计数——收起不等于看不见。（转义：源里是模板串 {toolCount}）
    assert.ok(
      src.includes('已选 {toolCount}') || /已选 \$\{toolCount\}/.test(src),
      `${why}摘要条必须显示已选计数`,
    )
    // 点开才渲染：ToolPickerBody 必须在 toolsOpen 条件分支里。
    const m = /toolsOpen && \([\s\S]{0,600}?<ToolPickerBody/.exec(src)
    assert.ok(m, `${why}：选择器必须包在 toolsOpen 条件里（默认渲染 = 编辑页被撑成万像素）`)
  }
})

t('生效预览共用同一个面板组件，且在编辑页正文末尾（不再占右栏）', () => {
  // 「两个分区都导入并渲染共享面板」由 `toolPreview.test.mjs` 的
  // `预览面板是共享组件，两个分区都导入它（一份实现，不是两份）` 覆盖
  // （那里扫的也是同一对文件、同一正则），本文件只留**位次**这一条独占判据。
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    // 预览必须在 modes-editorbody 内、且在指令正文之后（页底）——
    // 预览是低频参考，常驻右栏会把指令正文挤窄 1/3。
    // 窗口只是「从编辑页主体容器到文件末尾」的粗略范围，不承载别的判据；实质断言是下面的
    // `panelIdx > promptIdx`。（新增指令预览面板后正文变长，窗口相应放宽。）
    const body = /className="modes-editorbody"[\s\S]{0,24000}?$/.exec(src)
    assert.ok(body, `${why}必须有编辑页主体容器`)
    // 边界匹配：`<EffectivePanelX` 这种改名/占位必须也算「没渲染」——
    // 用裸子串判定时它照样通过，是一条实测出来的假绿（本仓 `catalogTab.test.mjs`
    // 的 `<ToolPickerBody(?![A-Za-z0-9_])` 是同一形态的先例）。
    const panelIdx = body[0].lastIndexOf('<EffectivePanel')
    assert.ok(
      /<EffectivePanel(?![A-Za-z0-9_])/.test(body[0].slice(panelIdx)),
      `${why}：预览必须在主体容器内以 <EffectivePanel 真渲染（改名/占位不算）`,
    )
    const promptIdx = body[0].lastIndexOf('modes-prompt')
    assert.ok(panelIdx > promptIdx, `${why}：生效预览必须在指令正文之后（页底）`)
  }
})

// ---------------- ⑤ 筛选：纯前端、真的作用到清单、空结果有出口 ----------------

t('两个分区的筛选都是纯前端 useMemo，且真的作用在清单上', () => {
  for (const [src, why, sectionsVar] of [[MODES, '模式分区', 'sections'], [AGENTS, '子代理分区', 'sections']]) {
    assert.match(src, /const \[filter, setFilter\] = useState\(''\)/, `${why}必须有筛选状态`)
    assert.match(
      src, new RegExp(`if \\(!q\\) return ${sectionsVar}`),
      `${why}筛选为空时必须原样返回完整清单`,
    )
    // 真判据：筛选后必须**逐条过滤**，而不是只把节原样返回。
    assert.match(
      src,
      new RegExp(`if \\(!q\\) return ${sectionsVar}[\\s\\S]{0,400}?items:\\s*g\\.items\\.filter\\(`),
      `${why}筛选必须真的过滤条目（算了 q 却不作用于 items 等于筛选没接线）`,
    )
    assert.match(src, /\.toLowerCase\(\)\.includes\(q\)/, `${why}筛选判据必须忽略大小写地匹配`)
    assert.match(src, /g\.items\.length === 0/, `${why}必须能判「筛完一条都没有」（逐节判空）`)
    assert.match(src, /setFilter\(''\)/, `${why}「一条都没匹配」必须给出清除筛选的出口`)
    assert.match(src, /<NoMatchHint(?![A-Za-z0-9_])/, `${why}「一条都没匹配」必须用共享空态（出口的唯一实现）`)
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

// ---------------- ⑥ 层：新建时选，已有定义只显示（不得退回常驻开关） ----------------

t('层只在**新建表单**里可选；已有定义只显示它属于哪层（不得退回常驻开关）', () => {
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    const idx = src.indexOf('<SectionShell')
    assert.ok(idx > 0, `${why}必须用 SectionShell`)
    const tail = src.slice(idx)
    const listStart = tail.indexOf('list={')
    const editorStart = tail.indexOf('editor={')
    assert.ok(listStart >= 0 && editorStart > listStart, `${why}必须分别给 list 与 editor 两个槽`)
    const listSeg = tail.slice(listStart, editorStart)
    const editorSeg = tail.slice(editorStart)

    // 选择器住在**新建表单**里（`New*Form` 组件内），既不在列表视图、也不在编辑页：
    // 用户是在表单里决定「要建什么」的，填写途中就要能看到并改掉落点。
    const formStart = src.indexOf('function New')
    assert.ok(formStart > 0, `${why}必须有新建表单组件`)
    const formSeg = src.slice(formStart, src.indexOf('<SectionShell'))
    assert.match(formSeg, /<ScopePicker/, `${why}：层选择器必须在新建表单里`)
    assert.doesNotMatch(editorSeg, /<ScopePicker/,
      `${why}：选择器不得留在编辑页（那里应该只显示这条定义属于哪层）`)

    assert.match(editorSeg, /<LayerTag/, `${why}：已有定义必须在编辑页显示它属于哪层`)
    assert.match(formSeg, /<TemplatePicker/, `${why}：新建表单必须使用共享深色模板选择器`)
    assert.doesNotMatch(formSeg, /<select\s+value=\{template\}/, `${why}：新建模板不得退回系统原生 select`)
    // 内置条目没有 project/global 层文件：选中时必须把 scope 传成空，按生效层读取。
    // 否则没有工作区的设置页会请求 `scope=project&cwd=` → 400，永远停在「正在读取」。
    assert.match(src, /layer === 'builtin' \? '' : layer/,
      `${why}：内置条目详情必须不带 scope（无工作区时也能打开只读视图）`)
    // 旧形态是一个**常驻**开关，用户点开全局那行还要先把它拨到「全局」才存得下去。
    assert.doesNotMatch(editorSeg, /<ScopeSwitch/,
      `${why}：不得退回常驻的作用域开关（层是定义自己的属性，不是每次都要重答的选择题）`)
    // 也不得留在列表视图（列表里没有「建到哪层」这个决定）。
    assert.doesNotMatch(listSeg, /<ScopePicker/,
      `${why}：层选择器不得出现在列表视图（它只属于新建表单）`)
  }
})

// ---------------- ⑦ 新建层切换：更改落点不能取消表单 ----------------

t('新建表单里切项目级 / 全局只改落点，不得把整张表单关掉', () => {
  for (const [src, why] of [[MODES, '模式分区'], [AGENTS, '子代理分区']]) {
    const start = src.indexOf('const onSwitchNewScope')
    assert.ok(start >= 0, `${why}必须有新建层切换回调`)
    const end = src.indexOf('\n  }', start) + 4
    const fn = src.slice(start, end)
    assert.match(fn, /setNewScope\(next\)/, `${why}切换层必须更新目标层`)
    assert.doesNotMatch(fn, /setShowNew\(false\)/,
      `${why}切换项目级 / 全局不得关闭新建表单（用户正在填写的内容必须保留）`)
  }
})

// ---------------- ⑧ 视觉：列表行与编辑页分节都有样式 ----------------

t('styles.css：列表行样式齐备（两行 + 动作槽 + 收缩 + 层小徽标）', () => {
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
  // 层小徽标：两节形态下它从「分组依据」降级为「辅助信息」，必须有独立样式。
  const tier = /\.modes-tier \{([^}]*)\}/.exec(CSS)
  assert.ok(tier, '行内层小徽标样式必须存在')
  assert.match(tier[1], /white-space:\s*nowrap/, '层小徽标不得折行')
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

// 新建骨架 = **只写该模式的系统指令**：规则注入与环境注入由后端 `prompt_render::fill`
// 补在正文之后，中间层不再让用户手抄占位符，也**不得再包 `<instructions>` 之类的标签**
// （那只是纯文本，模型不认它，却会漏进用户的编辑框——2026-10-18 整份移除）。
// 反向对照：把 `{{env}}` 两行或 `<instructions>` 行加回骨架，本条即红。
t('新建模式的骨架只写模式系统指令（无包裹标签、两个占位符由宿主补齐）', () => {
  const m = /export const NEW_MODE_PROMPT = \[([\s\S]*?)\]\.join\('\\n'\)/.exec(MODES)
  assert.ok(m, 'NEW_MODE_PROMPT 必须仍以数组字面量给出（解析不到 = 本条会退化成摆设）')
  const body = m[1]
  assert.doesNotMatch(body, /\{\{env\}\}/, '骨架不得再让用户手抄环境占位符')
  assert.doesNotMatch(body, /\{\{project_context\}\}/, '骨架不得再让用户手抄项目上下文占位符')
  assert.doesNotMatch(body, /<\/?instructions>/, '骨架不得再包 <instructions> 标签（已整份移除）')
  assert.match(body, /你是 <模式名>/, '骨架必须保留角色声明这一行')
  assert.match(body, /# 模式专属规则/, '骨架必须保留专属规则小节')
  // 界面说明必须与后端行为一致：说清其余两段是宿主自动接上的（否则用户不知道为什么没写也有内容）。
  assert.match(MODES, /由宿主补在正文之后/, '模式编辑页的说明必须写明其余两段由宿主接上')
  assert.match(AGENTS, /由宿主补在正文之后/, '子代理编辑页的同类说明必须与之一致')
  // 字段语义：这是「模式系统指令」（只替换内置模式的这一段指令），不再叫「系统提示词」的「第一部分」。
  assert.match(MODES, /模式系统指令/, '字段名必须叫「模式系统指令」')
  assert.doesNotMatch(MODES, /系统提示词（指令的第一部分）/, '旧的「第一部分」标签不得复活')
})

t('styles.css：单栏编辑页分节有样式（标题分隔线），旧两栏类不得复活', () => {
  const field = /\.modes-field \{([^}]*)\}/.exec(CSS)
  assert.ok(field, '单栏分节样式必须存在')
  const fieldTitle = /\.modes-field-title \{([^}]*)\}/.exec(CSS)
  assert.ok(fieldTitle, '分节标题样式必须存在')
  assert.match(fieldTitle[1], /border-bottom:/, '分节标题要有分隔线（无卡片边框形态下靠它分节）')
  // 旧两栏编辑页的类不得复活（留死规则会让接手者以为它还在）。
  for (const dead of ['.modes-editorcols', '.modes-editorfields', '.modes-editoraside {', '.modes-card {', '.modes-card-title', '.modes-crumbs']) {
    assert.ok(!CSS.includes(dead), `styles.css 不得再有 ${dead}（旧两栏形态已删除）`)
  }
  for (const dead of ['.modes-layout', '.modes-sidebar {', '.modes-editor {', '.modes-list-item']) {
    assert.ok(!CSS.includes(dead), `styles.css 不得再有 ${dead}（更早的旧形态已删除）`)
  }
})

t('styles.css：筛选框可收缩（不写死宽度）', () => {
  const box = /\.modes-filter \{([^}]*)\}/.exec(CSS)
  assert.ok(box, '筛选框样式必须存在')
  assert.match(box[1], /min-width:\s*0/, '筛选框必须允许收缩')
  assert.match(box[1], /flex:\s*1 1 auto/, '筛选框必须可伸缩（与新建按钮同行）')
})

await runCases(cases)
