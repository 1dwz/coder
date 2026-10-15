// 前端 DOM 验收（CDP 直连真实 Chrome，不依赖 browser MCP）。
//
// 为什么单独有这个脚本（2026-10-15 实测教训）：
// `browser` MCP 的子服务在本机会反复崩溃 —— 症状是 `navigate` 报
// `require is not defined`，随后对任何会话都回 `子服务端口 7711 ... fetch failed`，
// 而 7711 上**没有任何进程在监听**（子服务起不来就退）。它是**外部依赖**的缺陷，
// 与本仓无关，但它会把「真实界面验收」这条路整条堵掉 —— 而那正是
// `.coder/memory/前端视图拆分.md` 搬迁口径第 5 条要求的最后一步。
// 本脚本只依赖本机 Chrome + Node 内置 fetch/WebSocket，是那条路的等价替代（实测可用）。
//
// 用法：
//   node scripts/dom-check.mjs                        # 默认查 http://127.0.0.1:7610/
//   node scripts/dom-check.mjs http://localhost:5173/ # 查 vite dev（改前端源码后先走这条）
//
// 判据（页面健康 + 设置页关键文案，文案即契约：搬迁/重构不该改字）：
//   ① #root 挂载、零 onerror / unhandledrejection / console.error / pageError；
//   ② 设置页可打开，导航 10 项齐全，徽标能渲染；
//   ③ 「通用分区」的元素与文案齐全（搬迁后最容易漏的就是这里）；
//   ④ 其余分区文案仍在（模式 / 子代理 / 提问与目标）。
//
// 退出码：0 全过；1 有失败项（可直接接进门禁）。
import { spawn } from 'node:child_process'
import { mkdtempSync, rmSync, existsSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CHROME_CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  path.join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
]
const CHROME = CHROME_CANDIDATES.find((p) => p && existsSync(p))
if (!CHROME) {
  console.error('未找到 Chrome/Edge；可用 CHROME_PATH 指定')
  process.exit(1)
}

const BASE = process.argv[2] || 'http://127.0.0.1:7610/'
const PORT = Number(process.env.DOM_CHECK_PORT || 9333)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

const dir = mkdtempSync(path.join(tmpdir(), 'coder-dom-check-'))
const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${dir}`,
  '--no-first-run', '--no-default-browser-check', '--disable-extensions',
  '--disable-gpu', '--hide-scrollbars', '--mute-audio', '--window-size=1440,900',
  '--no-proxy-server', 'about:blank',
], { stdio: 'ignore' })

async function waitVersion(timeoutMs = 20000) {
  const t0 = Date.now()
  while (Date.now() - t0 < timeoutMs) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`)
      if (r.ok) return await r.json()
    } catch { /* 未就绪 */ }
    await sleep(200)
  }
  throw new Error('Chrome 调试端口未就绪')
}

class CDP {
  constructor(ws) { this.ws = ws; this.seq = 0; this.pending = new Map(); this.handlers = new Map() }
  static async connect(url) {
    const ws = new WebSocket(url)
    await new Promise((res, rej) => {
      ws.addEventListener('open', res, { once: true })
      ws.addEventListener('error', rej, { once: true })
    })
    const c = new CDP(ws)
    ws.addEventListener('message', (ev) => c.dispatch(JSON.parse(ev.data)))
    return c
  }
  dispatch(msg) {
    if (msg.id !== undefined) {
      const slot = this.pending.get(msg.id)
      if (!slot) return
      this.pending.delete(msg.id)
      msg.error ? slot.reject(new Error(JSON.stringify(msg.error))) : slot.resolve(msg.result)
      return
    }
    for (const fn of this.handlers.get(msg.method) || []) fn(msg.params, msg.sessionId)
  }
  send(method, params = {}, sessionId) {
    const id = ++this.seq
    const payload = { id, method, params }
    if (sessionId) payload.sessionId = sessionId
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.ws.send(JSON.stringify(payload))
    })
  }
  on(method, fn) {
    const arr = this.handlers.get(method) || []
    arr.push(fn)
    this.handlers.set(method, arr)
  }
  close() { try { this.ws.close() } catch { /* ignore */ } }
}

const results = []
const check = (name, ok, detail = '') => {
  results.push({ name, ok: !!ok, detail })
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${String(detail).slice(0, 160)}` : ''}`)
}

