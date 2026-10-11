// decorateMessages 的行为契约测试。
//
// 为什么值得单测：它是「MessageView 用 React.memo 正确性」的唯一前提。
//   - 必须**纯**（不原地变异入参）：否则同引用的 msg 内容悄悄变了，memo 漏更新
//     → 用户看到过期的分组头 / 后台上台命令。
//   - 必须**尽量保留引用**：未变更的行返回原对象，memo 才能拦住绝大多数行。
// 这两条互相拉扯，是回归高发区（曾出现就地 m.bg_cmd = ... 的写法）。
//
// 运行：node src/decorateMessages.test.mjs

let pass = 0, fail = 0
function ok(name, cond) {
  if (cond) { pass++; console.log(`  ok  ${name}`) }
  else { fail++; console.log(`  FAIL ${name}`) }
}
function eq(name, a, b) { ok(`${name}（${JSON.stringify(a)} === ${JSON.stringify(b)}）`, JSON.stringify(a) === JSON.stringify(b)) }

// ---- 测的是**线上那份实现**：`App.jsx` 与 `messages.jsx` 都从该模块导入 ----
// （此前本文件抄了一份 `decorateMessages` 来测，抄的测试拦不住真实代码的回归。）
import { decorateMessages, findConclusionEchoIndexes, classifyLiveTextBlock, classifyLiveTextBlocks } from './messageDecorate.js'

console.log('decorateMessages')

// 1. 并行分组：assistant(tool_calls) 后连续 N 个 tool → 首条标 group_start/group_size
{
  const src = [
    { id: 7, role: 'assistant', tool_calls: '[]' },
    { id: 8, role: 'tool', tool_name: 'run_command' },
    { id: 9, role: 'tool', tool_name: 'read_file' },
    { id: 10, role: 'tool', tool_name: 'list_dir' },
    { id: 11, role: 'assistant' },
  ]
  const out = decorateMessages(src)
  ok('首条 tool 标 group_start', out[1].group_start === true)
  eq('group_size 等于并发工具数', out[1].group_size, 3)
  ok('组内后续 tool 不标 group_start', !out[2].group_start && !out[3].group_start)
}

// 2. 只有单个 tool（无并行）时不标分组头
{
  const out = decorateMessages([
    { id: 1, role: 'assistant', tool_calls: '[]' },
    { id: 2, role: 'tool', tool_name: 'run_command' },
    { id: 3, role: 'assistant' },
  ])
  ok('单个 tool 不标 group_start', !out[1].group_start)
}

// 3. 后台任务关联：run_background 的 task_id → 命令，注入 wait_task 卡片
{
  const src = [
    { id: 1, role: 'assistant', tool_calls: '[]' },
    { id: 2, role: 'tool', tool_name: 'run_background',
      tool_args: JSON.stringify({ command: 'pwsh ./build.ps1' }),
      tool_result: JSON.stringify({ output: '已启动。任务 ID: t-abc123\n' }) },
    { id: 3, role: 'assistant' },
    { id: 4, role: 'tool', tool_name: 'wait_task', tool_args: JSON.stringify({ task_id: 't-abc123' }) },
  ]
  const out = decorateMessages(src)
  eq('wait_task 卡片注入真实命令', out[3].bg_cmd, 'pwsh ./build.ps1')
}

// 4. 找不到 run_background 时，不凭空造 bg_cmd（旧历史回退裸 task_id）
{
  const out = decorateMessages([
    { id: 1, role: 'tool', tool_name: 'wait_task', tool_args: JSON.stringify({ task_id: 'nope' }) },
  ])
  ok('无来源时不注入 bg_cmd', out[0].bg_cmd === undefined)
}

// 5. 【关键】纯函数：绝不改写入参对象
{
  const tool = { id: 2, role: 'tool', tool_name: 'run_command' }
  const src = [{ id: 1, role: 'assistant', tool_calls: '[]' }, tool, { id: 3, role: 'tool', tool_name: 'read_file' }]
  decorateMessages(src)
  ok('入参未被写入 group_start', tool.group_start === undefined)
  ok('入参未被写入 group_size', tool.group_size === undefined)

  const wait = { id: 5, role: 'tool', tool_name: 'wait_task', tool_args: JSON.stringify({ task_id: 'x' }) }
  const src2 = [
    { id: 4, role: 'tool', tool_name: 'run_background',
      tool_args: JSON.stringify({ command: 'echo hi' }),
      tool_result: JSON.stringify({ output: '任务 ID: x' }) },
    wait,
  ]
  decorateMessages(src2)
  ok('入参未被写入 bg_cmd', wait.bg_cmd === undefined)
}

// 6. 【关键】引用稳定性：未变更的行保持原对象引用（memo 才有意义）
{
  const a = { id: 1, role: 'assistant', content: 'hi' }
  const b = { id: 2, role: 'tool', tool_name: 'run_command' }
  const src = [a, b]
  const out = decorateMessages(src)
  ok('普通行保持同一引用', out[0] === a && out[1] === b)
}

