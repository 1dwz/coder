// 门禁：设置弹窗的**接口契约与交互契约**（静态，不启浏览器）。
//
// 守的是四类「界面上看着正常、实际不生效」的缺陷——它们都不会让任何功能测试变红：
//
// ① **可写字段集两侧必须一致**：`PUT /api/settings` 现在 `deny_unknown_fields`，
//    前端多写一个字段就 422；少写一个则那一项永远是「改了不生效」。
//    判据取**两侧权威源**：Rust `SettingsPut` 的字段名 ⇄ 前端 `SettingsPatch` 的键。
// ② **提示写入只有一个通道**：组件里出现裸 `setError` / `setPinError` 之类，
//    就等于绕开「错误常驻到人点 ✕」与「aborted 不弹」两条语义。
// ③ **每个设置改动必须自己写回**：只 `setState` 不调 `save` 的症状是
//    「改了看着生效、刷新就回退」，而界面上完全看不出区别。
// ④ **分区与路由注册表同源**：`SETTINGS_TABS` 少一个分区，导航里就少一项，
//    而没有任何东西会报错。
// ④″ **导航分组与分区注册表同源**：分组是导航的渲染依据（每个分组里第一个可见项前面
//    插一条标题），而它是一份**并列**的清单——某个 key 没被任何分组收下时，那个分区
//    从导航里**静默消失**（导航不报错，只是少了一项），而搜索还能搜到它。
//
// 反向对照（每条都实测过，见各用例注释里的「反向对照」）。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { stripNoise } from './stripNoise.mjs'
import { readFeatureCss } from './featureCss.mjs'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const SRC = join(ROOT, 'src')
const REPO = join(ROOT, '..')

const cases = []
const t = (name, fn) => cases.push([name, fn])

function walk(dir, exts, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name)
    if (e.isDirectory()) walk(p, exts, out)
    else if (exts.some((x) => e.name.endsWith(x)) && !/\.test\.(ts|tsx)$/.test(e.name)) out.push(p)
  }
  return out
}

const rel = (p) => relative(SRC, p).replace(/\\/g, '/')
const codeFiles = walk(SRC, ['.ts', '.tsx']).filter((p) => !p.endsWith('.d.ts'))

/** 配平大括号取出一段结构体/类型体（字符串与注释已剥）。 */
function bracesOf(src, openIdx) {
  let depth = 0
  for (let i = openIdx; i < src.length; i++) {
    if (src[i] === '{') depth++
    else if (src[i] === '}') {
      depth--
      if (depth === 0) return src.slice(openIdx + 1, i)
    }
  }
  return ''
}

// ---------------------------------------------------------------------------
// ① 可写字段集：Rust SettingsPut ⇄ 前端 SettingsPatch
// ---------------------------------------------------------------------------

/**
 * 从 Rust 源码解析 `SettingsPut` 的**线上字段名**。
 *
 * 三条必须照顾到：
 * - 只认带 `Option<…>` 的字段（那是「可选 = 合并语义」的写法）？**不**——按全部字段取，
 *   因为任何一个写侧字段都该被前端能发；
 * - `#[serde(default)]` / `alias = "…"` 要认（别名也是合法入参名）；
 * - 剥注释后再取，否则文档里提到的字段名会被当成真字段。
 */
function rustPutFields() {
  const file = join(REPO, 'crates/app/src/routes/settings.rs')
  const raw = readFileSync(file, 'utf8')
  const src = stripRustComments(raw)
  const m = /struct\s+SettingsPut\s*\{/.exec(src)
  assert.ok(m, 'crates/app/src/routes/settings.rs 里找不到 `struct SettingsPut {`')
  const body = bracesOf(src, src.indexOf('{', m.index))
  const fields = new Set()
  for (const line of body.split('\n')) {
    const f = /^\s*(?:pub(?:\([^)]*\))?\s+)?(\w+)\s*:/.exec(line)
    if (f) fields.add(f[1])
    for (const a of line.matchAll(/alias\s*=\s*"([^"]+)"/g)) fields.add(a[1])
  }
  return fields
}

