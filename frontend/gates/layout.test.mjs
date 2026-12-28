/**
 * 门禁：布局的结构不变量。
 *
 * 每条都对应一次**真实踩过的坑**（都是静默的：不报错、不白屏，只是某个区块被压扁或浮层
 * 压住了内容）：
 * ① 侧栏的栅格行数必须与子项数一致——少一行时 `1fr` 会落到搜索框上（实测被拉成 660px）；
 * ② 对话区分两段：滚动视口 + 输入区；"回到最新"必须落在视口里，不能压住输入区；
 * ③ 输入框是唯一可滚动的输入面（`max-height` + `overflow:auto`）；
 * ④ 模态是固定浮层、正文自己滚、底栏常驻；
 * ⑤ 窄屏把侧栏变成覆盖抽屉（不是"隐藏后无处可达"）；
 * ⑥ 字号阶梯严格递减（相邻至少差 1px，且最弱一档 ≥12px）；
 * ⑦ 用户气泡靠底色 + 右对齐 + 内容宽，不靠边框。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')
const strip = (src) => src.replace(/\/\*[\s\S]*?\*\//g, '')

import { readdirSync } from 'node:fs'
const STYLE_FILES = readdirSync(join(ROOT, 'src/styles')).filter((f) => f.endsWith('.css')).sort()
const CSS = STYLE_FILES.map((f) => strip(read(`src/styles/${f}`))).join('\n')
const TOKENS = strip(read('src/styles/tokens.css'))
const SIDEBAR = read('src/features/sidebar/Sidebar.tsx')
const CHAT = read('src/features/chat/Chat.tsx')
const KIT = read('src/components/kit.tsx')

function rule(css, selector) {
  const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const m = new RegExp(`${esc}\\s*\\{([^}]*)\\}`).exec(css)
  assert.ok(m, `找不到规则 ${selector} { … }——判据已失联，先修本门禁`)
  return m[1]
}

function media(maxWidth) {
  const head = `@media (max-width: ${maxWidth}px)`
  const at = CSS.indexOf(head)
  assert.ok(at >= 0, `找不到 ${head} 块`)
  const open = CSS.indexOf('{', at)
  let depth = 0
  let i = open
  for (; i < CSS.length; i++) {
    if (CSS[i] === '{') depth++
    else if (CSS[i] === '}') {
      depth--
      if (depth === 0) break
    }
  }
  return CSS.slice(open + 1, i)
}

/** 剥掉所有 @media 块：桌面断言不能读到窄屏声明（同名选择器在窄屏块里也出现）。 */
function withoutMedia(css) {
  const out = []
  let i = 0
  while (i < css.length) {
    const at = css.indexOf('@media', i)
    if (at < 0) {
      out.push(css.slice(i))
      break
    }
    out.push(css.slice(i, at))
    const open = css.indexOf('{', at)
    if (open < 0) break
    let depth = 0
    let j = open
    for (; j < css.length; j++) {
      if (css[j] === '{') depth++
      else if (css[j] === '}') {
        depth--
        if (depth === 0) break
      }
    }
    i = j + 1
  }
  return out.join('')
}

const DESKTOP = withoutMedia(CSS)

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('① 侧栏栅格行数 ≥ 子项数（少一行会让 1fr 落到搜索框上）', () => {
  const rail = rule(DESKTOP, '.rail')
  const rows = /grid-template-rows:\s*([^;]+);/.exec(rail)
  assert.ok(rows, '.rail 必须显式声明 grid-template-rows')
  const count = rows[1].trim().split(/\s+(?![^(]*\))/).length
  const children = (SIDEBAR.match(/className="rail__(top|actions|search|scroll|foot)"/g) ?? []).length
  assert.ok(children >= 4, `Sidebar 里只数到 ${children} 个顶层段（判据失联？）`)
  assert.ok(count >= children, `.rail 声明了 ${count} 行，但 Sidebar 有 ${children} 个顶层段——多出来的子项会落进隐式行`)
})

t('② 对话区分「滚动视口 + 输入区」，浮层按钮在视口内', () => {
  const chat = rule(DESKTOP, '.chat')
  assert.match(chat, /grid-template-rows:\s*minmax\(0,\s*1fr\)\s+auto/, '.chat 必须是「视口 + 输入区」两段')
  const viewport = rule(DESKTOP, '.chat__viewport')
  assert.match(viewport, /position:\s*relative/, '.chat__viewport 必须是定位基准（浮层不能相对整页定位）')
  assert.match(rule(DESKTOP, '.jump'), /position:\s*absolute/, '"回到最新"必须是视口内浮层，不能进流把内容顶下去')
  assert.match(CHAT, /chat__viewport/, 'Chat 必须把滚动区包进 .chat__viewport（否则浮层会压住输入区）')
})

