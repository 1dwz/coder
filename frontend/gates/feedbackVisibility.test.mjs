// 门禁：**反馈可见性**（静态，读源码与 CSS 原文，不启浏览器）。
//
// 这一批全是「界面上一切正常、实际什么都没告诉用户」的缺陷形态：没有报错、没有
// 崩溃、功能测试也全绿，只是用户得不到任何回执。三条都来自 2026-11 的真实实测：
//
// ① **设置弹窗内的失败提示渲染在弹窗背后**：设置是覆盖层（`z-index: 40`），而全局
//    提示条渲染在它背后那一层。实测（`elementsFromPoint`）：弹窗打开时 `.f-notice`
//    **根本不在渲染树里**。于是「保存设置 / 重连 MCP / 终止后台任务 / 删模型」这些
//    由弹窗自己发起的写操作，失败时弹窗里一个像素都不变——用户以为存上了。
// ② **读失败被渲染成「没有」**：队列条
//    `if (items.length === 0) return null`、侧栏在 `error` 时照样写「还没有会话」
//    与「0 个会话」。两处的共同后果是把故障说成事实，用户会据此重复提交或去排查
//    一个不存在的配置问题。
// ③ **读不到却写 0**：`?? 0` / `null / 1024` 这类写法会把「读不到」变成看起来
//    合法的读数，与本仓「读不到 ≠ 0」的纪律正相反。
//
// 反向对照见各用例注释（每条都实测过：把被守的实现改回旧形态即红）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { readFeatureCss } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

const SETTINGS = read('src/features/settings/Settings.tsx')
const NOTICE_HOST = read('src/features/panels/NoticeHost.tsx')
const QUEUE_BAR = read('src/features/composer/QueueBar.tsx')
const SIDEBAR = read('src/features/sidebar/Sidebar.tsx')
const PANELS = read('src/features/panels/Panels.tsx')
const APP_CSS = read('src/app/app.css')
const UI_CSS = read('src/ui/ui.css')
const FEATURES_CSS = readFeatureCss()

const stripCssComments = (s) => s.replace(/\/\*[\s\S]*?\*\//g, '')

t('① 设置弹窗内必须有提示条副本（否则弹窗自己发起的写操作失败时用户看不见）', () => {
  /*
   * 为什么这条不能只查「NoticeHost 存在」：全局那个一直都在，问题在于它在弹窗**背后**。
   * 判据三层，缺一层都能退回旧形态：
   *   1. Settings 渲染了 `NoticeHost` 且带 `inline`；
   *   2. 它渲染在 `.f-set__body` 里（弹窗正文内），不是外面；
   *   3. CSS 有 `.f-notice--inline`，且它**不**继承 `--read-width` 上限
   *      （那是对话流的宽度令牌，在弹窗里毫无意义）。
   *
   * 反向对照（已实测）：把 `<NoticeHost inline />` 从 Settings.tsx 删掉，本用例红。
   */
  assert.match(
    SETTINGS,
    /<NoticeHost\s+inline\s*\/>/,
    '设置弹窗内必须渲染 <NoticeHost inline /> —— 否则保存/重连/终止失败时弹窗里没有任何可见反馈',
  )
  const bodyAt = SETTINGS.indexOf('f-set__body')
  const noticeAt = SETTINGS.indexOf('<NoticeHost inline />')
  assert.ok(bodyAt >= 0, '找不到 .f-set__body（设置正文容器）——判据失效')
  assert.ok(
    noticeAt > bodyAt,
    '<NoticeHost inline /> 必须在 .f-set__body **内部**（渲染在外面就又被弹窗遮住了）',
  )

  const css = stripCssComments(FEATURES_CSS)
  const m = /\.f-notice--inline\s*\{([^}]*)\}/.exec(css)
  assert.ok(m, 'feature 树（styles/feature/notice.css）缺 .f-notice--inline 规则')
  assert.match(m[1], /max-width:\s*none/, '.f-notice--inline 不应用 --read-width 上限')

  /*
   * 弹窗打开时**不得**同时渲染背后那一条：两者读同一份 store，
   * 于是同一条错误会出现两次——一次被弹窗盖着（实测中心命中 `p.f-set__sec-desc`，
   * 即纯白渲染），一次在眼前。判据：`<NoticeHost />`（不带 inline）必须被
   * `route.view === 'settings'` 这个条件挡住。
   *
   * 反向对照（已实测）：把 `{route.view === 'settings' ? null : <NoticeHost />}`
   * 改回无条件 `<NoticeHost />` ⇒ 本用例红。
   */
  const app = read('src/app/App.tsx')
  assert.match(
    app,
    /route\.view === 'settings' \? null : <NoticeHost \/>/,
    '设置弹窗打开时不得再渲染全局提示条（它会被弹窗整个盖住，与弹窗内那一条重复）',
  )

  // 弹窗的 z-index 必须仍然高于抽屉（这条与 narrowLayout 的 ⑩ 互补：
  // 那边守「抽屉低于弹窗」，这里守「弹窗确实是最高那一层」）
  assert.match(
    stripCssComments(UI_CSS),
    /\.u-modal-scrim\s*\{[^}]*z-index:\s*40/,
    '.u-modal-scrim 的 z-index 变了——请同步检查 .app__drawer 与 .f-notice 的层级关系',
  )
  assert.match(
    APP_CSS,
    /\.app__drawer\s*\{[^}]*z-index:\s*35/,
    '.app__drawer 的 z-index 变了——它必须低于弹窗（40），否则设置会被抽屉盖住',
  )
})

