// 设置页「改完就落盘」的**契约**护栏（静态读源码，不启浏览器）。
//
// 为什么值得钉：这段历史上翻过车。曾经是「三处互不指认的未保存指示」——内容区标题旁的
// `.dirty-tag`、底部含义含糊的 `取消`、以及一句写着「弹窗底部」的陈旧说明；中间一版收敛成
// 底部保存条（状态 + 放弃改动 + 保存），但那是**整页共用一个草稿**换来的：
//   • 草稿活在前端 state 里，用户以为改了就改了，实际没落盘；
//   • 「未保存」要靠前端逐字段与基线比较，判定写错一次就常亮（旧实现正是拿草稿跟草稿比）；
//   • 离开、切分区、页面被替换，都得额外处理「草稿怎么办」。
// 现在改成**每次改动立即 PUT**：模型弹窗的「保存修改」、用途下拉、失效引用清除都当场落盘，
// 于是「保存 / 放弃改动 / 未保存改动」这一整套 UI 连同它的宿主状态一起删除。
//
// 因此这条契约必须同时满足：
//  ① 底部的保存条**不存在**（连同 `draftStatus` / `放弃改动` / `离开确认条`）；
//  ② 模型编辑是**弹窗**（与新建向导并列，同一个「修改」入口）；
//  ③ 用途绑定与失效引用的写入走**同一个** `putSettingsNow`（即时落盘，失败不动界面读数）；
//  ④ 关闭设置页不再需要复位草稿（没有草稿）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'
const APP = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
const GENERAL = readFileSync(new URL('./settingsGeneral.jsx', import.meta.url), 'utf8')
// 设置页**外壳**（2026-10-20 从 App.jsx 抽出）：左栏导航 + 右栏头部。
// 「返回应用」按钮住在这里，因此关页相关的断言要读它。
const SHELL = readFileSync(new URL('./settingsShell.jsx', import.meta.url), 'utf8')
const GOAL = readFileSync(new URL('./settingsGoal.jsx', import.meta.url), 'utf8')
const MODEL = readFileSync(new URL('./settingsModelPanel.jsx', import.meta.url), 'utf8')
const CARDS = readFileSync(new URL('./settingsCardsModel.jsx', import.meta.url), 'utf8')
const CSS = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 取一段源码（从 `startMarker` 往后到 `endMarker` 首次出现）。
/// 这里只需要「某段里不得出现某个字符串」，因此用最朴素的切片即可。
function slice(startMarker, endMarker, text = APP) {
  const from = text.indexOf(startMarker)
  assert.ok(from > 0, `找不到起点：${startMarker}`)
  const to = text.indexOf(endMarker, from + startMarker.length)
  assert.ok(to > from, `找不到终点：${endMarker}`)
  return text.slice(from, to)
}

/// 取一个顶层 `function name(...)` 的**完整**函数体（按大括号配对，不靠行尾缩进）。
/// 必须先跳过**参数表**里的花括号（如 `{ onFail }` 解构），否则会在那里就把深度归零。
/// 也支持 `const name = async (...) => {` 这种箭头写法（模型分区的两个落盘 handler 就是）。
function body(name, text = APP) {
  const decl = new RegExp(`(?:async )?function ${name}\\(`)
  const arrow = new RegExp(`(?:const|let|var) ${name}\\s*=\\s*(?:async\\s*)?\\(`)
  const m = decl.exec(text) || arrow.exec(text)
  assert.ok(m, `找不到函数：${name}`)
  const at = m.index
  // 从函数名后的第一个 `(` 开始跳过参数表（括号配对，忽略字符串里的括号不是问题——参数表里没有）
  const paren = text.indexOf('(', m.index + m[0].length - 1)
  let pdepth = 0
  let i = paren
  for (; i < text.length; i++) {
    if (text[i] === '(') pdepth++
    else if (text[i] === ')') {
      pdepth--
      if (pdepth === 0) break
    }
  }
  const open = text.indexOf('{', i)
  assert.ok(open > i, `找不到函数体起始：${name}`)
  let depth = 0
  for (i = open; i < text.length; i++) {
    if (text[i] === '{') depth++
    else if (text[i] === '}') {
      depth--
      if (depth === 0) return text.slice(at, i + 1)
    }
  }
  assert.fail(`函数体大括号不配对：${name}`)
}

