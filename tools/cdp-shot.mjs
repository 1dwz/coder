/**
 * 真浏览器截图（CDP 直连 Chrome/Edge，不装 Playwright）。
 *
 * 用途：前端改动的**视觉验收**与「需要多步操作的取证」——三档宽度、三套主题、点开某个
 * 分区、填表并点按钮之后的样子，都可以用一条命令拿到 png，并把页面里的 JS 错误一并打出来。
 *
 * 用法：
 *   node tools/cdp-shot.mjs <url> <out.png> [w=1568] [h=900] [waitMs=1500] [execJs='']
 *
 * `execJs` 在页面加载并等 `waitMs` 之后执行；可以返回 Promise（页面里 await），所以
 * 「点开设置 → 定时 → 填表 → 点预览」这种序列能在一句里跑完。示例见 `.coder/memory/前端总览.md`。
 *
 * 两条实测过的坑：
 *   ① 中文必须显式 `Emulation.setLocaleOverride({locale:'zh-CN'})`，否则小字号中文会渲染成方块；
 *   ② dev server 只监听 `localhost`（IPv6），用 `127.0.0.1:5174` 会「积极拒绝」——URL 写 localhost。
 */
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const [, , url, out, w = '1568', h = '900', waitMs = '1500', execJs = ''] = process.argv
if (!url || !out) {
  console.error('usage: node tools/cdp-shot.mjs <url> <out.png> [w] [h] [waitMs] [execJs]')
  process.exit(2)
}

const CHROME_CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
]
const CHROME = process.env.CHROME_PATH || CHROME_CANDIDATES.find((p) => p && existsSync(p))
if (!CHROME) {
  console.error('未找到 Chrome / Edge（可用 CHROME_PATH 指定）')
  process.exit(1)
}

const PORT = Number(process.env.SHOT_PORT || 9333)
const profile = mkdtempSync(join(tmpdir(), 'coder-shot-'))
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

const chrome = spawn(
  CHROME,
  [
    '--headless=new',
    `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-gpu',
    '--hide-scrollbars',
    '--lang=zh-CN',
    'about:blank',
  ],
  { stdio: 'ignore' },
)

let target = null
for (let i = 0; i < 60 && !target; i++) {
  await sleep(250)
  try {
    const res = await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })
    if (res.ok) target = await res.json()
  } catch {
    // 浏览器还没起来：继续等
  }
}
if (!target?.webSocketDebuggerUrl) {
  chrome.kill()
  console.error('连不上浏览器调试端口')
  process.exit(1)
}

const ws = new WebSocket(target.webSocketDebuggerUrl)
await new Promise((resolve, reject) => {
  ws.onopen = resolve
  ws.onerror = reject
})

let seq = 0
const pending = new Map()
const errors = []
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data)
  if (msg.method === 'Runtime.exceptionThrown') {
    errors.push(msg.params.exceptionDetails?.exception?.description ?? 'exception')
  }
  if (msg.method === 'Runtime.consoleAPICalled' && msg.params.type === 'error') {
    errors.push(msg.params.args.map((a) => a.value ?? a.description ?? '').join(' '))
  }
  if (msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id)
    pending.delete(msg.id)
    if (msg.error) reject(new Error(JSON.stringify(msg.error)))
    else resolve(msg.result)
  }
}
const send = (method, params = {}) =>
  new Promise((resolve, reject) => {
    const id = ++seq
    pending.set(id, { resolve, reject })
    ws.send(JSON.stringify({ id, method, params }))
  })

await send('Page.enable')
await send('Runtime.enable')
await send('Emulation.setDeviceMetricsOverride', {
  width: Number(w),
  height: Number(h),
  deviceScaleFactor: 1,
  mobile: Number(w) < 500,
})
await send('Emulation.setLocaleOverride', { locale: 'zh-CN' })

await send('Page.navigate', { url })
await sleep(Number(waitMs))

if (execJs) {
  const r = await send('Runtime.evaluate', {
    expression: execJs,
    awaitPromise: true,
    returnByValue: true,
  })
  if (r.exceptionDetails) errors.push(r.exceptionDetails.exception?.description ?? 'exec failed')
  else if (r.result?.value !== undefined && r.result.value !== true) {
    // 把页内返回值打出来：填/点的结果比截图更早暴露问题（例如「列表里没有那一行」）。
    console.log(`execJs → ${JSON.stringify(r.result.value).slice(0, 800)}`)
  }
  await sleep(600)
}

const shot = await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false })
writeFileSync(out, Buffer.from(shot.data, 'base64'))

ws.close()
chrome.kill()
console.log(`saved ${out}${errors.length ? `\n页面错误：\n  ${errors.join('\n  ')}` : '\n页面无 JS 错误'}`)