// 7. 需要补充字段的行必须换成新对象（不能复用，否则 memo 漏更新）
{
  const a = { id: 1, role: 'assistant', tool_calls: '[]' }
  const t1 = { id: 2, role: 'tool', tool_name: 'run_command' }
  const t2 = { id: 3, role: 'tool', tool_name: 'read_file' }
  const out = decorateMessages([a, t1, t2])
  ok('被装饰行是新对象', out[1] !== t1)
  ok('未被装饰的同行保持引用', out[2] === t2)
  ok('原对象仍无 group_start', t1.group_start === undefined)
}

// 8. 幂等：对已装饰结果再跑一次，语义不变（因为读的是原对象、写的是新对象）
{
  const src = [
    { id: 1, role: 'assistant', tool_calls: '[]' },
    { id: 2, role: 'tool', tool_name: 'a' },
    { id: 3, role: 'tool', tool_name: 'b' },
  ]
  const once = decorateMessages(src)
  const twice = decorateMessages(once)
  eq('二次装饰 group_size 不变', twice[1].group_size, once[1].group_size)
  ok('二次装饰不产生嵌套 new 字段', twice[1].group_start === true)
}

// 9. 空输入不炸（会话无消息）
{
  ok('空数组返回空', Array.isArray(decorateMessages([])) && decorateMessages([]).length === 0)
  ok('null 返回空', Array.isArray(decorateMessages(null)))
}

// 10. 【性能契约】无关键字段的消息行数很多时，绝大多数保持原引用
{
  const rows = []
  for (let i = 0; i < 1000; i++) rows.push({ id: i, role: i % 2 ? 'assistant' : 'user', content: `m${i}` })
  const out = decorateMessages(rows)
  let same = 0
  for (let i = 0; i < rows.length; i++) if (out[i] === rows[i]) same++
  ok(`1000 条无工具行全部保持原引用（实际 ${same}）`, same === 1000)
}

// 11. finish_task 追问后的**逐字复述**：只留最后一条（形状 A：两行相邻）
{
  const para = '这个模块的入口是 run_exec，它按轮次调用模型并在有工具调用时执行工具。'
  const out = decorateMessages([
    { id: 1, role: 'user', content: '讲讲 agent 循环' },
    { id: 2, role: 'assistant', content: para },
    { id: 3, role: 'assistant', content: para },
  ])
  ok('较早的一条被折叠（保留结论那一条）', out[1].dup_text === true)
  ok('最后一条正文保留', !out[2].dup_text)
  eq('折叠不删条目（必须与入参等长）', out.length, 3)
  eq('被折叠行的正文原样保留（库是审计事实）', out[1].content, para)
}

// 12. 形状 B（实测 2026-09-25）：追问后先调工具、再把同一段正文说一遍。
//     中间只隔「空正文的过程行」→ 仍要折叠，否则这次改动对真实缺陷无效。
{
  const t = 'VERBATIM-DUP-20260925-ALPHA'
  const out = decorateMessages([
    { id: 1, role: 'user', content: '只输出一行' },
    { id: 2, role: 'assistant', content: t },
    { id: 3, role: 'assistant', content: '', tool_calls: '[{"id":"c1"}]' },
    { id: 4, role: 'tool', tool_name: 'list_dir', content: '' },
    { id: 5, role: 'assistant', content: t },
  ])
  ok('隔着工具轮也折叠（过程行不打断）', out[1].dup_text === true)
  ok('工具行本身不被标记', !out[2].dup_text && !out[3].dup_text)
  ok('结论那一条保留', !out[4].dup_text)
}

// 13. 判据必须**保守**：以下任一条件不满足都不许折叠
{
  const a = '同一句话'
  // 首尾空白差异仍算同一段（模型常多带一个换行）
  ok('trim 后全等即算复述',
    decorateMessages([{ id: 1, role: 'assistant', content: a }, { id: 2, role: 'assistant', content: ` ${a}\n` }])[0].dup_text === true)
  // 跨回合（中间有 user 行）绝不折叠
  const cross = decorateMessages([
    { id: 1, role: 'assistant', content: a },
    { id: 2, role: 'user', content: '再说一遍' },
    { id: 3, role: 'assistant', content: a },
  ])
  ok('跨回合的同文本保留', !cross[0].dup_text && !cross[2].dup_text)
  // 运行中插入的纠偏同样是回合边界
  const mid = decorateMessages([
    { id: 1, role: 'assistant', content: a },
    { id: 2, role: 'user', content: '换个思路', mid_turn: true },
    { id: 3, role: 'assistant', content: a },
  ])
  ok('中途插话之后不折叠', !mid[0].dup_text)
  // 带 tool_calls 且**有正文**的行是「说了话又动手」：既不折叠，也打断链条
  const both = decorateMessages([
    { id: 1, role: 'assistant', content: a },
    { id: 2, role: 'assistant', content: a, tool_calls: '[{"id":"c2"}]' },
    { id: 3, role: 'tool', tool_name: 'x', content: '' },
    { id: 4, role: 'assistant', content: a },
  ])
  ok('带工具调用的行不被折叠', !both[1].dup_text)
  ok('链被打断：第 4 条不与第 1 条比较', !both[3].dup_text)
  ok('第 1 条也不会被折叠（链已断）', !both[0].dup_text)
  // 摘要卡隔断
  const sum = decorateMessages([
    { id: 1, role: 'assistant', content: a },
    { id: 2, role: 'summary', content: '压缩摘要' },
    { id: 3, role: 'assistant', content: a },
  ])
  ok('摘要卡隔断链', !sum[0].dup_text)
  // 空正文不参与（空 assistant 由 MessageView 自己 return null）
  const empty = decorateMessages([
    { id: 1, role: 'assistant', content: '   ' },
    { id: 2, role: 'assistant', content: '' },
  ])
  ok('空白/空正文不标折叠', !empty[0].dup_text && !empty[1].dup_text)
  // 部分相同（前缀/包含）不算
  const part = decorateMessages([
    { id: 1, role: 'assistant', content: '第一句。第二句。' },
    { id: 2, role: 'assistant', content: '第一句。' },
  ])
  ok('包含关系不算复述', !part[0].dup_text)
}

