// 长期目标卡片数据层（纯函数 + 静态读源码，不启浏览器）。
//   node frontend/src/goalCard.test.mjs
//
// 为什么值得钉住：
//   1. 状态字面量是**前后端契约**（后端 `goal::Goal.status`）：写错一个值，目标条会
//      永远显示「未知」或永远不出现「停止」按钮，且没有任何报错。
//   2. 进度文案不能编造数字：拿不到 turns/max_turns 时必须给出保守说明，而不是显示
//      「第 undefined 轮」。
//   3. 输入校验的字符上限与后端（8000）同口径，否则前端放行、后端 400，用户只看到报错。
//   4. 卡片组件必须真的接上 API 封装（否则目标永远显示不出来）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import {
  GOAL_TOOL, GOAL_STATUS, GOAL_TEXT_LIMIT, isGoalActive, isGoalTerminal, isGoalResumable,
  goalStatusLabel, goalHeading, goalProgressText, goalBudgetText, formatTokens,
  blockedCardSubtitle, goalTitle, goalStopReason, validateGoalInput,
} from './goalCard.js'

import { runCases } from './testRunner.mjs'
/// 去掉注释后再断言：否则注释里提到的字样会让断言假绿（实测过：
/// `toolCards.jsx` 的注释里就写着 `finish_goal`）。
function stripComments(src) {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^[ \t]*\/\/.*$/gm, '')
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

const active = { status: GOAL_STATUS.active, turns: 3, max_turns: 10, objective: '把功能做完' }

t('工具名与状态字面量是前后端契约', () => {
  assert.equal(GOAL_TOOL, 'finish_goal')
  // 字面量必须逐字等于后端 `goals.status` 的取值
  assert.deepEqual(GOAL_STATUS, {
    active: 'active', completed: 'completed', failed: 'failed', cancelled: 'cancelled',
    blocked: 'blocked',
  })
})

t('活跃/终态判定', () => {
  assert.equal(isGoalActive(active), true)
  assert.equal(isGoalTerminal(active), false)
  for (const st of ['completed', 'failed', 'cancelled', 'blocked']) {
    assert.equal(isGoalActive({ status: st }), false)
    assert.equal(isGoalTerminal({ status: st }), true)
  }
  assert.equal(isGoalActive(null), false)
  assert.equal(isGoalTerminal(null), false)
})

t('状态标签覆盖五种取值', () => {
  assert.equal(goalStatusLabel('active'), '进行中')
  assert.equal(goalStatusLabel('completed'), '已达成')
  assert.equal(goalStatusLabel('failed'), '失败')
  assert.equal(goalStatusLabel('cancelled'), '已停止')
})

t('目标条标题（goalHeading）覆盖五种状态', () => {
  assert.equal(goalHeading('active'), '进行中的目标')
  assert.equal(goalHeading('completed'), '已达成的目标')
  assert.equal(goalHeading('failed'), '未达成的目标')
  assert.equal(goalHeading('cancelled'), '已停止的目标')
  assert.equal(goalHeading('blocked'), '受阻的目标')
})

t('blocked 是独立终态：活性判定为否、终态判定为是、标签为「已受阻」', () => {
  assert.equal(isGoalActive({ status: GOAL_STATUS.blocked }), false)
  assert.equal(isGoalTerminal({ status: GOAL_STATUS.blocked }), true)
  assert.equal(goalStatusLabel('blocked'), '已受阻')
  for (const s of ['completed', 'failed', 'cancelled', 'blocked']) {
    assert.equal(isGoalTerminal({ status: s }), true)
  }
})

t('token 紧凑格式与预算文案', () => {
  assert.equal(formatTokens(0), '0')
  assert.equal(formatTokens(999), '999')
  assert.equal(formatTokens(1234), '1.2k')
  assert.equal(formatTokens(12_300_000), '12.3M')
  assert.equal(formatTokens(undefined), '')
  // 未设预算：目标条不显示预算（避免噪声）
  assert.equal(goalBudgetText({ token_budget: 0, tokens_used: 100 }), '')
  assert.equal(goalBudgetText({ token_budget: null }), '')
  // 设了预算：已用/预算，且已用按 0 兜底（不允许负数）
  assert.equal(goalBudgetText({ token_budget: 50_000, tokens_used: 12_300 }), 'tokens 12.3k/50k')
  assert.equal(goalBudgetText({ token_budget: 50_000 }), 'tokens 0/50k')
})

