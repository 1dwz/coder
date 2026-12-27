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
        { id: '2', content: '写样式', status: 'in_progress' },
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