// 14. 三条连续复述（追问又追问）：只剩最后一条
{
  const t = '同一段'
  const out = decorateMessages([
    { id: 1, role: 'assistant', content: t },
    { id: 2, role: 'assistant', content: t },
    { id: 3, role: 'assistant', content: t },
  ])
  eq('第一条折叠', out[0].dup_text, true)
  eq('第二条折叠', out[1].dup_text, true)
  ok('最后一条保留', !out[2].dup_text)
}

// 15. 引用稳定性对折叠同样成立：未命中的行不得因为新判据被换成新对象
{
  const keep = { id: 1, role: 'assistant', content: '甲' }
  const other = { id: 2, role: 'user', content: '乙' }
  const out = decorateMessages([keep, other])
  ok('普通 assistant 行保持引用', out[0] === keep && out[1] === other)
}

// 16. 【关键】结尾那轮的过场正文：紧接着**成功** finish_task 的正文标 `process_text`。
//     背景（实测 2026-10-08）：本机 7 次结束任务里 6 次同轮正文与 summary 都非空、
//     各 1200~2500 字、措辞不同 —— 界面因此出现两份结论，用户报的「有些重复」就是它。
//     收敛方式：summary 渲染成结论卡，同轮正文折叠为「过程叙述」。
{
  const body = '六项缺陷已修复并验证，详见下表。'
  const okResult = JSON.stringify({ ok: true, finished: true, summary: '<div>结论</div>' })
  const base = (extra) => [
    { id: 1, role: 'user', content: '干活' },
    ...extra,
    { id: 9, role: 'tool', tool_name: 'finish_task', tool_result: okResult },
  ]
  // 形状 A：正文紧邻 finish_task（最常见）
  const a = decorateMessages(base([{ id: 2, role: 'assistant', content: body }]))
  ok('紧邻成功 finish 的正文被标为过程叙述', a[1].process_text === true)
  eq('标记不删条目（等长，App 切片依赖）', a.length, 3)

  // 形状 B：正文落在**工具调用轮之前**（正文 → 空 tool_calls 行 → tool 结果 → finish）。
  // 这条**不折叠**是刻意的保守行为：正文与 finish 之间隔着一次真实的工具调用轮，
  // 无法从数据判断那段正文是收尾轮的过场话还是更早的过程（实测形态 3 就是后者）。
  // 宁可少折也不误折——误折会把用户本来要读的内容藏起来。
  const b = decorateMessages(base([
    { id: 2, role: 'assistant', content: body },
    { id: 3, role: 'assistant', content: '', tool_calls: '[{"id":"c1"}]' },
    { id: 4, role: 'tool', tool_name: 'read_file', content: '' },
  ]))
  ok('隔着工具调用轮的正文不折叠（保守，防误折）', b[1].process_text !== true)

  // 失败/未收尾的 finish_task：不算结论，正文不得被折叠（否则结论就没了）
  const badResult = JSON.stringify({ ok: false, finished: true, error: 'summary 必须是字符串' })
  const c = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: body },
    { id: 9, role: 'tool', tool_name: 'finish_task', tool_result: badResult },
  ])
  ok('finish 失败时不折叠正文', !c[1].process_text)

  // 没有 finish_task 的普通回合：正文就是结论，绝不折叠
  const d = decorateMessages([
    { id: 1, role: 'user', content: '问' },
    { id: 2, role: 'assistant', content: body },
  ])
  ok('没有 finish 时正文不折叠', !d[1].process_text)

  // 相邻的多段正文（模型一口气写两段再收尾）：都属于收尾轮的过场叙述，都要折叠。
  // 判据不是「只折一条」——那会让第二段正文原样铺在结论卡上方，重复依旧。
  const e = decorateMessages(base([
    { id: 2, role: 'assistant', content: body },
    { id: 3, role: 'assistant', content: '另一段有正文的话' },
  ]))
  ok('相邻的多段正文都折叠', e[1].process_text === true && e[2].process_text === true)

  // 紧邻的是 user 输入（有正文但非正文气泡）→ 不算，不得乱折。
  // 判据必须严格到「**没有任何一行**被标记」：只断言 f[0] 会漏掉「user 行被误标」
  // 这种不精确标记（user 分支不读该字段，所以界面看不出来，但它是错的）。
  const f = decorateMessages([
    { id: 1, role: 'assistant', content: body },
    { id: 2, role: 'user', content: '再改一下' },
    { id: 9, role: 'tool', tool_name: 'finish_task', tool_result: okResult },
  ])
  ok('user 输入不当过程叙述（且没有任何一行被误标）',
    f.every((m) => m.process_text !== true))

  // ── 真实形态（2026-10-08 从 data.db 实测，三者都必须正确处理）────────────────
  // 形态 1：收尾正文 → 空 tool_calls 行 → finish（正文隔着空行，也要收）
  const shape1 = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: '当前：试用触发规律已定位，下面是完整结论。' },
    { id: 3, role: 'assistant', content: '', tool_calls: '[{"id":"c1"}]' },
    { id: 9, role: 'tool', tool_name: 'finish_task', tool_result: okResult },
  ])
  ok('形态1：正文隔着空 tool_calls 行仍折叠', shape1[1].process_text === true)

  // 形态 2：过场自述 → 收尾正文 → finish（相邻两条都要收）
  const shape2 = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: '上一轮已经交付完整结论，我确认一下没有遗漏的动作需要收尾。', tool_calls: '[{"id":"c0"}]' },
    { id: 3, role: 'assistant', content: '分三层看：能改的地方都没用。' },
    { id: 9, role: 'tool', tool_name: 'finish_task', tool_result: okResult },
  ])
  ok('形态2：相邻两段过场叙述都折叠', shape2[1].process_text === true && shape2[2].process_text === true)

  // 形态 3：过程简报 → 工具调用轮 → 收尾正文 → finish（**只收最后一段**）
  const shape3 = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: '机制已锁定，补齐最后几环。', tool_calls: '[{"id":"c0"}]' },
    { id: 3, role: 'tool', tool_name: 'run_command', content: '' },
    { id: 4, role: 'assistant', content: '机制已锁定：低速强提醒。补齐最后几环。', tool_calls: '[{"id":"c1"}]' },
    { id: 5, role: 'tool', tool_name: 'run_command', content: '' },
    { id: 6, role: 'assistant', content: '当前：触发规律已定位 / 下一步：给出可核对的结论。' },
    { id: 9, role: 'tool', tool_name: 'finish_task', tool_result: okResult },
  ])
  ok('形态3：隔着工具调用轮的过程简报**不**折叠（只收收尾那一段）',
    shape3[5].process_text === true && shape3[1].process_text !== true && shape3[3].process_text !== true)

  // 多轮收尾：同一会话里 3 次 finish，每次的各一轮都应折叠
  const multi = decorateMessages([
    { id: 1, role: 'user', content: '任务一' },
    { id: 2, role: 'assistant', content: '任务一的过程叙述。' },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: okResult },
    { id: 4, role: 'user', content: '任务二' },
    { id: 5, role: 'assistant', content: '任务二的过程叙述。' },
    { id: 6, role: 'tool', tool_name: 'finish_task', tool_result: okResult },
  ])
  ok('多轮收尾：每一轮各自的过场叙述都折叠（不能只看最后一次）',
    multi[1].process_text === true && multi[4].process_text === true)
  ok('多轮收尾：user 输入本身不被标记', multi[3].process_text !== true)

  // 引用稳定性：没有 finish_task 的老会话必须全部保持原引用（memo 前提）
  const keep = { id: 1, role: 'assistant', content: '普通回答' }
  const keepOut = decorateMessages([keep, { id: 2, role: 'user', content: 'x' }])
  ok('无 finish 时保持原引用', keepOut[0] === keep)

  // 幂等：装饰结果本身也带 tool_result，二次装饰语义不变
  const twice = decorateMessages(a)
  ok('二次装饰仍标记同一行', twice[1].process_text === true && twice.length === a.length)
}

