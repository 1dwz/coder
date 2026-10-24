// 设置页「子代理」分区：**单页滚动表单**的结构护栏（纯静态读源，不启浏览器）。
//   node frontend/src/settingsSplit.test.mjs
//
// 形态（2026-10-24 第五次重写，用户拍板：一页到底）：
//   顶部 = 一个定义下拉 + 动作图标（新建 / 删除）；
//   正文 = 竖排分区：角色定义 → 简短描述 → 使用场景 → 可用功能（工具白名单收成摘要条）
//          → 模型 → 页底折叠的两块预览（生效工具 / 系统提示词）。
//
// 文件名沿用 `settingsSplit`（索引表与 package.json 的 test 链按名引用它）；
// 它现在**不再守「两个分区共享骨架」**——共享骨架 `settingsSplit.jsx` 已随
// 「列表 ↔ 编辑页」两级视图一起删除，本文件改守单页表单的那几条不变量。
//
// 这类改动不会报错，只会以四种方式静默退化：
//   ① 顶部丢了动作出口（新建 / 删除按不到）——用户只能去手改 YAML；
//   ② 选中态按纯名字寻址 —— 两层同名时编辑到另一层（保存写错文件，无任何报错）；
//   ③ 工具白名单默认铺开 —— 几百行工具把整页撑到万像素；
//   ④ 预览跑到正文之前 —— 低频参考占住最好的位置。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
const read = (rel) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8')
const AGENTS = read('./settingsAgents.jsx')
const CSS = read('./styles.css')

const cases = []
const t = (name, fn) => cases.push([name, fn])

// ---------------- ① 旧骨架不得复活 ----------------

t('旧的两级视图骨架（settingsSplit.jsx）不得复活', () => {
  // 共享骨架随「列表 ↔ 全屏编辑页」一起删除：留着导出但没人用，会让下一个接手者
  // 以为还有第二个分区在共用它（而那个分区已经不在了）。
  assert.doesNotMatch(AGENTS, /from '\.\/settingsSplit\.jsx'/, '子代理分区不得再导入旧骨架')
  for (const dead of ['<SectionShell', '<EditorTopBar', '<ListRow', '<ListGroup', '<ListToolbar']) {
    assert.ok(!AGENTS.includes(dead), `子代理分区不得再渲染 ${dead}（两级视图已删除）`)
  }
  assert.doesNotMatch(AGENTS, /view === 'editor'/, '不得再有 list/editor 两态视图')
  assert.doesNotMatch(AGENTS, /setView\('editor'\)/, '不得再有「切到编辑页」这一步')
  assert.doesNotMatch(AGENTS, /className="modes-layout"/, '不得自拼两栏容器')
  assert.doesNotMatch(AGENTS, /className="modes-editorcols"/, '不得自拼两栏编辑页容器')
})

// ---------------- ①′ 新建必须真的出得来（2026-10-25 的 P0 不许重演） ----------------
//
// 上一版这整份文件全绿，而线上「点＋填名字点新建，界面上什么都没发生」——
// 因为渲染条件写成 `selected && effectiveDraft`，而 `selected` 是从**清单**里查出来的：
// 新建草稿还没落盘，清单里当然没有它，于是 `selected === null`，整张表单不渲染、零报错。
// 用户原话：「我添加了 但是看不到」。
//
// 下面这组断言钉的正是那两条根因，它们都只有静态读源才守得住（纯逻辑层完全正确）：
//   ① 表单的渲染条件里**不许再出现 `selected`**——渲染依据只能是 `effectiveDraft`；
//   ② 新建草稿必须有**独立身份键**，不许靠 `ordered` 查得到。

