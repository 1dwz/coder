/**
 * 门禁：工具结果信封解析与视图规划（`tool-result.ts`）。
 *
 * 判据：
 * ① `run_command` 信封里的 ok / exit_code / output / duration_ms / stored 被正确取出，
 *    非零退出码与 `ok:false` 标记为失败；
 * ② `search_code` 的 `路径:行号: 内容` 按文件分组，context 行与尾部备注分开；
 * ③ `list_dir` 的逐行 JSON 解析成条目（目录/文件/链接 + 大小），解析失败回退纯文本；
 * ④ 非 JSON 结果与未知工具（MCP / 插件）纯文本兜底，参数渲染成可读键值而非整段 JSON；
 * ⑤ 渲染视图里绝不把以 `{"ok"` 开头的原始信封当正文输出。
 *
 * Node v26 可直接 import `.ts`（类型语法自动剥离），但 `tool-result.ts` 沿用源码里的
 * 无扩展名相对导入（tsc bundler 解析），这里用 `module.registerHooks` 补上 `.ts` 解析。
 */
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { registerHooks } from 'node:module'
import { fileURLToPath } from 'node:url'

registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context)
    } catch (err) {
      if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
        for (const ext of ['.ts', '.tsx', '/index.ts']) {
          const url = new URL(`${specifier}${ext}`, context.parentURL)
          if (existsSync(fileURLToPath(url))) return nextResolve(url.href, context)
        }
      }
      throw err
    }
  },
})

const { parseEnvelope, planTool, searchSummary } = await import('../src/features/chat/tool-result.ts')

/** 取视图里真正会显示给用户的正文文本（用来断言没有 dump 原始信封）。 */
function bodyText(plan) {
  switch (plan.kind) {
    case 'term':
      return plan.output
    case 'search':
      return [...plan.notes, ...plan.groups.flatMap((g) => g.hits.map((h) => h.text))].join('\n')
    case 'file':
      return plan.text
    case 'dir':
      return plan.fallback || plan.notes.join('\n')
    case 'todo':
      return plan.items.map((t) => t.content).join('\n')
    case 'ask':
      return plan.answer
    case 'skill':
      return plan.output
    case 'team':
      return [
        ...plan.members.flatMap((m) => [m.name, m.role, m.status, m.summary]),
        ...plan.fields.map((f) => `${f.label}: ${f.value}`),
        ...plan.notes,
        plan.output,
      ].join('\n')
    case 'generic':
      return plan.text || plan.rows.map((r) => `${r.key}: ${r.value}`).join('\n')
    default:
      return ''
  }
}

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：模块导出与工具分流可用', () => {
  assert.equal(typeof parseEnvelope, 'function')
  assert.equal(typeof planTool, 'function')
  const v = planTool({ tool: 'run_command', args: { command: 'echo hi' }, status: 'ok' })
  assert.equal(v.kind, 'term')
})

t('① run_command 信封解析出 ok / exit_code / output / duration_ms', () => {
  const raw = JSON.stringify({
    ok: false,
    output: 'boom\nExit code: 7',
    exit_code: 7,
    duration_ms: 18,
    stored: 'C:/tmp/out.txt',
  })
  const env = parseEnvelope(raw)
  assert.equal(env.hasEnvelope, true)
  assert.equal(env.ok, false)
  assert.equal(env.exitCode, 7)
  assert.equal(env.durationMs, 18)
  assert.equal(env.output, 'boom\nExit code: 7')
  assert.equal(env.stored, 'C:/tmp/out.txt')

  const plan = planTool({
    tool: 'run_command',
    args: { command: 'git add .' },
    result: raw,
    status: 'ok',
  })
  assert.equal(plan.kind, 'term')
  assert.equal(plan.command, 'git add .')
  assert.equal(plan.failed, true)
  assert.equal(plan.exitCode, 7)
  assert.equal(plan.durationMs, 18)
  assert.equal(plan.stored, 'C:/tmp/out.txt')
  assert.ok(plan.output.includes('boom'))

  const okPlan = planTool({
    tool: 'run_command',
    args: { command: 'echo ok' },
    result: JSON.stringify({ ok: true, output: 'ok', exit_code: 0, duration_ms: 3 }),
    status: 'ok',
  })
  assert.equal(okPlan.kind, 'term')
  assert.equal(okPlan.failed, false)
  assert.equal(okPlan.exitCode, 0)
})

