// 撤销条在窄屏上的布局不变量（静态读 styles.css，不启浏览器）。
//
// 为什么值得钉住：这三条声明是**互相依赖**的，单独看每一条都像是无害的偏好。
//   1. 清单两段文字（文件名 / 目录）都设了 nowrap —— 不换行才能用省略号截断；
//   2. 不换行的文字把元素的 min-content 抬成了一整条路径的宽度；
//   3. `.undo-bar` 用 `margin: 0 auto` 居中。交叉轴上「两边 auto」会**顶掉**
//      flex 子项默认的 stretch，于是条子改成按内容定宽，跟着第 2 条一起变宽。
// 结果实测过：390px 屏上条子 726px，被 .main 的 overflow-x:hidden 裁掉一半 ——
// 撤销警告看不见就等于没有警告。给 `.undo-bar` 一个确定的 width 才能同时保住
// 「窄屏铺满」和「宽屏 900px 限宽」。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const css = readFileSync(fileURLToPath(new URL('./styles.css', import.meta.url)), 'utf8')

function block(selector) {
  const re = new RegExp(selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\s*\\{([^}]*)\\}')
  const m = re.exec(css)
  assert.ok(m, `styles.css 里找不到规则 ${selector} { … }`)
  return m[1]
}

const bar = block('.undo-bar')
const name = block('.undo-bar .ub-files .uf-name')
const dir = block('.undo-bar .ub-files .uf-dir')