t('③ 输入框是唯一可滚动的输入面', () => {
  const input = rule(DESKTOP, '.composer__input')
  assert.match(input, /max-height:/, '输入框必须限高')
  assert.match(input, /overflow:\s*auto/, '输入框超过限高要自己滚，不能把输入区顶出屏幕')
  assert.match(input, /resize:\s*none/, '输入框不能手动拖拽改高（会打乱自动高度）')
})

t('④ 模态：固定浮层 + 正文自己滚 + 底栏常驻', () => {
  assert.match(rule(DESKTOP, '.scrim'), /position:\s*fixed/, '遮罩必须 fixed（相对整页）')
  assert.match(rule(DESKTOP, '.modal'), /max-height:/, '模态必须限高')
  const body = rule(DESKTOP, '.modal__body')
  assert.match(body, /overflow:\s*auto/, '模态正文必须自己滚')
  assert.match(body, /min-height:\s*0/, '模态正文 min-height:0（flex 子项默认 auto 会把弹窗撑破）')
  assert.match(KIT, /e\.key === 'Escape'/, '模态必须能被 Esc 关闭')
  assert.match(KIT, /aria-modal="true"/, '模态必须有 aria-modal（读屏要知道这是一层浮层）')
})

t('⑤ 窄屏侧栏是覆盖抽屉，不是"隐藏后无处可达"', () => {
  const narrow = media(900)
  assert.match(narrow, /\.rail\s*\{[^}]*display:\s*none/, '窄屏要隐藏常驻侧栏')
  assert.match(narrow, /\.rail--open\s*\{[^}]*position:\s*fixed/, '窄屏抽屉必须 fixed（覆盖而不是挤占）')
  assert.match(narrow, /\.rail__scrim\s*\{[^}]*position:\s*fixed/, '抽屉必须有遮罩（点外面能关）')
  assert.match(DESKTOP, /\.rail-toggle\s*\{[^}]*display:\s*none/, '宽屏不显示 ☰（侧栏常驻，再放一个开关是重复入口）')
})

t('⑥ 字号阶梯严格递减且不小于 12px', () => {
  const px = (name) => {
    const m = new RegExp(`--${name}:\\s*([\\d.]+)px`).exec(TOKENS)
    assert.ok(m, `tokens.css 缺 --${name}`)
    return Number(m[1])
  }
  const md = px('fs-md')
  const sm = px('fs-sm')
  const xs = px('fs-xs')
  assert.ok(md - sm >= 1, `正文 ${md}px 与次级 ${sm}px 差不到 1px（读不出层级）`)
  assert.ok(sm - xs >= 1, `次级 ${sm}px 与最小号 ${xs}px 差不到 1px`)
  assert.ok(xs >= 12, `最小字号 ${xs}px 低于 12px（读不清）`)
})

t('⑦ 圆角阶梯单调（越大越外层）', () => {
  const n = (k) => Number(new RegExp(`--r-${k}:\\s*([\\d.]+)px`).exec(TOKENS)?.[1])
  assert.ok(n('sm') < n('md') && n('md') < n('lg') && n('lg') < n('xl'), '圆角必须逐级变大：sm < md < lg < xl')
})

t('⑧ 用户气泡靠底色 + 右对齐 + 内容宽（不靠边框）', () => {
  const bubble = rule(DESKTOP, '.msg--user')
  assert.match(bubble, /align-self:\s*flex-end/, '用户消息必须右对齐')
  assert.match(bubble, /background:\s*var\(--bubble\)/, '用户消息必须有独立底色')
  assert.match(bubble, /max-width:/, '用户消息必须限宽（一句话不该铺满整行）')
  assert.match(bubble, /border-radius:/, '用户消息必须有圆角（气泡形态）')
})

