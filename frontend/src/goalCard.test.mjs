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
  GOAL_TOOL, GOAL_STATUS, GOAL_TEXT_LIMIT, isGoalActive, isGoalDrafting, isGoalTerminal,
  isGoalResumable, goalStatusLabel, goalHeading, goalProgressText, goalBudgetText, formatTokens,
  blockedCardSubtitle, goalTitle, goalStopReason, validateGoalInput, validateGoalEdit,
  GOAL_EDIT_LIMIT, goalRoundContinues,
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
    blocked: 'blocked', drafting: 'drafting', paused: 'paused',
  })
})

t('草稿阶段：占活跃位但不是终态，且不显示轮次进度', () => {
  // 用户报的缺陷驱动：草稿阶段若不占活跃位，目标条就没有「停止目标」，
  // 用户只能干等 180 秒超时自动批准，或刷新页面才看得到它。
  // 反向对照：把 isGoalActive 改回只认 active → 第 1 条即红。
  assert.equal(isGoalActive({ status: GOAL_STATUS.drafting }), true, '草稿阶段必须算活跃')
  assert.equal(isGoalTerminal({ status: GOAL_STATUS.drafting }), false, '草稿阶段不是终态')
  assert.equal(isGoalDrafting({ status: GOAL_STATUS.drafting }), true)
  assert.equal(isGoalDrafting({ status: GOAL_STATUS.active }), false)
  assert.equal(isGoalDrafting(null), false)
  // 轮次文案：草稿阶段说「草稿待审批」，不得显示「第 1/50 轮」（那会让人以为已在跑）
  assert.equal(goalProgressText({ status: GOAL_STATUS.drafting, turns: 1, max_turns: 50 }), '草稿待审批')
  // 活性文案与标签：独立措辞，不复用「进行中」
  assert.equal(goalStatusLabel(GOAL_STATUS.drafting), '待审批')
  assert.equal(goalHeading(GOAL_STATUS.drafting), '正在拟定目标')
})

t('活跃/终态判定', () => {
  assert.equal(isGoalActive(active), true)
  assert.equal(isGoalTerminal(active), false)
  for (const st of ['completed', 'failed', 'cancelled', 'blocked', 'drafting']) {
    if (st !== 'drafting') assert.equal(isGoalActive({ status: st }), false)
    if (st !== 'drafting') assert.equal(isGoalTerminal({ status: st }), true)
  }
  assert.equal(isGoalActive(null), false)
  assert.equal(isGoalTerminal(null), false)
})

t('状态标签覆盖六种取值', () => {
  assert.equal(goalStatusLabel('drafting'), '待审批')
  assert.equal(goalStatusLabel('active'), '进行中')
  assert.equal(goalStatusLabel('completed'), '已达成')
  assert.equal(goalStatusLabel('failed'), '失败')
  assert.equal(goalStatusLabel('cancelled'), '已停止')
  assert.equal(goalStatusLabel('blocked'), '已受阻')
})