t('表单渲染依据是草稿非空，不是「清单里查得到所选条目」', () => {
  // 改坏的形态（= 上一版）长这样：`{selected && effectiveDraft && (`
  assert.doesNotMatch(
    AGENTS,
    /\{\s*selected\s*&&\s*effectiveDraft\s*&&/,
    '表单不得以 selected 为渲染前提：新建草稿不在清单里，selected 恒为 null ⇒ 整块不渲染',
  )
  // 正面对照：必须真的按草稿渲染（否则上面那条「没有 selected」也可能只是功能被删了）
  assert.match(AGENTS, /\{\s*effectiveDraft\s*&&\s*\(/, '必须以 effectiveDraft 作为表单的渲染条件')
  // 新建草稿的身份键必须存在且被用作 selectedKey（不靠 itemKeyOf 在清单里查）
  assert.match(AGENTS, /const NEW_DRAFT_KEY = /, '新建草稿必须有独立身份键（它落盘前不在清单里）')
  assert.match(AGENTS, /setSelectedKey\(NEW_DRAFT_KEY\)/, '「新建」必须把身份设成该键')
  assert.match(AGENTS, /isNewDraft = selectedKey === NEW_DRAFT_KEY/, 'isNewDraft 必须由该键判定')
  // 保存的目标名字不得取自 selected（草稿阶段它查不到）——必须走 saveName 这个中间量。
  assert.match(AGENTS, /const saveName = isNewDraft \? newName : /, '保存目标名必须不依赖 selected')
  // 且保存 / 预览都必须用它
  assert.match(AGENTS, /onSave\(saveName, agentPayload\(effectiveDraft\), writeScope\)/, '保存必须提交 saveName')
})

// ---------------- ② 顶部：一个下拉 + 动作出口 ----------------

t('顶部是定义下拉 + 新建 / 删除两个动作，二者都必须真的接上回调', () => {
  assert.match(AGENTS, /className="modes-topbar"/, '必须有顶部选择条')
  assert.match(AGENTS, /className="modes-select modes-topbar-select"/, '必须有定义下拉')
  assert.match(AGENTS, /aria-label="选择子代理类型"/, '下拉必须有无障碍名字（它是唯一的选中入口）')
  // 下拉的 onChange 必须走 pick（拉那一层详情），不能只改本地状态。
  assert.match(AGENTS, /onChange=\{\(e\) => pick\(e\.target\.value\)\}/,
    '选定义必须触发 pick（否则只换了高亮、详情还是上一份）')
  // 新建：打开表单。
  assert.match(AGENTS, /setShowNew\(true\)/, '「＋」必须打开新建表单')
  assert.match(AGENTS, /<NewAgentForm/, '必须渲染新建表单')
  // 删除：先进入待确认。
  assert.match(AGENTS, /setConfirmDelete\(true\)/, '删除必须先进入待确认（不可逆）')
  assert.match(AGENTS, /confirmDelete && /, '确认块必须按待确认态出现')
  assert.match(AGENTS, /不可撤销/, '确认文案必须写明后果不可撤销')
  // 删除图标在内置条目上必须禁用（后端 DELETE 同样 404/400）。
  assert.match(AGENTS, /disabled=\{[^}]*locked[^}]*\}/, '内置条目的删除入口必须禁用')
  assert.match(AGENTS, /const locked = /, '必须有 locked 判据（内置只读）')
})

// ---------------- ③ 选中态按 (层, 名字) 寻址 ----------------

t('选中态是 (层, 名字) 身份键，不是纯名字（两层同名必须能各自定位）', () => {
  assert.match(AGENTS, /itemKeyOf\(/, '必须用 itemKeyOf 造身份键')
  assert.match(AGENTS, /useState\(''\)/, '选中态初始为空串（未选）')
  // 详情必须同时匹配名字与**来源层**：只按名字匹配时，两层同名会让表单显示另一层的内容。
  //
  // 断言写成「两个条件都在、且是 `&&` 相连」，而不是宽泛地找 `currentAgent.source`：
  // 实测过一条假绿——旧写法只要求它在 200 字内出现，于是把整个来源比较删掉后仍能通过
  // （名字匹配那一行里就有 `selected`）。
  assert.match(
    AGENTS,
    /const detailFor = currentAgent && selected\s*\n\s*&& currentAgent\.name === selected\.name\s*\n\s*&& String\(currentAgent\.source[^\n]*selected\.source/,
    '详情必须同时匹配名字与来源层（只按名字匹配会让两层同名时显示另一层的内容）',
  )
  // 清单变了而选中的那条没了 → 必须清掉选中，不能停在指向已删定义的编辑器上。
  assert.match(AGENTS, /ordered\.some\(\(a\) => itemKeyOf\(a\) === selectedKey\)/,
    '必须校验选中的那条仍在清单里（否则保存会写到已删的名字上）')
  // 那条清理必须**排除新建草稿**：它本来就不在清单里，一并清掉就是本文件头部那个 P0 的第二面
  // （「点了新建当场被清空」）。判据是清理 effect 的守卫里有 isNewDraft。
  const guard = /if \(!selectedKey \|\| isNewDraft\) return/.exec(AGENTS)
  assert.ok(guard, '「选中项已不存在就清掉」的守卫必须排除新建草稿（否则点新建立刻被清空）')
  // 同理：服务端详情刷新时作废本地草稿，也**不得**把新建草稿一起抹掉（清单刷新会把
  // agentCurrent 置空，那时用户正在填的新表单与它无关）。反向对照：去掉 isNewDraft 条件即红。
  assert.match(AGENTS, /if \(!isNewDraft\) setDraft\(null\)/,
    '详情刷新只作废「从详情派生」的草稿，不得连新建草稿一起清掉')
})

// ---------------- ④ 字段齐全，且只渲染有后端的字段 ----------------

t('表单分区齐全：角色定义 / 简短描述 / 使用场景 / 可用功能 / 模型', () => {
  for (const title of ['角色定义', '简短描述（给人看的）', '使用场景（可选）', '可用功能', '模型']) {
    assert.ok(AGENTS.includes(`>${title}<`), `缺分区「${title}」`)
  }
  // 「模式专属规则」在本仓没有对应能力（子代理只继承工作区规则，没有按类型挂的规则目录）：
  // 渲染一个存不下来的输入框就是假 UI，比缺这一栏更糟。
  assert.ok(!AGENTS.includes('专属规则'), '不得渲染没有后端支撑的「专属规则」栏')
})

t('每个可改字段都绑到草稿，且内置类型只读', () => {
  // 四类控件都必须经 patchDraft 落到草稿上（漏一个就是「改了没反应」）。
  assert.match(AGENTS, /onChange=\{\(e\) => patchDraft\(\{ instructions: e\.target\.value \}\)\}/, '角色定义必须绑草稿')
  assert.match(AGENTS, /onChange=\{\(e\) => patchDraft\(\{ description: e\.target\.value \}\)\}/, '简短描述必须绑草稿')
  assert.match(AGENTS, /onChange=\{\(e\) => patchDraft\(\{ whenToUse: e\.target\.value \}\)\}/, '使用场景必须绑草稿')
  // 内置只读：三个输入控件都必须 readOnly={locked}，否则用户能改、点保存却吃 400。
  const ro = AGENTS.match(/readOnly=\{locked\}/g) || []
  assert.ok(ro.length >= 3, `三个输入控件都必须 readOnly={locked}，实际 ${ro.length} 处`)
})

// ---------------- ⑤ 工具白名单默认收起 ----------------

t('工具白名单默认收成摘要条，点开才渲染选择器（几百条工具行不能默认铺开）', () => {
  assert.match(AGENTS, /const \[toolsOpen, setToolsOpen\] = useState\(false\)/,
    '必须有展开态且默认收起（false）')
  // 摘要条必须常显已选计数——收起不等于看不见。
  assert.ok(
    AGENTS.includes('已选 {toolCount}') || /已选 \$\{toolCount\}/.test(AGENTS),
    '摘要条必须显示已选计数',
  )
  // 点开才渲染：ToolPickerBody 必须在 toolsOpen 条件分支里。
  const m = /toolsOpen && \([\s\S]{0,600}?<ToolPickerBody/.exec(AGENTS)
  assert.ok(m, '选择器必须包在 toolsOpen 条件里（默认渲染 = 编辑页被撑成万像素）')
})

// ---------------- ⑥ 预览：页底、折叠、在正文之后 ----------------

t('两块预览都在正文之后（页底），且系统提示词预览在最后', () => {
  const body = /className="modes-editorbody"[\s\S]{0,24000}?$/.exec(AGENTS)
  assert.ok(body, '必须有主体容器')
  // 边界匹配：`<EffectivePanelX` 这种改名/占位不得算「已渲染」。
  const effIdx = body[0].lastIndexOf('<EffectivePanel')
  assert.ok(
    /<EffectivePanel(?![A-Za-z0-9_])/.test(body[0].slice(effIdx)),
    '预览必须在主体容器内以 <EffectivePanel 真渲染（改名/占位不算）',
  )
  const promptIdx = body[0].lastIndexOf('modes-prompt"')
  assert.ok(effIdx > promptIdx, '生效预览必须在角色定义之后（页底）')
  const previewIdx = body[0].lastIndexOf('<PromptPreviewPanel')
  assert.ok(
    /<PromptPreviewPanel(?![A-Za-z0-9_])/.test(body[0].slice(previewIdx)),
    '系统提示词预览必须真渲染',
  )
  assert.ok(previewIdx > effIdx, '系统提示词预览在生效预览之后（页底最后一块）')
  // 两块预览必须**无条件渲染**（不得包在 `isNewDraft ? … :` 之类的分支里）：
  // 条件渲染会让「页底有预览」只在部分状态下成立，而缺了它不报错、只是那块静默消失。
  // 反向对照：把它包进 `{isNewDraft ? (<p/>) : (<>…)}` 即红。
  const tail = body[0].slice(effIdx - 400, previewIdx)
  assert.ok(!/isNewDraft \?/.test(tail), '两块预览不得按 isNewDraft 分支渲染')
  // 用户能看到的按钮文案叫「预览系统提示词」（与参考实现一致）。
  assert.match(AGENTS, /title="预览系统提示词"/, '预览面板标题必须是「预览系统提示词」')
})

// ---------------- ⑦ 筛选与空态：单页形态下不再需要筛选框 ----------------

t('清单为空时给一句总说明，不渲染空表单', () => {
  assert.match(AGENTS, /ordered\.length === 0[\s\S]{0,120}?（读不到类型清单）|（读不到类型清单）/,
    '空清单必须给出说明（而不是一片空白）')
  // 单页形态下没有列表可筛：筛选状态与「清除筛选」都已删除，残留即为死代码。
  assert.doesNotMatch(AGENTS, /setFilter\(/, '不得残留筛选状态（列表已删除）')
})

// ---------------- ⑧ 视觉：顶部条与图标按钮 ----------------

t('styles.css：顶部选择条与图标按钮样式齐备（可换行、按钮不收缩）', () => {
  const bar = /\.modes-topbar \{([^}]*)\}/.exec(CSS)
  assert.ok(bar, '顶部选择条样式必须存在')
  assert.match(bar[1], /flex-wrap:\s*wrap/, '顶部条必须在所有宽度可换行（窄屏守卫）')
  assert.match(bar[1], /display:\s*flex/, '顶部条是横向排布')
  const sel = /\.modes-topbar-select \{([^}]*)\}/.exec(CSS)
  assert.ok(sel, '下拉样式必须存在')
  assert.match(sel[1], /min-width:\s*0/, '下拉必须可收缩（否则顶开动作按钮）')
  const acts = /\.modes-topbar-actions \{([^}]*)\}/.exec(CSS)
  assert.ok(acts, '动作槽样式必须存在')
  assert.match(acts[1], /flex:\s*none/, '动作槽不得被压缩（否则按钮被挤没）')
  const icon = /\.modes-icon-btn \{([^}]*)\}/.exec(CSS)
  assert.ok(icon, '图标按钮样式必须存在')
  assert.match(icon[1], /flex:\s*none/, '图标按钮不得被压缩')
  assert.match(icon[1], /width:\s*\d+px/, '图标按钮要有确定宽度（否则窄屏被挤成竖条）')
  const scene = /\.modes-scene \{([^}]*)\}/.exec(CSS)
  assert.ok(scene, '「使用场景」文本域样式必须存在')
  assert.match(scene[1], /width:\s*100%/, '使用场景必须占满宽度')
})

t('styles.css：分节标题有分隔线，旧两栏类不得复活', () => {
  const fieldTitle = /\.modes-field-title \{([^}]*)\}/.exec(CSS)
  assert.ok(fieldTitle, '分节标题样式必须存在')
  assert.match(fieldTitle[1], /border-bottom:/, '分节标题要有分隔线（无卡片边框形态下靠它分节）')
  const prompt = /\.modes-prompt \{([^}]*)\}/.exec(CSS)
  assert.ok(prompt, '角色定义正文域样式必须存在')
  assert.match(prompt[1], /min-height:\s*\d+px/, '角色定义要高一些（它是最长的那一项）')
  for (const dead of ['.modes-editorcols', '.modes-editorfields', '.modes-editoraside {', '.modes-card {', '.modes-card-title', '.modes-crumbs']) {
    assert.ok(!CSS.includes(dead), `styles.css 不得再有 ${dead}（旧两栏形态已删除）`)
  }
  for (const dead of ['.modes-layout', '.modes-sidebar {', '.modes-editor {', '.modes-list-item']) {
    assert.ok(!CSS.includes(dead), `styles.css 不得再有 ${dead}（更早的旧形态已删除）`)
  }
})

await runCases(cases)
