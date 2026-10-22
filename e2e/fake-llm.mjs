#!/usr/bin/env node
// 独立假 LLM 网关：只做 OpenAI `/v1/chat/completions`，把每次请求原样记进 JSONL。
//
// 为什么不用仓库里的真实模型：验收要观测「请求里的 system 到底是什么」「主 run 是否
// 在子 run 之前结束」「worktree 子代理是否真在另一条路径上写文件」。真实网关既不可控
// 也不可重复，而 mock 掉 LLM 后这些都能从本文件的日志与真实 HTTP/DB 里读出来。
//
// 用法：
//   E2E_GATEWAY_PORT=18099 E2E_GATEWAY_LOG=.tmp/e2e/gateway.jsonl \
//     node e2e/fake-llm.mjs
//
// 场景由**用户消息里的标记**决定（主 agent 与子代理共用同一个网关）：
//   E2E_PROMPT        → 主 agent 调 finish_task
//   E2E_ASYNC         → 主 agent 派一个后台子任务（子代理延迟 6s 后 CHILD-OK）
//   E2E_DEPTH         → 主 → 子 → 孙（验证 depth=2 不再下发 spawn_subagent）
//   E2E_WORKTREE      → 子代理在 worktree 里写 E2E_WORKTREE.txt 后 finish
//   E2E_CANCEL        → 子代理延迟 30s（用于取消验收）
//   其它               → finish_task（摘要 MAIN-OK）
//
// 日志每行：{ts, model, messages, tools, scenario, is_subagent}
import http from 'node:http'
import fs from 'node:fs'
import path from 'node:path'

const PORT = Number(process.env.E2E_GATEWAY_PORT || 18099)
const LOG = process.env.E2E_GATEWAY_LOG || ''
if (LOG) fs.mkdirSync(path.dirname(path.resolve(LOG)), { recursive: true })

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

function textOf(content) {
  if (typeof content === 'string') return content
  if (Array.isArray(content)) {
    return content.map((p) => (typeof p === 'string' ? p : p?.text || '')).join('\n')
  }
  return ''
}

function lastUser(messages) {
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i]?.role === 'user') return textOf(messages[i].content)
  }
  return ''
}

function toolResults(messages) {
  return messages.filter((m) => m?.role === 'tool').map((m) => textOf(m.content))
}

function hasToolResult(messages, _name) {
  // 只认「本轮最后一条就是 tool 结果」：历史会话里可能早就有过 spawn_subagent，
  // 若按「曾经调用过」判定，后续轮次会在第一轮就误判成「工具已回填」而直接 finish。
  return messages.at(-1)?.role === 'tool'
}

function scenarioOf(messages) {
  const user = lastUser(messages)
  // 子任务标记必须先判：`WORKTREE_WRITE` 的任务正文里会带文件名 `E2E_WORKTREE.txt`，
  // 若先匹配主场景的 `E2E_WORKTREE`，子代理会被当成主 agent 直接 finish。
  if (user.includes('WORKTREE_WRITE')) return 'E2E_WORKTREE_CHILD'
  if (user.includes('SPAWN_GRANDCHILD')) return 'E2E_DEPTH_CHILD'
  if (user.includes('CANCEL_SLOW')) return 'E2E_CANCEL_CHILD'
  if (user.includes('GRANDCHILD')) return 'E2E_GRANDCHILD'
  if (user.includes('CHILD-OK')) return 'E2E_ASYNC_CHILD'
  for (const key of ['E2E_WORKTREE', 'E2E_DEPTH', 'E2E_ASYNC', 'E2E_CANCEL', 'E2E_PROMPT']) {
    if (user.includes(key)) return key
  }
  return 'DEFAULT'
}

function call(name, args) {
  return {
    id: `call_${name}_${Math.random().toString(36).slice(2, 8)}`,
    type: 'function',
    function: { name, arguments: JSON.stringify(args) },
  }
}

