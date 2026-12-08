// 真实端到端：**coder.exe + llm-mock-server** 走完整任务链路。
//
// 为什么需要（现有 e2e 覆盖不到的部分）：`frontend/gates/e2e-smoke.mjs` 验的是「构建产物能被
// 发出去」，全程不碰 LLM。于是「模型返回的思考内容能不能解析」「503 会不会变成可见失败」
// 「流式里工具调用能不能接住」这些**跨层契约**从来没有被真跑过——它们只在单测里用构造好的
// 字符串验过，而上游真实形状与构造的形状必然有差异。
//
// llm-mock-server 的价值在于**确定性 + 可注入**：同一请求永远同一响应（能写精确断言），
// 场景引擎能注入 429 / 503 / 流中断 / 思考关闭（能测错误路径，这在真实上游上做不到）。
//
// 用法：
//   node tools/e2e/coder-e2e.mjs                      # 自己拉起 mock + coder（隔离数据目录）
//   node tools/e2e/coder-e2e.mjs --server-base http://127.0.0.1:18431
//
// 边界（写在明处）：本脚本不启浏览器。它验的是**服务端行为**（SSE 事件、落库结果、
// 终态语义）；界面渲染仍由 dom-check 与前端单测覆盖。
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
// coder 二进制：默认用 `target/release` 的**刚构建产物**，而不是 `dist` 里那份**已部署**的旧 exe。
//
// 为什么：`build.ps1` 在**[2.5/3] 部署之前**跑本脚本，它自己那句注释写的就是「这里验的
// 是刚落盘的这个产物」——而旧写法读 `dist/coder/coder.exe`，那是**上一次**部署的二进制。
// 2026-12-08 实测正面撞上：新产物因一处 hyper timer 缺失而起不来，e2e 却跑着旧版
// 全绿们当年；最后是 `dist` 里那份旧 exe 被手动拉起才看到 panic。
// 这就是「验错对象」——它比「没验」更糟。
const CODER =
  process.env.CODER_E2E_BIN || join(ROOT, 'target', 'release', 'coder.exe')
// mock 随仓分发（`tools/llm-mock/`），可用 CODER_E2E_MOCK 覆盖。
const MOCK =
  process.env.CODER_E2E_MOCK || join(ROOT, 'tools', 'llm-mock', 'llm-mock-server.exe')
const PORT = 7691
const MOCK_PORT = 18481
const BASE = `http://127.0.0.1:${PORT}`

const args = process.argv.slice(2)
const argOf = (k) => {
  const i = args.indexOf(k)
  return i >= 0 ? args[i + 1] : null
}
const useExistingMock = argOf('--server-base')

let failures = 0
const checks = []
const check = async (name, fn) => {
  try {
    await fn()
    console.log(`  ok  ${name}`)
    checks.push([name, true])
  } catch (e) {
    failures++
    console.error(`FAIL  ${name}\n      ${e instanceof Error ? e.message : String(e)}`)
    checks.push([name, false])
  }
}
const assert = (c, m) => {
  if (!c) throw new Error(m)
}

/** 等某 URL 可用（最多 ms）。返回是否成功，不抛——调用方要能报出「起不来」这件事。 */
async function waitFor(url, ms = 20000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    try {
      const r = await fetch(url, { signal: AbortSignal.timeout(2000) })
      if (r.ok) return true
    } catch {
      /* 还没起来 */
    }
    await new Promise((r) => setTimeout(r, 300))
  }
  return false
}

async function api(path, init = {}) {
  const r = await fetch(BASE + path, {
    ...init,
    headers: { 'Content-Type': 'application/json', ...(init.headers || {}) },
  })
  const text = await r.text()
  let body
  try {
    body = JSON.parse(text)
  } catch {
    body = text
  }
  return { status: r.status, body }
}

/** 收集某 run 的 SSE 事件直到终态（或超时）。 */
async function collectEvents(runId, ms = 30000) {
  const ctrl = new AbortController()
  const timer = setTimeout(() => ctrl.abort(), ms)
  const events = []
  try {
    const r = await fetch(`${BASE}/api/runs/${runId}/events`, { signal: ctrl.signal })
    const reader = r.body.getReader()
    const dec = new TextDecoder()
    let buf = ''
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      buf += dec.decode(value, { stream: true })
      // SSE 帧以空行分隔；data: 后是 JSON。
      let idx
      while ((idx = buf.indexOf('\n\n')) >= 0) {
        const frame = buf.slice(0, idx)
        buf = buf.slice(idx + 2)
        const dataLines = frame
          .split('\n')
          .filter((l) => l.startsWith('data:'))
          .map((l) => l.slice(5).trim())
        if (!dataLines.length) continue
        try {
          const ev = JSON.parse(dataLines.join('\n'))
          events.push(ev)
          if (ev.type === 'done' || ev.type === 'cancelled' || ev.terminal === true) return events
        } catch {
          /* 非 JSON 帧（心跳）忽略 */
        }
      }
    }
  } catch (e) {
    if (e?.name !== 'AbortError') throw e
  } finally {
    clearTimeout(timer)
    ctrl.abort()
  }
  return events
}