// 剥 Rust 注释（行注释 `//` 与块注释），字符串原样保留。
// 注意：这里不把块注释的定界符写成字面量——它会把本注释自己提前结束。
function stripRustComments(src) {
  let out = ''
  let i = 0
  while (i < src.length) {
    const c = src[i]
    const n = src[i + 1]
    if (c === '/' && n === '/') {
      const e = src.indexOf('\n', i)
      i = e < 0 ? src.length : e
      continue
    }
    if (c === '/' && n === '*') {
      const e = src.indexOf('*/', i + 2)
      i = e < 0 ? src.length : e + 2
      out += ' '
      continue
    }
    if (c === '"') {
      let j = i + 1
      while (j < src.length) {
        if (src[j] === '\\') {
          j += 2
          continue
        }
        if (src[j] === '"') {
          j++
          break
        }
        j++
      }
      out += src.slice(i, j)
      i = j
      continue
    }
    out += c
    i++
  }
  return out
}

/** 从 `api/types.ts` 取 `SettingsPatch` 的键集。 */
function frontPatchFields() {
  const src = readFileSync(join(SRC, 'api/types.ts'), 'utf8')
  const m = /export type SettingsPatch = Partial<\s*Pick<\s*Settings,\s*\|([^>]+)>/.exec(src)
  assert.ok(m, 'api/types.ts 里找不到 `export type SettingsPatch = Partial<Pick<Settings, …>>`')
  return new Set([...m[1].matchAll(/'([\w]+)'/g)].map((x) => x[1]))
}

t('① 可写字段集两侧一致：Rust SettingsPut ⇄ 前端 SettingsPatch', () => {
  const rust = rustPutFields()
  const front = frontPatchFields()
  // 自检：解析失配会让下面两条对着空集通过（本仓反复出过的假绿形态）
  // 基线随可写字段集变动（历史上从 13 降到 11）。**调基线时必须同步改这里**，否则解析器
  // 真的失配时这条自检也放行。
  assert.ok(rust.size >= 6, `只解析到 ${rust.size} 个 Rust 可写字段（基线 6）——解析器失配`)
  assert.ok(front.size >= 6, `只解析到 ${front.size} 个前端可写字段（基线 6）——解析器失配`)

  // Rust 里多出来的字段：前端发不了它（那一项永远改不了）
  const missingFront = [...rust].filter((f) => !front.has(f))
  // 前端多出来的字段：PUT 会 422（用户点了必然失败）
  const extraFront = [...front].filter((f) => !rust.has(f))
  assert.deepEqual(
    missingFront,
    [],
    `这些字段后端可写、前端发不出（那一项永远改不了）：${missingFront.join(', ')}`,
  )
  assert.deepEqual(
    extraFront,
    [],
    `这些字段前端会发、后端拒收（PUT 会 422）：${extraFront.join(', ')}`,
  )
})