t('目标条标题（goalHeading）覆盖六种状态', () => {
  assert.equal(goalHeading('drafting'), '正在拟定目标')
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

t('标题空目标有占位，不返回空串；有 raw_request 时优先它', () => {
  assert.equal(goalTitle({ objective: '  做事  ' }), '做事')
  assert.equal(goalTitle({}), '（未命名目标）')
  assert.equal(goalTitle(null), '（未命名目标）')
  // 草稿批准后 objective 会换成模型补全的长指令；目标条要显示用户原话。
  // 反向对照：去掉 raw_request 分支 → 第 4 条即红。
  assert.equal(
    goalTitle({ raw_request: ' 修好登录 ', objective: '【背景】…一大段补全稿…' }),
    '修好登录',
    '有用户原话时必须显示原话，不得显示补全稿',
  )
  // 旧记录没有 raw_request（列为迁移时新增）→ 自然回落 objective
  assert.equal(goalTitle({ raw_request: null, objective: '旧目标' }), '旧目标')
  assert.equal(goalTitle({ raw_request: '   ', objective: '旧目标' }), '旧目标', '空白原话不得当标题')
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
  const ok = validateGoalInput('  修好登录  ')
  assert.equal(ok.ok, true)
  assert.equal(ok.objective, '修好登录')
  // 超长（按字符，中文按 1 计）
  assert.equal(validateGoalInput('字'.repeat(8001), '').ok, false)
  assert.equal(validateGoalInput('字'.repeat(8000), '').ok, true)
  // 完成标准已于 2026-10-18 整体移除：校验结果里不得再有 doneWhen 字段
  // （留着它会让调用方又去读一个不存在的入口）。反向对照：把 doneWhen 加回返回值即红。
  assert.equal('doneWhen' in ok, false, '完成标准已移除，校验结果不得再带 doneWhen')
})

t('修改目标的上限是文档体量（40000），不是开启时那句话的 8000', () => {
  // 草稿批准后 objective 是整份目标文档（十节骨架），用 8000 会让「修改目标」
  // 对任何走过草稿流程的目标永久禁用确认按钮。
  assert.equal(GOAL_EDIT_LIMIT, 40000)
  assert.ok(GOAL_EDIT_LIMIT > GOAL_TEXT_LIMIT)
  assert.equal(validateGoalEdit('字'.repeat(20000)).ok, true, '一万字的目标文档必须可改')
  assert.equal(validateGoalEdit('字'.repeat(40001)).ok, false)
  assert.equal(validateGoalEdit('   ').ok, false)
  // 开启入口仍按 8000 拦（用户输入的是目标，不是文档）
  assert.equal(validateGoalInput('字'.repeat(8001)).ok, false)
  // 渲染层必须用文档上限（否则又是那个「看得见改不了」的 bug）
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.match(card, /GOAL_EDIT_LIMIT/, '修改目标对话框必须用 GOAL_EDIT_LIMIT')
  assert.doesNotMatch(
    card,
    /len > GOAL_TEXT_LIMIT/,
    '修改目标不得再用开启入口的 8000 上限（反向对照：改回去即红）',
  )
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
  assert.match(api, /export const pauseGoal/, 'api.js 必须有 pauseGoal 封装（暂停 ≠ 放弃）')
  assert.match(api, /export const editGoal/, 'api.js 必须有 editGoal 封装（修改目标）')
  assert.match(api, /export const deleteGoal/, 'api.js 必须有 deleteGoal 封装（删除目标）')
  assert.match(api, /\/goal`/, 'api.js 必须打 /goal 端点')
  // 状态机在 useGoal.js（自 App.jsx 抽出）；App 只负责把它接到会话语境上。
  const hook = readFileSync(new URL('./useGoal.js', import.meta.url), 'utf8')
  assert.match(
    hook,
    /import \{ startGoal, getGoal, pauseGoal, resumeGoal, editGoal, deleteGoal \} from '\.\/api\.js'/,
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
  assert.match(thread, /onPause=\{goalCtl\.pause\}/, '线程区必须把暂停动作接到状态机上（可恢复，不是放弃）')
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
  // ⚠ 必须**切出 catch 段**再判：函数里有两处复位（成功但已终态那条也在内），
  // 只对整段 body 判会漏掉「失败路径不复位」这种破坏 —— 实测过的假绿。
  //
  // 复位的形态在 2026-10-19 改成 `turn.clearIf(sid)`（回合视图带归属，busy 由它派生）：
  // 断言因此钉「catch 段里必须有一条清掉本回合归属/读数的调用」，而不是某个 setter 名。
  const catchAt = body.indexOf('.catch(')
  assert.ok(catchAt > 0, 'adoptStartedRun 必须有拉取失败的 catch 分支')
  assert.match(
    body.slice(catchAt),
    /turn\.(clearIf|clear)\(/,
    '拉取失败必须复位回合视图（否则 busy 停在 true，列表轮询永远接管不了）',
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

t('【P1】Goal 模式下 @ 文件引用必须可用（只关掉命令菜单，不关文件补全）', () => {
  // 用户报的真缺陷（2026-10-18）：「输入框 goal 后无法使用 @文件」。
  // 根因：composer 的 onChange 在 goalMode 时整份 `setMention(null)` 直接 return，
  // 于是 `@` 永远弹不出候选——而「把 src/a.rs 改成 X」恰恰是最常见的目标描述写法。
  // 修法：只把 `/`（命令菜单，与目标描述无关）关掉，`@` 照常。
  //
  // 断言口径（按剥离注释后的代码判，否则注释里提到的字样会假绿）：
  //   ① Goal 模式下仍调用 detectMention，且传 `allowSlash: !goalMode`；
  //   ② **不得**再有「goalMode 时整份短路成 setMention(null)」的写法。
  // 反向对照：把 onChange 改回 `if (goalMode) { setMention(null); return }` → ② 立刻红。
  const composer = stripComments(readFileSync(new URL('./composer.jsx', import.meta.url), 'utf8'))
  assert.match(
    composer,
    /detectMention\([^)]*\{ allowSlash: !goalMode \}/,
    'Goal 模式下必须仍走 detectMention，并用 allowSlash 只关掉 / 命令补全',
  )
  assert.doesNotMatch(
    composer,
    /if \(goalMode\)\s*\{\s*setMention\(null\);\s*return\s*\}/,
    'Goal 模式不得整份短路补全（那正是 @文件 用不了的根因）',
  )
  // 判据本身已单测覆盖（mention.test.mjs 的 allowSlash 用例），这里只钉接线。
  const mention = readFileSync(new URL('./mention.js', import.meta.url), 'utf8')
  assert.match(mention, /allowSlash = true/, 'detectMention 必须有 allowSlash 开关且缺省为 true')
  assert.match(mention, /if \(!allowSlash\) return null/, '关掉 / 时必须在 @ 判定之后才返回 null')

  // ② 候选弹层开的 Esc 必须先关弹层，不得直接退出 Goal 模式并清空草稿
  //   （用户输 `@` 想引用文件时，Esc 本意只是关掉候选框）。
  const kd = composer.indexOf('onKeyDown={(e) => {')
  assert.ok(kd > 0, '切不出 textarea 的 onKeyDown（写法变了请同步本用例）')
  const body = composer.slice(kd, kd + 1600)
  const escInMention = body.indexOf("e.key === 'Escape') { e.preventDefault(); setMention(null)")
  const escGoal = body.indexOf('onExitGoalMode?.()')
  assert.ok(escInMention > 0, '补全弹层必须能被 Esc 关掉')
  assert.ok(
    escInMention < escGoal,
    'Esc 处理顺序反了：补全弹层必须在 Goal 退出之前（否则关候选框会连目标草稿一起清掉）',
  )
})

t('【P2】从候选里选内置命令（/goal）必须**就地删掉触发段**，不得靠「只认字符串开头」的 strip', () => {
  // 2026-10-21 实测缺陷：`applyMention` 的内置命令分支只调 `enterGoalMode()` 就 return，
  // 把「删触发词」交给 `enterGoalMode → stripGoalTrigger`（只删**字符串开头**的字面 `/goal`）。
  // 而用户选候选时输入框里往往只有 `/` / `/g` / `/go` / `/goa`（还没打全），
  // 根本没有 `/goal` 这个字面量 → 前缀留在框里，与随后写的目标描述拼成 `/把登录修好`。
  // 无头 Chrome 实测（修前）：打 `/` 点候选 `/goal` → textarea 仍为 `/`、Goal 模式已开启；
  // 打 `/go` + Enter 同理。目标正文里那个假斜杠用户与模型都能看到。
  // 反向对照：把内置分支改回 `if (item.builtin === 'goal') { enterGoalMode(); return }` → 本条红。
  const app = stripComments(readFileSync(new URL('./App.jsx', import.meta.url), 'utf8'))
  const at = app.indexOf('function applyMention(item)')
  assert.ok(at > 0, '找不到 App.jsx::applyMention（写法变了请同步本用例）')
  const open = app.indexOf('{', at)
  let depth = 0
  let end = -1
  for (let i = open; i < app.length; i++) {
    if (app[i] === '{') depth++
    else if (app[i] === '}') { depth--; if (depth === 0) { end = i; break } }
  }
  assert.ok(end > open, 'applyMention 花括号没配平（取样失败，先修取样别改断言）')
  const body = app.slice(open + 1, end)
  assert.match(
    body,
    /if \(mention\.type === '\/' && item\.builtin\)[\s\S]{0,200}?spliceMentionTrigger\(input, start, pos, ''\)/,
    '内置命令分支必须先按「触发段的实际位置」把它删掉（spliceMentionTrigger(..., \'\')）：' +
      '用户选候选时框里只有 `/` 或 `/go`，`stripGoalTrigger` 认不出它，前缀会留成目标正文的一部分',
  )
  // 触发段位置必须由 detectMention 现算（不能沿用可能已过期的 mention.start）
  assert.match(body, /const start = m \? m\.start : mention\.start/, '触发段起点必须现算')
  // 普通候选（技能/流程命令/@ 文件）也必须走同一条实现，不得再手写 slice 拼接
  assert.match(body, /spliceMentionTrigger\(input, start, pos, insert\)/, '普通候选也必须走同一实现')
  assert.doesNotMatch(
    body, /input\.slice\(0, start\) \+ insert \+ input\.slice\(pos\)/,
    '不得再手写一遍拼接：那正是两份副本会漂移的地方',
  )
})

t('Goal 模式必须能提交图片与附件（后端已收，前端不得静默丢弃）', () => {
  // 防的漂移：goalCtl.start 只传 objective 文本时，输入区里的图片/文本附件被静默丢弃——
  // 界面上缩略图还在，模型却看不到，且没有任何报错。
  // 反向对照：把 App 的 `goalCtl.start(...)` 第三个参数删掉，本条即红。
  const app = stripComments(readFileSync(new URL('./App.jsx', import.meta.url), 'utf8'))
  const starts = [...app.matchAll(/goalCtl\.start\(/g)]
  assert.equal(starts.length, 2, `goalCtl.start 应有 2 处调用，实为 ${starts.length}`)
  for (const m of starts) {
    const seg = app.slice(m.index, m.index + 120)
    // 形如 `goalCtl.start(objective, pendingImages)`：第 2 个实参必须是图片。
    assert.match(
      seg,
      /goalCtl\.start\([^,()]+,\s*pendingImages\s*\)/,
      '两处开启入口都必须把 pendingImages 传给 goalCtl.start（少传即静默丢弃）',
    )
  }
  // 状态机必须透传给 API 层，API 层必须进门请求体
  const hook = readFileSync(new URL('./useGoal.js', import.meta.url), 'utf8')
  assert.match(hook, /async function start\(objective, images\)/, 'useGoal.start 必须接 images')
  // 传下去的必须是**从 images 派生**的那一份，且只留 mime/data（本地预览字段不进请求体）。
  assert.match(hook, /images\.map\(\(\{ mime, data \}\) => \(\{ mime, data \}\)\)/, '必须把 images 收敛成 mime/data')
  assert.match(
    hook,
    /const imgs = [\s\S]{0,200}?:\s*undefined/,
    '无图时必须传 undefined（空数组会让请求体带上无意义的 images: []）',
  )
  const sgCall = /startGoal\(([^)]*)\)/.exec(hook)
  assert.ok(sgCall, 'useGoal 必须调用 startGoal')
  assert.equal(
    sgCall[1].split(',').length,
    4,
    `startGoal 必须传满 4 个参数（sid/objective/mode/images），实际: ${sgCall[1]}`,
  )
  assert.match(sgCall[1], /\bimgs\b/, '第 4 个参数必须是从 images 派生的 imgs')
  const api = readFileSync(new URL('./api.js', import.meta.url), 'utf8')
  assert.match(api, /export const startGoal = \([^)]*images[^)]*\)/, 'api.startGoal 必须接 images')
  assert.match(
    api,
    /images && images\.length \? \{ images \} : \{\}/,
    '请求体只在真有图时带 images（空数组会让请求体无谓变大）',
  )
  // 后端同源上限：goal 端点必须与 /api/chat 共用 validate_input
  const rs = readFileSync(new URL('../../crates/app/src/goal/mod.rs', import.meta.url), 'utf8')
  assert.match(rs, /crate::routes::validate_input\(/, 'goal 端点必须共用 validate_input（同一套上限）')
  assert.match(rs, /images: Vec<crate::llm::ImagePart>/, 'StartGoalReq 必须收 images')
})

t('完成标准（done_when）已整体移除，不得回潮', () => {
  // 2026-10-18 用户拍板：界面上从来没有「完成标准」输入入口，后端却留着字段与一段提示词
  // 分支，于是每一轮都往提示词里塞一句「（用户未显式给出完成标准…）」的固定文字——
  // 它不携带任何用户信息，只是把「本来就没有这条信息」写长了。整个能力已移除。
  //
  // 为什么这条门禁必须存在：删掉一个字段后，最容易被次生改动带回来（比如有人参照
  // 旧文档又加一个输入框）。而它回来时**不会有任何报错**——只是提示词里多一段噪声。
  //
  // 判据（逐层扫，任何一层出现即红）：
  //   ① 后端 Goal 结构体与 SQL 列清单不得再有 done_when；
  //   ② 后端三个提示词构造函数不得再有 done_when 形参；
  //   ③ 前端 api/useGoal/goalCard 不得再有 done_when/doneWhen 形参或请求字段；
  //   ④ 渲染层不得再渲染「完成标准」。
  // 反向对照（已实测）：把 Goal 的 `done_when` 字段加回 → ① 立刻红。
  const rs = readFileSync(new URL('../../crates/app/src/goal/mod.rs', import.meta.url), 'utf8')
  const be = stripComments(rs)
  assert.doesNotMatch(be, /pub done_when:/, 'Goal 结构体不得再有 done_when 字段')
  assert.doesNotMatch(be, /GOAL_COLS[^;]*done_when/, 'SQL 列清单不得再有 done_when')
  assert.doesNotMatch(be, /fn (first_round_prompt|resume_prompt)\([^)]*done_when/, '提示词构造函数不得再有 done_when 形参')
  assert.doesNotMatch(be, /"# 完成标准/, '提示词不得再产出「# 完成标准」段')

  for (const [file, patterns] of [
    ['./api.js', [/done_when/, /doneWhen/]],
    ['./useGoal.js', [/doneWhen/]],
    ['./goalCard.js', [/doneWhen/]],
  ]) {
    const src = stripComments(readFileSync(new URL(file, import.meta.url), 'utf8'))
    for (const re of patterns) {
      assert.doesNotMatch(src, re, `${file} 不得再有完成标准残留（该能力已整体移除）`)
    }
  }
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.doesNotMatch(card, /done_when|donewhen/, '目标条不得再渲染完成标准')
  const composer = stripComments(readFileSync(new URL('./composer.jsx', import.meta.url), 'utf8'))
  assert.doesNotMatch(composer, /donewhen|goalDoneWhen/, 'Goal 输入区不得再有完成标准输入框')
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
  // 防的漂移：对话框里另写一份字面量或不显示计数——前端放行、后端 400/409。
  // 上限是**文档体量** `GOAL_EDIT_LIMIT`（后端 `MAX_DOCUMENT_CHARS`）：沿用开启入口的
  // 8000 会让任何走过草稿流程的目标（objective 即整份文档）永远改不了。
  // 反向对照：把 GOAL_EDIT_LIMIT 换成字面量 9999，本条即红。
  assert.equal(GOAL_EDIT_LIMIT, 40000, '上限字面值必须与后端 MAX_DOCUMENT_CHARS 一致')
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.match(card, /goal-edit-modal/, '必须渲染修改目标模态')
  assert.match(card, /GOAL_EDIT_LIMIT/, '对话框必须用同一个常量算计数与校验')
  assert.doesNotMatch(card, /\b8000\b/, '组件不得再写死 8000（上限只有 GOAL_EDIT_LIMIT 一处）')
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

t('【P1】提示音判据：只有目标进入终态才响，推进中的轮不响', () => {
  // 用户报的缺陷（2026-10-17）：「goal模式 没有完成目标情况下 不要发出提示音」。
  // 一个 goal 轮 = 一个普通 run，而 handleRunEnd 原本无条件 playCue —— 50 轮的目标响 50 次，
  // 听觉上等同于故障。
  //
  // 判据口径（用户拍板）：**目标进入终态才响**。终态 = active 之外的四种
  // （completed / failed / cancelled / blocked）——达成、失败、被停止、受阻都需要人回来看。
  //
  // 反向对照（已实测）：把 goalRoundContinues 改成 `return true` → 下面「目标达成要响」
  // 与「普通对话要响」同时红；改成 `return false` → 「推进中的轮不响」红。
  const RID = 'run-7'
  const at = (status, runId = RID) => ({ status, current_run_id: runId, turns: 2, max_turns: 50 })

  // ① 推进中且这正是目标的当前轮 → 还会继续 ⇒ 不响（本次要修的主场景）
  assert.equal(goalRoundContinues(at('active'), RID), true, '目标还在推进：不得响')
  // ② 草稿轮同理：它也是「目标还会继续」的中间轮，不得响
  //   （180 秒等审批时响一声会让人以为目标已经完了）。
  assert.equal(goalRoundContinues(at('drafting'), RID), true, '草稿轮也是中间轮：不得响')
  // ③ 五种终态都要响：它们都需要人回来看一眼
  for (const st of [
    GOAL_STATUS.completed, GOAL_STATUS.failed, GOAL_STATUS.cancelled, GOAL_STATUS.blocked,
  ]) {
    assert.equal(goalRoundContinues(at(st), RID), false, `${st} 是目标终态，必须响一次`)
  }
  // ④ 目标还在推进，但刚结束的是**别的** run（历史轮 / 队列任务 / 用户插入后的任务）→ 响
  assert.equal(
    goalRoundContinues(at('active'), 'run-other'), false,
    '只有目标的当前轮才谈得上「还会继续」；别的 run 结束就是任务完了',
  )
  // ⑤ 两条 fallback 返回 false（照常响）——静音是「已经知道目标还会跑」才做的事，
  //    不知道就响：漏掉一次「任务真的结束了」比多响一次更糟。
  assert.equal(goalRoundContinues(null, RID), false, '没有目标 → 普通对话，照常响')
  assert.equal(goalRoundContinues(undefined, RID), false, '拉取失败 → 照常响（不得静音）')
  assert.equal(goalRoundContinues(at('active'), null), false, '拿不到 run id → 照常响')
  assert.equal(goalRoundContinues({}, RID), false, '残缺记录 → 照常响')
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
    /import \{ startGoal, getGoal, pauseGoal, resumeGoal, editGoal, deleteGoal \} from '\.\/api\.js'/,
    '状态机必须走 api.js 封装',
  )
  assert.match(hook, /async function resume\(g, note\)/, '状态机必须有 resume 动作，且能带用户指示')
  assert.match(hook, /setResuming\(true\)/, '恢复在途状态必须真的设置')
  const api = readFileSync(new URL('./api.js', import.meta.url), 'utf8')
  assert.match(api, /export const resumeGoal/, 'api.js 必须有 resumeGoal 封装')
  assert.match(api, /\/resume`/, 'api.js 必须打 /resume 端点')
  const thread = readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8')
  assert.match(thread, /onResume=\{goalCtl\.resume\}/, '线程区必须把恢复动作接到状态机上')
  assert.match(thread, /resuming=\{goalCtl\.resuming\}/, '线程区必须把恢复在途状态传下去')
})

t('【P1】切到/退出 Goal 模式不得吞掉输入框已有文本（只摘 /goal 命令词）', () => {
  // 用户报的真缺陷（2026-10-18）：「切换goal的时候 会吞掉输入框的所有已有文本」。
  // 根因：`enterGoalMode` / `exitGoalMode` 都无条件 `setInput('')`，`saveDraft` 还在
  // Goal 模式下把文本剔成空串。于是：
  //   ① 已经写了一半的正文在切到 Goal 那一刻被整段删掉；
  //   ② Goal 模式里写好的目标描述，按 Esc / 点 × 退出时同样被删；
  //   ③ 切到别的会话再切回来，草稿是空的。
  // 用户没有任何撤销入口，只能重打。
  //
  // 断言口径（剥离注释后判，否则注释里的字样会假绿）：
  //   ① `enterGoalMode` 必须用 `stripGoalTrigger` 摘命令词，**不得** `setInput('')`；
  //   ② `exitGoalMode` 不得清空 input（放弃的是「按目标提交」，不是用户写的字）；
  //   ③ `saveDraft` 不得再按 goalMode 剔空文本。
  // 反向对照（已实测）：把 enterGoalMode 改回 `setInput('')` → 本条红。
  const app = stripComments(readFileSync(new URL('./App.jsx', import.meta.url), 'utf8'))

  const enterAt = app.indexOf('function enterGoalMode(')
  assert.ok(enterAt > 0, '找不到 enterGoalMode')
  const enterEnd = app.indexOf('\n  }', enterAt)
  assert.ok(enterEnd > enterAt, '切不出 enterGoalMode 函数体（写法变了请同步本用例）')
  const enter = app.slice(enterAt, enterEnd)
  assert.match(enter, /setInput\(\(prev\) => stripGoalTrigger\(prev\)\)/, 'enterGoalMode 必须只摘命令词')
  assert.doesNotMatch(enter, /setInput\(''\)/, '进入 Goal 模式不得清空输入框（那正是吞文本的根因）')

  const exitAt = app.indexOf('function exitGoalMode(')
  assert.ok(exitAt > 0, '找不到 exitGoalMode')
  const exitEnd = app.indexOf('\n  }', exitAt)
  const exit = app.slice(exitAt, exitEnd)
  assert.doesNotMatch(exit, /setInput\(''\)/, '退出 Goal 模式不得清空输入框（用户写好的文本要留下）')

  const draftAt = app.indexOf('function saveDraft(')
  assert.ok(draftAt > 0, '找不到 saveDraft')
  const draftEnd = app.indexOf('\n  }', draftAt)
  const draft = app.slice(draftAt, draftEnd)
  assert.doesNotMatch(draft, /goalMode\s*\?\s*''/, 'saveDraft 不得按 goalMode 剔空文本（切会话会丢草稿）')
  assert.match(draft, /input,/, 'saveDraft 必须原样保存 input')

  // 判据本身在纯函数层（有单测）：接线断了这里一起红
  const ci = readFileSync(new URL('./composerInput.js', import.meta.url), 'utf8')
  assert.match(ci, /export function stripGoalTrigger/, 'stripGoalTrigger 唯一实现必须在 composerInput.js')
  assert.match(app, /stripGoalTrigger/, 'App 必须真的调用它（不得自己写一份 replace）')
})

t('【P1】目标卡必须真的渲染「等待重试」行（否则后端写再多字段用户也看不见）', () => {
  // 为什么需要这条：倒计时文案的正确性已由 `retryStatus.test.mjs` 钉住，但
  // **纯函数对不代表界面会调它**。这类“写了但没接上”的缺陷在本仓出过多次，
  // 而它的表现恰好是“后端字段都在、界面什么都没有”（不报错）。
  //
  // 反向对照（已实测）：把 `goalCard.jsx` 里两处 `{retry && ...}` 整段删掉 → 本条红。
  const card = stripComments(readFileSync(new URL('./goalCard.jsx', import.meta.url), 'utf8'))
  assert.match(
    card,
    /import \{ goalRetryLine, isGoalWaitingRetry \} from '\.\/retryStatus\.js'/,
    '目标卡必须从唯一实现（retryStatus.js）取重试读数，不得自己拼文案',
  )
  assert.match(card, /const retry = waitingRetry \? goalRetryLine\(/, '必须调 goalRetryLine 算倒计时')
  // 收起态与展开态两处都要有：收起是常态，看不到等于没实现。
  // 匹配 `retry && (`（不要求紧跟 `{`）：收起态那处写成 `{!expanded && retry && (`，
  // 写成 `\{retry` 就会漏数一处（本条初版正是因此变红）。
  const hooks = card.match(/retry && \(/g) || []
  assert.ok(
    hooks.length >= 2,
    `展开态与收起态都必须渲染重试行（实际 ${hooks.length} 处）`,
  )
  assert.match(card, /className=\{`gb-retry \$\{retry\.overdue \? 'overdue' : ''\}`\}/, '必须带 overdue 态（到期未被接手时不得假装正常）')
  // 倒计时要真的每秒推进：没有 timer 就永远显示初值
  assert.match(card, /setInterval\(\(\) => setNowMs\(Date\.now\(\)\), 1000\)/, '倒计时必须每秒推进')
  assert.match(card, /if \(!waitingRetry\) return undefined/, '无重试时不得白跑计时器')
  // 分母来自设置的展示值，必须在装配链上（App → threadPane → GoalSection → GoalBar）
  const thread = stripComments(readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8'))
  assert.match(thread, /goalRetryMax=\{goalRetryMax\}/, '线程区必须把上限透传下去')
  const app = stripComments(readFileSync(new URL('./App.jsx', import.meta.url), 'utf8'))
  // 用**未去注释**的原文判这一条：`stripComments` 的块注释正则会被 JSX 里
  // 不平衡的 `/*` 字样带偏（实测：同一段落被整块吃掉，导致假红）。
  // 本判据的字面量只出现在代码里，不会与注释混淆。
  const appRaw = readFileSync(new URL('./App.jsx', import.meta.url), 'utf8')
  assert.match(appRaw, /Number\(settings\?\.goal_retry_attempts\)/, '上限必须来自设置读数')
})

t('【P1】阶段条必须显示重试的具体次数（旧实现重试期没有任何事件）', () => {
  // 用户报的原问题：「重试时界面一动不动，分不清在等上游还是卡死了」。
  // 三处必须同时接上，缺一处就退化成“一行静态文案”：
  //   ① App 收到 `retry` 事件→ 推阶段到 retrying + 记下读数；
  //   ② 阶段条能接收详细文案并优先显示它；
  //   ③ 兜底 tick 不得在重试期内把阶段改写回 thinking（那是长等待时的真实路径）。
  //
  // 反向对照（已实测）：把 `handleRunEvent` 里的 `if (ev.type === 'retry')` 整支删掉 →
  // 后端用例（`重试期间向前端发出retry事件并最终成功`）仍绿而本条红——
  // 这正是“事件发了、界面没接”的形态。
  const app = stripComments(readFileSync(new URL('./App.jsx', import.meta.url), 'utf8'))
  assert.match(app, /if \(ev\.type === 'retry'\)/, '事件分发必须接住 retry')
  assert.match(app, /setRunPhase\('retrying'\)/, '收到 retry 必须把阶段推过去')
  // 读数整条存下（含后端给的**绝对**到期时刻 `next_at`）。
  //
  // 这条断言原本钉的是 `retryUntilRef.current = Date.now() + delay_ms`——那正是
  // 2026-10-19 用户报「重试显示跨会话」的根因：重放是 `since=0` 全量，历史事件按
  // 「到达时刻 + 相对时长」推算就会凭空造出一个未来（末档 300s）。现在改钉**反面**：
  // 根本不许出现这种推算，等待判据只能读事件自带的绝对时刻。
  assert.match(app, /setRunRetry\(ev\)/, '必须记下整条读数（含绝对到期时刻 next_at）')
  assert.ok(
    !/Date\.now\(\)\s*\+\s*Math\.max\(0,\s*Number\(ev\.delay_ms\)/.test(app),
    '不得用「到达时刻 + delay_ms」推算到期（重放会造出未来 → 跨会话显示正在重试）',
  )
  assert.match(
    app,
    /if \(retryWaiting\(tv\.retry, Date\.now\(\)\)\)/,
    '兜底 tick 必须避让重试等待期（否则 3s 后就被改成「正在思考」），且判据是绝对到期时刻',
  )
  const chip = stripComments(readFileSync(new URL('./settingsCards.jsx', import.meta.url), 'utf8'))
  assert.match(chip, /retrying: '[^']+'/, 'PHASE_LABEL 必须有 retrying（不得自造第二份枚举）')
  // 阶段条收的是**整条读数**而不是算好的文案：剩余时长必须逐秒推进，而重试等待期
  // 没有事件、没有其它 state 变化——文案若只在宿主渲染时算一次，就会永远停在
  // 「5s 后重试」那一句（过几分钟还这么写就是假话）。所以计时要跟着组件走。
  assert.match(
    chip,
    /WorkChip\(\{ phase, visible, retry \}\)/,
    '阶段条必须接收重试读数（含绝对到期时刻），不得只收一段算好的文案',
  )
  assert.match(chip, /retryChipText\(retry, nowMs\)/, '阶段条必须按当下时间算剩余时长')
  assert.match(
    chip,
    /setInterval\(\(\) => setNowMs\(Date\.now\(\)\), 1000\)/,
    '倒计时必须自己每秒推（否则重试等待期界面上那句「5s 后重试」永远不变）',
  )
  const thread = stripComments(readFileSync(new URL('./threadPane.jsx', import.meta.url), 'utf8'))
  assert.match(
    thread,
    /<WorkChip phase=\{phaseActive\} visible=\{activeEmpty\} retry=\{retry\} \/>/,
    '线程区必须把重试读数传给阶段条',
  )
  // 侧栏同一张枚举
  const side = stripComments(readFileSync(new URL('./sidebar.jsx', import.meta.url), 'utf8'))
  assert.match(side, /retrying: '[^']+'/, '侧栏相位文案必须含 retrying')
})

await runCases(cases)