t('blocked 结论卡副标题带次数（来自工具结果 meta），达上限时措辞为终止', () => {
  assert.equal(blockedCardSubtitle({ blocked_count: 1, blocked_limit: 3 }), '阻塞报告（第 1/3 次，目标继续）')
  assert.equal(blockedCardSubtitle({ blocked_count: 2, blocked_limit: 3 }), '阻塞报告（第 2/3 次，目标继续）')
  // 第 3/3 次：该调用即终止条件，不得再说「目标继续」（与结果相反的文案是缺陷）
  assert.equal(blockedCardSubtitle({ blocked_count: 3, blocked_limit: 3 }), '阻塞报告（第 3/3 次，达到连续上限，目标终止）')
  assert.equal(blockedCardSubtitle({ blocked_count: 4, blocked_limit: 3 }), '阻塞报告（第 4/3 次，达到连续上限，目标终止）')
  assert.equal(blockedCardSubtitle(null), '阻塞报告')
  assert.equal(blockedCardSubtitle({ blocked_count: 2 }), '阻塞报告')
})

t('进度文案：有/缺字段都不编造数字', () => {
  assert.equal(goalProgressText({ turns: 3, max_turns: 10 }), '第 3/10 轮')
  assert.equal(goalProgressText({ turns: 3 }), '第 3 轮')
  assert.equal(goalProgressText({ max_turns: 10 }), '最多 10 轮')
  assert.equal(goalProgressText({}), '')
  assert.equal(goalProgressText(null), '')
  // 关键：绝不能出现 undefined/NaN 这类假读数
  assert.doesNotMatch(goalProgressText({ turns: 1 }), /undefined|NaN/)
})

t('标题空目标有占位，不返回空串', () => {
  assert.equal(goalTitle({ objective: '  做事  ' }), '做事')
  assert.equal(goalTitle({}), '（未命名目标）')
  assert.equal(goalTitle(null), '（未命名目标）')
})

t('停止原因：达成时不显示，失败/停止时显示', () => {
  assert.equal(goalStopReason({ status: 'completed', stop_reason: 'x' }), '')
  assert.equal(goalStopReason({ status: 'failed', stop_reason: '连续失败' }), '连续失败')
  assert.equal(goalStopReason({ status: 'cancelled', stop_reason: ' 用户停止 ' }), '用户停止')
  assert.equal(goalStopReason({ status: 'active' }), '')
})

t('输入校验：非空 + 8000 字符上限（与后端同口径）', () => {
  assert.equal(validateGoalInput('', '').ok, false)
  assert.equal(validateGoalInput('   ', '').ok, false)
  const ok = validateGoalInput('  修好登录  ', '  测试全绿  ')
  assert.equal(ok.ok, true)
  assert.equal(ok.objective, '修好登录')
  assert.equal(ok.doneWhen, '测试全绿')
  // 不填完成标准 → null（后端按「未给出」处理）
  assert.equal(validateGoalInput('做事', '').doneWhen, null)
  // 超长（按字符，中文按 1 计）
  assert.equal(validateGoalInput('字'.repeat(8001), '').ok, false)
  assert.equal(validateGoalInput('做事', '字'.repeat(8001)).ok, false)
  assert.equal(validateGoalInput('字'.repeat(8000), '').ok, true)
})