let client
try {
  const version = await waitVersion()
  client = await CDP.connect(version.webSocketDebuggerUrl)
  const { targetId } = await client.send('Target.createTarget', { url: 'about:blank' })
  const { sessionId } = await client.send('Target.attachToTarget', { targetId, flatten: true })
  await client.send('Page.enable', {}, sessionId)
  await client.send('Runtime.enable', {}, sessionId)

  const consoleErrors = []
  const pageErrors = []
  client.on('Runtime.consoleAPICalled', (p) => {
    if (p.type === 'error') consoleErrors.push((p.args || []).map((a) => a.value ?? a.description ?? '').join(' '))
  })
  client.on('Runtime.exceptionThrown', (p) => {
    pageErrors.push(p.exceptionDetails?.exception?.description || p.exceptionDetails?.text || 'unknown')
  })

  const evaluate = async (expr) => {
    const r = await client.send('Runtime.evaluate', {
      expression: expr, returnByValue: true, awaitPromise: true,
    }, sessionId)
    if (r.exceptionDetails) throw new Error(`eval 失败: ${r.exceptionDetails.text}`)
    return r.result.value
  }

  await client.send('Page.addScriptToEvaluateOnNewDocument', {
    source: `
      window.__ERRS__ = [];
      window.addEventListener('error', (e) => window.__ERRS__.push('onerror: ' + (e.message || '')));
      window.addEventListener('unhandledrejection', (e) => window.__ERRS__.push('rej: ' + ((e.reason && e.reason.message) || e.reason)));
    `,
  }, sessionId)

  await client.send('Page.navigate', { url: BASE }, sessionId)
  await sleep(4500)

  check('页面已挂载（#root 非空）',
    await evaluate('!!(document.querySelector("#root") && document.querySelector("#root").children.length > 0)'))
  check('无页面异常（onerror / unhandledrejection）',
    (await evaluate('(window.__ERRS__ || []).length')) === 0,
    await evaluate('JSON.stringify(window.__ERRS__ || [])'))

  await evaluate(`(() => {
    const b = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('设置'));
    if (b) b.click(); return !!b;
  })()`)
  await sleep(1500)
  check('设置页已打开', await evaluate('!!document.querySelector(".settings-page")'))

  const navOf = async () => JSON.parse(await evaluate(
    `JSON.stringify([...document.querySelectorAll('.settings-nav-item')].map((b) => ({
      label: ((b.querySelector('.sni-label')||{}).textContent || '').trim(),
      badge: (b.querySelector('.badge')||{}).textContent || null,
    })))`,
  ))
  const nav = await navOf()
  check('导航 10 项齐全', nav.length === 10, nav.map((n) => n.label).join('/'))

  // 徽标是异步数据（模式/子代理清单要等端点回来），等一轮再读
  await sleep(1500)
  const nav2 = await navOf()
  const badgeOf = (arr, label) => arr.find((x) => x.label === label)?.badge
  check('徽标：模型 8 / MCP 6 / 插件 0',
    badgeOf(nav2, '模型') === '8' && badgeOf(nav2, 'MCP 服务器') === '6' && badgeOf(nav2, '工具插件') === '0',
    nav2.map((n) => `${n.label}:${n.badge}`).join(' '))

  const openTab = async (label) => {
    await evaluate(`(() => {
      const b = [...document.querySelectorAll('.settings-nav-item')].find((x) =>
        ((x.querySelector('.sni-label')||{}).textContent || '').trim() === ${JSON.stringify(label)});
      if (b) b.click(); return !!b;
    })()`)
    await sleep(1300)
  }
  const panelText = async () => await evaluate("(document.querySelector('.settings-panel')||{}).innerText || ''")

  await openTab('常规')
  const g = JSON.parse(await evaluate(`(() => {
    const p = document.querySelector('.settings-panel');
    return JSON.stringify({
      text: (p ? p.innerText : '').replace(/\\s+/g, ' ').trim(),
      themeBtns: p ? p.querySelectorAll('.theme-seg button').length : 0,
      checks: p ? p.querySelectorAll('input[type=checkbox]').length : 0,
    });
  })()`))
  check('通用分区：主题三档按钮', g.themeBtns === 3, `themeBtns=${g.themeBtns}`)
  // 三个复选框：桌面通知 + 提示音 + 局域网卡片自带的那个（settingsCards::LanCard）
  check('通用分区：三个开关（通知/提示音/局域网）', g.checks === 3, `checks=${g.checks}`)
  for (const s of ['外观主题', '技能目录（Skills）', '任务在后台完成时发桌面通知',
    '任务完成与需要作答时发出提示音', '跟随系统', '通知权限：']) {
    check(`通用分区文案「${s}」`, g.text.includes(s))
  }
  check('通用分区：局域网卡片在场', g.text.includes('局域网') || g.text.includes('访问口令'))

  await openTab('提问与目标')
  const goalPanel = JSON.parse(await evaluate(`(() => {
    const p = document.querySelector('.settings-panel');
    return JSON.stringify({
      text: (p ? p.innerText : '').replace(/\\s+/g, ' ').trim(),
      numberInputs: p ? p.querySelectorAll('input[type=number]').length : 0,
    });
  })()`))
  // 该分区 2026-10-15 抽成 settingsGoal.jsx：四个数字输入必须都在，且文案逐字不变
  check('提问与目标：四个数字输入', goalPanel.numberInputs === 4, `numberInputs=${goalPanel.numberInputs}`)
  for (const s of ['普通对话：提问超时（秒）', '长期目标：轮数上限', '长期目标：提问超时（秒）',
    '长期目标：token 预算']) {
    check(`提问与目标文案「${s}」`, goalPanel.text.includes(s))
  }
  // 「无 markdown 记号」的**渲染侧**证据：用户看到的正文里不得有字面 ** 或反引号
  check('提问与目标：渲染文本无字面 markdown 记号',
    !goalPanel.text.includes('**') && !goalPanel.text.includes('`'),
    goalPanel.text.slice(0, 80))

  await openTab('模式')
  check('模式分区列出 自定义 + 内置', (await panelText()).includes('自定义') && (await panelText()).includes('内置'))

  // 本轮修的三处「JSX 文本里的字面 markdown 记号」——这里是**渲染侧**证据。
  // 静态守卫（uiCopy.test.mjs）证明源码里没写记号；下面证明用户真的看不到记号。
  //
  // 同时：模型分区 2026-10-15 抽成 settingsModelPanel.jsx —— 下面三条结构断言
  // 把「搬迁后三块都在」变成渲染侧证据（源码侧只有「App 挂了组件」那一条）。
  await openTab('模型')
  const model = JSON.parse(await evaluate(`(() => {
    const p = document.querySelector('.settings-panel');
    return JSON.stringify({
      text: (p ? p.innerText : '').replace(/\\s+/g, ' ').trim(),
      hasPurpose: !!p.querySelector('.purpose-section, .purposes, .purpose-row'),
      cards: p.querySelectorAll('.model-card, .mc-name').length,
      code: p.querySelectorAll('code').length,
    });
  })()`))
  check('模型分区：底部提示渲染无字面 markdown 记号',
    !model.text.includes('**') && !model.text.includes('`'),
    (model.text.match(/.{0,40}\*\*.{0,40}/) || [''])[0])
  check('模型分区：该提示在场（子代理模型解析时机）',
    model.text.includes('每个子代理进程启动时'))
  check('模型分区：三块结构都在（用途绑定 / 模型库 / 失效引用）',
    model.hasPurpose && model.text.includes('上下文窗口用于自动压缩'),
    `hasPurpose=${model.hasPurpose}`)
  check('模型分区：模型卡渲染了（搬迁后列表没丢）', model.cards >= 1, `cards=${model.cards}`)

  await openTab('子代理')
  check('子代理分区仍列出 android-frida-expert', (await panelText()).includes('android-frida-expert'))

  const errs = await evaluate('window.__ERRS__ || []')
  check('全程零页面异常', errs.length === 0, JSON.stringify(errs))
  check('零 console.error', consoleErrors.length === 0, consoleErrors.slice(0, 2).join(' | '))
  const fatal = pageErrors.filter((e) => !/ResizeObserver|Script error/i.test(e))
  check('零 pageErrors', fatal.length === 0, fatal.slice(0, 2).join(' | '))
} catch (e) {
  console.error('脚本异常:', e.message)
  process.exitCode = 1
} finally {
  client?.close()
  chrome.kill()
  setTimeout(() => { try { rmSync(dir, { recursive: true, force: true }) } catch { /* ignore */ } }, 300)
}

const failed = results.filter((r) => !r.ok)
console.log(`\n合计 ${results.length} 项，失败 ${failed.length} 项（目标 ${BASE}）`)
if (failed.length) process.exitCode = 1