t('② search_code 的 path:line: content 按文件分组', () => {
  const output = [
    'src/a.ts:3: const x = 1',
    'src/a.ts:4- context line',
    'src/b.ts:12: export const y = 2',
    '—— 匹配 2 处（输出 3 行），涉及 2 个文件；实际扫描 4 个文件。',
  ].join('\n')
  const plan = planTool({
    tool: 'search_code',
    args: { pattern: 'foo', patterns: ['bar'], path: 'src', include: '*.ts' },
    result: JSON.stringify({ ok: true, output, duration_ms: 11 }),
    status: 'ok',
  })
  assert.equal(plan.kind, 'search')
  assert.equal(plan.pattern, 'foo | bar')
  assert.equal(plan.path, 'src')
  assert.equal(plan.include, '*.ts')
  assert.equal(plan.groups.length, 2)
  assert.equal(plan.groups[0].file, 'src/a.ts')
  assert.equal(plan.groups[0].hits.length, 2)
  assert.equal(plan.groups[0].hits[0].line, 3)
  assert.equal(plan.groups[0].hits[0].context, false)
  assert.equal(plan.groups[0].hits[1].context, true)
  assert.equal(plan.groups[1].file, 'src/b.ts')
  assert.equal(plan.hitCount, 2)
  assert.equal(plan.contextCount, 1)
  assert.equal(plan.notes.length, 1)
  assert.ok(plan.notes[0].includes('匹配 2 处'))
})

t('③ list_dir 的 JSON 行解析，解析失败回退纯文本', () => {
  const output = [
    '{"name":"src","type":"dir","size":0}',
    '{"name":"README.md","type":"file","size":2048}',
    '{"name":"link","type":"link","target":"file","size":10}',
    '—— 共见 3 项、已列出 3 项。',
  ].join('\n')
  const plan = planTool({
    tool: 'list_dir',
    args: { path: 'src' },
    result: JSON.stringify({ ok: true, output }),
    status: 'ok',
  })
  assert.equal(plan.kind, 'dir')
  assert.equal(plan.entries.length, 3)
  assert.deepEqual(
    plan.entries.map((e) => [e.name, e.type]),
    [
      ['src', 'dir'],
      ['README.md', 'file'],
      ['link', 'link'],
    ],
  )
  assert.ok(plan.entries[1].sizeText.includes('KB'))
  assert.equal(plan.entries[2].target, 'file')
  assert.equal(plan.notes.length, 1)

  const fallback = planTool({
    tool: 'list_dir',
    result: JSON.stringify({ ok: true, output: '这不是 JSON\n第二行' }),
    status: 'ok',
  })
  assert.equal(fallback.kind, 'dir')
  assert.equal(fallback.entries.length, 0)
  assert.equal(fallback.fallback, '这不是 JSON\n第二行')
})

t('④ 非 JSON / 未知工具纯文本兜底，参数渲染成可读键值', () => {
  const plain = planTool({ tool: 'mcp__srv__echo', result: '纯文本输出', status: 'ok' })
  assert.equal(plain.kind, 'generic')
  assert.equal(plain.text, '纯文本输出')
  assert.equal(plain.rows.length, 0)

  const noOutput = planTool({
    tool: 'ex__plugin',
    args: { query: '你好', limit: 3, tags: ['a', 'b'], nested: { x: 1 } },
    result: JSON.stringify({ ok: true, output: '' }),
    status: 'ok',
  })
  assert.equal(noOutput.kind, 'generic')
  assert.equal(noOutput.text, '')
  assert.ok(noOutput.rows.length >= 4)
  const rowText = noOutput.rows.map((r) => `${r.key}: ${r.value}`).join('\n')
  assert.ok(rowText.includes('query: 你好'))
  assert.ok(rowText.includes('limit: 3'))
  assert.ok(rowText.includes('tags: a，b'))
  assert.ok(rowText.includes('nested: x: 1'))
  assert.ok(!rowText.trim().startsWith('{'))
})