// 17. 【关键】结论回声（`conclusion_echo`）：同一段结论被渲染两遍的收敛。
//     背景（2026-10-08 真实会话实测，证据见下）：一次成功 `finish_task` 收尾的任务，
//     `summary` 被两处独立产出——① `persist_finish_summary` 落库的 assistant 回声行
//     （`crates/app/src/agent/mod.rs`，与 summary 逐字相同）；② 前端终态收尾把流式气泡
//     覆盖为 `Done.text`（= summary，见 streamFinalize.js）。用户看到的就是「卡片一遍、
//     后面又渲染一遍」。收敛方式：结论卡是权威载体，回声行**不渲染**（库里保留，审计事实）。
//
//     实证（同一会话 run-20261008-203754366-0004）：
//       finish_task tool_result.summary.Length = 451
//       assistant(id=75604).content.Length    = 451
//       trim-equal = True / byte-equal(UTF8) = True
//       DOM: .conclusion-card ×1 + .msg-assistant .assistant-body ×1（同一段 451 字）
{
  // 真实形状：模型把结论原文当正文说了一遍，再把它原样放进 finish_task.summary。
  // 注意库里的顺序是「assistant(正文) → assistant(tool_calls) → tool(finish) → assistant(回声)」，
  // 末尾那条回声由 `persist_finish_summary` 追加。
  const S = '<div class="fcon-section"><h2 class="fcon-h">复现取证</h2></div>'
  const okRes = JSON.stringify({ ok: true, finished: true, summary: S })

  // ① 典型 DB 形态：**落库回声**（`persist_finish_summary` 追加在 finish 之后）必须被标记。
  //    这条排在 `assistant(tool_calls)` 的**后一条 assistant** 位置——即「本轮正文之后的
  //    下一条 assistant」。判据必须会**跨过空正文的工具调用行**去见到它（与实时形态同源）。
  const dbShape = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'assistant', content: '', tool_calls: '[{"id":"c1"}]' },
    { id: 4, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
    { id: 5, role: 'assistant', content: S },
  ])
  eq('回声行被标记（落库回声，在空 tool_calls 行之后）', dbShape[4].conclusion_echo, true)
  eq('同一轮里与 summary 全等的**本轮正文**也被标记', dbShape[1].conclusion_echo, true)
  ok('两条回声都不同时被标成过程叙述（两者互斥）',
    dbShape[1].process_text !== true && dbShape[4].process_text !== true)
  eq('标记不删条目（必须与入参等长）', dbShape.length, 5)
  eq('回声行的正文原样保留（库是审计事实）', dbShape[4].content, S)

  // ② 实时形态：流式气泡内容被覆盖为 summary 后，回声在 finish **之前**
  //    （工具行是流式期插进去的，气泡在它上方）。同一判据必须也命中它。
  const liveShape = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
  ])
  eq('实时形态（回声在 finish 之前）同样被标记', liveShape[1].conclusion_echo, true)
  ok('实时形态下不被误标为过程叙述', liveShape[1].process_text !== true)

  // ③ 兜底：summary 为空 → 不得隐藏（否则只藏不显，用户什么都看不到）
  const emptySum = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: JSON.stringify({ ok: true, finished: true, summary: '' }) },
  ])
  ok('summary 为空时不标回声（兜底保住：正文还看得见）', emptySum[1].conclusion_echo !== true)

  // ③b 兜底是**结构性质**而非额外守卫：`finishSummaryOf` 取值失败时返回空串，
  //     空串与任何非空正文都不全等；而空正文在 `text === ''` 分支就被跳过。
  //     故「摘要缺失 ⇒ 一条都不藏」由判据本身保证，这里从模块边界直接钉住它。
  //     （实测：临时加一层 `if (!summary) return` 对本函数输出毫无影响——加不加都一样，
  //     所以守卫若存在就是不可验证的死代码，已刻意不加。）
  const echoIdxEmpty = findConclusionEchoIndexes([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'assistant', content: '', tool_calls: '[{"id":"c1"}]' },
    { id: 4, role: 'tool', tool_name: 'finish_task', tool_result: JSON.stringify({ ok: true, finished: true, summary: '   ' }) },
    { id: 5, role: 'assistant', content: S },
  ])
  eq('summary 全空白时一条都不藏（空集合）', [...echoIdxEmpty].length, 0)
  const echoIdxOk = findConclusionEchoIndexes([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
  ])
  eq('同一形状下 summary 非空则正常给出回声下标（反向对照：不是恒返回空集）', [...echoIdxOk], [1])

  // ④ 兜底：finish 失败（ok:false / finished:false）→ 结论卡不渲染，更不能藏正文
  for (const bad of [
    JSON.stringify({ ok: false, finished: true, error: '参数非法' }),
    JSON.stringify({ ok: true, finished: false }),
  ]) {
    const out = decorateMessages([
      { id: 1, role: 'user', content: '干活' },
      { id: 2, role: 'assistant', content: S },
      { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: bad },
    ])
    ok(`finish 未成功（${bad}）时不标回声`, out[1].conclusion_echo !== true)
  }

  // ⑤ 兜底：工具结果不可解析（旧记录 / 被截断）→ 不能藏
  const broken = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: '{"ok":true,"finished"' },
  ])
  ok('工具结果截断（不可解析）时不标回声', broken[1].conclusion_echo !== true)

  // ⑥ 正文与 summary 不同：正文仍走 `process_text`，绝不能把正文当回声一起藏掉。
  //    这里刻意用**隔着空 tool_calls 行**的形状（与真实落库一致），确保两条判据在同一次遍历里分流。
  const diff = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: '我先把过程讲一遍：六项都已修复。' },
    { id: 3, role: 'assistant', content: '', tool_calls: '[{"id":"c1"}]' },
    { id: 4, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
    { id: 5, role: 'assistant', content: S },
  ])
  eq('措辞不同的正文折成过程叙述', diff[1].process_text, true)
  ok('措辞不同的正文不被标成回声', diff[1].conclusion_echo !== true)
  eq('与 summary 全等的那条标回声', diff[4].conclusion_echo, true)

  // ⑦ 围栏剥壳同口径：模型把结论包进 ```html 围栏时，卡片正文是剥壳后的，判等也必须剥壳。
  //    （不做这层剥壳 → 判等失败 → 回声漏藏，用户看到「实时两遍、刷新一遍」。）
  const fenced = '```html\n' + S + '\n```'
  const fenceCase = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: JSON.stringify({ ok: true, finished: true, summary: fenced }) },
  ])
  eq('summary 带围栏时仍与卡片正文（剥壳后）判等', fenceCase[1].conclusion_echo, true)

  // ⑧ 跨回合：每一轮的 finish 只收敛**自己那一轮**的正文，不得跨过 user 行。
  //    注意第 1 轮那条正文由**第 1 轮自己的 finish** 承载（它就是该轮的回声），
  //    而不是被第 2 轮的 finish 吃掉——这正是「遇 user 即停」要保住的性质：
  //    若判据漏了回合边界，第 2 轮的 finish 会顺着往前一直扫到第 1 轮。
  const crossTurn = decorateMessages([
    { id: 1, role: 'user', content: '第一轮' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
    { id: 4, role: 'user', content: '第二轮' },
    { id: 5, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
  ])
  eq('第 1 轮正文由第 1 轮自己的 finish 收敛（跨不过 user 行）', crossTurn[1].conclusion_echo, true)
  ok('第 2 轮（仅一条 finish、无正文）不误标任何一行',
    crossTurn[2].conclusion_echo !== true && crossTurn[4].conclusion_echo !== true)

  // ⑧b 反例：第 1 轮**没有** finish（因此那条正文没有任何卡片承载）时，
  //     第 2 轮的 finish 绝不能把它吃掉——否则用户的第 1 轮回答直接消失。
  const noFinishFirst = decorateMessages([
    { id: 1, role: 'user', content: '第一轮' },
    { id: 2, role: 'assistant', content: S },
    { id: 3, role: 'user', content: '第二轮' },
    { id: 4, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
  ])
  ok('跨回合不误标：无卡片承载的早期正文绝不被藏', noFinishFirst[1].conclusion_echo !== true)

  // ⑧c 【向前扫的全等条件】finish 之后模型又说了**别的内容**——那不是回声，必须停。
  //     这条是 ⑧ 类反例里最容易被漏掉的一条：若把向前扫的判据写成「凡是 finish 之后的
  //     assistant 正文都当回声」，模型收尾后的追问回答会被整条藏掉（用户以为没回应）。
  //     反向对照：把 `if (text === summary) { hide.add(j); continue }` 改成 `if (true) { … }`
  //     后本条立刻变红（实测，命令与输出见交付说明）。
  const afterFinishSaidMore = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
    { id: 3, role: 'assistant', content: '补充一句：这条与结论无关。' },
  ])
  ok('finish 之后的**不同**正文不是回声，绝不被藏',
    afterFinishSaidMore[2].conclusion_echo !== true)

  // ⑧d 【向前扫的回合边界】finish 之后先来一条 user（新任务），其后的正文更不是回声。
  const nextTurnAfterFinish = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
    { id: 3, role: 'user', content: '新任务' },
    { id: 4, role: 'assistant', content: '这是新任务的过程。' },
  ])
  ok('finish 之后先落 user：其后的正文不被当成回声',
    nextTurnAfterFinish.every((m) => m.conclusion_echo !== true))

  // ⑧e 【回看侧的全等条件】本轮多条正文里，只有与 summary 全等的那条才是回声，
  //     措辞不同的那条必须走 `process_text`（这条同时反向钉住向后扫的全等条件）。
  const mixedInTurn = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: '措辞不同的过程叙述。' },
    { id: 3, role: 'assistant', content: S },
    { id: 4, role: 'tool', tool_name: 'finish_task', tool_result: okRes },
  ])
  ok('向后扫：与 summary 不同的正文不被当成回声',
    mixedInTurn[1].conclusion_echo !== true)
  eq('向后扫：措辞不同的那条走过程叙述', mixedInTurn[1].process_text, true)
  eq('向后扫：与 summary 全等的那条标回声', mixedInTurn[2].conclusion_echo, true)

  // ⑨ 幂等 + 引用稳定：二次装饰语义不变，未命中行保持原引用
  const twiceEcho = decorateMessages(dbShape)
  ok('二次装饰仍标同一行',
    twiceEcho[1].conclusion_echo === true && twiceEcho[4].conclusion_echo === true && twiceEcho.length === dbShape.length)
  const plain = { id: 1, role: 'assistant', content: '普通回答' }
  const plainOut = decorateMessages([plain, { id: 2, role: 'user', content: 'x' }])
  ok('无 finish 时保持原引用', plainOut[0] === plain)
}