// ---------------------------------------------------------------------------

if (!existsSync(CODER)) {
  console.error(`FAIL  ${CODER} 不存在：先跑 pwsh ./build.ps1 -SkipFrontend`)
  process.exit(1)
}

const procs = []
const dataDir = mkdtempSync(join(tmpdir(), 'coder-e2e-'))
const wsDir = mkdtempSync(join(tmpdir(), 'coder-e2e-ws-'))

function cleanup() {
  for (const p of procs) {
    try {
      p.kill('SIGKILL')
    } catch {
      /* 已退出 */
    }
  }
  if (!process.env.KEEP_E2E_TMP) {
    for (const d of [dataDir, wsDir]) {
      try {
        rmSync(d, { recursive: true, force: true })
      } catch {
        /* Windows 上偶发占用 */
      }
    }
  }
}
process.on('exit', cleanup)
process.on('SIGINT', () => process.exit(130))

console.log('coder-e2e: 真实任务链路（coder + llm-mock-server）')

try {
  // ---- 起 mock ----
  let mockBase
  if (useExistingMock) {
    mockBase = useExistingMock
    console.log(`  使用已有 mock: ${mockBase}`)
  } else {
    if (!existsSync(MOCK)) {
      console.error(`FAIL  ${MOCK} 不存在：先编译 llm-mock-server（build.cmd）`)
      process.exit(1)
    }
    const m = spawn(MOCK, ['-addr', `127.0.0.1:${MOCK_PORT}`], { stdio: 'ignore' })
    procs.push(m)
    mockBase = `http://127.0.0.1:${MOCK_PORT}`
    if (!(await waitFor(`${mockBase}/healthz`))) {
      console.error('FAIL  mock server 未在期限内就绪')
      process.exit(1)
    }
  }

  // ---- 起 coder（隔离数据目录）----
  const c = spawn(CODER, [], {
    env: { ...process.env, CODER_DATA_DIR: dataDir, CODER_PORT: String(PORT) },
    stdio: 'ignore',
  })
  procs.push(c)
  if (!(await waitFor(`${BASE}/api/health`, 30000))) {
    console.error('FAIL  coder 未在期限内就绪（看数据目录日志）')
    process.exit(1)
  }

  // ---- 配模型 ----
  await check('配置 mock 模型并选中', async () => {
    const { status } = await api('/api/settings', {
      method: 'PUT',
      body: JSON.stringify({
        llm_models: [
          {
            name: 'mock',
            base_url: `${mockBase}/v1`,
            api_key: 'x',
            model: 'mock-gpt-4o',
            context_window: 128000,
          },
        ],
        llm_active: 'mock',
      }),
    })
    assert(status === 204, `PUT /api/settings 期望 204，实际 ${status}`)
  })

  const { body: session } = await api('/api/session', {
    method: 'POST',
    body: JSON.stringify({ cwd: wsDir }),
  })
  const sid = session.id
  if (!sid) {
    console.error('FAIL  建会话失败', session)
    process.exit(1)
  }

  // ---- 场景 1：普通一轮 ----
  await check('普通任务：用户消息与助手正文都落库', async () => {
    const { status, body: run } = await api('/api/chat', {
      method: 'POST',
      body: JSON.stringify({ session_id: sid, content: '端到端测试：你好' }),
    })
    assert(status === 202, `POST /api/chat 期望 202，实际 ${status}`)
    await collectEvents(run.id)
    const { body } = await api(`/api/sessions/${sid}/messages`)
    const roles = body.messages.map((m) => m.role)
    assert(roles.includes('user'), '历史里必须有 user 消息')
    const assistant = body.messages.filter((m) => m.role === 'assistant')
    assert(assistant.length > 0, '必须落至少一条 assistant 消息')
    const text = assistant.map((m) => m.content ?? '').join('\n')
    assert(text.includes('Echo'), `助手正文应含 mock 的 Echo 回显，实际: ${text.slice(0, 120)}`)
  })

  // ---- 场景 2：思考内容落库（DeepSeek 语义）----
  await check('思考内容被解析并落到 reasoning 列（不是拼进正文）', async () => {
    // 换到 DeepSeek 模型：mock 只在 deepseek-* 上返回 reasoning_content。
    await api('/api/settings', {
      method: 'PUT',
      body: JSON.stringify({
        llm_models: [
          {
            name: 'mock',
            base_url: `${mockBase}/v1`,
            api_key: 'x',
            model: 'deepseek-v4.1-flash',
            context_window: 128000,
          },
        ],
        llm_active: 'mock',
      }),
    })
    const { body: run } = await api('/api/chat', {
      method: 'POST',
      body: JSON.stringify({ session_id: sid, content: '端到端测试：思考' }),
    })
    await collectEvents(run.id)
    const { body } = await api(`/api/sessions/${sid}/messages`)
    const withReasoning = body.messages.filter((m) => m.role === 'assistant' && m.reasoning)
    assert(
      withReasoning.length > 0,
      'DeepSeek 模型返回 reasoning_content 时必须落到 reasoning 列；' +
        '落到正文里会让界面把思考当结论显示',
    )
  })

  // ---- 场景 3：错误注入 → 可见失败，不是静默 ----
  //
  // 用 **400**（不可重试）而不是 503：503 属于可重试错误，coder 会按退避阶梯
  // `[3,5,10,60,120,300]` 重试，合计约 498 秒。那条路径由「重试」单测覆盖，
  // 在 e2e 里等它跑完只会得到一个 8 分钟的卡顿。这里要验的是**另一件事**：
  // 不可重试的错误必须当场收尾成终态，而不是把任务永远挂在 running。
  await check('注入 400（不可重试）：任务当场以终态收尾，不得挂在 running', async () => {
    const sc = await fetch(`${mockBase}/_admin/scenarios`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        name: 'e2e-400',
        priority: 100,
        match: { contains: 'E2E_INJECT_400' },
        action: { status: 400, errorType: 'invalid_request_error', errorMessage: 'injected by e2e' },
      }),
    })
    if (!sc.ok) throw new Error(`注册场景失败: ${sc.status}`)

    const { body: run } = await api('/api/chat', {
      method: 'POST',
      body: JSON.stringify({ session_id: sid, content: 'E2E_INJECT_400' }),
    })
    await collectEvents(run.id, 45000)
    const { body: st } = await api(`/api/runs/${run.id}/status`)
    assert(
      st.status !== 'running' && st.status !== 'pending',
      `任务不得停在 ${st.status}（注入 400 后必须以终态收尾）`,
    )
    assert(
      st.status === 'error' || st.status === 'done' || st.status === 'cancelled',
      `终态应为 error/done/cancelled，实际 ${st.status}`,
    )
  })

  // ---- 场景 4：编辑重发 ----
  await check('编辑重发：回退点之后的历史被删，改写后的内容成为新的末条', async () => {
    const { body: before } = await api(`/api/sessions/${sid}/messages`)
    const firstUser = before.messages.find((m) => m.role === 'user' && m.content?.includes('你好'))
    assert(firstUser, '找不到用于回退的那条消息')
    const { status } = await api(`/api/sessions/${sid}/rewind`, {
      method: 'POST',
      body: JSON.stringify({ message_id: firstUser.id }),
    })
    assert(status === 200, `rewind 期望 200，实际 ${status}`)
    const { body: after } = await api(`/api/sessions/${sid}/messages`)
    assert(
      after.messages.length === 0 || after.messages.every((m) => m.id < firstUser.id),
      '回退点及其之后的消息必须全部消失',
    )
    const { body: run } = await api('/api/chat', {
      method: 'POST',
      body: JSON.stringify({ session_id: sid, content: '端到端测试：改写后' }),
    })
    await collectEvents(run.id)
    const { body: final } = await api(`/api/sessions/${sid}/messages`)
    const users = final.messages.filter((m) => m.role === 'user')
    assert(
      users.some((m) => m.content?.includes('改写后')),
      '改写后的内容必须成为新的历史',
    )
    assert(
      !users.some((m) => m.id === firstUser.id),
      '被回退的旧消息不得复活',
    )
  })

  // ---- 场景 5：重启后数据仍在（1.0 的核心承诺）----
  await check('重启后会话与消息完整保留（数据不因重启丢失）', async () => {
    const { body: before } = await api(`/api/sessions/${sid}/messages`)
    const n = before.messages.length
    assert(n > 0, '重启前必须有消息可验')

    c.kill('SIGKILL')
    await new Promise((r) => setTimeout(r, 1500))
    const c2 = spawn(CODER, [], {
      env: { ...process.env, CODER_DATA_DIR: dataDir, CODER_PORT: String(PORT) },
      stdio: 'ignore',
    })
    procs.push(c2)
    if (!(await waitFor(`${BASE}/api/health`, 30000))) {
      throw new Error('重启后服务未就绪')
    }
    const { body: after } = await api(`/api/sessions/${sid}/messages`)
    assert(after.messages.length === n, `重启后消息数从 ${n} 变成了 ${after.messages.length}`)
  })
} finally {
  cleanup()
}

console.log('')
if (failures) {
  console.error(`${failures} 个用例失败（共 ${checks.length}）`)
  process.exit(1)
}
console.log(`全部 ${checks.length} 个用例通过`)