t('①′ 提示条组件必须支持 inline 变体（单点实现，不得复制第二份渲染逻辑）', () => {
  // 两份独立的渲染逻辑必然漂移（一边修了「只有 ✕ 能关」，另一边还是整条可点）。
  // 判据：同一个组件用参数区分位置，且位置只影响 className。
  assert.match(NOTICE_HOST, /export function NoticeHost\(\{\s*inline = false/, 'NoticeHost 必须接受 inline 参数')
  assert.match(NOTICE_HOST, /f-notice--inline/, 'NoticeHost 必须给 inline 变体加类名')
  // 「唯一数据源」：两个副本读同一个 store。出现第二个 create(...) 就是两份真相。
  const creates = [...NOTICE_HOST.matchAll(/create<NoticeState>/g)]
  assert.equal(creates.length, 0, 'NoticeHost 不得自己建 store（必须读 state/notify 的同一份）')
  assert.match(NOTICE_HOST, /useNotice\(/, 'NoticeHost 必须读 useNotice')
})

t('② 「读不到」不得渲染成「没有」：队列条 / 侧栏两处都要区分', () => {
  /*
   * 两处的旧形态与后果：
   * - QueueBar：`if (items.length === 0) return null`
   *   ⇒ 队列读失败与「真的没有排队」长得一模一样，用户会重复提交。
   * - Sidebar：`error` 时仍然渲染「还没有会话」与「0 个会话」
   *   ⇒ 把后端不可达说成「你把会话删光了」。
   *
   * 反向对照（已实测）：QueueBar 去掉 `error` 参数 ⇒ 本用例红。
   */
  // QueueBar：必须接出 error，且空队列 + error 时要渲染提示
  assert.match(QUEUE_BAR, /error:\s*loadError/, 'QueueBar 必须接受 error 参数')
  assert.match(
    QUEUE_BAR,
    /if \(items\.length === 0\)\s*\{[\s\S]{0,300}?if \(!loadError\) return null/,
    'QueueBar 在队列为空且读失败时必须渲染提示（旧实现无条件 return null）',
  )

  // Sidebar：error 时不得断言「还没有会话」，页脚不得写 0
  assert.ok(
    /groups\.length === 0 && !isLoading && !error/.test(SIDEBAR),
    'Sidebar 的「还没有会话」必须排除 error（否则把故障说成事实）',
  )
  assert.ok(
    /error \? '— 个会话'/.test(SIDEBAR),
    'Sidebar 页脚在 error 时必须写「— 个会话」，不能写 0',
  )
  // 置顶 / 别名两份读数也要看失败：静默会让「置顶被清了」「名字丢了」看起来像真的
  assert.match(SIDEBAR, /error:\s*pinsError/, 'Sidebar 必须接出 pins 的 error')
  assert.match(SIDEBAR, /error:\s*namesError/, 'Sidebar 必须接出 names 的 error')
})

t('③ 读不到不得写 0（`?? 0` 与「null 参与算术」两种形态都要挡）', () => {
  /*
   * 真实形态（2026-11 审计）：
   * - `Panels`：`data.runs?.queued_total ?? 0` —— 与同表其它行的「读不到」自相矛盾；
   * - `Panels`：`data.messages.bytes / 1024` —— `null / 1024 === 0`，渲染成「0 KB」；
   * - `Runtime`：`${h.messages.total} 条` —— 直接插值 `null`，渲染成「null 条」。
   *
   * 反向对照（已实测）：把 `Panels` 的 `?? '读不到'` 改回 `?? 0` ⇒ 本用例红。
   */
  assert.ok(
    !/queued_total\s*\?\?\s*0/.test(PANELS),
    'Panels 的排队读数不得用 `?? 0`：那会把「读不到」写成「没有待执行任务」',
  )
  assert.ok(
    /queued_total\s*\?\?\s*'读不到'/.test(PANELS),
    "Panels 的排队读数缺失时必须渲染「读不到」",
  )
  // 体积必须经一个带 null 判断的格式化函数，不得就地算术
  assert.ok(
    !/messages\.bytes\s*\/\s*1024/.test(PANELS),
    'Panels 不得就地用 messages.bytes 做算术（null 会变成 0，渲染成「0 KB」）',
  )
  assert.match(PANELS, /function fmtBytes\(/, 'Panels 必须有一个统一的体积格式化函数（含 null → —）')
  // 库体积取 db.total_bytes（主库+WAL 实际占用），不是 messages.bytes（正文合计）
  assert.match(
    PANELS,
    /value=\{fmtBytes\(data\.db\?\.total_bytes\)\}/,
    '库体积必须取 db.total_bytes —— messages.bytes 只是正文合计，图片完全不在里面',
  )
  /*
   * **Git 块的三种形态必须分开渲染**（2026-11 加四块读数时的核心判据）：
   * - `repo:false`（不是仓库）是**事实** → 用 hint（弱化语气）；
   * - 读取失败是**故障** → 必须走 `describeError(error)`，用 err 语气。
   *
   * 反向对照：把 error 分支改成 `{data.reason}` 或把它归进 hint → 本用例红。
   * 两条都不能省：「不是仓库」被渲染成红色错误，会让用户以为服务坏了；
   * 「读不到」被渲染成事实陈述，会把故障伪装成「你的工作区很干净」。
   */
  assert.match(
    PANELS,
    /error \? \([\s\S]{0,400}?describeError\(error\)/,
    'Git 块读不到时必须展示 describeError(error) 的原因（只说「读取失败」等于让人去翻日志）',
  )
  assert.match(
    PANELS,
    /data\.repo === false \? \(\s*<p className="f-panels__hint">\{data\.reason\}<\/p>/,
    '「不是 git 仓库」必须用 hint 语气（事实），不得渲染成错误',
  )
  /*
   * **工作区裁剪必须被说出来**（2026-11 操作者报「有问题啊 不是工作路径 的git」）。
   *
   * 缺陷形态：工作区是大仓库的子目录，右栏报出整个仓库的改动
   * （实测 `已暂存 3 / 未暂存 2301 / 未跟踪 19`，前十几行全是 `.agents/skills/...`）。
   * 后端按 `--show-prefix` 裁剪，前端必须做两件事：
   * ① 说明「只统计工作区 X」——否则「3 个改动」会被读成「整个仓库只有 3 个」；
   * ② 报出 `out_of_scope`（工作区外的改动条数）——藏而不说 = 让人以为仓库是干净的。
   *
   * 反向对照：删掉 `<p className="f-panels__scope"…>只统计工作区…` 这一段 → 本用例红；
   * 删掉 `out_of_scope` 那段 → 本用例红。
   */
  assert.match(
    PANELS,
    /scoped \? \(\s*<p className="f-panels__dim f-panels__scope"/,
    '工作区在仓库子目录时必须渲染「只统计工作区 …」这一行（读数有范围边界）',
  )
  assert.match(
    PANELS,
    /data\.out_of_scope > 0 \? \(\s*<p[^>]*>\s*另有 \{data\.out_of_scope\} 个改动在工作区外/,
    '必须报出「工作区外还有 N 个改动」——藏而不说会让用户以为仓库是干净的',
  )

  const runtime = read('src/features/settings/sections/Runtime.tsx')
  assert.match(
    runtime,
    /h\.messages\.total \?\? '—'/,
    'Runtime 的消息条数必须兜 null（直接插值会渲染成「null 条」）',
  )
  assert.match(
    runtime,
    /h\.messages\.superseded \?\? '—'/,
    'Runtime 的「已压缩」必须兜 null',
  )
})

t('④ 后台任务读数的字段名必须是后端真实字段（写错=耗时与输出体积永不显示）', () => {
  /*
   * 真实缺陷（2026-11 审计）：前端 `BackgroundTask` 声明的是
   * `elapsed_ms` / `log_bytes` / `finished_at` / `cwd`，而后端
   * （`tools/tasks/mod.rs::list`）发的是 `duration_ms` / `stdout_bytes` + `stderr_bytes`
   * / `ended_at`，且**从不发 `cwd`**。后果是设置页「运行」分区里耗时与输出体积
   * 永远是空的——而那两个读数正是「它是在干活还是卡住了」的唯一依据。
   *
   * 判据两侧取权威源：读 Rust 里 `json!({…})` 的字面键，再逐个要求前端类型声明它。
   * 反向对照（已实测）：把 types.ts 里的 `duration_ms` 改回 `elapsed_ms` ⇒ 本用例红。
   */
  const rust = readFileSync(join(ROOT, '../crates/app/src/tools/tasks/mod.rs'), 'utf8')
  // 取 `fn list` 里那个 json! 块（到 `}))` 结束）
  const at = rust.indexOf('"stdout_tail"')
  assert.ok(at > 0, '在 tools/tasks/mod.rs 里找不到任务序列化的字段块——解析失配')
  const win = rust.slice(Math.max(0, at - 2000), at + 400)
  const keys = new Set([...win.matchAll(/"([a-z_]+)"\s*:/g)].map((m) => m[1]))
  // 至少要有这些（自检：解析没失配）
  for (const must of ['id', 'status', 'duration_ms', 'stdout_bytes', 'stderr_bytes', 'ended_at']) {
    assert.ok(keys.has(must), `后端序列化里应当有 ${must}——解析窗口错位了？实得 ${[...keys].join(',')}`)
  }

  const types = read('src/api/types.ts')
  const tAt = types.indexOf('export type BackgroundTask = {')
  assert.ok(tAt >= 0, 'types.ts 里找不到 BackgroundTask')
  const tEnd = types.indexOf('\n}', tAt)
  const tBody = types.slice(tAt, tEnd)

  const missing = ['duration_ms', 'stdout_bytes', 'stderr_bytes', 'ended_at'].filter(
    (k) => !new RegExp(`\\b${k}\\??:`).test(tBody),
  )
  assert.deepEqual(
    missing,
    [],
    `BackgroundTask 缺后端真实字段：${missing.join(', ')}\n` +
      '旧类型写的是 elapsed_ms / log_bytes / finished_at（后端从不发这些名字），' +
      '于是耗时与输出体积永远显示为空——而它们是「任务在干活还是卡住」的唯一依据。',
  )
  // `cwd` 后端从不发：声明它会让消费方读到永久的 undefined
  assert.ok(
    !/\bcwd\??:/.test(tBody),
    'BackgroundTask 不得声明 cwd：后端 `tools/tasks/mod.rs` 从不发这个字段',
  )
  // 消费点必须真的读那两个字段（类型对了但没人用，等于没修）
  const runtime = read('src/features/settings/sections/Runtime.tsx')
  assert.match(runtime, /t\.duration_ms/, 'Runtime 必须渲染 duration_ms（耗时）')
  assert.match(runtime, /t\.stdout_bytes/, 'Runtime 必须渲染 stdout_bytes（输出体积）')
})

t('⑤ 会话删除 / 目录对话框必须有忙态文案（不可逆或有磁盘副作用）', () => {
  /*
   * - 删除会话是**级联不可逆**的；请求期间退回灰色「×」看起来像没生效，会再点一次。
   * - `newWorkspace` 会在数据目录下真的建一个目录，而它要往返一次后端；
   *   连点三下留下三个空工作区，且**后端没有对应的删除端点**。
   *
   * 反向对照（已实测）：把 `busyDel ? '删除中…' :` 去掉 ⇒ 本用例红。
   */
  assert.match(
    SIDEBAR,
    /busyDel \? '删除中…'/,
    "删除按钮在请求期间必须显示「删除中…」（只禁用不解释 = 点了没反应）",
  )

  const dlg = read('src/features/sidebar/NewSessionDialog.tsx')
  assert.match(dlg, /picking \? '选择中…'/, '「浏览目录」必须有忙态文案')
  assert.match(dlg, /creating \? '创建中…'/, '「新建空白工作区」必须有忙态文案')
  // 忙态必须同时 disabled（只改文案但还能点，等于没保护）
  assert.match(dlg, /disabled=\{creating\}/, '「新建空白工作区」在创建期间必须禁用')
  assert.match(dlg, /disabled=\{picking\}/, '「浏览目录」在选择期间必须禁用')
})

t('⑥ 规则行的徽标取自后端 `apply`，不在前端重算四档', () => {
  /*
   * 真实缺陷（2026-11）：`RulesSection` 曾按 `r.always_apply` 判「恒生效 / 按需」，
   * 而后端发的是 `alwaysApply`（驼峰）与 `apply`（四档标签）。字段名对不上 ⇒
   * 所有规则（含 AGENTS.md）都显示「按需」。更隐蔽的是**四档被压成两档**：
   * glob（按文件匹配自动生效）与 description/manual（要模型自己想起来去读）
   * 混成同一个「按需」，而这正是「我的规则没生效」最常见的自问。
   *
   * 判据分两层（第一层单独不足以证伪，实测踩到过）：
   *   ① 徽标文案必须由 `apply` 派生（不是只看 `alwaysApply` 的布尔）；
   *   ② 四个档位字面量各自映射到**互不相同**的文案——压成两档时必然有两个文案相同。
   * 只写第 ① 层会假绿：把 `apply ?? …` 改成 `alwaysApply ? 'always' : 'manual'` 之后
   * `case 'always'` 仍然在源码里（switch 分支还在），字符串断言照样通过。
   * 所以第 ② 层要**解析 switch 分支到文案**再比，而不是查字符串出现。
   *
   * 反向对照（已实测）：把 `const key = apply ?? …` 改成只看 alwaysApply ⇒ 本用例红。
   */
  const ext = read('src/features/settings/sections/Extensions.tsx')
  // **剥注释再判**：本仓已多次踩过「断言扫到注释里的示例代码」的假绿/假红
  // （`narrowLayout` 的 CSS 注释、`layoutContract` 的按钮文案）。这里反过来——
  // 注释里写着旧写法 `r.always_apply`（用来说明历史缺陷），不剥就会假红。
  const extCode = ext.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '')
  assert.ok(
    !/r\.always_apply/.test(extCode),
    '不得读 `r.always_apply`：后端发的是驼峰 `alwaysApply`，读旧名恒 undefined（徽标会谎报）',
  )

  // ① 判定依据必须包含后端下发值
  const keyLine = /const key = apply \?\?[^\n]*/.exec(extCode)
  assert.ok(
    keyLine,
    '徽标的判定依据必须是 `apply`（后端下发的四档标签）；' +
      '只看 `alwaysApply` 布尔会把 glob 与 description/manual 压成同一个「按需」',
  )

  // ② 四个档位各自的文案必须互不相同
  const badge = /function ApplyBadge[\s\S]*?\n\}/.exec(extCode)
  assert.ok(badge, '找不到 ApplyBadge')
  const labels = {}
  for (const m of badge[0].matchAll(/case '(\w+)':[\s\S]{0,300}?<Badge[^>]*>([^<]+)<\/Badge>/g)) {
    labels[m[1]] = m[2].trim()
  }
  // default 分支承载第四档（manual）
  const def = /default:[\s\S]{0,300}?<Badge[^>]*>([^<]+)<\/Badge>/.exec(badge[0])
  if (def) labels.manual = def[1].trim()

  for (const k of ['always', 'glob', 'description', 'manual']) {
    assert.ok(labels[k], `ApplyBadge 必须处理 ${k} 这一档（四档压成两档会让用户分不清「要不要人做动作」）`)
  }
  const seen = new Map()
  for (const [k, v] of Object.entries(labels)) {
    assert.ok(
      !seen.has(v),
      `${k} 与 ${seen.get(v)} 用了同一句徽标文案「${v}」——四档被压成了两档`,
    )
    seen.set(v, k)
  }

  // 规则行的 key 必须用 source（路径），不得用已被重命名的 path
  assert.match(extCode, /key=\{r\.source \?\?/, '规则行的 React key 必须取 source（旧写法 key={r.path} 全是 undefined）')
})

await runCases(cases)