// 18. 【关键】实时路径（UI blocks）的文本块判据 `classifyLiveTextBlock`。
//     为什么必须单测：这段判定原先内联在 `messages.jsx::BlockRenderer` 里，而 `BlockRenderer`
//     是 JSX 组件、`.mjs` 单测导入不了 —— 实时路径**一行测试都没有**。
//     实测反向对照：把 `messages.jsx` 里「回声 → return null」那一行删掉，整套前端测试
//     照样 79 passed / 0 failed（那时本组用例还不存在）。抽成纯函数后才守得住。
{
  const S = '<div class="fcon-section"><h2 class="fcon-h">实时结论</h2></div>'
  const okRes = JSON.stringify({ ok: true, finished: true, summary: S })
  const textBlock = (content) => ({ type: 'text', data: { content } })
  const finishBlock = (result) => ({ type: 'tool', data: { tool: 'finish_task', result } })

  // ① 回声块（内容与 summary 全等）：必须判成 `echo`（调用方据此不渲染）
  const live = [textBlock(S), finishBlock(okRes)]
  eq('实时：与 summary 全等的文本块判成 echo', classifyLiveTextBlock(live, 0), 'echo')

  // ② 回声块必须**优先于**过场叙述：若两个 if 对调，回声会被折成「过程叙述」条，
  //    结论卡下面照样多一条重复的可展开内容（用户看到的重复没消掉）。
  ok('实时：echo 优先于 process（回声不被折成过程叙述）',
    classifyLiveTextBlock(live, 0) === 'echo' && classifyLiveTextBlock(live, 0) !== 'process')

  // ③ 措辞不同的同轮正文 → `process`（折成过程叙述，不是藏掉）
  const diffLive = [textBlock('我先把过程说一遍：都已修好。'), finishBlock(okRes)]
  eq('实时：措辞不同的同轮正文判成 process', classifyLiveTextBlock(diffLive, 0), 'process')

  // ④ 普通正文 → `body`
  eq('实时：普通正文判成 body', classifyLiveTextBlock([textBlock('普通回答')], 0), 'body')

  // ⑤ 空正文 → `none`（调用方直接 return null）
  eq('实时：空/空白正文判成 none', classifyLiveTextBlock([textBlock('   ')], 0), 'none')
  eq('实时：下标越界不抛异常（判成 none）', classifyLiveTextBlock([], 0), 'none')
  eq('实时：blocks 非数组不抛异常（判成 none）', classifyLiveTextBlock(null, 0), 'none')

  // ⑥ 兜底：finish 未成功 / 结果不可解析 → 一律不判 echo。
  //    注意 summary 为**空串**时判成 `process` 而非 `body`：这是 `finishCard.js` 里
  //    `findCollapsibleLiveTextIndexes` 的**既有**语义（改动前就如此，实测确认），
  //    本组用例不重写它、只断言「绝不被判成 echo」（兜底铁律：不许只藏不显）。
  for (const bad of [
    JSON.stringify({ ok: false, finished: true }),
    JSON.stringify({ ok: true, finished: false }),
    '{"ok":true,"finished"',
  ]) {
    eq(`实时兜底：finish 结果「${bad.slice(0, 28)}」时不判 echo`,
      classifyLiveTextBlock([textBlock(S), finishBlock(bad)], 0), 'body')
  }
  ok('实时兜底：summary 为空时不判 echo（既有语义是折成 process，总之不藏）',
    classifyLiveTextBlock([textBlock(S), finishBlock(JSON.stringify({ ok: true, finished: true, summary: '' }))], 0) !== 'echo')

  // ⑦ 回看边界只由 `crossedTool` 决定（与刷新侧同一条规则）：
  //    顺着 finish 往回走，**遇到工具块**才算跨轮 → 更早的同文本属于更早的过程，不判 echo。
  //    （上面的 `live` 形态里回声紧邻 finish，所以是 echo；这里插入一个工具块把它隔开。）
  const crossed = [
    textBlock(S),
    { type: 'tool', data: { tool: 'run_command', result: '{"output":"x"}' } },
    finishBlock(okRes),
  ]
  eq('实时：隔着工具块的回声不判 echo（crossedTool 截断回看）',
    classifyLiveTextBlock(crossed, 0), 'body')
}