t('底部保存条必须整份删除（连同草稿状态）', () => {
  assert.doesNotMatch(APP, /settings-foot/, '保存条 DOM 已删除；加回来又是「改了没落盘」')
  assert.doesNotMatch(APP, /draftStatus/, '状态文案是保存条的一部分，应一并删除')
  assert.doesNotMatch(APP, /放弃改动/, '「放弃改动」随草稿机制一起删除')
  assert.doesNotMatch(APP, /leaveConfirm/, '离开确认条随草稿机制一起删除')
  assert.doesNotMatch(APP, /draftTab|dirtyScopes|draftsDirty|dirtyText/, '脏判定的派生变量应一并删除')
  // 样式也要一起删，否则留下死规则（`.settings-foot-status` / `.ok` 那几条）
  assert.doesNotMatch(CSS, /\.settings-foot/, '样式要一起删，否则留下死规则')
})

t('保存条时期的两处 UI 不得借尸还魂', () => {
  assert.doesNotMatch(APP, /dirty-tag/, '标题旁那个孤立标记早已删除；加回来又是两处互相指认不了')
  assert.doesNotMatch(CSS, /\.dirty-tag/, '样式同理')
  assert.doesNotMatch(APP, /settingsBusy|saveNote|flashSavedNote|clearSaveNote/, '保存在途/回执只服务于保存条，应一并删除')
  assert.doesNotMatch(APP, /discardDrafts|saveSettings\b/, '放弃/保存这两个动作的入口都没了')
})