t('⑤ 渲染视图不把以 {"ok" 开头的原始信封当正文', () => {
  const envelope = JSON.stringify({ ok: true, output: '真实正文', duration_ms: 5, stored: 'C:/tmp/a.txt' })
  for (const input of [
    { tool: 'unknown_tool', args: { a: 1 }, result: envelope, status: 'ok' },
    { tool: 'run_command', args: { command: 'echo hi' }, result: envelope, status: 'ok' },
    { tool: 'read_file', args: { path: 'a.ts' }, result: envelope, status: 'ok' },
    // 六个队友工具同样不得把原始信封当正文（漏掉 team 分支时这几条会空跑成绿）。
    ...[
      'request_teammate',
      'assign_task',
      'wait_teammate',
      'get_teammate_transcript',
      'list_teammates',
      'dismiss_teammate',
    ].map((tool) => ({ tool, args: { a: 1 }, result: envelope, status: 'ok' })),
  ]) {
    const plan = planTool(input)
    const text = bodyText(plan)
    assert.ok(!text.trim().startsWith('{"ok"'), `${input.tool} 视图把原始信封当正文了：${text}`)
    assert.ok(!text.includes('"duration_ms"'), `${input.tool} 视图泄露了信封字段：${text}`)
  }

  const malformed = planTool({ tool: 'unknown_tool', result: '{"ok": 截断的 JSON', status: 'ok' })
  assert.equal(malformed.kind, 'generic')
  assert.ok(!bodyText(malformed).trim().startsWith('{"ok"'))
})

t('⑥ todo_write / ask_user_question / use_skill / read_file 视图', () => {
  const todo = planTool({
    tool: 'todo_write',
    args: {
      todos: [
        { id: '1', content: '写解析', status: 'completed' },
        { id: '2', content: '写样式', status: 'in_progress', blockedBy: ['1'] },
        { id: '3', content: '跑门禁', status: 'pending' },
      ],
    },
    result: JSON.stringify({ ok: true, output: '' }),
    status: 'ok',
  })
  assert.equal(todo.kind, 'todo')
  assert.equal(todo.total, 3)
  assert.equal(todo.completed, 1)
  assert.equal(todo.items[1].status, 'in_progress')
  assert.deepEqual(todo.items[1].blockedBy, ['1'], 'blockedBy 应保留在前端视图里')
  assert.equal(todo.items[0].blockedBy, undefined)
  assert.ok(!todo.items.some((t) => t.status === 'cancelled'), '三态视图不得出现 cancelled')

  // 旧数据 / 模型残留的四态值：cancelled 已删除，落回 pending 而不是渲染「已取消」。
  const legacy = planTool({
    tool: 'todo_write',
    args: {
      todos: [
        { id: 'x', content: '旧项', status: 'cancelled' },
        { id: 'y', content: '完成项', status: 'completed' },
      ],
    },
    result: JSON.stringify({ ok: true, output: '' }),
    status: 'ok',
  })
  assert.equal(legacy.kind, 'todo')
  assert.equal(legacy.items[0].status, 'pending')
  assert.deepEqual(
    legacy.items.map((t) => t.status),
    ['pending', 'completed'],
  )

  // 结束回执里的 todos 是服务端权威终态（依赖保留后），优先于入参 todos。
  const fromResult = planTool({
    tool: 'todo_write',
    args: { todos: [{ id: '1', content: '入参旧文案', status: 'pending' }] },
    result: JSON.stringify({
      ok: true,
      output: '',
      todos: [{ id: '1', content: '回执终态', status: 'completed' }],
      changes: { created: [], completed: [] },
      unchanged: false,
      total: 1,
      completed: 1,
      planId: 'p1',
    }),
    status: 'ok',
  })
  assert.equal(fromResult.kind, 'todo')
  assert.equal(fromResult.items[0].content, '回执终态')
  assert.equal(fromResult.completed, 1)
  assert.equal(fromResult.total, 1)
  assert.equal(fromResult.planId, 'p1')
  assert.equal(fromResult.unchanged, undefined)

  const ask = planTool({
    tool: 'ask_user_question',
    args: { question: '用哪个方案？', header: '方案', options: ['A 方案', 'B 方案'] },
    result: JSON.stringify({ ok: true, output: '用户选择：A 方案' }),
    status: 'ok',
  })
  assert.equal(ask.kind, 'ask')
  assert.equal(ask.questions.length, 1)
  assert.equal(ask.questions[0].options.length, 2)
  assert.ok(ask.answer.includes('A 方案'))

  const askList = planTool({
    tool: 'ask_user_question',
    args: {
      questions: [
        {
          question: '要开哪些？',
          header: '功能',
          multiSelect: true,
          options: [{ label: '甲', description: '说明甲' }],
        },
      ],
    },
    status: 'running',
  })
  assert.equal(askList.kind, 'ask')
  assert.equal(askList.questions[0].multiSelect, true)
  assert.equal(askList.questions[0].options[0].description, '说明甲')

  const skill = planTool({
    tool: 'use_skill',
    args: { name: 'rust-style' },
    result: JSON.stringify({ ok: true, output: '# 知识库条目: rust-style' }),
    status: 'ok',
  })
  assert.equal(skill.kind, 'skill')
  assert.equal(skill.name, 'rust-style')
  assert.ok(skill.output.includes('rust-style'))

  const file = planTool({
    tool: 'read_file',
    args: { path: 'src/a.ts' },
    result: JSON.stringify({ ok: true, output: 'const a = 1\n', encoding: 'utf-8', bom: '' }),
    status: 'ok',
  })
  assert.equal(file.kind, 'file')
  assert.equal(file.text, 'const a = 1\n')
})