// 19. 【关键】`finish_goal` 报告的回声收敛：与 `finish_task` **同一套逻辑**。
//     背景（实测取证，2026-10-09）：目标收尾轮模型调 `finish_goal(report)`，后端
//     `persist_finish_summary` 把 report 另落一条 assistant 消息。修复前前端只认
//     `finish_task`，report 因此既渲染成 GoalConclusionCard、又渲染成一个正文气泡：
//       实测 DB messages.id=79605 tool/finish_goal，id=79606 assistant，长度均 7538，
//       `json_extract(tool_result,'$.report') = content` → 1（byte-equal）。
//     修复后 `finish_goal` 与 `finish_task` 走同一判据（`finishCard.js::CONCLUSION_TOOLS`
//     给出「工具 → 正文字段」，`report` 对应 `finish_goal`）。
//     反向对照：把 `messageDecorate.js::finishRounds` 的 `isConclusionTool(...)` 改回
//     `m.tool_name !== 'finish_task'`，本组用例立刻变红。
{
  const R = '<div class="fcon-section"><h3 class="fcon-h">目标达成报告</h3></div>'
  const goalRes = JSON.stringify({ ok: true, finished: true, goal: true, report: R })

  // ① 典型 DB 形态：target 卡正文落库回声（在空 tool_calls 行之后）
  const goalDb = decorateMessages([
    { id: 1, role: 'user', content: '跑目标' },
    { id: 2, role: 'assistant', content: 'Goal achieved. Let me record the final state.' },
    { id: 3, role: 'assistant', content: '', tool_calls: '[{"id":"c1"}]' },
    { id: 4, role: 'tool', tool_name: 'finish_goal', tool_result: goalRes },
    { id: 5, role: 'assistant', content: R },
  ])
  eq('目标报告：落库回声被标 conclusion_echo（不重复渲染）', goalDb[4].conclusion_echo, true)
  eq('目标报告：同轮与 report 全等的正文也被标', goalDb[1].conclusion_echo !== true, true)
  eq('目标报告：措辞不同的过场正文折成过程叙述', goalDb[1].process_text, true)
  eq('目标报告：标记不删条目（等长）', goalDb.length, 5)
  eq('目标报告：回声正文原样保留（库是审计事实）', goalDb[4].content, R)

  // ② 实时形态：回声在 finish_goal 之前（工具行是流式期插进去的）
  const goalLive = decorateMessages([
    { id: 1, role: 'user', content: '跑目标' },
    { id: 2, role: 'assistant', content: R },
    { id: 3, role: 'tool', tool_name: 'finish_goal', tool_result: goalRes },
  ])
  eq('目标报告：实时形态（回声在 finish_goal 之前）同样被标', goalLive[1].conclusion_echo, true)

  // ③ 实时 blocks 路径（UI blocks）必须与刷新侧同源
  const textBlock = (content) => ({ type: 'text', data: { content } })
  const goalBlock = (result) => ({ type: 'tool', data: { tool: 'finish_goal', result } })
  const blocks = [textBlock(R), goalBlock(goalRes)]
  eq('目标报告：实时 blocks 路径判成 echo', classifyLiveTextBlock(blocks, 0), 'echo')
  const diffBlocks = [textBlock('目标已达成，我来记录最终状态。'), goalBlock(goalRes)]
  eq('目标报告：措辞不同的同轮正文判成 process', classifyLiveTextBlock(diffBlocks, 0), 'process')

  // ④ 兜底铁律：结果非成功 / 不可解析 / report 为空 → 一条都不藏
  for (const bad of [
    JSON.stringify({ ok: false, finished: true, report: R }),
    JSON.stringify({ ok: true, finished: false, report: R }),
    '{"ok":true,"finished"',
    JSON.stringify({ ok: true, finished: true, goal: true, report: '' }),
  ]) {
    const out = decorateMessages([
      { id: 1, role: 'user', content: '跑目标' },
      { id: 2, role: 'assistant', content: R },
      { id: 3, role: 'tool', tool_name: 'finish_goal', tool_result: bad },
    ])
    ok(`目标报告：结果异常「${bad.slice(0, 26)}」时不标回声（不藏内容）`, out[1].conclusion_echo !== true)
  }

  // ⑤ 字段映射不得串台：`finish_task` 只认 `summary`、`finish_goal` 只认 `report`。
  //    若把 `report` 也喂给 finish_task（或反之），「卡片承载的是哪段正文」就判错了。
  const cross = decorateMessages([
    { id: 1, role: 'user', content: '干活' },
    { id: 2, role: 'assistant', content: R },
    { id: 3, role: 'tool', tool_name: 'finish_task', tool_result: JSON.stringify({ ok: true, finished: true, report: R }) },
  ])
  ok('字段不串台：finish_task 不因结果里带 report 就把正文判成回声', cross[1].conclusion_echo !== true)

  // ⑥ 围栏剥壳同口径：report 带 ```html 围栏时仍与卡片正文（剥壳后）判等
  const fencedGoal = decorateMessages([
    { id: 1, role: 'user', content: '跑目标' },
    { id: 2, role: 'assistant', content: R },
    { id: 3, role: 'tool', tool_name: 'finish_goal', tool_result: JSON.stringify({ ok: true, finished: true, goal: true, report: '```html\n' + R + '\n```' }) },
  ])
  eq('目标报告：report 带围栏时仍与卡片正文判等', fencedGoal[1].conclusion_echo, true)
}

