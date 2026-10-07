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
import { decorateMessages } from './messageDecorate.js'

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

console.log(`\n${pass} passed, ${fail} failed`)
process.exit(fail ? 1 : 0)
