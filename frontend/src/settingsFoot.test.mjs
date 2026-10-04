// 设置页保存条的**契约**护栏（静态读源码，不启浏览器）。
//
// 为什么值得钉：保存条是「未保存」这件事在界面上唯一的落点，而它此前由三处互不指认的东西
// 各说一句——内容区标题旁的「未保存」标记、底部的「取消 / 保存」、以及一句写着「弹窗底部」
// 的陈旧说明（设置早在全屏化时就不是弹窗了）。三者关系只能靠猜：标记常亮（判定拿草稿跟
// 自己比），而「取消」既可能指关页也可能指丢弃编辑（它其实只关页，草稿还留在内存里，
// 聊天界面会拿这份没保存的模型配置当已保存值用）。
//
// 因此这条保存条必须同时满足：
//  ① 状态与按钮同处一行（不必跨屏做关联）；
//  ② 「未保存」来自**与已保存基线逐字段比较**；
//  ③ 离开有未保存改动时先确认，不静默丢编辑；
//  ④ 草稿型分区与即时生效分区在同一位置说清自己的性质。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const APP = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
const CSS = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')
const MODEL = readFileSync(new URL('./settingsModel.js', import.meta.url), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/// 保存条那一段 JSX（`<footer>` 到 `</footer>`）：只在这段里断言按钮与文案，
/// 免得把别处的「取消」（目录选择器、插件编辑表单）也扫进来。
function foot() {
  const start = APP.indexOf('<footer className="settings-foot">')
  const end = APP.indexOf('</footer>', start)
  assert.ok(start > 0 && end > start, 'App.jsx 里找不到设置页保存条（.settings-foot）')
  return APP.slice(start, end)
}

t('未保存标记只在保存条里，不再挂到内容区标题旁', () => {
  assert.doesNotMatch(APP, /dirty-tag/, '标题旁那个孤立标记已删除；加回来又是两处互相指认不了')
  assert.doesNotMatch(CSS, /\.dirty-tag/, '样式要一起删，否则留下死规则')
  assert.match(foot(), /settings-foot-status/, '状态必须落在保存条里')
})

t('保存条同时给出「放弃改动」与「保存」，不再有一个含义含糊的「取消」', () => {
  const f = foot()
  assert.match(f, /放弃改动/, '要有一个只表示「丢弃编辑」的按钮')
  assert.match(f, /onClick=\{saveSettings\}/, '要有保存按钮')
  assert.doesNotMatch(f, /取消/, '「取消」既可能指关闭页面也可能指丢弃编辑，一个按钮不能有两个含义')
})

t('保存条说清当前状态：有改动 / 没有改动 / 本页即时生效 / 判不了', () => {
  const from = APP.indexOf('const draftStatus =')
  const status = APP.slice(from, APP.indexOf('const draftStatusWarn'))
  assert.ok(from > 0 && status.length > 0, '找不到保存条的状态文案（draftStatus）')
  assert.match(status, /有未保存的改动/, '必须有明确的「有改动」文案')
  assert.match(status, /没有未保存的改动/)
  assert.match(status, /本页改动即时生效，无需保存/, '不是草稿型的分区要说明自己不需要保存')
  assert.match(status, /无法判断是否有未保存的改动/, '读不到基线时不得谎称「没有改动」')
  assert.match(foot(), /\{draftStatus\}/, '保存条必须渲染这段状态文案')
})

t('未保存判定必须与已保存基线比，不得拿草稿跟自己比', () => {
  // 被扫的名字一律用字符串拼正则：直接写正则字面量会把标识符暴露在「代码」里，
  // 让 check-imports 误判为「用了没导入」（正则字面量不被剥除）。
  assert.match(MODEL, new RegExp('export function settingsDirtyScopes\\(saved, draft, subDraft\\)'))
  assert.match(APP, new RegExp('settingsDirtyScopes\\(settingsSaved, settings, subDraft\\)'), '基线必须是服务端读回来的那份')
  assert.doesNotMatch(APP, new RegExp('modelsChanged\\(settings,'), '旧写法（草稿 vs 草稿）不得复活：它让「未保存」常亮')
})

t('草稿非空时「返回应用」先确认，不静默丢编辑', () => {
  assert.match(APP, /onClick=\{requestCloseSettings\}/, '返回按钮必须走确认路径')
  assert.match(APP, /if \(draftsDirty\) \{ setLeaveConfirm\(true\); return \}/)
  assert.match(foot(), /丢弃并返回/, '确认条要给出明确的出口')
})

t('保存成功后留在本页：脏→净的转变必须看得见', () => {
  assert.match(APP, /flashSavedNote\(\)/, '保存成功要给回执')
  const save = APP.slice(APP.indexOf('async function saveSettings()'))
  const body = save.slice(0, save.indexOf('async function rotateLanTokenAndShow'))
  assert.ok(body.length > 100, '没找到 saveSettings 的函数体')
  assert.doesNotMatch(body, /setShowSettings\(false\)/, '保存不得顺手关页')
})

t('文案不得再提「弹窗底部」（设置页早已是全屏页面）', () => {
  assert.doesNotMatch(APP, /弹窗底部/)
})

t('一页只能有一个「保存」：保存条的草稿按钮必须带守卫', () => {
  // 「项目工具开关」这类分区的主操作在头部（保存工具开关，写 .coder/tools.json），
  // 保存条里那个「保存」在那种页上点了什么也不会发生——两个保存按钮并列时，
  // 用户只能问「两个都要点吗」。因此它必须只在草稿型分区或确有草稿时出现。
  const f = foot()
  const guard = f.indexOf('(draftTab || draftsDirty) &&')
  assert.ok(guard > 0, '草稿按钮必须有「草稿型分区或有草稿」这个守卫')
  assert.ok(f.indexOf('放弃改动') > guard, '「放弃改动」必须在守卫之内')
  assert.ok(f.indexOf('onClick={saveSettings}') > guard, '「保存」必须在守卫之内')
  assert.ok(guard > f.indexOf('{draftStatus}'), '状态行无论如何都要显示（它本身就是「本页无需保存」的说明）')
  // 站在非草稿分区却带着草稿时，这个按钮必须**自报家门**：一页上可能同时有
  // 「保存工具开关」（写 .coder/tools.json）与它，而它写的是模型/常规的草稿。
  assert.match(f, /draftTab \? '保存' : `保存（\$\{dirtyText\}）`/, '非草稿分区上的保存按钮要写明它保存的是哪个分区')
  // 头部各分区的主操作不得被合并到保存条里（两个位置各管各的事，不能互相取代）
  const head = APP.slice(APP.indexOf('<header className="settings-head">'), APP.indexOf('</header>'))
  assert.match(head, /saveToolPolicy/, '工具分区的主操作仍在头部')
})

t('禁用的按钮必须看得出禁用（否则用户会去点一个不会响应的按钮）', () => {
  assert.match(CSS, /\.btn:disabled\s*\{[^}]*opacity/, '`.btn:disabled` 必须压暗——.btn.primary 是渐变背景，没这条就与可点的一模一样')
  assert.match(CSS, /\.btn:hover:not\(:disabled\)/, '悬停高亮要排除禁用态')
  assert.match(CSS, /\.btn\.danger:hover:not\(:disabled\)/, '危险按钮同理')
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