// 20. 【性能】批量分类 `classifyLiveTextBlocks`：一次算齐全批定类，
//     与逐块调 `classifyLiveTextBlock` 的结果**逐项一致**（渲染热路径由它替换逐块版）。
{
  const S = '<div class="fcon-section"><h2 class="fcon-h">结论</h2></div>'
  const okRes = JSON.stringify({ ok: true, finished: true, summary: S })
  const textBlock = (content) => ({ type: 'text', data: { content } })
  const finishBlock = (result) => ({ type: 'tool', data: { tool: 'finish_task', result } })

  const blocks = [
    textBlock('我先说下过程，下面结论卡是权威。'),     // 0 process（finish 回看命中、措辞不同）
    textBlock(S),                                    // 1 echo（与 summary 全等）
    finishBlock(okRes),                              // 2 非文本 → none
    { type: 'reasoning', data: { content: '思考' } }, // 3 非文本 → none
    textBlock('  '),                                 // 4 空正文 → none
    textBlock('这是一段普通的后续回答。'),             // 5 finish 之后 → body
  ]
  const kinds = classifyLiveTextBlocks(blocks)
  eq('批量：结果与 blocks 等长', kinds.length, blocks.length)
  const expected = ['process', 'echo', 'none', 'none', 'none', 'body']
  ok('批量：每个下标定类与逐块版逐项一致',
    kinds.every((k, i) => k === classifyLiveTextBlock(blocks, i))
      && JSON.stringify(kinds) === JSON.stringify(expected))
  eq('批量：非数组返回空数组（不抛异常）', classifyLiveTextBlocks(null).length, 0)
  eq('批量：空数组返回空数组', classifyLiveTextBlocks([]).length, 0)
}

console.log(`\n${pass} passed, ${fail} failed`)
process.exit(fail ? 1 : 0)
