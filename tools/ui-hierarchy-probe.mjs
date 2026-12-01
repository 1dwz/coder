// UI 层级探针：验证命令卡摘要 / 诊断折叠 / placeholder 对比度（2026-11-17 用户评审落地）。
//
// 为什么不并进 `dom-check.mjs`：那个脚本的 42 项是**既有契约**，加新断言会让
// 「红了一条」这件事需要重新归因（哪条是新的、哪条是回归）。这个探针只服务本轮取证。
//
// 用法：node tools/ui-hierarchy-probe.mjs [url]
//       PROBE_SESSION=<会话id> node tools/ui-hierarchy-probe.mjs   # 进会话页（命令卡与输入框只在那里）
// 退出码：0 全过；1 有失败项。
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CHROME_CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  path.join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
]
const CHROME = process.env.CHROME_PATH || CHROME_CANDIDATES.find((p) => p && existsSync(p))
if (!CHROME) {
  console.error('未找到 Chrome/Edge')
  process.exit(1)
}

const BASE = process.argv[2] || 'http://127.0.0.1:7610/'
// 优先用环境变量给的会话（本轮取一个有 run_command 历史的），否则用首页。
const SESSION = process.env.PROBE_SESSION || ''
const TARGET = SESSION ? `${BASE.replace(/\/$/, '')}/s/${SESSION}` : BASE
const PORT = Number(process.env.PROBE_PORT || 9445)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const dir = mkdtempSync(path.join(tmpdir(), 'coder-ui-probe-'))
const chrome = spawn(
  CHROME,
  [
    '--headless=new',
    `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${dir}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-extensions',
    '--disable-gpu',
    '--window-size=1440,900',
    '--no-proxy-server',
    'about:blank',
  ],
  { stdio: 'ignore' },
)

async function waitVersion(timeoutMs = 25000) {
  const t0 = Date.now()
  while (Date.now() - t0 < timeoutMs) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`)
      if (r.ok) return await r.json()
    } catch {
      /* not ready */
    }
    await sleep(200)
  }
  throw new Error('Chrome 调试端口未就绪')
}

class CDP {
  constructor(ws) {
    this.ws = ws
    this.seq = 0
    this.pending = new Map()
    ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(ev.data)
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id)
        this.pending.delete(msg.id)
        msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result)
      }
    })
  }
  static async connect(url) {
    const ws = new WebSocket(url)
    await new Promise((res, rej) => {
      ws.addEventListener('open', res, { once: true })
      ws.addEventListener('error', rej, { once: true })
    })
    return new CDP(ws)
  }
  send(method, params = {}, sessionId) {
    const id = ++this.seq
    const msg = { id, method, params }
    if (sessionId) msg.sessionId = sessionId
    this.ws.send(JSON.stringify(msg))
    return new Promise((resolve, reject) => this.pending.set(id, { resolve, reject }))
  }
  async eval(expr) {
    const r = await this.send(
      'Runtime.evaluate',
      { expression: expr, returnByValue: true, awaitPromise: true },
      this.sessionId,
    )
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text || 'eval failed')
    return r.result?.value
  }
}

const results = []
const check = (name, ok, detail) => {
  results.push({ name, ok, detail })
  console.log(`${ok ? '  ok' : 'FAIL'}  ${name}${detail ? ` — ${detail}` : ''}`)
}