t('①′ 设置页里出现的每个可写字段名都真的在 SettingsPatch 里', () => {
  // 反向自检：设置项曾经只在读侧存在，前端写了也只会被静默丢弃。
  // 这里机械比对「设置分区源码里 `save({ <key>:` 的 key」是否都在契约里。
  const front = frontPatchFields()
  const files = walk(join(SRC, 'features/settings'), ['.tsx', '.ts'])
  const used = new Set()
  for (const f of files) {
    const src = stripNoise(readFileSync(f, 'utf8'))
    for (const m of src.matchAll(/\{\s*(\w+)\s*:/g)) used.add(m[1])
    for (const m of src.matchAll(/patch\.(\w+)\s*=/g)) used.add(m[1])
  }
  // 只保留「看起来像设置键」的那些（其余是普通对象字面量，比如 `{ min: …, max: … }`）
  // `thinking_level` 单独列出而不是靠 `llm_\w+`：它是全局默认思考等级（键名与模型条目内
  // 的同名字段一致，不带 `llm_` 前缀），漏进这里就等于这项写错字段名也不报。
  const candidates = [...used].filter((k) =>
    /^(ask_timeout_secs|skills_dir|llm_\w+|lan_\w+|thinking_level)$/.test(k),
  )
  assert.ok(candidates.length >= 4, `只识别到 ${candidates.length} 个设置键（基线 4）——判据已失联`)
  const bad = candidates.filter((k) => !front.has(k))
  assert.deepEqual(bad, [], `这些键在设置页里被写，但不在 SettingsPatch 契约里：${bad.join(', ')}`)
})

// ---------------------------------------------------------------------------
// ② 提示写入的唯一通道
// ---------------------------------------------------------------------------

t('② 提示/错误只走两条明确通道：全局通知（notify）与「字段级内联」（只能出现在下面这张表里）', () => {
  /**
   * 允许的**字段级内联**错误通道。
   *
   * 为什么会存在两个通道而不是一个：全局通知条贴在输入区上方，它适合
   * 「一次操作失败，你要知道」；而「这个数字超出范围」应该出现在**那个输入框下面**
   * （离开它去看顶部横幅，用户还得回头找是哪个字段）。两者的生命周期、位置、
   * 可达性都不同，合并会退化成「什么都在顶部弹一条」。
   *
   * 但这张表**不是「写了就绿」的便条**：不在表里的位置一旦出现裸 setError 即红；
   * 新增一条内联错误前必须先把文件加进来并写明理由（有意的摩擦）。
   * 设置弹窗六个分区与全局通知本身**一律用 notify**——它们的错误是「操作失败」，不是字段级的。
   */
  const INLINE_ALLOWED = new Map([
    ['features/composer/Composer.tsx', '输入区的发送/优化失败：横幅要跟着输入框，不能飘到顶部'],
    ['features/composer/QueueBar.tsx', '队列条自己的错误（删/改单条排队任务）'],
    ['features/settings/ui.tsx', 'NumField 的越界提示：必须出现在那个输入框下面'],
    ['features/sidebar/NewSessionDialog.tsx', '对话框内的创建失败（弹窗自带作用域）'],
    ['features/sidebar/Sidebar.tsx', '侧栏行内错误（置顶/删除/新建会话）'],
    ['features/thread/AskCard.tsx', '提问卡的提交失败：要跟着那张卡，不能飘走'],
    [
      'features/panels/TokenGate.tsx',
      '口令门本身：它就是 401 的终点，而全局提示条渲染在它**背后**（门覆盖整个界面）。' +
        '把失败写进通知条等于写在用户看不见的那一层——错误必须留在表单上。',
    ],
  ])

  const offenders = []
  for (const f of codeFiles) {
    const src = stripNoise(readFileSync(f, 'utf8'))
    const hits = [...src.matchAll(/\bset(?:Error|Err|PinError|SaveError|NoticeError)\s*\(/g)]
    if (hits.length === 0) continue
    const key = rel(f)
    if (!INLINE_ALLOWED.has(key)) {
      offenders.push(`${key}  ${hits[0][0]}  ×${hits.length}`)
    }
  }
  assert.deepEqual(
    offenders,
    [],
    '这些位置新增了裸 setError。全局操作失败一律经 state/notify 的 notify / notifyError；\n' +
      '确实是「字段级内联」的，先把文件加进本用例的 INLINE_ALLOWED 并写明理由：\n  ' +
      offenders.join('\n  '),
  )

  // 设置弹窗里除了 NumField 的越界提示，一律不得内联报错（它们都是「操作失败」）
  const settingsFiles = walk(join(SRC, 'features/settings'), ['.tsx', '.ts']).filter(
    (p) => !p.endsWith('ui.tsx'),
  )
  const settingsInline = settingsFiles.filter((p) =>
    /\bset(?:Error|Err|PinError)\s*\(/.test(stripNoise(readFileSync(p, 'utf8'))),
  )
  assert.deepEqual(
    settingsInline.map(rel),
    [],
    '设置分区里的错误必须走 notify / notifyError（操作失败是全局语义，不是字段级）',
  )
})

t('②′ 提示条挂在 input 区正上方（App 里必须渲染 NoticeHost，且在两处分支都在）', () => {
  const src = readFileSync(join(SRC, 'app/App.tsx'), 'utf8')
  const n = (src.match(/<NoticeHost\s*\/>/g) ?? []).length
  // 有会话分支 + 无会话空态分支：两处都要有，否则「启动时失联」这条文案永远没人看见
  assert.ok(n >= 2, `App.tsx 里 NoticeHost 只出现 ${n} 次（需要 ≥2：会话分支与空态分支）`)
  // 必须与输入区在同一容器（`.app__main`），不得飘到 body 层
  assert.match(src, /<main[\s\S]*<NoticeHost[\s\S]*<\/main>/, 'NoticeHost 必须在 .app__main 内（与输入区同列）')
})

t('②″ 通知条不得绝对定位铺满底部（会盖住输入区）', () => {
  const css = readFeatureCss()
  const m = /\.f-notice\s*\{([^}]*)\}/.exec(css)
  assert.ok(m, 'feature 树（styles/feature/notice.css）里找不到 `.f-notice { … }`')
  const body = m[1]
  assert.doesNotMatch(body, /position:\s*absolute/, '.f-notice 不得 position:absolute（旧实现铺底盖住输入区）')
  assert.match(body, /max-width:\s*var\(--read-width\)/, '.f-notice 的宽度口径必须与输入区同源（--read-width）')
})

// ---------------------------------------------------------------------------
// ③ 每个设置改动必须自己写回
// ---------------------------------------------------------------------------

t('③ 设置分区里每个数字/开关/下拉都接了写回（不存在「只 setState」的字段）', () => {
  const required = [
    { file: 'sections/General.tsx', keys: ['ask_timeout_secs', 'skills_dir', 'lan_enabled'] },
    { file: 'sections/Models.tsx', keys: ['llm_models', 'llm_active'] },
  ]
  const missing = []
  for (const r of required) {
    const src = stripNoise(readFileSync(join(SRC, 'features/settings', r.file), 'utf8'))
    for (const k of r.keys) {
      // 判据：该键必须出现在一次 `save({ … : <k>` 里（而不是只出现在读值处）
      const re = new RegExp(`save\\(\\s*\\{[^}]*\\b${k}\\b`)
      if (!re.test(src)) missing.push(`${r.file}: ${k}`)
    }
  }
  assert.deepEqual(missing, [], `这些设置项没有接写回（改了刷新就回退，界面上看不出来）：\n  ${missing.join('\n  ')}`)
})

t('③′ 每次保存都只补丁变化的项，不得整份回传 GET 的响应', () => {
  const src = readFileSync(join(SRC, 'state/actions.ts'), 'utf8')
  // `save(patch)` 的 patch 参数必须原样发给 PUT（而不是先铺一层 GET 的读数）
  assert.match(src, /async save\(patch: SettingsPatch\)[\s\S]{0,200}api\.putSettings\(patch\)/, 'save 必须原样发补丁')
  // 整份回传会因 deny_unknown_fields 直接 422；判据是「没有任何地方把 settings 整体 PUT」
  for (const f of walk(join(SRC, 'features/settings'), ['.tsx', '.ts'])) {
    const body = stripNoise(readFileSync(f, 'utf8'))
    assert.doesNotMatch(
      body,
      /putSettings\(\s*settings\s*\)/,
      `${rel(f)} 把整个 settings 原样 PUT（含派生只读字段，后端会 422）`,
    )
  }
})

// ---------------------------------------------------------------------------
// ④ 七个分区与路由注册表同源
// ---------------------------------------------------------------------------

t('④ 分区注册表与 SETTINGS_TABS 一致，且每个 key 都有内容分支', () => {
  const model = readFileSync(join(SRC, 'features/settings/settingsModel.ts'), 'utf8')
  const tabs = /export const SETTINGS_TABS = \[([^\]]+)\]/.exec(model)
  assert.ok(tabs, 'settingsModel.ts 里找不到 SETTINGS_TABS')
  const keys = [...tabs[1].matchAll(/'(\w+)'/g)].map((m) => m[1])
  // 2026-11-29 恢复「角色」分区（团队编排删除时被误伤）：6 → 7。
  // 2026-12 新增「定时」分区（定时任务）：7 → 8。
  assert.equal(keys.length, 8, `分区数应为 8，实际 ${keys.length}`)

  // 注册表里每一项都要有一条 info（导航标签 + 标题 + 说明三处同源）
  for (const k of keys) {
    assert.match(model, new RegExp(`key:\\s*'${k}'`), `SETTINGS_TAB_INFO 缺分区 ${k}`)
  }

  // 弹窗主体必须为每个 key 渲染一个分支：漏一个就是「点了没内容」
  const settings = readFileSync(join(SRC, 'features/settings/Settings.tsx'), 'utf8')
  const missing = keys.filter((k) => !new RegExp(`tab === '${k}'`).test(settings))
  assert.deepEqual(missing, [], `这些分区在 Settings.tsx 里没有渲染分支：${missing.join(', ')}`)
})

t('④′ 分区解析没有别名表：认不出的 key 直接回落 general', () => {
  const model = readFileSync(join(SRC, 'features/settings/settingsModel.ts'), 'utf8')
  assert.ok(
    !/TAB_ALIAS/.test(model),
    'TAB_ALIAS 已删除：它的 key 全是 SETTINGS_TABS 里的合法分区，永远不可能命中。再引入别名表请先说明要兼容哪个历史 key。',
  )
  const body = /export function parseSettingsTab[\s\S]*?\n\}/.exec(model)
  assert.ok(body, 'settingsModel.ts 里找不到 parseSettingsTab')
  assert.match(
    body[0],
    /return isSettingsTab\(k\) \? k : 'general'/,
    'parseSettingsTab 必须「合法就返回自身，否则 general」；多一层别名就多一份会漂移的清单',
  )
})