t('卡片组件真的接上 API 与数据层（否则目标永远显示不出来）', () => {
  const card = readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8')
  assert.match(card, /from '\.\/goalCard\.js'/, 'goalCard.jsx 必须引用数据层')
  assert.match(card, /export function GoalBar/, '必须导出 GoalBar')
  assert.match(card, /export function GoalSection/, '必须有 GoalSection（目标条 + 修改对话框的唯一装配处）')
  assert.match(card, /export function GoalEditDialog/, '必须导出修改目标对话框')
  const api = readFileSync(new URL('./api.js', import.meta.url), 'utf8')
  assert.match(api, /export const startGoal/, 'api.js 必须有 startGoal 封装')
  assert.match(api, /export const getGoal/, 'api.js 必须有 getGoal 封装')
  assert.match(api, /export const cancelGoal/, 'api.js 必须有 cancelGoal 封装')
  assert.match(api, /export const editGoal/, 'api.js 必须有 editGoal 封装（修改目标）')
  assert.match(api, /export const deleteGoal/, 'api.js 必须有 deleteGoal 封装（删除目标）')
  assert.match(api, /\/goal`/, 'api.js 必须打 /goal 端点')
  // 状态机在 useGoal.js（自 App.jsx 抽出）；App 只负责把它接到会话语境上。
  const hook = readFileSync(new URL('./useGoal.js', import.meta.url), 'utf8')
  assert.match(
    hook,
    /import \{ startGoal, getGoal, cancelGoal, resumeGoal, editGoal, deleteGoal \} from '\.\/api\.js'/,
    '状态机必须走 api.js 封装',
  )
  assert.match(hook, /validateGoalInput/, '开启/修改前必须过校验（上限同源）')
  assert.match(hook, /sessionEpochRef/, '拉取/开启必须带会话代际守卫，否则旧会话响应会盖到新会话上')
  // App 必须真的渲染线程区并把状态机接上；目标条与对话框的装配在 threadPane.jsx 里
  // （拆分后目标区属于会话线程，不再是 App 的直属 JSX）。
  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  assert.match(app, /<ThreadPane/, 'App.jsx 必须渲染 ThreadPane（目标区就在它里面）')
  assert.match(app, /useGoal\(\{/, 'App.jsx 必须调用 useGoal 状态机')
  assert.match(app, /goalCtl=\{goalCtl\}/, 'App.jsx 必须把目标状态机传给线程区')
  const thread = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')
  assert.match(thread, /<GoalSection/, 'threadPane.jsx 必须渲染 GoalSection')
  assert.match(thread, /onStop=\{goalCtl\.stop\}/, '线程区必须把停止动作接到状态机上')
  assert.match(thread, /onEdit=\{goalCtl\.edit\}/, '线程区必须把修改动作接到状态机上')
  assert.match(thread, /onRemove=\{goalCtl\.remove\}/, '线程区必须把删除动作接到状态机上')
})

t('开启入口在 /goal 斜杠命令：菜单含 Goal 命令，发送在 Goal 模式下走 goalCtl.start', () => {
  // 防的漂移：旧版内联开启面板删除后，若 /goal 命令或 Goal 模式接线丢失，用户将无法开启目标。
  // 反向对照：从 mention.js 删掉 goal 命令，或从 App 删掉 goalMode 分流，本条即红。
  const mention = readFileSync(new URL('./mention.js', import.meta.url), 'utf8')
  assert.match(mention, /key:\s*'goal'/, '斜杠命令清单必须含 goal')
  assert.match(mention, /启动一个以目标为导向的任务/, 'goal 命令必须带说明（菜单里要显示）')
  const composer = stripComments(readFileSync(new URL('./composer.jsx', import.meta.url), 'utf8'))
  assert.match(composer, /goalMode/, '输入区必须有 Goal 模式概念')
  assert.match(composer, /composerHint\(\{ busy, narrow, goalMode \}\)/, 'Goal 模式占位符必须走 composerHint 选词')
  const hint = readFileSync(new URL('./composerHint.js', import.meta.url), 'utf8')
  assert.match(hint, /输入你的任务。/, 'Goal 模式必须有专属短占位符')
  const app = stripComments(readFileSync(new URL('./App.jsx', import.meta.url), 'utf8'))
  assert.match(app, /goalCtl\.start\(/, 'App 必须在 Goal 模式发送时调用 goalCtl.start')
  assert.match(app, /parseLeadingSlashCommand/, '手打 /goal 直接发送也要能识别')
})

t('【P1】/goal 首轮 run 必须被认领并订阅（否则界面永久停在空态，要 F5）', () => {
  // 用户报的真缺陷（2026-10-17）：「/goal 之后不会自动刷新，手动 F5 或切会话再换回来才出现」。
  // 根因：`POST /api/sessions/:id/goal` 由**后端** `spawn_run` 并只返回 goal DTO，
  // 前端拿不到 run.id 却照样 `setBusy(true)` —— 于是 `resyncFromServer`（要 runId）与
  // `adoptRunningRunForCurrentSession`（要 !busy）双双早退，界面永久停在空状态。
  //
  // 断言口径（全部按**剥离注释后的代码**判，否则注释里提到的字样会造成假绿）：
  //   ① 存在 `adoptStartedRun`，且其内部真的取 active-run、走 restoreRun、失败路径复位 busy；
  //   ② **每一处** `goalCtl.start(` 之后都必须出现 `adoptStartedRun(`（两处入口都不许只置忙）。
  // 反向对照：删掉任一 `adoptStartedRun({ id: sid })` → ② 立刻红。
  const app = stripComments(readFileSync(new URL('./App.jsx', import.meta.url), 'utf8'))
  assert.match(app, /function adoptStartedRun\(/, '必须有 adoptStartedRun（/goal 首轮的认领入口）')

  // ① 函数体：从定义处切到下一个顶层 `\n  }` 为止
  const start = app.indexOf('function adoptStartedRun(')
  const end = app.indexOf('\n  }', start)
  assert.ok(end > start, '切不出 adoptStartedRun 函数体（写法变了请同步本用例）')
  const body = app.slice(start, end)
  assert.match(body, /getActiveRun\(/, '必须向后端取权威 active-run（拿 run.id）')
  assert.match(body, /restoreRun\(/, '必须走 restoreRun（与「切到运行中会话」同一条恢复路径，含 since=0 重放）')
  assert.match(body, /reloadSessionMessages\(/, '极快结束的目标没有可订阅的流 → 必须按 DB 重建')
  // ⚠ 必须**切出 catch 段**再判：函数里有两处 `setBusy(false)`（成功但已终态那条也在内），
  // 只对整段 body 判会漏掉「失败路径不复位 busy」这种破坏 —— 实测过的假绿。
  const catchAt = body.indexOf('.catch(')
  assert.ok(catchAt > 0, 'adoptStartedRun 必须有拉取失败的 catch 分支')
  assert.match(
    body.slice(catchAt),
    /setBusy\(false\)/,
    '拉取失败必须复位 busy，否则列表轮询永远接管不了（死锁）',
  )

  // ② 每个开启入口都要认领
  const starts = [...app.matchAll(/goalCtl\.start\(/g)]
  assert.equal(starts.length, 2, `goalCtl.start 应有 2 处调用（Goal 模式 / 手打 /goal 兜底），实为 ${starts.length}`)
  for (const m of starts) {
    const seg = app.slice(m.index, m.index + 400)
    assert.match(
      seg,
      /adoptStartedRun\(/,
      '每一处 goalCtl.start 之后都必须 adoptStartedRun：只 setBusy(true) 会让心跳与列表接管双双早退',
    )
  }
})

t('Goal 模式会话忙时不得放行开启（与后端 409 同口径）', () => {
  // 防的漂移：后端对忙碌会话开启目标回 409「会话忙」；Goal 模式下 Enter 若仍走
  // 排队/插入或直接放行，用户只会得到一条迟到的报错。反向对照：删掉 composer 里
  // goalMode 的 busy 拦截，本条即红。
  const composer = stripComments(readFileSync(new URL('./composer.jsx', import.meta.url), 'utf8'))
  assert.match(composer, /if \(goalMode\) \{\s*if \(!busy\) onSend\(\)/, 'Goal 模式 Enter：忙时不得调用 onSend')
  assert.match(composer, /goalMode \? \(\s*<button[^>]*stop/, 'Goal 模式忙时只提供停止按钮（不能排队/插入目标）')
})

t('目标工具卡接入 toolCards（成功 finish_goal 渲染目标结论卡）', () => {
  const cards = readFileSync(new URL('./toolCards.jsx', import.meta.url), 'utf8')
  assert.match(cards, /GoalConclusionCard/, '必须有目标结论卡组件')
  // 工具名只允许来自 goalCard.js（**唯一来源**）。反向对照：把 toolCards 里的
  // GOAL_TOOL 改回字面量 'finish_goal'，本条即红（防的是「后端改名 → 目标卡静默
  // 退回通用工具行」这类没有报错的漂移；而注释里的字样不应该让断言变绿）。
  assert.match(cards, /import \{ GOAL_TOOL, .* \} from '\.\/goalCard\.js'/, 'toolCards 必须从 goalCard.js 取工具名')
  const code = stripComments(cards)
  assert.ok(!/['"]finish_goal['"]/.test(code), 'toolCards 不得再写字面量 finish_goal（用 GOAL_TOOL）')
  assert.match(code, /\[GOAL_TOOL\]:/, 'TOOL_META 的键必须取自 GOAL_TOOL')
  assert.match(code, /msg\.tool_name === GOAL_TOOL/, '结论卡分派必须用 GOAL_TOOL')
})

t('目标工具卡：blocked 结局不得渲染成「目标达成」，按工具结果 outcome 分流', () => {
  // 防的漂移：blocked 报告（前 2 次阻塞会续跑）若仍挂「目标达成」头，用户会误以为成功。
  // 反向对照：删掉 outcome 分流，本条即红。
  const cards = stripComments(readFileSync(new URL('./toolCards.jsx', import.meta.url), 'utf8'))
  // 必须在**分派处**解析工具结果的 outcome（组件内有同名判断不算——硬编码 outcome='complete'
  // 时组件判断还在，但 blocked 永远进不来）。
  assert.match(cards, /meta\?\.outcome === 'blocked'/, '必须按工具结果 meta.outcome 判 blocked')
  assert.match(cards, /JSON\.parse\(msg\.tool_result\)/, 'outcome 必须解析自工具结果（不是 args）')
  assert.match(cards, /blockedCardSubtitle\(meta\)/, 'blocked 头部必须走带次数的副标题')
  assert.match(cards, /goal-conclusion\$\{blocked \? ' blocked'/, 'blocked 卡必须有独立样式类')
  assert.match(cards, /blockedCardSubtitle/, '必须从 goalCard.js 引入副标题纯函数')
})

t('目标条展开区显示 token 预算，blocked 终态也能看受阻报告', () => {
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.match(card, /goalBudgetText\(goal\)/, '必须用纯函数算预算文案')
  assert.match(card, /className="gb-budget"/, '预算必须有渲染位')
  assert.match(card, /GOAL_STATUS\.blocked/, 'blocked 报告可见性判据必须引用状态常量')
})

t('修改目标对话框：字符上限与后端同源，支持 Esc 取消 / Ctrl+Enter 确认', () => {
  // 防的漂移：对话框里另写一份 8000 或不显示计数——前端放行、后端 400/409。
  // 反向对照：把 GOAL_TEXT_LIMIT 换成字面量 9999，本条即红。
  assert.equal(GOAL_TEXT_LIMIT, 8000, '上限字面值必须与后端 goal handler 的 8000 一致')
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.match(card, /goal-edit-modal/, '必须渲染修改目标模态')
  assert.match(card, /GOAL_TEXT_LIMIT/, '对话框必须用同一个常量算计数与校验')
  assert.doesNotMatch(card, /\b8000\b/, '组件不得再写死 8000（上限只有 GOAL_TEXT_LIMIT 一处）')
  assert.match(card, /function Counter/, '必须有计数器组件')
  assert.match(card, /修改目标/, '对话框标题必须是「修改目标」')
})

t('目标条：「本轮进行中」活性标记由 busy 驱动，且详情可展开', () => {
  // 防的漂移：① 目标可跑几十轮，没有活性标记时用户分不清「在跑」与「卡死」；
  // ② 目标描述在标题处是单行省略，窄屏无 hover 提示，必须能展开看全文。
  // 反向对照：删掉 gb-live 那段 JSX 或 gb-body 块，本条即红。
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.match(card, /className="gb-live"/, '必须有本轮活性标记')
  assert.match(card, /active && busy &&/, '活性标记必须以 active && busy 为条件（不猜、不谎报）')
  assert.match(card, /className="gb-body"/, '必须能展开详情正文')
  assert.match(card, /gb-objective/, '展开区必须显示目标全文')
  assert.match(card, /setExpanded/, '展开开关必须真的切换展开态')
  // 操作按钮：编辑/停止/删除三件套 + 展开按钮；删除活跃目标是破坏性操作，必须有两段式确认。
  assert.match(card, /gb-icon-btn delete/, '必须有删除按钮')
  assert.match(card, /confirmDel/, '删除必须两段式确认（活跃目标会被停止）')
  assert.match(card, /IcoPause/, '停止按钮用暂停图标')
  assert.match(card, /IcoEdit/, '修改按钮用编辑图标')
  // busy 必须从 App 一路传到目标条（中途断了＝活性标记永远不出现）
  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  assert.match(app, /<ThreadPane[\s\S]{0,600}?busy=\{busy\}/, 'App 必须把 busy 传给线程区')
  const thread = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')
  assert.match(thread, /<GoalSection[\s\S]{0,400}?busy=\{busy\}/, '线程区必须把 busy 传给 GoalSection')
})

t('设置页「提问与目标」的提示不得把 markdown 记号当正文', () => {
  // 实测过的真实缺陷：`**开启目标时快照**` 与反引号包含的标识符在 JSX 文本里
  // 是**字面字符**，用户看到的是满屏星号与反引号。反向对照：把加粗记号写回去，本条即红。
  //
  // ⚠️ 该分区 2026-10-15 抽成 `settingsGoal.jsx`（App.jsx 里只剩组件调用）——
  // 断言随之指向新文件。**长度门槛必须保留**：它防的是「片段取空 → 两条否定断言恒真」
  // 这种假绿（搬迁当天正是它先报红，才发现断言还读着旧文件）。
  const src = readFileSync(new URL('./settingsGoal.jsx', import.meta.url), 'utf8')
  const block = stripComments(src)
  assert.ok(block.length > 400, `分区片段取得过短（${block.length} 字符），断言会变成假绿`)
  assert.doesNotMatch(block, /\*\*/, '提示里出现字面星号加粗：JSX 文本不解析 markdown')
  assert.doesNotMatch(block, /`/, '提示里出现反引号：换成 <code> 标签')
  // 顺带钉住「它确实还挂在设置页上」：App.jsx 必须渲染这个组件（搬走 ≠ 断开）
  const app = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  assert.match(app, /settingsTab === 'goal'[\s\S]{0,200}?<SettingsGoal/,
    'App.jsx 必须在 goal 分区渲染 <SettingsGoal（否则整个分区消失）')
})

t('【P1】可恢复判据：只有未达成终态（已停止/失败/已受阻）——已达成不是可恢复状态', () => {
  // 防的漂移：把「已达成」当成可恢复（用户会在已达成的目标上看到恢复按钮，点下去必然被后端拒）；
  // 或漏掉某一态（该态的目标永远无法恢复，只能删掉重开）。
  // 反向对照：把 completed 加进 true 集合，本条即红。
  for (const st of [GOAL_STATUS.cancelled, GOAL_STATUS.failed, GOAL_STATUS.blocked]) {
    assert.equal(isGoalResumable({ status: st }), true, `${st} 必须可恢复`)
  }
  assert.equal(isGoalResumable({ status: GOAL_STATUS.completed }), false, '已达成不可恢复（正常终点）')
  assert.equal(isGoalResumable({ status: GOAL_STATUS.active }), false, '进行中不可恢复（它对应停止按钮）')
  assert.equal(isGoalResumable(null), false)
  assert.equal(isGoalResumable({}), false)
})

t('【P1】恢复按钮接线：目标条→线程区→状态机→API 四层都在，且判据只有 isGoalResumable 一处', () => {
  // 防的漂移：四层里有任何一层断掉，恢复按钮都不会出现（且没有任何报错）。
  // 反向对照：删掉 threadPane 的 onResume 接线，本条即红。
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.match(card, /import \{[^}]*isGoalResumable[^}]*\} from '\.\/goalCard\.js'/, '判据必须来自纯函数层')
  assert.match(card, /IcoPlay/, '恢复按钮用播放图标（与停止的暂停图标成对）')
  assert.match(card, /onResume\(goal\)/, '必须把恢复动作接到按钮上')
  // **必须真的调用它**：只断言「引入了 isGoalResumable」不够——实测过内联写成
  // `goal.status !== GOAL_STATUS.active && ...` 时引入语句还在、判据却已散落（假绿）。
  assert.match(card, /isGoalResumable\(goal\)/, '恢复判据必须调用 isGoalResumable(goal)（唯一来源）')
  assert.match(card, /resumable && onResume/, '按钮可见性必须走 isGoalResumable 的结果')
  assert.match(card, /disabled=\{resuming\}/, '恢复在途时按钮必须禁用（不可重复提交）')
  // 判据不得在渲染层再写一遍状态字面量
  assert.doesNotMatch(
    card,
    /status === '(cancelled|failed|blocked)'/,
    '渲染层不得写状态字面量做恢复判据（只允许 isGoalResumable）',
  )
  const hook = readFileSync(new URL('./useGoal.js', import.meta.url), 'utf8')
  assert.match(
    hook,
    /import \{ startGoal, getGoal, cancelGoal, resumeGoal, editGoal, deleteGoal \} from '\.\/api\.js'/,
    '状态机必须走 api.js 封装',
  )
  assert.match(hook, /async function resume\(g\)/, '状态机必须有 resume 动作')
  assert.match(hook, /setResuming\(true\)/, '恢复在途状态必须真的设置')
  const api = readFileSync(new URL('./api.js', import.meta.url), 'utf8')
  assert.match(api, /export const resumeGoal/, 'api.js 必须有 resumeGoal 封装')
  assert.match(api, /\/resume`/, 'api.js 必须打 /resume 端点')
  const thread = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')
  assert.match(thread, /onResume=\{goalCtl\.resume\}/, '线程区必须把恢复动作接到状态机上')
  assert.match(thread, /resuming=\{goalCtl\.resuming\}/, '线程区必须把恢复在途状态传下去')
})

await runCases(cases)