t('⑨ 浮层菜单锚在输入区上方（不盖输入框、不被窗口底边裁掉）', () => {
  const menu = rule(DESKTOP, '.composer__menu')
  assert.match(
    menu,
    /bottom:\s*calc\(100%\s*\+\s*\d+px\)/,
    '菜单必须从输入区底部向上展开（bottom: calc(100% + Npx)）',
  )
  assert.doesNotMatch(
    menu,
    /(^|[-\s])top:\s*\d+px/,
    '菜单不能再用 top 锚定——输入区贴视口底边，向下展开会压住输入框并被窗口底边裁掉',
  )
  assert.match(menu, /max-height:\s*min\(/, '菜单必须限高（max-height: min(…, vh)），长列表不能顶出屏幕')
})

t('⑩ 主栏 / 对话区 / 视口显式声明 minmax(0,1fr) 列（窄屏不横向溢出）', () => {
  for (const sel of ['.app__main', '.chat', '.chat__viewport']) {
    assert.match(
      rule(DESKTOP, sel),
      /grid-template-columns:\s*minmax\(0,\s*1fr\)/,
      `${sel} 必须声明 grid-template-columns: minmax(0, 1fr)——隐式 auto 列会按输入区 min-content 撑破视口（390px 实测 417px）`,
    )
  }
  const narrow = media(900)
  assert.match(narrow, /\.composer__row\s*\{/, '窄屏必须收紧工具栏间距')
  assert.match(
    narrow,
    /\.composer__row--running\s*\{[^}]*flex-wrap:\s*wrap/,
    '窄屏运行中工具栏必须允许换行（插入/排队/停止与 chip 同挤一行会截字）',
  )
  assert.match(narrow, /\.composer__chip\s*\{[^}]*max-width:/, '窄屏必须收紧 chip（否则工具栏把整行撑宽）')
})

t('⑪ 窄屏抽屉是同一个 aside，不能把 .rail 再套一层', () => {
  const sidebar = read('src/features/sidebar/Sidebar.tsx')
  const app = read('src/app/App.tsx')
  assert.match(sidebar, /rail\$\{open \? ' rail--open' : ''\}/, 'Sidebar 自己切换 rail--open 类')
  assert.doesNotMatch(
    app,
    /className="rail rail--open"/,
    'App 不能再把 .rail 套一层：内层会被窄屏 .rail{display:none} 隐藏，抽屉变空白',
  )
  assert.match(media(900), /\.rail--open\s*\{[^}]*display:\s*grid/, '窄屏 .rail--open 必须显式 display:grid')
})

t('⑫ 用户气泡的「编辑」按钮不占流内高度（悬停才显形却撑出底部空白）', () => {
  // 真实踩过的坑：`.msg__tools` 放在流内、`opacity: 0` 仍占约 27px 高度，
  // 于是**每个**用户气泡底部都多出一段空条（短消息看着像缺一块）。
  assert.match(
    rule(DESKTOP, '.msg--user'),
    /position:\s*relative/,
    '用户气泡必须是定位基准：编辑按钮挂在它左侧的空白带里',
  )
  const tools = rule(DESKTOP, '.msg__tools')
  assert.match(
    tools,
    /position:\s*absolute/,
    '.msg__tools 必须绝对定位——在流内时 opacity:0 也占高度，气泡底部恒留一段空白',
  )
  assert.match(
    tools,
    /padding-right:/,
    '按钮与气泡之间留一条 padding「桥」：指针移向按钮途中父级 :hover 不许断',
  )
})

t('⑬ 交付卡的检查项是「记号 + 一条正文」两列（读数长串不许把标签挤成竖排）', () => {
  // 真实踩过的坑：三列 `16px minmax(0,1fr) minmax(0,max-content)` + 长读数（「13/13 文件全绿（…）」）
  // → 1fr 列被压到 0，标签一字一行竖着排（操作者截图）。判据钉列数与「不许 max-content 列」。
  const row = rule(DESKTOP, '.report__check')
  const cols = /grid-template-columns:\s*([^;]+);/.exec(row)
  assert.ok(cols, '.report__check 必须显式声明 grid-template-columns')
  const tracks = cols[1].replace(/\([^)]*\)/g, 'Fn').trim().split(/\s+/)
  assert.equal(tracks.length, 2, `检查项行只能是两列（记号 + 正文），实际 ${tracks.length} 列：${cols[1]}`)
  assert.doesNotMatch(cols[1], /max-content/, '列模板不得含 max-content：长读数会把正文列挤成 0 宽')
  const body = rule(DESKTOP, '.report__checkbody')
  assert.match(body, /flex-wrap:\s*wrap/, '标签与读数必须能各自换行（放不下时读数落下一行）')
})

t('⑭ 模型回答不再画消息头行（流式每块都画、历史每轮只画一次 → 跳来跳去并叠出两枚）', () => {
  // 真实缺陷（2026-12-27 操作者截图）：流式期一条消息里出现两枚「C coder 生成中」空头行，
  // 落库后头行又只在每轮第一条 assistant 上出现——同一条消息在流式→落库瞬间头行凭空出现/消失。
  // 修法是整块删掉模型回答的头行（时间戳一并去掉）；改回任何一处渲染即红。
  assert.doesNotMatch(CSS, /\.msg__head\s*\{/, 'chat.css 不得再有 .msg__head 样式')
  assert.doesNotMatch(read('src/features/chat/Message.tsx'), /msg__head/, '历史消息不得再画头行')
  assert.doesNotMatch(read('src/features/chat/Chat.tsx'), /msg__head/, '流式文本块不得再画头行')
})

t('⑮ 输入区右侧操作组整组换行并右对齐（停止按钮不再被甩到左下角）', () => {
  // 真实缺陷（2026-12-28 操作者截图）：`.composer__row` 允许换行，但 `.composer__grow`
  // 是独立 flex 子项，挤不下时最后那个按钮（停止 ■）单独落到下一行的最左侧。
  // 修法：插入 / 排队 / 停止（或发送）包进一个 `.composer__actions`，`margin-left: auto`
  // 既在同一行时贴右，也在整组换行后贴右。
  const actions = rule(DESKTOP, '.composer__actions')
  assert.match(actions, /display:\s*flex/, '.composer__actions 必须是 flex 组')
  assert.match(actions, /margin-left:\s*auto/, '操作组必须 margin-left:auto（整体换行后仍贴右）')
  assert.match(actions, /flex:\s*none/, '操作组整组换行，不得被挤扁（flex: none）')
  assert.doesNotMatch(CSS, /\.composer__grow\s*\{/, '.composer__grow 已被 .composer__actions 取代')
  const composer = read('src/features/chat/Composer.tsx')
  const at = composer.indexOf('className="composer__actions"')
  assert.ok(at >= 0, 'Composer 必须把右侧操作组包进 .composer__actions')
  const after = composer.slice(at)
  for (const text of ['插入', '排队', 'send--stop', "submit('send')"]) {
    assert.ok(after.includes(text), `操作组必须包含「${text}」——整组换行才不会被拆开`)
  }
})

t('⑯ 输入区宽度不足时 chip 先收缩、操作组永不被挤走', () => {
  // 真实缺陷（2026-12-28 操作者截图）：1568 宽下 chips+操作组总宽 798px > 可用 794px，
  // 发送按钮被甩到第二行、模型 chip 截成「思考最…」。修法：chip 可收缩（flex-shrink+min-width:0），
  // 操作组 flex:none + nowrap——宁可 chip 截字，也不把按钮挤走。
  const chip = rule(DESKTOP, '.composer__chip')
  assert.match(chip, /min-width:\s*0/, 'chip 必须 min-width:0 才能收缩截字（inline-flex 默认 min-auto 不缩）')
  assert.match(chip, /flex:\s*0 1 auto/, 'chip 必须可收缩（flex-shrink 1），放得下时仍按内容宽')
  const actions = rule(DESKTOP, '.composer__actions')
  assert.match(actions, /flex:\s*none/, '操作组不得被压缩')
  assert.match(actions, /flex-wrap:\s*nowrap/, '操作组内部绝不换行（停止按钮不能被拆去左下角）')
})

t('⑰ 右栏待办行与工具卡待办容器样式隔离（容器底/边框不得漏到行上）', () => {
  // 真实缺陷（2026-12-28 操作者截图）：tools.css 的 `.todo`（当时也用于工具卡容器）带背景/边框/grid，
  // 右栏每行 li 也挂 `.todo`，`.list > .todo` 只覆盖部分属性 → 浅色主题下整列待办变灰块压字。
  // （工具卡后改用专属 `.todo-list`，见 ⑲；`.list > .todo` 仍是右栏行的隔离判据。）
  const row = rule(DESKTOP, '.list > .todo')
  assert.match(row, /background:\s*transparent/, '右栏待办行默认必须透明底（容器底漏下来就是灰块）')
  assert.match(row, /border:\s*0/, '右栏待办行不得带工具卡容器的边框')
  assert.match(row, /display:\s*flex/, '右栏待办行是 flex 行，不是工具卡的 grid 容器')
})

t('⑱ 顶栏子项可收缩（窄屏不横向溢出）', () => {
  // 真实缺陷（2026-12-28 实测 390px）：inline-grid/flex 子项 min-width:auto 拒绝收缩，
  // 顶栏 min-content 500px 把整页撑出视口。修法：顶栏子项统一 min-width:0 + 可收缩。
  const child = rule(DESKTOP, '.app__header > *')
  assert.match(child, /min-width:\s*0/, '顶栏子项必须 min-width:0（auto 会让图标/徽标拒绝收缩）')
  assert.match(child, /flex-shrink:\s*1/, '顶栏子项必须可收缩')
})

t('⑲ 待办工具卡每行是「定宽状态列 + 占满剩余宽度的正文」（不得被同名 .todo 覆盖成横排竖字）', () => {
  // 真实缺陷（2026-12-28 操作者截图）：panels.css 的全局 `.todo { display:flex }` 在 tools.css 之后加载，
  // 盖掉了工具卡同名的待办容器 → 每条待办挤在同一行里、正文列宽趋 0 逐字竖排。
  // 修法：ToolCard 改用专属 `.todo-list*` 类名 + chat.css 纵向列表；改回 `.todo` 或压掉正文列 → 红。
  const list = rule(DESKTOP, '.todo-list')
  assert.match(list, /flex-direction:\s*column/, '工具卡待办容器必须纵向排列（横排会把每条待办压成竖排细列）')
  const item = rule(DESKTOP, '.todo-list__item')
  assert.match(item, /display:\s*flex/, '每条待办必须是独立的 flex 行')
  assert.match(item, /min-width:\s*0/, '待办行必须 min-width:0 才能收缩')
  const state = rule(DESKTOP, '.todo-list__state')
  assert.match(state, /flex:\s*0\s+0\s+\d+px/, '状态列必须定宽不可压缩（状态单列）')
  assert.match(state, /white-space:\s*nowrap/, '状态列不得折行')
  const text = rule(DESKTOP, '.todo-list__text')
  assert.match(text, /flex:\s*1\s+1\s+auto/, '正文列必须占剩余宽度')
  assert.match(text, /min-width:\s*0/, '正文列必须 min-width:0（否则长内容会把整行撑爆）')
  assert.match(text, /overflow-wrap:\s*anywhere/, '正文必须允许断词换行')
  const card = read('src/features/chat/ToolCard.tsx')
  assert.ok(card.includes('className="todo-list"'), 'ToolCard 的待办清单必须使用专属类名 .todo-list')
  assert.doesNotMatch(card, /className="todo"/, '工具卡不得再挂与右栏同名的 .todo（panels.css 的同名 flex 规则会盖住它）')
  assert.ok(/notice notice--err/.test(card), '待办错误条必须仍走 notice--err（常驻、不并入 info）')
  // 三态语义（pending / in_progress / completed）：cancelled 已从 UI 删除，改回即红。
  assert.doesNotMatch(DESKTOP, /todo-list__item--cancelled/, 'chat.css 不得再保留 cancelled 行样式')
  const todoLabel = /const TODO_LABEL[^=]*=\s*\{([\s\S]*?)\n\}/.exec(card)
  assert.ok(todoLabel, '找不到 TODO_LABEL')
  const todoMark = /const TODO_MARK[^=]*=\s*\{([\s\S]*?)\n\}/.exec(card)
  assert.ok(todoMark, '找不到 TODO_MARK')
  for (const [name, block] of [
    ['TODO_LABEL', todoLabel[1]],
    ['TODO_MARK', todoMark[1]],
  ]) {
    assert.doesNotMatch(block, /cancelled/, `${name} 不得再有 cancelled（待办只有三态）`)
    for (const key of ['pending', 'in_progress', 'completed']) {
      assert.ok(block.includes(key), `${name} 缺三态之一：${key}`)
    }
  }
  const todoBody = card.slice(card.indexOf('function TodoBody'), card.indexOf('function AskBody'))
  assert.ok(todoBody.includes('todo-list__item--'), 'TodoBody 应仍在渲染待办行')
  assert.doesNotMatch(todoBody, /cancelled/, 'TodoBody 不得再处理 cancelled')
  const aside = read('src/features/panels/Aside.tsx')
  const asideMark = /const MARK[^=]*=\s*\{([\s\S]*?)\n\}/.exec(aside)
  assert.ok(asideMark, 'Aside 找不到 MARK')
  assert.doesNotMatch(asideMark[1], /cancelled/, '右栏待办记号不得再有 cancelled')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`layout: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`layout: 全部 ${cases.length} 个用例通过`)