// ---------------------------------------------------------------------------
// ④″ 导航分组 ⇄ 分区注册表
// ---------------------------------------------------------------------------

t('④″ 导航分组展开后与 SETTINGS_TABS 逐项一致（每个 key 恰好一次、顺序一致）', () => {
  /*
   * 为什么必须钉死（2026-12 设置页重设计的配套判据）：
   * 分组导航的渲染依据是 `SETTINGS_NAV_GROUPS`——「每个分组里第一个可见项前面插一条标题」
   * 抽出项列表靠的是遍历**分组里的 keys**。于是某个 key 没被任何分组收下时，
   * 那个分区**不会出现在导航里**（不是排错位置，是根本没有按钮），而搜索结果、直接 URL、
   * 已存的路由都还能进——三种状态互相矛盾，而静态判据全绿、功能测试也不红。
   *
   * 四个方向都要管（只看总数是不够的）：
   *   - 漏一个 key → 那个分区从导航里消失；
   *   - 多一个 key（分区已删而分组没跟）→ 导航里多一个点了没内容的按钮；
   *   - 重复一个 key → 那个分区在导航里出现两次，`dom-check` 的数量/顺序判据跟着错位；
   *   - 顺序不一致 → 导航顺序与导航文案的声称不符，而分组标题的位置也跟着错。
   * 所以判据只能是**展开后与 `SETTINGS_TABS` 逐项 deepEqual**。
   *
   * 解析不失联的自检也要写：两边都解成空数组时 deepEqual 恒真（本仓反复出过的假绿形态）。
   *
   * 反向对照（已实测）：
   *   - 把 `'role'` 从分组里删掉 → 本用例红并点名 `role`；
   *   - 把 `'models'` 与 `'extensions'` 交换位置 → 本用例红并点名 `models`（首个不一致项）；
   *   - 把 `'models'` 写两次 → 本用例红（多出一次）。
   */
  const model = readFileSync(join(SRC, 'features/settings/settingsModel.ts'), 'utf8')
  const tabs = /export const SETTINGS_TABS = \[([^\]]+)\]/.exec(model)
  assert.ok(tabs, 'settingsModel.ts 里找不到 SETTINGS_TABS')
  const keys = [...tabs[1].matchAll(/'(\w+)'/g)].map((m) => m[1])

  const decl = /export const SETTINGS_NAV_GROUPS[\s\S]*?\n\]/.exec(model)
  assert.ok(
    decl,
    'settingsModel.ts 里找不到 `export const SETTINGS_NAV_GROUPS = [ … ]`——分组导航的唯一定义源不见了',
  )
  /*
   * 只取 `keys: [ … ]` 里的字符串字面量。类型注解里的 `readonly SettingsTab[]` 也含
   * `keys: [ ]` 的形状，但它里面没有引号字面量，抽出来是空数组——不影响结果，
   * 所以不必为它单独写分支（多一条分支就多一份会漂移的判据）。
   */
  const flat = [...decl[0].matchAll(/keys:\s*\[([^\]]*)\]/g)].flatMap((m) => [
    ...m[1].matchAll(/'([\w-]+)'/g),
  ].map((x) => x[1]))

  // 自检：两侧都解成空集时下面的 deepEqual 恒真
  assert.ok(keys.length >= 6, `只解析到 ${keys.length} 个分区（基线 6）——SETTINGS_TABS 解析失配`)
  assert.ok(flat.length >= 6, `只解析到 ${flat.length} 个分组 key（基线 6）——SETTINGS_NAV_GROUPS 解析失配`)

  assert.deepEqual(
    flat,
    keys,
    'SETTINGS_NAV_GROUPS 展开后必须按序等于 SETTINGS_TABS（每个 key 恰好一次）。\n' +
      `实际分组：${flat.join(', ')}\n分区注册表：${keys.join(', ')}\n` +
      '漏掉的 key = 那个分区从导航里消失（搜索仍能搜到，三种状态互相矛盾）；' +
      '重复或顺序不一致会让导航项与 SETTINGS_TAB_INFO 错位。',
  )
})