const cdp = await CDP.connect((await waitVersion()).webSocketDebuggerUrl)
try {
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' })
  const { sessionId } = await cdp.send('Target.attachToTarget', { targetId, flatten: true })
  cdp.sessionId = sessionId
  await cdp.send('Page.enable', {}, sessionId)
  await cdp.send('Runtime.enable', {}, sessionId)
  // 先直接开一个**有历史的会话**：命令卡与输入框都只在会话页里。
  // 无参时退回首页（那里只能验右栏）。
  await cdp.send('Page.navigate', { url: TARGET }, sessionId)
  await sleep(3500)

  // ---- ① 命令卡折叠态：单行摘要（本轮主修） ----
  //
  // 2026-12 修正：这里原先断言 `f-tool__target--summary` 这个修饰类，而工具行改成
  // **五列定长栅格**之后那个类已经不存在了（现在只有 `.f-tool__target` 与 `--info`）——
  // 于是这条探针从改造那天起每次都红，而它是「本轮取证」工具、不在门禁里，没人发现。
  // 判据换成**当前契约的两件事**：卡默认收起（`data-open="false"`）且折叠行只有一行文字。
  //
  // 注意：`cdp.eval` 的入参是**模板字符串**，里面不能再出现反引号（一次实测：把
  // 「消息里打印原始属性值」的说明写进行内注释，反引号直接终止了模板串，
  // 报 `SyntaxError: missing ) after argument list`）。
  const cmdCard = await cdp.eval(`(() => {
    const cards = [...document.querySelectorAll('.f-tool[data-tool="run_command"]')]
    if (!cards.length) return { skipped: true, reason: '本页没有 run_command 卡片' }
    const c = cards[0]
    const t = c.querySelector('.f-tool__target')
    if (!t) return { error: '找不到 .f-tool__target' }
    const r = t.getBoundingClientRect()
    // openAttr 交回**原始属性值**：只报「判定结果的取反」时，判据自己写反也看不出来。
    return {
      text: t.textContent || '',
      lines: Math.round(r.height / parseFloat(getComputedStyle(t).lineHeight || '18')),
      collapsed: c.dataset.open === 'false',
      openAttr: c.dataset.open ?? '(缺失)',
      heightPx: Math.round(r.height),
    }
  })()`)

  if (cmdCard?.skipped) {
    check('① 命令卡折叠态是摘要', true, `跳过：${cmdCard.reason}（本页没有命令卡）`)
  } else if (cmdCard?.error) {
    check('① 命令卡折叠态是摘要', false, cmdCard.error)
  } else {
    check(
      '① 折叠态默认收起',
      cmdCard.collapsed,
      `data-open=${cmdCard.openAttr} → collapsed=${cmdCard.collapsed}`,
    )
    check(
      '① 折叠态最多两行',
      cmdCard.lines <= 2,
      `实测约 ${cmdCard.lines} 行 / ${cmdCard.heightPx}px`,
    )
    check('① 折叠态无换行符', !cmdCard.text.includes('\n'), '')
  }

  // ---- ② 右栏诊断折叠区 ----
  const diag = await cdp.eval(`(() => {
    const d = document.querySelector('details.f-panels__diag')
    if (!d) return { missing: true }
    const kv = [...document.querySelectorAll('.f-panels__kv')]
    const outside = kv.filter((el) => !d.contains(el)).map((el) => el.textContent || '').join(' ')
    return {
      openByDefault: d.hasAttribute('open'),
      outsideHasLive: ['连接','运行中','排队','MCP','插件'].every((k) => outside.includes(k)),
    }
  })()`)
  check('② 诊断折叠区存在', !diag.missing, '')
  if (!diag.missing) {
    check('② 默认折叠', !diag.openByDefault, `open=${diag.openByDefault}`)
    check('② 活数据在折叠区外', diag.outsideHasLive, '')
  }

  // ---- ③ 输入框 placeholder 用 --dim 而非 --faint ----
  const ph = await cdp.eval(`(() => {
    const el = document.querySelector('.f-composer__input')
    if (!el) return { missing: true }
    const cs = getComputedStyle(el, '::placeholder')
    const dim = getComputedStyle(document.documentElement).getPropertyValue('--text-dim').trim()
    const faint = getComputedStyle(document.documentElement).getPropertyValue('--text-faint').trim()
    return { color: cs.color, dim, faint }
  })()`)
  if (ph.missing) {
    // 首页没有打开的会话，输入框不渲染——那是页面状态，不是缺陷。
    check('③ placeholder 用 --dim', true, '跳过：本页没有输入框（进会话页再验）')
  } else {
    // 把令牌解析成 rgb 再比（getPropertyValue 给的是 var() 的**原始值**）
    const resolved = await cdp.eval(`(() => {
      const probe = document.createElement('span')
      probe.style.color = 'var(--text-dim)'
      document.body.appendChild(probe)
      const a = getComputedStyle(probe).color
      probe.style.color = 'var(--text-faint)'
      const b = getComputedStyle(probe).color
      probe.remove()
      return { dim: a, faint: b }
    })()`)
    check(
      '③ placeholder 用 --dim（比 --faint 亮）',
      ph.color === resolved.dim && resolved.dim !== resolved.faint,
      `placeholder=${ph.color} dim=${resolved.dim} faint=${resolved.faint}`,
    )
  }
  // ---- ④ 侧栏分组标题不撑宽（用户评审第 4 条：工作区路径撑宽侧栏） ----
  //
  // 评审看到的可能是**旧版本**（分组 label 现在取最短可区分后缀、且有 ellipsis）。
  // 但「有 ellipsis」不等于「没撑宽」：`text-overflow` 只在 `overflow: hidden` +
  // `white-space: nowrap` 同时成立时生效，任一被覆盖就会真的把侧栏顶宽。
  // 判据取**实测**：侧栏各分组的 scrollWidth 不得超过 clientWidth。
  const sidebar = await cdp.eval(`(() => {
    const ws = [...document.querySelectorAll('.f-sidebar__ws')]
    if (!ws.length) return { skipped: true }
    const over = []
    for (const w of ws) {
      if (w.scrollWidth > w.clientWidth + 1) {
        const label = w.querySelector('.f-sidebar__ws-label')
        over.push({
          scroll: w.scrollWidth,
          client: w.clientWidth,
          text: (label?.textContent || '').slice(0, 40),
        })
      }
    }
    return { count: ws.length, over }
  })()`)
  if (sidebar?.skipped) {
    check('④ 侧栏分组不横向溢出', true, '跳过：本页没有工作区分组')
  } else {
    check(
      '④ 侧栏分组不横向溢出',
      sidebar.over.length === 0,
      `${sidebar.over.length}/${sidebar.count} 组溢出${sidebar.over.length ? `：${JSON.stringify(sidebar.over)}` : ''}`,
    )
  }

} finally {
  try {
    cdp.ws.close()
  } catch {
    /* ignore */
  }
  chrome.kill()
  await sleep(300)
  try {
    rmSync(dir, { recursive: true, force: true })
  } catch {
    /* ignore */
  }
}

const failed = results.filter((r) => !r.ok)
console.log(`\n共 ${results.length} 项，失败 ${failed.length} 项`)
process.exit(failed.length ? 1 : 0)