const nowrap = (b) => /white-space:\s*nowrap/.test(b)
const hasWidth = (b) => /(^|[;{\s])width:\s*(?!auto)\S/.test(b)
const shrinks = (b) => /min-width:\s*0/.test(b)

let n = 0
const t = (msg, fn) => {
  fn()
  n++
  console.log(`  ok  ${msg}`)
}

t('清单里只要有 nowrap，条子就必须有确定的 width（auto margin 会顶掉 stretch）', () => {
  if (nowrap(name) || nowrap(dir)) {
    assert.ok(
      hasWidth(bar),
      '.uf-name/.uf-dir 是 nowrap，min-content 变成整条路径的宽度；' +
        '而 .undo-bar 的 margin:0 auto 让它按内容定宽 → 窄屏溢出被裁。' +
        '必须在 .undo-bar 上写死 width。',
    )
  }
})

t('nowrap 的那两段必须各自允许收缩（min-width:0 或 flex:none+max-width），否则省略号不生效', () => {
  for (const [sel, b] of [
    ['.undo-bar .ub-files .uf-name', name],
    ['.undo-bar .ub-files .uf-dir', dir],
  ]) {
    if (!nowrap(b)) continue
    const ok = shrinks(b) || (/flex:\s*none/.test(b) && /max-width:/.test(b))
    assert.ok(ok, `${sel} 既 nowrap 又不可收缩，会把整行顶宽`)
  }
})

t('条子仍受 max-width 限制（宽屏不许拉成一整行）', () => {
  assert.match(bar, /max-width:/)
})

/** @media 块：条件 + 花括号配平后的正文（本文件里只嵌套一层）。 */
function mediaBlocks() {
  const out = []
  const re = /@media[^{]*\{/g
  let m
  while ((m = re.exec(css))) {
    let i = m.index + m[0].length
    const end = i - 1
    let depth = 1
    while (i < css.length && depth > 0) {
      if (css[i] === '{') depth++
      else if (css[i] === '}') depth--
      i++
    }
    out.push({ cond: m[0].slice(0, end).trim(), body: css.slice(end + 1, i - 1) })
    re.lastIndex = m.index + 1
  }
  return out
}

/** 断点 ≤ 600px 的窄屏规则。 */
const narrow = () =>
  mediaBlocks().filter((b) => {
    const m = /max-width:\s*(\d+)px/.exec(b.cond)
    return m && Number(m[1]) <= 600
  })

t('三列读数表必须有窄屏堆叠规则（表格自动布局会被判读句撑破）', () => {
  // 触发条件：这张表确实是「标签 + 读数 + 一句判读」的三列表。
  assert.ok(/\.storage-card \.sc-hint/.test(css), '判读列不见了 —— 守卫与被守的样式脱钩，先确认组件是否还在')
  const hit = narrow().some((b) =>
    /\.storage-card \.sc-table tr\s*\{[^}]*display:\s*(grid|flex|block)/.test(b.body),
  )
  assert.ok(
    hit,
    '.sc-table 是 <table>，宽度取各列 min-content 之和；标签列 nowrap + 判读长句 = 表格比卡片宽，' +
      '多出来的列被 .settings-panel 直接裁掉（实测 390px 屏上整列判读消失在屏幕外）。' +
      '必须在窄屏把行改成堆叠布局。',
  )
})

/** 断点 ≤ 700px 的窄屏规则（移动端优化段，比上面 600px 那一档宽一档）。 */
const narrow700 = () =>
    mediaBlocks().filter((b) => {
      const m = /max-width:\s*(\d+)px/.exec(b.cond)
      return m && Number(m[1]) <= 700
    })

t('待执行队列条必须有确定的 width（否则右端的 ✎/✕ 被裁到屏幕外，点不到）', () => {
  // 与 .undo-bar 完全同因：正文段用省略号（nowrap）→ min-content 抬成一整行文字的宽度；
  // 而 `.queue-bar` 用 `margin: 0 auto` 居中，交叉轴上 auto margin 会顶掉 flex 子项默认的
  // stretch → 条子改成按内容定宽 → 360px 屏上撑出屏幕，被 .main 的 overflow-x:hidden 裁掉。
  // 被裁的正是右端：用户报的「待执行点不到 ✕」就是这个。
  assert.ok(nowrap(block('.qb-text')), '前提变了：.qb-text 不再 nowrap（省略号）时这条守卫要重新评估')
  assert.ok(
    hasWidth(block('.queue-bar')),
    '.queue-bar 必须写死 width（与 .undo-bar 同一处事故）：不写就按内容定宽，' +
      '窄屏溢出被 .main 裁掉，右端的编辑/撤销按钮落在屏外点不到。',
  )
})

t('窄屏下待执行条与发送区的按钮必须够大、且整组不越出屏幕', () => {
  const wide = narrow700().filter((b) =>
    /\.qb-act\s*\{[^}]*width:\s*(3[0-9]|4[0-9])px/.test(b.body),
  )
  assert.ok(
    wide.length > 0,
    '窄屏缺少 .qb-act 的放大规则：12px 字号 + 2px padding（约 20×16px）手指点不中，' +
      '而这正是用户报的「点不到 ✕」。',
  )
  assert.ok(
    narrow700().some((b) => /\.composer-bar\s*\{[^}]*flex-wrap:\s*wrap/.test(b.body)),
    '.composer-bar 在窄屏必须允许换行：一行放不下「附件 + 只读 + 模型 + 插入 + 排队 + 停止」时，' +
      '末位按钮（停止/发送）会被挤出屏幕 —— 看得见样式、点不到按钮。',
  )
  assert.ok(
    narrow700().some((b) => /\.cb-actions\s*\{[^}]*margin-left:\s*auto/.test(b.body)),
    '换行后的按钮组必须靠右独占一行（margin-left:auto），否则它会贴着左边、与内容混在一起。',
  )
})

// ---------------------------------------------------------------------------
// 底部按钮行在「桌面窄屏」下的不变量（用户实测踩过的一根竖条）
//
// 事故形状：901–1250px 视口上 `.composer-bar` 是 display:flex **且不换行**，
// 行内 `attach / 提示 / 压缩 / 长期目标 / 模式 / 模型 / 按钮组` 挤在一行放不下，
// 浏览器就把唯一没有 flex 约束的可收缩项 —— `.bar-hint`（@ 引用文件 · / 调用技能）
// —— 压成了 12px 宽，文字逐字竖排。实测：901px 屏整个 .composer-bar 溢出 118px，
// 被 .main 的 overflow:hidden 裁掉（右端按钮落在屏外）。
//
// 两条互相依赖的声明：
//   1. `.bar-hint` 必须 `flex: none` + `white-space: nowrap`（不可收缩、不换行）；
//   2. `.composer-bar` 必须允许 `flex-wrap: wrap`（放不下就整组落到下一行，而不是压碎片）。
// 缺任一条都会退化：缺 1 → 提示仍是竖条；缺 2 → 溢出被裁。
// ---------------------------------------------------------------------------

t('提示条 .bar-hint 必须不可收缩且不换行（否则被压成竖排）', () => {
  const b = block('.bar-hint')
  assert.ok(
    /flex:\s*none/.test(b),
    '.bar-hint 是 flex 行里唯一可收缩的文本项，没有 flex:none 时会被压成 12px 宽、文字逐字竖排。',
  )
  assert.ok(
    /white-space:\s*nowrap/.test(b),
    '.bar-hint 必须 nowrap：它是要读的一句提示，不允许折行成竖条。',
  )
})

t('底部按钮行 .composer-bar 必须允许换行（否则整条溢出被 .main 裁掉）', () => {
  const b = block('.composer-bar')
  assert.ok(/display:\s*flex/.test(b), '前提变了：.composer-bar 不再是 flex 行，此守卫要重新评估')
  assert.ok(
    /flex-wrap:\s*wrap/.test(b),
    '.composer-bar 在**所有宽度**都要 flex-wrap:wrap：桌面窄屏（901–1250px）一行放不下时，' +
      '需要换行而不是把提示压成竖条、让整条溢出被 .main 的 overflow:hidden 裁掉。',
  )
})

t('模型卡头部 .model-head 必须在所有宽度允许换行（否则「删除」右半截被静默裁掉）', () => {
  // 实测缺陷（2026-10-21，390px 视口）：这一行塞了「名称 + Model ID + 默认标 + 引用徽标 +
  // 状态标 + 圆点 + 修改 + 删除（N 处引用）」，其中 `.mh-refs` / `.mh-dot` / 两个 `.btn.small`
  // 都是 `flex:none`（不可收缩），名称有 `max-width:40%` 下限、Model ID 是 `flex:1` 也压不到零。
  // 整行需要 430px，而 `.settings-panel` 是 `overflow-x:hidden` → 右端 40px 被直接裁掉，
  // 被裁的正是「删除（1 处引用）」的右半截。页面上看不出任何异常：没有横向滚动条，
  // `document.scrollWidth` 也不超标，而 `.main` 的 overflow:hidden 让那 40px 永远够不到。
  //
  // 与 `.composer-bar` 同一条不变量：flex 工具条必须在**所有宽度**允许换行，
  // 不得只在某个窄屏断点补 `flex-wrap`（781–1250px 那一档会静默溢出）。
  // 反向对照：删掉主规则里的 `flex-wrap: wrap`，本条即红。
  // 真实渲染侧的另一半守卫在 `scripts/dom-check.mjs`（390/901px 逐分区量 scrollWidth）。
  const b = block('.model-head')
  assert.ok(/display:\s*flex/.test(b), '前提变了：.model-head 不再是 flex 行，此守卫要重新评估')
  assert.ok(
    /flex-wrap:\s*wrap/.test(b),
    '.model-head 是装了十来个不可收缩项的 flex 行，窄屏上必须换行：不换行就整行溢出，' +
      '右端「删除」被 .settings-panel 的 overflow-x:hidden 裁掉（点不到、也读不全）。',
  )
})

t('模型弹窗：动作条常驻可见，正文独占滚动（否则「保存修改」被挤出可视区）', () => {
  // 实测缺陷（2026-10-21，1440×900）：`.modal.wizard` 整份是滚动容器
  // （`max-height:88vh; overflow-y:auto`），「修改模型」弹窗实测 scrollHeight 1368 /
  // clientHeight 831 —— 「取消 / 设为默认 / 保存修改」全在折叠线以下。改完上下文窗口或
  // 思考强度后要往下滚才找得到保存，而滚动过程中没有任何迹象表明下面还有按钮。
  //
  // 修法：弹窗变 flex 列、正文独占滚动、动作条 `flex:none`。三条声明互相依赖：
  // 只给 `.wizard-body` 加 `overflow-y:auto` 而不给 `min-height:0`，flex 子项默认
  // `min-height:auto` 会被内容撑高，于是它根本不滚、整个弹窗又溢出（与 `.settings-main`
  // 处同一条教训）。
  // 反向对照：删掉 `.wizard-body` 的 `min-height: 0` → 本条即红。
  const modal = block('.modal.wizard')
  assert.ok(/display:\s*flex/.test(modal), '前提变了：.modal.wizard 不再是 flex 列，此守卫要重新评估')
  assert.ok(/flex-direction:\s*column/.test(modal), '.modal.wizard 必须是纵向 flex 列')
  assert.doesNotMatch(
    modal,
    /overflow-y:\s*auto/,
    '弹窗本身不得再滚动：滚动交给 .wizard-body，否则动作条会跟着内容滚出可视区',
  )
  const body = block('.wizard-body')
  assert.ok(/overflow-y:\s*auto/.test(body), '.wizard-body 是唯一滚动区')
  assert.ok(
    /min-height:\s*0/.test(body),
    '.wizard-body 必须 min-height:0：flex 子项默认 min-height:auto 会被内容撑高，' +
      '于是它不滚、整个弹窗再次溢出（动作条又被挤出去）。',
  )
  const foot = block('.wizard-foot')
  assert.ok(
    /flex:\s*none/.test(foot),
    '.wizard-foot 必须 flex:none：可收缩时它会被正文挤扁，「保存修改」被压出可视区。',
  )
})

t('目标条首行：操作按钮组不可收缩，摘要负责让位（窄屏按钮始终可点）', () => {
  // Trae 样式目标条首行：靶心 + 标题 + 摘要 + 4 个图标按钮（编辑/停止/删除/展开）。
  // 窄屏上唯一可牺牲的是摘要（省略号）；按钮组若可收缩会被挤出卡片右端，被 .main 的
  // overflow:hidden 裁掉（点不到，与 `.composer-bar` 同一处事故）。
  // 反向对照：把 `.gb-actions` 的 flex:none 去掉，本条即红。
  // 不用 block()：窄屏媒体查询里也有一条 `.gb-head { gap: 6px }`，会先被匹配到。
  const headRules = [...css.matchAll(/\.gb-head\s*\{([^}]*)\}/g)].map((m) => m[1])
  assert.ok(
    headRules.some((b) => /display:\s*flex/.test(b)),
    '前提变了：.gb-head 不再是 flex 行，此守卫要重新评估',
  )
  const actions = block('.gb-actions')
  assert.ok(
    /flex:\s*none/.test(actions),
    '.gb-actions 必须 flex:none：窄屏上要牺牲的是摘要，不是右端的编辑/停止/删除/展开按钮。',
  )
})

t('目标条摘要必须是唯一可伸缩项（flex-basis:0 + min-width:0），否则会撑爆首行', () => {
  // 与旧版 .gb-title 同一条排版教训：摘要只有 nowrap 而无 flex-basis:0 时，假想主尺寸
  // 等于整段目标的文字宽度（一两千 px），会把按钮组挤出卡片。`flex:1 1 0` 让它按
  // 「零宽 + 可增长」参与排版，超出部分省略号。
  // 反向对照：把 `flex: 1 1 0` 改回不写 flex（或 `flex: 0 1 auto`），本条即红。
  const b = block('.gb-sum')
  assert.ok(
    /flex:\s*1\s+1\s+0/.test(b),
    '.gb-sum 必须是唯一可伸缩项（flex: 1 1 0），否则长目标摘要会把按钮组挤出首行。',
  )
  assert.ok(
    /min-width:\s*0/.test(b),
    '.gb-sum 需要 min-width:0 才能收缩到省略号（否则 min-content 兜住整段文字）。',
  )
  assert.ok(
    /white-space:\s*nowrap/.test(b),
    '.gb-sum 必须 nowrap（单行省略），换行会让卡片变高。',
  )
})

t('目标条宽度口径必须与输入区一致（否则目标 UI 比输入框宽出一大截）', () => {
  // 实测（1920px 窗口）：规则只写了 `margin: 0 0 8px` 时目标条宽 1662px
  // 铺满主区，而 `.composer` 是 900px 居中 —— 目标条比输入框宽 762px，左右两端都
  // 对不齐（用户报的「goal 相关 UI 宽度与界面不一致」）。
  // 反向对照：注掉 .goal-bar 的 `width: 100%` 或改成别的 max-width，本条即红。
  const cw = /max-width:\s*(\d+)px/.exec(block('.composer'))
  assert.ok(cw, '前提变了：.composer 不再写 max-width，限宽基准没了，此守卫要重新评估')
  // `.notice-bar`（失联横幅/错误/状态提示）同样是输入区正上方的常驻条子，同一口径。
  for (const sel of ['.goal-bar', '.notice-bar']) {
    const b = block(sel)
    assert.ok(
      hasWidth(b),
      `${sel} 必须写死 width：.main 是 flex 列，单写 \`margin: 0 auto\` 会顶掉子项的 stretch，` +
        '条子按内容定宽，窄屏会撑出屏幕（与 .undo-bar / .queue-bar 同一处事故）。',
    )
    const mw = /max-width:\s*(\d+)px/.exec(b)
    assert.ok(mw, `${sel} 缺 max-width：宽屏上会拉满主区，比输入框宽出几百像素。`)
    assert.equal(
      mw[1], cw[1],
      `${sel} 的 max-width 必须与 .composer 一致（${cw[1]}px），否则它与输入区两端对不齐。`,
    )
  }
})

t('html/body 必须给最低宽度兜底（窗口再窄就整页横向滚动，而不是继续压碎布局）', () => {
  const htmlBody = block('html, body')
  assert.ok(
    /min-width:\s*\d+px/.test(htmlBody),
    '缺 min-width 兜底：窗口可以一直被压缩，窄到一定程度所有布局都退化成不可读的碎片。' +
      '360px 是手机端（1080×2420 @DPR3）的 CSS 宽度，也是窄屏布局的可用下限。',
  )
})

t('窄屏 token 面板不得是固定宽（否则会挤掉会话标题）', () => {
  const hit = narrow700().some((b) => /\.tokens-chip\s*\{[^}]*flex:\s*0\s+1/.test(b.body))
  assert.ok(
    hit,
    '在 ≤700px，.tokens-chip 必须允许收缩（flex: 0 1 auto + min-width:0）：它是 flex:none 时' +
      '固定占 202px，而 .chat-title 是 0 1 auto，360px 顶栏上标题被压到 64px（约 4 个字）。',
  )
})

t('目标报告 .gb-report 必须有界且可滚动（否则展开的报告下半截够不到）', () => {
  // 实测缺陷（2026-10-09，1920×947 窗口）：展开的 `.gb-report` 高 1333px、目标条整卡 1445px，
  // 而 `.goal-bar` 位于 `.main`（`overflow:hidden`）内的输入区之上 —— 超出的 624px 被直接裁掉；
  // 且 `.gb-report` / `.goal-bar` 都没有滚动容器 → 报告下半截**滚不到**（不是不好滚，是滚不了）。
  // 修法：限高 + 内部滚动。
  //
  // ⚠ 这一条**只适用于 `.gb-report`**：它落在 `.main`（`overflow:hidden`）内、输入区之上，
  // 是**唯一**能滚的容器，所以必须自己限高。结论卡正文与它的情况相反 —— 卡片在 `.messages`
  // （`overflow-y:auto`）之内，会话流就是它的滚动容器，因此结论卡**不得**限高（见下一条）。
  // 反向对照：注掉主规则里 `.gb-report` 的 `max-height`/`overflow-y`，本条即红。
  //
  // ⚠ 不能用 `block('.gb-report')`：该 helper 取**第一个**匹配，而窄屏媒体查询里也有
  // 一条 `.gb-report { max-height: 80vh }`（它在文件里更靠前），拿到的会是那一条。
  // 因此这里在**全量 CSS** 上找一个同时含 `max-height:Nvh` 与 `overflow-y:auto|scroll` 的
  // `.gb-report` 主规则块。
  const rule = [...css.matchAll(/\.gb-report\s*\{([^}]*)\}/g)].map((m) => m[1])
  const main = rule.find((b) => /max-height:\s*\d+vh/.test(b) && /overflow-y:\s*(auto|scroll)/.test(b))
  assert.ok(
    main,
    '.gb-report 缺「限高 + 纵向滚动」的主规则：不限高时报告按内容撑高被 .main 的 overflow:hidden 裁掉，' +
      '而它又是唯一能滚的容器 —— 展开的报告下半截够不到。',
  )
})

t('结论卡正文不得限高或内层滚动（「任务结论」与「目标达成」两张卡必须完整展开）', () => {
  // 需求（2026-10-10）：卡片要完整展开，读交付结论不该再滚一个小框。
  // 旧实现是 `max-height:70vh; overflow-y:auto`（窄屏 80vh），把结论截成七成屏的一块；
  // 卡片本来就在 `.messages`（`overflow-y:auto`）里，纵向溢出由会话流这一个容器承担，
  // 再加一层内层滚动区纯属多余，且会让尾部内容藏在第二层滚动条后面。
  //
  // 反向对照：把 `max-height: 70vh; overflow-y: auto` 加回任一
  // `.conclusion-card .conclusion-body` 块（含 ≤700px 媒体查询），本条即红。
  //
  // ⚠ 不能只看 `.conclusion-card .conclusion-body` 这一个选择器：回归可能落在**任何**
  // 「选中卡片正文」的规则里（基类 `.conclusion-body`、媒体查询里的覆盖、或
  // `.conclusion-card .conclusion-body`），也曾在 ≤700px 媒体查询里单独覆盖过限高。
  // 因此扫**全量 CSS 的所有叶子规则**，凡是选择器提到 conclusion 的，一律不许限高。
  // 这样「没有匹配块」不会让守卫退化：真正的判据是「没有任何规则给结论卡正文加限高/内滚」，
  // 而不是「存在某条规则且它不限高」。
  //
  // 必须先去掉注释再扫：选择器段是「上一个 `}` 到 `{` 之间的全部文本」，注释会一并被
  // 吃进去 —— 实测 `.gb-report` 上方那条注释里写着「结论卡正文」，会让它被误判成
  // 「提到 conclusion 的规则」而假红。
  const bare = css.replace(/\/\*[\s\S]*?\*\//g, '')
  const rules = [...bare.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .map((m) => [m[1].trim(), m[2]])
    .filter(([sel]) => sel.includes('conclusion'))
  assert.ok(
    rules.length > 0,
    '前提变了：styles.css 里已找不到任何提到 conclusion 的规则，此守卫要重新评估。',
  )
  for (const [sel, body] of rules) {
    assert.ok(
      !/max-height\s*:/.test(body),
      `结论卡相关规则不得写 max-height（卡片要完整展开，不截成七成屏）：${sel} {${body.trim()}}`,
    )
    assert.ok(
      !/overflow-y\s*:\s*(auto|scroll)/.test(body),
      `结论卡相关规则不得做纵向滚动容器（会话流已经是唯一的滚动区）：${sel} {${body.trim()}}`,
    )
  }
  // 折叠态仍必须能收起（两条路径都要在：头部的开关 + `display:none`）
  assert.ok(
    /\.conclusion-card\.collapsed\s+\.conclusion-body\s*\{\s*display:\s*none/.test(css),
    '结论卡折叠态丢了 `display:none`：点标题栏收起后正文仍会显示。',
  )
})

console.log(`\n全部 ${n} 个用例通过`)