t('后端写入只有一条路径：putSettingsNow（立即落盘 + 重读）', () => {
  assert.match(APP, /async function putSettingsNow\(patch, \{ onFail \} = \{\}\)/, '必须有唯一的即时写入函数')
  const fn = body('putSettingsNow')
  assert.match(fn, /await putSettings\(patch\)/, '它必须真的 PUT')
  assert.match(fn, /setSettings\(await getSettings\(/, '写成功后必须重读服务端当读数（后端会归一化）')
  // 用途绑定与失效引用必须走它，而不是本地 setSubDraft 那套草稿
  assert.doesNotMatch(APP, /setSubDraft/, '用途绑定草稿已删除：它正是「没有草稿」这条契约的反面')
})

t('模型编辑是弹窗，且与新建向导并列（两个弹窗各管一件事）', () => {
  assert.match(CARDS, /export function ModelDialog\(/, '必须有独立的编辑弹窗组件')
  assert.match(CARDS, /export function ModelWizard\(/, '新建向导仍在')
  // 列表只渲染卡片，卡里不得再有可展开的表单
  const list = slice('export function ModelLibraryList', 'export { KIND_CHAT', CARDS)
  assert.match(list, /onEdit=/, '列表必须把「修改」交给调用方（由它弹窗）')
  assert.doesNotMatch(list, /open=|onToggle=/, '卡片不再有展开态：编辑走弹窗')
  assert.doesNotMatch(CARDS, /className=\"model-body\"/, '内联展开表单已删除')
  // App 侧渲染两个弹窗
  assert.match(APP, /\{addWizard && \(\s*<ModelWizard/, '新建向导仍然渲染')
  assert.match(APP, /\{modelDialog && settings && \(\s*<ModelDialog/, '编辑弹窗必须渲染')
  // 卡片的「修改」由模型分区视图接（2026-10-15 该块抽成 settingsModelPanel.jsx）；
  // 同时钉住 App 仍然挂载这个视图——搬走 ≠ 断开（抽块当天先红的就是这一条）。
  assert.match(MODEL, /onEdit=\{openModelDialog\}/, '卡片的「修改」应打开编辑弹窗')
  assert.match(APP, /settingsTab === 'model'[\s\S]{0,200}?<SettingsModelPanel/,
    'App.jsx 必须在 model 分区渲染 <SettingsModelPanel（否则整个分区消失）')
})

t('编辑弹窗的改动只活在弹窗草稿里：点保存才写回', () => {
  const save = body('saveModelDialog')
  assert.match(save, /putSettingsNow\(\{ llm_models: models, llm_active: settings\?\.llm_active \|\| '' \}\)/, '整份写回 llm_models，并显式带上 llm_active')
  // 思考四字段必须显式带上（缺字段 = 后端按默认处理 = 静默重置用户配置）
  assert.match(save, /thinkingPayload\(d\.draft\)/, '草稿的思考四字段必须写回')
  assert.match(save, /thinkingPayload\(m\)/, '未编辑的模型也要带上思考四字段（后端整份覆盖）')
  // onChange 只改弹窗 state，不碰 settings
  const patch = body('patchModelDialog')
  assert.doesNotMatch(patch, /setSettings\(/, '输入不得直接写 settings：那是「弹窗取消不掉」的写法')
})

t('关闭设置页不再需要复位草稿', () => {
  const close = body('closeSettings')
  assert.doesNotMatch(close, /setSettings\(/, '没有草稿可复位：改动都已落盘')
  // 「返回应用」按钮住在**设置页外壳**里（2026-10-20 从 App.jsx 抽成 settingsShell.jsx）。
  // 断言要跟着搬迁走：它把「这段 UI 现在住哪」变成一次显式决定，而不是静默失效。
  assert.match(SHELL, /onClick=\{closeSettings\}/, '「返回应用」直接关页（不再有确认条）')
  assert.doesNotMatch(SHELL, /requestCloseSettings/, '确认路径随草稿机制一起删除')
  assert.doesNotMatch(APP, /requestCloseSettings/, '确认路径随草稿机制一起删除')
  // 只删不接 = 功能凭空消失，而四道静态检查全都放行（引用确实「有导入」）。
  // 因此必须同时断言 App 真的渲染了外壳、并把 closeSettings 传了进去。
  //
  // 判据用**边界匹配**（后面必须是空白或 `>`），不能用 `includes('<SettingsShell')`：
  // 实测把标签改名成 `<SettingsShellREMOVED` 时子串判定**仍然通过**——那正是
  // 「删掉/改名这种最该被拦住的改动不会让门禁变红」的假绿（本仓铁律 4）。
  assert.match(APP, /<SettingsShell[\s>]/, 'App 必须渲染设置页外壳（搬走却接不上 = 「返回应用」点了没反应）')
  assert.match(APP, /closeSettings=\{closeSettings\}/, '外壳必须真的收到 closeSettings')
})

t('禁用的按钮必须看得出禁用（否则用户会去点一个不会响应的按钮）', () => {
  assert.match(CSS, /\.btn:disabled\s*\{[^}]*opacity/, '`.btn:disabled` 必须压暗——.btn.primary 是渐变背景，没这条就与可点的一模一样')
  assert.match(CSS, /\.btn:hover:not\(:disabled\)/, '悬停高亮要排除禁用态')
  assert.match(CSS, /\.btn\.danger:hover:not\(:disabled\)/, '危险按钮同理')
})

t('每个「改完不点保存」的分区都必须真的落盘', () => {
  // 删掉底部保存条后，**所有**分区都是「改了就落盘」。若某个分区还走裸 `setSettings`，
  // 它的修改就只活在前端内存里——而界面上完全看不出区别（值确实变了，一刷新就没）。
  // 因此逐分区断言：它们的输入控件带 onBlur/onChange 里的 `putSettingsNow`。
  //
  // ⚠️ 断言要**跟着搬迁走**：2026-10-15 把「常规」抽成 `settingsGeneral.jsx`、「提问与目标」
  // 抽成 `settingsGoal.jsx` 后，原来只读 App.jsx 的写法立刻变红（这正是搬迁口径第 4 条要求的
  // ——它把「这段 UI 现在住哪」变成一次显式决定）。下面按分区给出它实际住的文件。
  //
  // ⚠️ **清单要与分区里的输入框一一对应**：2026-10-15 做反向对照时发现
  // `goal_token_budget` 从来没在这张表里 —— 把它那行的落盘调用删掉，本条照旧全绿。
  // 即「漏登记一个输入框」= 该输入框的落盘没有任何守卫（而它是破坏性最强的一个：
  // 耗尽即判目标失败）。新增「改了就落盘」的输入框时**必须同时在此登记**。
  const rows = [
    [GENERAL, 'putSettingsNow({ skills_dir: e.target.value })', '常规：技能目录'],
    [GENERAL, 'putSettingsNow({ write_sandbox: e.target.value })', '常规：写路径限制'],
    [GOAL, 'putSettingsNow({ ask_timeout_secs:', '提问与目标：提问超时'],
    [GOAL, 'putSettingsNow({ goal_max_turns:', '提问与目标：轮数上限'],
    [GOAL, 'putSettingsNow({ goal_retry_attempts:', '提问与目标：轮级失败重试次数'],
    [GOAL, 'putSettingsNow({ goal_resume_turns:', '提问与目标：恢复时追加轮数'],
    [GOAL, 'putSettingsNow({ goal_ask_timeout_secs:', '提问与目标：目标内提问超时'],
    [GOAL, 'putSettingsNow({ goal_token_budget:', '提问与目标：token 预算'],
    [GOAL, 'putSettingsNow({ subagent_max_concurrency:', '提问与目标：子代理全进程并发上限'],
    [GOAL, 'putSettingsNow({ subagent_max_depth:', '提问与目标：子代理最大嵌套深度'],
    [GOAL, 'putSettingsNow({ subagent_max_runs_per_root:', '提问与目标：单根委派预算'],
  ]
  for (const [src, hook, label] of rows) {
    assert.ok(src.includes(hook), `${label} 必须在失焦/变更时落盘，而不是只 setSettings：${hook}`)
  }
  // 反向对照口径：把上表任一项对应输入框的 onBlur 去掉 → 本条必须红并点名。
  // （2026-10-15 实测：5 条逐一去掉落盘调用，均变红；漏登记 goal_token_budget 时它曾不红。）
  //
  // 而「清单本身漏登记」由下面这段机械守卫堵住：把**两个表单文件里实际的落盘点**与上表比对。
  // 没有它，新增一个「改了就落盘」的输入框时上表不会自动跟上 —— 那正是
  // goal_token_budget 曾经缺守卫的原因（漏登记 = 该输入框没有任何断言）。
  const declared = new Set(
    rows.map(([, hook]) => /putSettingsNow\(\{\s*([a-z_]+):/.exec(hook)?.[1]).filter(Boolean),
  )
  for (const rel of ['./settingsGeneral.jsx', './settingsGoal.jsx']) {
    const src = readFileSync(new URL(rel, import.meta.url), 'utf8')
    for (const m of src.matchAll(/putSettingsNow\(\{\s*([a-z_]+):/g)) {
      assert.ok(
        declared.has(m[1]),
        `${rel} 里的 ${m[1]} 是「改了就落盘」的输入，但本用例的上表没登记它 → 它没有任何守卫；请补一行`,
      )
    }
  }
  // 局域网开关（LanCard 的 onPatch）：写本地读数的同时必须 PUT
  const lan = slice('onPatch={(p) => {', '}}', GENERAL)
  assert.match(lan, /putSettingsNow\(p\)/, '局域网开关必须一改就落盘（它不能等失焦）')

  // 模型分区的两处落盘（用途下拉修改 / 清除失效引用）住在 App.jsx 的 handler 里，
  // 不是 JSX 输入框（没有 onBlur 可查），因此单独断言 —— 2026-10-15 实测：
  // 删掉它们后 `npm test` 只报 check-undefined（因为 putSettingsNow 变未使用），
  // **没有任何语义守卫报「它不落盘了」**（失败信息只说「未声明引用」，指不到这里）。
  // 这两条路径的现象与 goal_token_budget 同类：界面值确实变了，刷新就没了。
  const pick = body('pickPurposeModel')
  assert.match(pick, /await putSettingsNow\(\s*\{ llm_active: bindings\.llm_active, subagent_models: bindings\.subagent_models \}/,
    '用途下拉必须当场落盘（没有草稿，也没有保存按钮）')
  assert.match(pick, /onFail:/, '落盘失败必须回滚乐观更新，否则界面会显示一个服务端并不认可的值')
  const clear = body('clearPurposeBinding')
  assert.match(clear, /putSettingsNow\(\{ llm_active: bindings\.llm_active, subagent_models: bindings\.subagent_models \}\)/,
    '清除失效引用必须当场落盘')
})

t('编辑弹窗的回调必须全部接上（漏一个就是「点了没反应」或整页白屏）', () => {
  // 真实事故：`onSetDefault` 没接上时，弹窗里那个按钮点了抛 `TypeError: onSetDefault is not a function`，
  // 而静态检查、单测、构建全绿 —— 只有真浏览器点一下才能发现。因此这里逐个断言。
  const render = slice('{modelDialog && settings && (', '/>', APP)
  for (const prop of ['onChange={patchModelDialog}', 'onCancel={() => setModelDialog(null)}', 'onSave={saveModelDialog}', 'onSetDefault={setActiveModel}']) {
    assert.ok(render.includes(prop), `ModelDialog 渲染处缺 ${prop}`)
  }
  // 组件侧声明的每个必填回调都要在渲染处出现（两边名字一致，才不会被“传了但叫别的名字”绕过去）
  const dlg = slice('export function ModelDialog(', ') {', CARDS)
  for (const name of ['onChange', 'onCancel', 'onSave', 'onSetDefault']) {
    assert.match(dlg, new RegExp(`\\b${name}\\b`), `ModelDialog 声明了 ${name}，渲染处必须传`)
  }
})

t('模型目录候选列表默认收起，且必须能收起（否则盖住要改的字段）', () => {
  // 实测缺陷（2026-10-21，1440×900）：「修改模型」弹窗打开时会按已填 Model ID 预查一次
  // 目录，`deepseek-v4.1-flash` 实测匹配 6 条候选；`.cat-list` 最高 220px，而弹窗首屏
  // 只有约 830px。于是用户一进来先看到一长串候选，真正要改的上下文窗口 / 最大输出 /
  // 能力 / 思考强度全被推到折叠线以下（modal scrollHeight 1368 / clientHeight 831）。
  //
  // 判据：候选列表的渲染受 `catalogOpen` 控制，且两处入口（新建 / 修改）打开时都置 false。
  // 反向对照：把 `results.length > 0 && catalogOpen` 改回 `results.length > 0` → 本条即红。
  assert.match(
    CARDS,
    /results\.length > 0 && catalogOpen/,
    '候选列表必须受展开态控制：无条件渲染时它会一直占着首屏',
  )
  assert.match(CARDS, /onCatalogToggle/, '必须给出收起/展开入口（否则收起后没法再打开）')
  // 只能有一个「展开态」来源：两个弹窗都从 props 接 catalogOpen，不得各存一份 state。
  for (const fn of ['ModelDialog', 'ModelWizard']) {
    assert.match(CARDS, new RegExp(`export function ${fn}\\(`), `前提变了：${fn} 不存在`)
  }
  assert.equal(
    (CARDS.match(/useState/g) || []).length,
    0,
    '模型卡/弹窗是纯受控组件：不得自带 useState（展开态由 App 持有）',
  )
  // 两处打开动作都必须复位为收起
  const opens = ['openModelDialog', 'startAddModel'].map((n) => body(n))
  for (const [i, name] of ['openModelDialog', 'startAddModel'].entries()) {
    assert.match(
      opens[i],
      /setCatalogOpen\(false\)/,
      `${name} 必须把候选列表复位为收起：否则上一次弹窗的展开态会被带进来`,
    )
  }
})

await runCases(cases)
