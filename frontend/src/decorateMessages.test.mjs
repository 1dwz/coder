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

// ---- 从 App.jsx 抽出 decorateMessages 的实现（保持逻辑逐字一致，只去掉 JSX 依赖） ----
function parseJson(s) { try { return JSON.parse(s) } catch { return null } }

function decorateMessages(msgs) {
  if (!msgs || !msgs.length) return msgs || []
  const groups = new Map()
  for (let i = 0; i < msgs.length; i++) {
    const m = msgs[i]
    if (m.role !== 'tool') continue
    const prev = msgs[i - 1]
    const isFirstAfterAssistant = prev && prev.role === 'assistant'
    const nxtTool = msgs[i + 1] && msgs[i + 1].role === 'tool'
    if (isFirstAfterAssistant && nxtTool) {
      let size = 1
      for (let j = i + 1; j < msgs.length && msgs[j].role === 'tool'; j++) size++
      groups.set(i, size)
    }
  }
  const cmdByTask = {}
  for (const m of msgs) {
    if (m.role !== 'tool' || m.tool_name !== 'run_background') continue
    const res = parseJson(m.tool_result)
    const outText = typeof res?.output === 'string' ? res.output : ''
    const mm = /任务\s*ID[:：]\s*(\S+)/.exec(outText)
    if (!mm) continue
    const args = parseJson(m.tool_args) || {}
    if (typeof args.command === 'string' && args.command.trim()) {
      cmdByTask[mm[1]] = args.command.trim()
    }
  }
  return msgs.map((m, i) => {
    const patch = {}
    const size = groups.get(i)
    if (size) { patch.group_start = true; patch.group_size = size }
    if (m.role === 'tool' && (m.tool_name === 'wait_task' || m.tool_name === 'get_task_output' || m.tool_name === 'kill_task')) {
      const args = parseJson(m.tool_args) || {}
      const id = String(args.task_id || '')
      if (cmdByTask[id]) patch.bg_cmd = cmdByTask[id]
    }
    return Object.keys(patch).length ? { ...m, ...patch } : m
  })
}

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

console.log(`\n${pass} passed, ${fail} failed`)
process.exit(fail ? 1 : 0)