t('⑦ 折叠态搜索摘要：关键词 + 命中计数（运行中显示搜索中）', () => {
  const running = planTool({
    tool: 'search_code',
    args: { pattern: 'msg__tools', path: 'frontend/src' },
    status: 'running',
  })
  assert.equal(running.kind, 'search')
  assert.equal(searchSummary(running), '「msg__tools」 · 搜索中…')

  const done = planTool({
    tool: 'search_code',
    args: { pattern: 'msg__tools', path: 'frontend/src' },
    result: JSON.stringify({
      ok: true,
      output: 'a.ts:1: foo\nb.ts:9: bar\n—— 匹配 2 处（输出 2 行），涉及 2 个文件。',
    }),
    status: 'ok',
  })
  assert.equal(done.kind, 'search')
  assert.equal(searchSummary(done), '「msg__tools」 · 匹配 2 处')

  // 没有关键词（参数缺失）时不画空的「」占位，但仍要报计数
  const noPat = planTool({ tool: 'search_code', args: {}, status: 'ok' })
  assert.equal(noPat.kind, 'search')
  assert.equal(searchSummary(noPat), '匹配 0 处')
})

t('⑧ 队友六件套：摘要含角色/队友/任务/状态/结论，缺字段降级不抛错', () => {
  // 守两种失败模式：① 六个队友工具落回 GenericBody 把整串 JSON 当正文；
  // ② 结果键缺失 / 类型不对 / 插话被后端拒绝时仍说成成功或渲染出 undefined。
  // 把 planTool 里的六个 case 或 tool-team.ts 的字段兜底改坏 → 本用例红。
  const req = planTool({
    tool: 'request_teammate',
    args: { role: 'researcher', task: '核对构建脚本' },
    result: JSON.stringify({
      ok: true,
      output: '已申请队友「r-1」（角色 researcher，会话 sess-1）。',
      duration_ms: 3,
      teammate: { name: 'r-1', session_id: 'sess-1', role: 'researcher', status: 'pending', run_id: 'run-1' },
    }),
    status: 'ok',
  })
  assert.equal(req.kind, 'team')
  assert.equal(req.action, 'request')
  const reqText = bodyText(req)
  for (const want of ['r-1', 'researcher', '核对构建脚本', '排队中', '已申请队友']) {
    assert.ok(reqText.includes(want), `request_teammate 摘要缺「${want}」：${reqText}`)
  }

  // list_teammates 载荷没有 ok / output（甚至没有 duration_ms 时）：不能把整串 JSON 当正文。
  const list = planTool({
    tool: 'list_teammates',
    args: { include_summary: false },
    result: JSON.stringify({
      teammates: [
        { session_id: 's1', name: 'alpha', role: 'coder', status: 'running', summary: '在做 A' },
        { session_id: 's2', name: 'beta', role: 'reviewer', status: 'done', summary: '审完' },
      ],
      active: 1,
      limits: { max_active: 8, max_teammates: 16 },
    }),
    status: 'ok',
  })
  assert.equal(list.kind, 'team')
  assert.equal(list.members.length, 2)
  assert.equal(list.output, '')
  const listText = bodyText(list)
  assert.ok(listText.includes('alpha') && listText.includes('beta') && listText.includes('在做 A'))
  assert.ok(listText.includes('在跑 1 个'))
  assert.ok(!listText.trim().startsWith('{"teammates"'))

  // wait_teammate：超时不是失败；通配符 any/* 不是队友名，不得造出假的队友行。
  const wait = planTool({
    tool: 'wait_teammate',
    args: { teammate: 'alpha', timeout_secs: 30 },
    result: JSON.stringify({
      ok: true,
      has_result: false,
      running: true,
      waited_secs: 30,
      output: '队友「alpha」还在跑（已等 30 秒，当前状态 running）。',
      teammate: { name: 'alpha', session_id: 's1', run_id: 'run-1', status: 'running' },
    }),
    status: 'ok',
  })
  assert.equal(wait.kind, 'team')
  assert.ok(wait.notes.some((n) => n.includes('等待超时不是失败')))
  assert.ok(bodyText(wait).includes('已等: 30 秒'))
  assert.ok(wait.headline.includes('仍在跑'))

  // wait_teammate 被运行中插入打断的回执（ok:true, running:true, interrupted:true）
  // 守的失败模式：若只按 `running === true` 判，会把打断说成「等待超时不是失败」——
  // 模型于是以为还得再等一轮，没先处理插入的消息。反向对照：拿掉 tool-team.ts 里
  // `r.interrupted === true` 这一判 → 下面「含打断说明 / 不含等待超时」两条断言红。
  // 同时钉住非 interrupted 的 running:true 仍只出超时说明，不能把两条都改成打断。
  assert.ok(
    !wait.notes.some((n) => n.includes('等待被打断')),
    `非 interrupted 的超时回执不得说成打断：${wait.notes.join(' / ')}`,
  )
  assert.ok(wait.notes.some((n) => n.includes('等待超时不是失败')))
  const waitInterrupted = planTool({
    tool: 'wait_teammate',
    args: { teammate: 'alpha', timeout_secs: 600 },
    result: JSON.stringify({
      ok: true,
      has_result: false,
      running: true,
      interrupted: true,
      waited_secs: 12,
      output: '等待被插入的新消息打断（不是失败）：用户在你的等待期间插入了一条新消息，先处理它。',
      teammate: { name: 'alpha', session_id: 's1', run_id: 'run-1', status: 'running' },
    }),
    status: 'ok',
  })
  assert.equal(waitInterrupted.kind, 'team')
  const interruptedNotes = waitInterrupted.notes.join(' / ')
  assert.ok(waitInterrupted.notes.some((n) => n.includes('等待被打断')), `打断回执缺打断说明：${interruptedNotes}`)
  assert.ok(waitInterrupted.notes.some((n) => n.includes('不是失败')), `打断说明缺「不是失败」：${interruptedNotes}`)
  assert.ok(waitInterrupted.notes.some((n) => n.includes('队友还在跑')), `打断说明未说明队友还在跑：${interruptedNotes}`)
  assert.ok(
    !waitInterrupted.notes.some((n) => n.includes('等待超时不是失败')),
    `打断回执不得说成等待超时：${interruptedNotes}`,
  )
  assert.ok(waitInterrupted.headline.includes('被打断'), `打断回执标题应标出被打断：${waitInterrupted.headline}`)

  const waitAny = planTool({
    tool: 'wait_teammate',
    args: { teammate: '*' },
    result: JSON.stringify({ ok: true, has_result: false, running: true, waited_secs: 5, teammates: [], output: '还在等' }),
    status: 'ok',
  })
  assert.equal(waitAny.kind, 'team')
  assert.equal(waitAny.members.length, 0, '通配符不是队友名，不得造出一条队友行')
  assert.ok(waitAny.fields.some((f) => f.label === '队友' && f.value === '任意一个'))

  // get_teammate_transcript：行数 / 截断提示 / 过程正文。
  const tr = planTool({
    tool: 'get_teammate_transcript',
    args: { teammate: 'alpha', max_lines: 30 },
    result: JSON.stringify({
      ok: true,
      has_result: true,
      output: '[队友过程] alpha\n→ read_file\n',
      lines: 30,
      truncated: true,
      teammate: { name: 'alpha', session_id: 's1', run_id: 'run-1', status: 'done' },
    }),
    status: 'ok',
  })
  assert.equal(tr.kind, 'team')
  assert.ok(bodyText(tr).includes('[队友过程]'))
  assert.ok(bodyText(tr).includes('行数: 30'))
  assert.ok(tr.notes.some((n) => n.includes('截断')))

  // assign_task：插话失败（inserted:false）不得说成「插话已生效」；成功才写插话。
  const insertFail = planTool({
    tool: 'assign_task',
    args: { teammate: 'alpha', task: '补充一句', insert: true },
    result: JSON.stringify({ ok: false, inserted: false, error: '队友「alpha」现在没有在跑的任务（最近一轮 run-1 是 done）' }),
    status: 'ok',
  })
  assert.equal(insertFail.kind, 'team')
  assert.equal(typeof insertFail.error, 'string')
  assert.ok(insertFail.notes.some((n) => n.includes('插话未生效')))
  assert.ok(!insertFail.notes.some((n) => n.includes('插话：并进')))
  assert.ok(!insertFail.headline.includes('插话'))

  const insertOk = planTool({
    tool: 'assign_task',
    args: { teammate: 'alpha', task: '补充一句', insert: true },
    result: JSON.stringify({
      ok: true,
      inserted: true,
      run_id: 'run-1',
      output: '已插入队友「alpha」正在跑的任务（run run-1）',
      teammate: { name: 'alpha', session_id: 's1', role: 'coder', status: 'running', run_id: 'run-1' },
    }),
    status: 'ok',
  })
  assert.ok(insertOk.notes.some((n) => n.includes('插话：并进')))
  assert.ok(insertOk.headline.includes('插话'))

  // 与后端 bool_arg 同口径：大写 TRUE 不算真；运行中只能写「等待结果」不能写已生效。
  const upper = planTool({
    tool: 'assign_task',
    args: { teammate: 'alpha', task: '补充', insert: 'TRUE' },
    status: 'running',
  })
  assert.equal(upper.kind, 'team')
  assert.ok(!upper.notes.some((n) => n.includes('插话')))
  assert.ok(!upper.headline.includes('插话'))
  const pending = planTool({
    tool: 'assign_task',
    args: { teammate: 'alpha', task: '补充', insert: true },
    status: 'running',
  })
  assert.equal(pending.kind, 'team')
  assert.ok(pending.notes.some((n) => n.includes('等待后端结果')))

  // dismiss_teammate 失败时错误走 plan.error，参数仍可读；缺字段/坏输入一律降级不抛错。
  const dismiss = planTool({
    tool: 'dismiss_teammate',
    args: { teammate: 'ghost', force: true },
    result: JSON.stringify({ ok: false, error: '没找到队友 ghost：它必须是由本会话申请的' }),
    status: 'ok',
  })
  assert.equal(dismiss.kind, 'team')
  assert.ok(dismiss.error && dismiss.error.includes('没找到队友'))
  assert.ok(bodyText(dismiss).includes('ghost'))

  const six = [
    'request_teammate',
    'assign_task',
    'wait_teammate',
    'get_teammate_transcript',
    'list_teammates',
    'dismiss_teammate',
  ]
  for (const tool of six) {
    for (const bad of [
      { args: '{坏 JSON', result: 'not json' },
      { args: { teammate: 42, task: null }, result: '{"teammate":{"name":null,"status":42,"role":{}}}' },
      {
        args: { teammate: 'x', extra: { deep: [1, { k: 'v' }] } },
        result: JSON.stringify({ ok: true, output: 'ok', unknown_field: { a: 1 } }),
      },
    ]) {
      const p = planTool({ tool, ...bad, status: 'ok' })
      assert.equal(p.kind, 'team')
      const text = bodyText(p)
      assert.ok(!text.includes('undefined'), `${tool} 渲染出了 undefined：${text}`)
    }
  }
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`tool-result: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`tool-result: 全部 ${cases.length} 个用例通过`)