function replyFor(scenario, messages) {
  switch (scenario) {
    case 'E2E_ASYNC':
      if (hasToolResult(messages, 'spawn_subagent')) {
        return { text: '', tool: call('finish_task', { summary: '<p>MAIN-ASYNC-DONE</p>' }) }
      }
      return {
        text: '',
        tool: call('spawn_subagent', {
          background: true,
          tasks: [{
            name: '异步子任务',
            description: '后台慢任务',
            agent: 'general',
            task: '请等待后输出 CHILD-OK；这是异步验收。',
          }],
        }),
      }
    case 'E2E_ASYNC_CHILD':
      return { text: '', tool: call('finish_task', { summary: '<p>CHILD-OK</p>' }) }
    case 'E2E_DEPTH':
      if (hasToolResult(messages, 'spawn_subagent')) {
        return { text: '', tool: call('finish_task', { summary: '<p>MAIN-DEPTH-DONE</p>' }) }
      }
      return {
        text: '',
        tool: call('spawn_subagent', {
          tasks: [{
            name: '组长',
            description: '再派一个孙代理',
            agent: 'general',
            task: 'SPAWN_GRANDCHILD：先派孙代理，再汇报。',
          }],
        }),
      }
    case 'E2E_DEPTH_CHILD':
      if (hasToolResult(messages, 'spawn_subagent')) {
        return { text: '', tool: call('finish_task', { summary: '<p>PARENT-OK</p>' }) }
      }
      return {
        text: '',
        tool: call('spawn_subagent', {
          tasks: [{
            name: '工人',
            description: '最底层只输出结果',
            agent: 'general',
            task: 'GRANDCHILD：只输出 GRANDCHILD-OK。',
          }],
        }),
      }
    case 'E2E_GRANDCHILD':
      return { text: '', tool: call('finish_task', { summary: '<p>GRANDCHILD-OK</p>' }) }
    case 'E2E_WORKTREE':
      if (hasToolResult(messages, 'spawn_subagent')) {
        return { text: '', tool: call('finish_task', { summary: '<p>MAIN-WORKTREE-DONE</p>' }) }
      }
      return {
        text: '',
        tool: call('spawn_subagent', {
          tasks: [{
            name: '工作树工人',
            description: '在独立 worktree 写文件',
            agent: 'general',
            isolation: 'worktree',
            task: 'WORKTREE_WRITE：写 E2E_WORKTREE.txt 内容 TRUE，然后结束。',
          }],
        }),
      }
    case 'E2E_WORKTREE_CHILD':
      if (hasToolResult(messages, 'write_file')) {
        return { text: '', tool: call('finish_task', { summary: '<p>WORKTREE-OK</p>' }) }
      }
      return { text: '', tool: call('write_file', { path: 'E2E_WORKTREE.txt', content: 'TRUE' }) }
    case 'E2E_CANCEL':
      if (hasToolResult(messages, 'spawn_subagent')) {
        return { text: '', tool: call('finish_task', { summary: '<p>MAIN-CANCEL-DONE</p>' }) }
      }
      return {
        text: '',
        tool: call('spawn_subagent', {
          tasks: [{
            name: '取消目标',
            description: '故意很慢',
            agent: 'general',
            task: 'CANCEL_SLOW：等待很久。',
          }],
        }),
      }
    case 'E2E_CANCEL_CHILD':
      return { text: '', tool: call('finish_task', { summary: '<p>CANCEL-SHOULD-NOT-COMPLETE</p>' }) }
    default:
      return { text: '', tool: call('finish_task', { summary: '<p>MAIN-OK</p>' }) }
  }
}

function sendSse(res, reply, model) {
  res.writeHead(200, { 'content-type': 'text/event-stream; charset=utf-8', 'cache-control': 'no-cache' })
  const chunk = (delta, finish = null) =>
    `data: ${JSON.stringify({ id: 'chatcmpl-fake', model, choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`

  if (reply.text) res.write(chunk({ role: 'assistant', content: reply.text }))
  if (reply.tool) {
    res.write(chunk({
      role: 'assistant',
      tool_calls: [{
        index: 0,
        id: reply.tool.id,
        type: 'function',
        function: { name: reply.tool.function.name, arguments: reply.tool.function.arguments },
      }],
    }))
  }
  res.write(`data: ${JSON.stringify({
    id: 'chatcmpl-fake',
    model,
    choices: [{ index: 0, delta: {}, finish_reason: reply.tool ? 'tool_calls' : 'stop' }],
    usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
  })}\n\n`)
  res.end('data: [DONE]\n\n')
}

const server = http.createServer((req, res) => {
  if (req.method === 'GET' && (req.url === '/v1/models' || req.url === '/models')) {
    res.writeHead(200, { 'content-type': 'application/json' })
    res.end(JSON.stringify({ object: 'list', data: [{ id: 'fake-model', object: 'model' }] }))
    return
  }
  if (req.method !== 'POST' || !req.url?.endsWith('/chat/completions')) {
    res.writeHead(404, { 'content-type': 'application/json' })
    res.end(JSON.stringify({ error: { message: 'not found' } }))
    return
  }
  let body = ''
  req.setEncoding('utf8')
  req.on('data', (c) => { body += c })
  req.on('end', async () => {
    let parsed
    try { parsed = JSON.parse(body) } catch {
      res.writeHead(400, { 'content-type': 'application/json' })
      res.end(JSON.stringify({ error: { message: 'bad json' } }))
      return
    }
    const messages = Array.isArray(parsed.messages) ? parsed.messages : []
    const system = textOf(messages.find((m) => m?.role === 'system')?.content)
    const scenario = scenarioOf(messages)
    const isSubagent = /子代理/.test(system) && !system.includes('默认模式智能体')
    const entry = {
      ts: Date.now() / 1000,
      model: parsed.model || '',
      messages,
      tools: (parsed.tools || []).map((t) => t?.function?.name).filter(Boolean),
      scenario,
      is_subagent: isSubagent,
    }
    if (LOG) fs.appendFileSync(LOG, `${JSON.stringify(entry)}\n`)

    // 让异步与取消可观测：子任务在网关侧真的慢下来。
    if (scenario === 'E2E_ASYNC_CHILD') await sleep(6000)
    if (scenario === 'E2E_WORKTREE_CHILD' && hasToolResult(messages, 'write_file')) await sleep(8000)
    if (scenario === 'E2E_CANCEL_CHILD') await sleep(30000)

    const reply = replyFor(scenario, messages)
    sendSse(res, reply, parsed.model || 'fake-model')
  })
})

server.listen(PORT, '127.0.0.1', () => {
  console.log(`fake-llm listening on http://127.0.0.1:${PORT} log=${LOG || '(none)'}`)
})