// ---------------------------------------------------------------------------
// ②‴ 一次性回执不得自己画常驻行
// ---------------------------------------------------------------------------

t('②‴ 手动压缩的回执走全局提示通道（info 自动消失 / error 常驻），不在输入区自己画常驻行', () => {
  // 真实缺陷（2026-10-31 操作者报「这个压缩消息这么不消失」并附截图）：
  // Composer 自己在输入区上方渲染一行 pending 回执（「已折叠 1197 条…」），
  // 而全仓**没有任何清除路径**——于是它一旦出现就永久占据输入区上方，直到刷新页面。
  // 工作区标准是「info 自动消失、error 常驻」，
  // 那行两条都不是：它既不走提示通道，也永远不会消失。
  //
  // 注意判据必须读**原始源码**：`stripNoise` 会把字符串字面量连同 `'info'` / `'error'`
  // 与 `className="…"` 一起剥掉，用它做本组断言会全部变成 0 处（假红/假绿都踩过）。
  //
  // 反向对照：把回执改回自己 setState 渲染一行 → ③ 变红。
  const csrc = readFileSync(join(SRC, 'features/composer/Composer.tsx'), 'utf8')

  // ① 必须经 useNotice 写回执
  assert.match(csrc, /useNotice\(/, 'Composer 必须用 useNotice 写压缩回执（否则又回到自己画一行）')

  // ② 分级：成功/没压成走 info（能自动消失），失败走 error（常驻到人点 ✕）。
  //    只写一种级别会让失败在 5 秒后自动消失——自动消失的错误等于没报。
  assert.match(csrc, /writeNotice\([^)]*'info'\)/s, '压缩成功/没压成必须写成 info（要能自动消失）')
  assert.match(csrc, /writeNotice\([^)]*'error'\)/s, '压缩失败必须写成 error（要常驻到人点 ✕）')

  // ③ 输入区只允许渲染**一处** pending 行（插入回执，它有 pendingCount 归零这条清除路径）。
  //    数 `className="…"` 属性的出现——注释里提到类名不算「渲染了那一行」，本注释自己就提了。
  const rendered = [...csrc.matchAll(/className="f-composer__pending"/g)]
  assert.equal(
    rendered.length,
    1,
    `输入区只应有一处渲染的 pending 行（插入回执），实际 ${rendered.length} 处——压缩回执是不是又长回来了？`,
  )
})

await runCases(cases)
