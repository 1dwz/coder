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
    // 拼全部参数（React 的「重复 key」警告把 componentStack 放在**第二个参数**，
    // 只取第一个的话定位不到是哪个列表）。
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
  // 徽标 = 本机**数据量**（模型库条数 / MCP server 数 / 插件数），会随用户配置变化，
  // 所以这里判的是「结构」而不是某个具体数字：三枚徽标都必须在、且是数字。
  // （旧版写死 `模型 8` 之后加一个模型就让整条真实界面验收变红——判据比数据还脆。）
  const badgeShape = ['模型', 'MCP 服务器', '工具插件']
    .map((label) => [label, badgeOf(nav2, label)])
  check('徽标：模型 / MCP / 插件三枚都在且为数字',
    badgeShape.every(([, b]) => /^\d+$/.test(String(b ?? ''))),
    badgeShape.map(([l, b]) => `${l}:${b}`).join(' '))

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
      // 两个开关的**初始勾选状态**：提示音默认开、桌面通知默认关。
      // 两者的默认值方向刻意相反（通知静默申请权限会被判打扰；提示音不需要授权，
      // 而「跑完能听见」正是它存在的理由）。2026-10-20 把这对开关抽进
      // useSoundNotify.js 时，写反方向是最容易的手滑，而页面上「看着都正常」。
      soundChecked: (() => {
        const rows = [...p.querySelectorAll('label, .row, .field')]
        const hit = rows.find((r) => r.innerText.includes('提示音'))
        const box = hit ? hit.querySelector('input[type=checkbox]') : null
        return box ? box.checked : null
      })(),
      notifyChecked: (() => {
        const rows = [...p.querySelectorAll('label, .row, .field')]
        const hit = rows.find((r) => r.innerText.includes('桌面通知'))
        const box = hit ? hit.querySelector('input[type=checkbox]') : null
        return box ? box.checked : null
      })(),
    });
  })()`))
  check('通用分区：主题三档按钮', g.themeBtns === 3, `themeBtns=${g.themeBtns}`)
  // 三个复选框：桌面通知 + 提示音 + 局域网卡片自带的那个（settingsCards::LanCard）
  check('通用分区：三个开关（通知/提示音/局域网）', g.checks === 3, `checks=${g.checks}`)
  // 默认值方向必须是「提示音开、通知关」——写反了页面看着一样正常，只有这条能拦住。
  check('通用分区：提示音默认开启', g.soundChecked === true, `soundChecked=${g.soundChecked}`)
  check('通用分区：桌面通知默认关闭', g.notifyChecked === false, `notifyChecked=${g.notifyChecked}`)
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
  // 该分区 2026-10-15 抽成 settingsGoal.jsx：数字输入必须都在，且文案逐字不变。
  // 数量判据用「≥5」而不是「==4」：`goal_retry_attempts`（2026-10-19 新增轮级失败重试）
  // 是第五个输入框，把数量写死会随每次新增设置项误报。
  check('提问与目标：数字输入至少五个（含轮级重试次数）',
    goalPanel.numberInputs >= 5, `numberInputs=${goalPanel.numberInputs}`)
  for (const s of ['普通对话：提问超时（秒）', '长期目标：轮数上限', '长期目标：提问超时（秒）',
    '长期目标：token 预算', '长期目标：轮级失败重试次数', '子代理：全进程并发上限']) {
    check(`提问与目标文案「${s}」`, goalPanel.text.includes(s))
  }
  // 子代理并发上限必须是**用户可见可达**的输入框，且默认值等于后端默认值。
  // 为什么单独钉：这一项此前只有后端 + 端点，界面上没有入口 —— 用户无法修改
  // 一个会决定全进程并发的值。静态断言只能证明代码里写了，这条证明**真的渲染出来**。
  const concurrency = JSON.parse(await evaluate(`(() => {
    const p = document.querySelector('.settings-panel');
    if (!p) return JSON.stringify({ found: false });
    const nums = [...p.querySelectorAll('input[type=number]')];
    // 取值落在 1..=64 且默认是 8 的那个就是它（与后端 GLOBAL_CONCURRENCY 同源）
    const el = nums.find((n) => n.value === '8' && n.min === '1' && n.max === '64');
    return JSON.stringify({
      found: !!el,
      value: el ? el.value : null,
      min: el ? el.min : null,
      max: el ? el.max : null,
    });
  })()`))
  check('子代理并发上限：输入框在场且默认 8 / 范围 1–64（与后端同源）',
    concurrency.found, JSON.stringify(concurrency))
  // 「无 markdown 记号」的**渲染侧**证据：用户看到的正文里不得有字面 ** 或反引号
  check('提问与目标：渲染文本无字面 markdown 记号',
    !goalPanel.text.includes('**') && !goalPanel.text.includes('`'),
    goalPanel.text.slice(0, 80))

  await openTab('模式')
  check('模式分区列出 自定义 + 内置', (await panelText()).includes('自定义') && (await panelText()).includes('内置'))

  // 存储分区：`/api/health` 的容量读数。2026-10-20 补了「子代理并发」一行
  // （占用 / 排队 / 上限），此前这一行在界面上不存在 —— 后端有读数、用户看不到。
  //
  // 为什么必须在这里验：`storageStats.test.mjs` 只证明「投影函数算得对」，
  // 证不了「StorageCard 真的渲染了这一行」。两者缺一都会让这一行静默消失
  // （删掉某一行不报错，只是用户再也看不见那个读数）。
  await openTab('存储')
  const storage = JSON.parse(await evaluate(`(() => {
    const p = document.querySelector('.settings-panel');
    if (!p) return JSON.stringify({ found: false });
    const text = (p.innerText || '').replace(/\\\\s+/g, ' ').trim();
    // 该行标签形如「子代理并发（占用 / 排队 / 上限）」，用前半段定位。
    // 值有两种形态：三读数「n / n / n」（新后端）或单个「—」（旧后端缺该段）。
    const at = text.indexOf('子代理并发');
    const has = at >= 0;
    let value = null;
    if (has) {
      const m = /子代理并发[^\\d—]*([\\d—]+(?: \\/ [\\d—]+){0,2})/.exec(text.slice(at, at + 120));
      value = m ? m[1] : null;
    }
    return JSON.stringify({ found: has, value, text: text.slice(0, 120) });
  })()`))
  check('存储分区：子代理并发读数行在场', storage.found, JSON.stringify(storage))
  // 值形态有两种都算**正确**：
  //  ① 后端已含 `subagents` 段 → 「n / n / n」三读数；
  //  ② 后端是旧版本（部署中的二进制还没这一项）→ 整行一个「—」。
  // ② 不是缺陷，而是「读不到 ≠ 0」这条纪律的正确表现 —— 断言必须同时接受它，
  // 否则本用例会变成「必须先部署新后端才能绿」，那等于把门禁绑在部署时机上。
  // 唯一**不允许**的是把「读不到」渲染成 0（伪装成健康值）。
  const parts = (storage.value || '').split('/').map((s) => s.trim())
  const isUnknown = storage.value === '—'
  const isTriple = parts.length === 3 && parts.every((p) => /^\d+$/.test(p))
  check('存储分区：子代理并发是「—」或三读数，不得伪装成 0',
    (isUnknown || isTriple) && storage.value !== '0 / 0 / 0',
    `value=${storage.value}（旧后端应为单个 —；新后端为 n / n / n；全 0 = 把读不到当健康）`)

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
  // 形态是**单页滚动表单**（2026-10-24）：没有列表行，定义清单是顶部那个下拉的 option。
  const agentOpts = await evaluate(`(() => {
    const sel = document.querySelector('.modes-topbar-select');
    if (!sel) return 'no-select';
    return [...sel.options].map((o) => o.value + '|' + o.textContent).join('\\n');
  })()`)
  check('子代理分区：顶部定义下拉里有 android-frida-expert',
    String(agentOpts).includes('android-frida-expert'), String(agentOpts).replace(/\n/g, ' / ').slice(0, 160))
  check('子代理分区：下拉同时列出内置两类与项目级 reviewer',
    ['general', 'explore', 'reviewer'].every((n) => String(agentOpts).includes(n)),
    String(agentOpts).replace(/\n/g, ' / ').slice(0, 200))

  // 本轮修复的行为（真实交互，不只是读 DOM）：
  // 「保存子代理后必须作废指令预览」——否则面板里仍是**改前那份** system 全文，
  // 而它旁边就写着「保存成功」。
  //
  // ⚠️ 用**自建临时类型**验证，不动用户的真实定义文件（那会在中断时留下痕迹）：
  // 新建一个空类型 → 刷新指令预览（拿到 system）→ 改正文 → 保存 → 断言预览已作废。
  // 最后把临时类型删掉。
  // 反向对照：去掉 App.jsx 里 saveAgentDef 的 setPromptPreview(null) → 本条必须红。
  const TMP_AGENT = 'zz-domcheck-tmp-agent'
  /// 清单是异步拉的（`settingsTab` 变化触发 `loadAgents`），必须轮询等下拉出现该项。
  const waitAgentRow = async (name, timeoutMs = 9000) => {
    const t0 = Date.now()
    while (Date.now() - t0 < timeoutMs) {
      const ok = await evaluate(`(() => {
        const sel = document.querySelector('.modes-topbar-select');
        return !!sel && [...sel.options].some((o) => o.value.endsWith('\\u0000' + ${JSON.stringify(name)}));
      })()`)
      if (ok) return 'ok'
      await sleep(400)
    }
    return 'timeout'
  }
  /// 选中某个定义：改下拉的 value 并派发 change（React 受控组件要这样触发）。
  ///
  /// 必须在 `select` 上走原生 value setter + `change` 事件：直接赋值不会触发 React 的
  /// onChange（与 textarea 那条同样的理由）。
  const pickAgentRow = async (name) => await evaluate(`(() => {
    const sel = document.querySelector('.modes-topbar-select');
    if (!sel) return 'no-select';
    const opt = [...sel.options].find((o) => o.value.endsWith('\\u0000' + ${JSON.stringify(name)}));
    if (!opt) return 'no-option';
    const setter = Object.getOwnPropertyDescriptor(window.HTMLSelectElement.prototype, 'value').set;
    setter.call(sel, opt.value);
    sel.dispatchEvent(new Event('change', { bubbles: true }));
    return 'ok';
  })()`)
  {
    const tmpName = TMP_AGENT
    const delTmp = async () => await evaluate(`(async () => {
      try { const r = await fetch('/api/agents/' + ${JSON.stringify(tmpName)} + '?scope=global', { method: 'DELETE' }); return r.status; }
      catch (e) { return 'err:' + e.message; }
    })()`, true)
    await delTmp()   // 先清一次，避免上轮残留干扰
    await sleep(400)
    // 直接经端点建一个最小定义（界面新建表单的字段多，本断言的目标是「保存后作废预览」）
    const created = await evaluate(`(async () => {
      const r = await fetch('/api/agents/' + ${JSON.stringify(tmpName)}, {
        method: 'PUT', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ scope: 'global', description: 'dom-check 临时类型', instructions: '你是 dom-check 的临时子代理。' }),
      });
      return r.ok ? 'ok' : ('fail:' + r.status);
    })()`, true)
    check('子代理：能建一个临时类型（用于验证保存后作废预览）', created === 'ok', created)
    // 重新进分区，让清单带上新类型
    await openTab('模型')
    await openTab('子代理')
    const rowReady = await waitAgentRow(tmpName)
    check('子代理：临时类型已出现在清单里', rowReady === 'ok', rowReady)
    const picked = await pickAgentRow(tmpName)
    await sleep(1900)
    check('子代理：能选中该临时类型并渲染出角色定义输入框',
      picked === 'ok' && await evaluate('!!document.querySelector("textarea.modes-prompt")'),
      `${picked} textarea=${await evaluate('!!document.querySelector("textarea.modes-prompt")')}`)
    // 展开预面板 → 点刷新，让 App 真的持有一份 promptPreview。
    //
    // ⚠️ **必须先打开一个会话**：`/api/prompt/preview` 需要 `cwd`，而前端传的是
    // `currentCwdRef`（＝当前会话的 cwd）。无会话时请求 400 → 面板本来就空 →
    // 「保存后已作废」会恒真（假绿）。因此先记录环境前提，前提不成立就**明确报红**，
    // 不许悄悄退化成恒真断言。
    const sessionOpened = await evaluate(`(async () => {
      // ⚙ 设置页是**全屏覆盖层**：它开着时侧栏不可点（click() 会派发但不会真的打开会话）。
      // 因此先点「返回应用」关掉它，再点会话行。
      const back = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('返回应用'));
      if (back) back.click();
      await new Promise((r) => setTimeout(r, 900));
      if (document.querySelector('.settings-page')) return 'still-settings';
      // 会话行根类名是 .session（sidebar.jsx::SessionRow）。
      const row = [...document.querySelectorAll('.session-list .session')].find((e) => !/ws-gone/.test(e.className));
      if (!row) return 'no-session-row';
      row.click();
      await new Promise((r) => setTimeout(r, 2600));
      // 会话真的打开了才返回 ok（可观测：侧栏出现 active 行 + 聊天区有了输入框）
      const active = !!document.querySelector('.session.active');
      const composer = !!document.querySelector('textarea');
      return active && composer ? 'opened' : ('not-open:' + active + '/' + composer);
    })()`, true)
    check('子代理：能打开一个会话（预览需要 cwd）', sessionOpened === 'opened', sessionOpened)
    // 打开会话会关掉设置页，重新进去
    await evaluate(`(() => {
      const b = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('设置'));
      if (b) b.click(); return !!b;
    })()`)
    await sleep(1600)
    // 打开会话会把界面切回聊天页；重进设置页 → 子代理。
    // ⚠️ 这里必须**确认已经回到设置页**再切分区，否则 openTab 点不到导航项（静默 no-row）。
    const backToSettings = async () => {
      if (await evaluate('!!document.querySelector(".settings-nav-item")')) return 'already'
      await evaluate(`(() => {
        const b = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('设置'));
        if (b) b.click(); return !!b;
      })()`)
      await sleep(1600)
      return await evaluate('!!document.querySelector(".settings-nav-item")') ? 'opened' : 'failed'
    }
    const s1 = await backToSettings()
    await openTab('子代理')
    const rowReady2 = await waitAgentRow(TMP_AGENT)
    const picked2 = rowReady2 === 'ok' ? await pickAgentRow(TMP_AGENT) : 'no-row'
    await sleep(1900)
    check('子代理：打开会话后仍能进编辑页（预览才可能读到数据）', picked2 === 'ok', `${picked2} settings=${s1}`)
    await evaluate(`(() => { const t = document.querySelector('.modes-prompt-preview .modes-effective-toggle'); if (t) t.click(); return !!t })()`)
    await sleep(600)
    const clicked = await evaluate(`(() => {
      const b = [...document.querySelectorAll('.modes-prompt-preview button')].find((x) => (x.innerText || '').includes('刷新'));
      if (!b) return 'no-btn';
      b.click(); return 'ok';
    })()`)
    await sleep(2500)
    // 环境前提：必须真的读到了 system（否则下面那条断言无意义）
    const before = JSON.parse(await evaluate(`(() => JSON.stringify({
      preLen: (() => { const p = document.querySelector('.modes-prompt-preview .modes-prompt-preview-body'); return p ? p.textContent.length : 0 })(),
      text: (document.querySelector('.modes-prompt-preview') || {}).innerText || '',
    }))()`))
    check('子代理：指令预览读到了 system（后续断言的环境前提）', before.preLen > 0,
      `preLen=${before.preLen} clicked=${clicked}`)

    // 改正文（加一行）→ 点保存
    const typed = await evaluate(`(() => {
      const ta = document.querySelector('textarea.modes-prompt');
      if (!ta) return 'no-textarea';
      const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
      setter.call(ta, ta.value + '\\n\\n补充一行。');
      ta.dispatchEvent(new Event('input', { bubbles: true }));
      return 'ok';
    })()`)
    await sleep(500)
    const saved = await evaluate(`(() => {
      const bar = document.querySelector('.modes-actions');
      const b = bar && [...bar.querySelectorAll('button')].find((x) => (x.innerText || '').trim() === '保存');
      if (!b) return 'no-btn';
      if (b.disabled) return 'disabled';
      b.click(); return 'ok';
    })()`)
    await sleep(3000)
    const after = await evaluate(`(() => JSON.stringify({
      preLen: (() => { const p = document.querySelector('.modes-prompt-preview .modes-prompt-preview-body'); return p ? p.textContent.length : 0 })(),
      text: (document.querySelector('.modes-prompt-preview') || {}).innerText || '',
    }))()`)
    const parsed = JSON.parse(after)
    check('子代理：保存后指令预览已作废（不留改前那份 system）',
      parsed.preLen === 0 || /尚未读取|点「刷新」/.test(parsed.text),
      JSON.stringify({ typed, saved, clicked, before: before.preLen, after: parsed.preLen, text: parsed.text.replace(/\s+/g, ' ').slice(0, 80) }))
    const del = await delTmp()
    check('子代理：临时类型已清理', del === 200 || del === 404, `delete=${del}`)
  }

  // ── 聊天主界面：消息序列在 F5 前后必须一致 ─────────────────────────────
  //
  // 这是 7x24 规则里的硬要求（「流式期渲染顺序必须与 F5 后的 DB 重建一致，权威基准是 DB」），
  // 但在本轮之前**只有静态单测守着算法**，从未在真实会话上量过。
  // 判据：把 `.messages-inner` 的直接子项按顺序读成「(类型 | 前 40 字)」序列，
  // F5 后重读一遍，两者必须逐项相同。
  //
  // 为什么用「类型 + 首段文字」而不是只读 id：前者能同时抓住「顺序错」与
  // 「同一位置换成了别的内容」（只读 class 会漏掉后者）。
  //
  // ⚠️ **正在跑的任务会让序列合法地变化**：工具行带着「运行中 · 6s」这类**计时文案**，
  // 两次读取相隔几秒时它必然不同（实测线上同一位置 `运行中 · 6s` vs `运行中 · 8s`）。
  // 那是真读数在变，不是顺序错——不归一化就会在会话忙时**假红**（本轮实测碰到过）。
  // 判据只关心「顺序 + 每项是什么」，所以把计时/耗时片段归一；其余文字照比，
  // 仍能抓到「同一位置换成了别的内容」。
  const STABLE = (s) => String(s)
    .replace(/运行中\s*·\s*\d+s/g, '运行中 · Ns')
    .replace(/·\s*\d+(?:\.\d+)?s\b/g, '· Ns')
    .replace(/\b\d+ms\b/g, 'Nms')
  const readSeq = async () => await evaluate(`(() => {
    const inner = document.querySelector('.messages-inner');
    if (!inner) return JSON.stringify({ n: 0, seq: [], why: 'no-inner' });
    const out = [];
    for (const e of inner.children) {
      const c = (e.className || '').toString();
      const kind = /msg-user/.test(c) ? 'user'
        : /msg-assistant/.test(c) ? 'assistant'
        : /tool/.test(c) ? 'tool'
        : /summary-card/.test(c) ? 'summary'
        : /conclusion-card/.test(c) ? 'conclusion'
        : 'other:' + (c.split(' ')[0] || e.tagName);
      out.push(kind + '|' + (e.innerText || '').replace(/\\s+/g, ' ').trim().slice(0, 40));
    }
    return JSON.stringify({ n: out.length, seq: out });
  })()`)
  /// 读一次并归一化易变片段（计时/耗时）——见上面那段说明。
  const readStableSeq = async () => {
    const r = JSON.parse(await readSeq())
    return { n: r.n, seq: (r.seq || []).map(STABLE) }
  }
  {
    // 设置页是全屏覆盖层：先退出去才能点会话行。
    await evaluate(`(() => {
      const back = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('返回应用'));
      if (back) back.click(); return !!back;
    })()`)
    await sleep(1200)
    const opened = await evaluate(`(async () => {
      const rows = [...document.querySelectorAll('.session-list .session')].filter((e) => !/ws-gone/.test(e.className));
      if (!rows.length) return 'no-sessions';
      rows[0].click();
      await new Promise((r) => setTimeout(r, 5500));
      return document.querySelector('.messages-inner') ? 'ok' : 'no-inner';
    })()`, true)
    check('聊天：能打开一个会话并渲染消息区', opened === 'ok', opened)
    await sleep(1500)
    const before = await readStableSeq()
    check('聊天：消息区有内容（不是空壳）', before.n > 0, `n=${before.n}`)
    // F5（localStorage 记着当前会话，会自动回来并走 DB 重建）
    await client.send('Page.navigate', { url: BASE }, sessionId)
    await sleep(9000)
    const afterR = await readStableSeq()
    const same = JSON.stringify(before.seq) === JSON.stringify(afterR.seq)
    let diff = ''
    if (!same) {
      const n = Math.max(before.seq.length, afterR.seq.length)
      for (let i = 0, shown = 0; i < n && shown < 3; i++) {
        if (before.seq[i] !== afterR.seq[i]) {
          diff += ` #${i}: 「${before.seq[i] || '<无>'}」vs「${afterR.seq[i] || '<无>'}」`
          shown++
        }
      }
    }
    check('聊天：消息序列 F5 前后逐项一致（权威基准＝DB）', same,
      same ? `${before.n} 项` : `前=${before.n} 后=${afterR.n}${diff}`)
  }

  // ── @ 文件补全：一次拉取失败不得把缓存毒化成「这个会话没有文件」───────────
  //
  // 2026-10-20 修的缺陷（读数见 `src/mention.test.mjs` 那条静态守卫的注释）：
  // `ensureFiles` 的失败分支曾写 `allFilesRef.current = []`，而守卫是
  // `if (allFilesRef.current || …) return` —— 空数组是真值 ⇒ 一次瞬时失败被永久当成
  // 「已知结果：没有文件」。实测注入 1 次失败后 **`/api/files` 请求次数停在 1**、
  // 候选恒为 0，只能切会话或 F5 才能恢复。
  //
  // 这里守的是「会重试」这个行为本身：拦掉第一次 `/api/files`（用真实网络错误形状），
  // 然后再打一个字符 —— 必须重新请求并列出候选。
  // 注入用 `Page.addScriptToEvaluateOnNewDocument`（在页面脚本之前改写 fetch），
  // 用完立刻 remove：否则后面每次导航都会再失败一次。
  {
    const readMention = async () => JSON.parse(await evaluate(`(() => {
      const pop = document.querySelector('.mention-pop');
      const items = pop ? [...pop.querySelectorAll('.mention-item')] : [];
      return JSON.stringify({ n: items.length, head: items.slice(0, 2).map((e) => (e.innerText || '').trim()) });
    })()`))
    const typeInComposer = async (text) => {
      await evaluate(`(() => { const t = document.querySelector('textarea'); if (t) t.focus(); return !!t })()`)
      await client.send('Input.insertText', { text }, sessionId)
      await sleep(1600)
    }
    // 起点：不带注入，量一次「这个会话到底有多少候选」——后面全靠这个数判定
    await client.send('Page.navigate', { url: BASE }, sessionId)
    await sleep(8000) // 等 localStorage 记着的会话自动恢复
    await typeInComposer('@')
    const control = await readMention()
    check('@ 补全：该会话能列出文件候选（后续两条判定以它为基准）', control.n > 0,
      `n=${control.n} ${JSON.stringify(control.head)}`)

    const injected = await client.send('Page.addScriptToEvaluateOnNewDocument', {
      source: `
        window.__FILES_FAIL__ = 1;
        window.__FILES_CALLS__ = 0;
        (() => {
          const orig = window.fetch;
          window.fetch = function (input) {
            const url = typeof input === 'string' ? input : (input && input.url) || '';
            if (url.indexOf('/api/files') >= 0) {
              window.__FILES_CALLS__ += 1;
              if (window.__FILES_FAIL__ > 0) {
                window.__FILES_FAIL__ -= 1;
                return Promise.reject(new TypeError('Failed to fetch (dom-check injected)'));
              }
            }
            return orig.apply(this, arguments);
          };
        })();
      `,
    }, sessionId)
    try {
      await client.send('Page.navigate', { url: BASE }, sessionId)
      await sleep(8000)
      await typeInComposer('@')      // 这一发被拦掉
      const failed = await readMention()
      const callsAfterFail = await evaluate('window.__FILES_CALLS__ || 0')
      await typeInComposer('s')      // 网络已恢复：必须重试并出候选
      const retried = await readMention()
      const callsAfterRetry = await evaluate('window.__FILES_CALLS__ || 0')
      // 判据不写死请求次数（dev 下 effect 的调用次数会随渲染次数浮动），只判关系：
      // 重试后「比失败时多发生了请求」+ 候选真的出来了。旧缺陷下这两条同时不成立
      // （请求次数不再增长、候选恒为 0）。
      check('@ 补全：首拉失败后不再请求（旧缺陷形态）已不复现', failed.n === 0 && callsAfterFail >= 1,
        `失败后候选=${failed.n} 请求次数=${callsAfterFail}`)
      check('@ 补全：拉取失败一次后仍能重试出候选（缓存不得被失败毒化）',
        retried.n > 0 && callsAfterRetry > callsAfterFail,
        `重试后候选=${retried.n} 请求次数=${callsAfterFail}→${callsAfterRetry} ${JSON.stringify(retried.head)}`)
    } finally {
      await client.send('Page.removeScriptToEvaluateOnNewDocument', { identifier: injected.identifier }, sessionId)
      // 收掉输入框里残留的 `@s`，免得干扰后续读数
      await evaluate(`(() => {
        const t = document.querySelector('textarea');
        if (t) { t.focus(); t.setSelectionRange(0, t.value.length); }
        return !!t;
      })()`)
      await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }, sessionId)
      await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }, sessionId)
      await sleep(400)
    }
  }

  // ── 打开会话后必须发出 `?cwd=` 的命令清单请求（项目级那一层只由 cwd 决定）──────────
  //
  // 2026-10-20 修的缺陷：`refreshCommands()` 只被 `ensureBaseData()` 调用，而它在启动 effect 里
  // **同步**执行 —— 此刻还没有当前会话（cwd 为 null）→ 请求恒为 `/api/commands`（不带 cwd），
  // 此后打开/切换会话都不再拉。实测抓到的请求：启动后 `["/api/skills","/api/commands"]`；
  // 打开会话后多出 `/api/modes?cwd=…`，唯独命令清单没带 cwd。
  // 后果：工作区自己的 `.coder/commands/*.md` 永不进 `/` 候选。
  // 取证（同一后端直打 HTTP）：无 cwd → 11 条；`?cwd=<有项目级命令的工作区>` → 12 条。
  //
  // 判据只看「请求里有没有带 cwd」这一条契约事实，不去构造一个带项目级命令的工作区
  // （那要写用户的目录）。静态那半守卫在 `src/mention.test.mjs`。
  {
    const rec = await client.send('Page.addScriptToEvaluateOnNewDocument', {
      source: `
        window.__CMDREQ__ = [];
        (() => {
          const orig = window.fetch;
          window.fetch = function (input) {
            const url = typeof input === 'string' ? input : (input && input.url) || '';
            if (url.indexOf('/api/commands') >= 0) window.__CMDREQ__.push(url);
            return orig.apply(this, arguments);
          };
        })();
      `,
    }, sessionId)
    try {
      await client.send('Page.navigate', { url: BASE }, sessionId)
      await sleep(8000)
      await evaluate(`(async () => {
        const rows = [...document.querySelectorAll('.session-list .session')].filter((e) => !/ws-gone/.test(e.className));
        if (rows.length) { rows[0].click(); await new Promise((r) => setTimeout(r, 6000)); }
        return document.querySelector('textarea') ? 'ok' : 'no-composer';
      })()`)
      await sleep(1200)
      const reqs = await evaluate('window.__CMDREQ__ || []')
      const withCwd = reqs.filter((u) => /[?&]cwd=/.test(u))
      check('打开会话后发出了带 cwd 的命令清单请求（否则项目级命令永不加载）',
        withCwd.length > 0,
        `共 ${reqs.length} 次：${reqs.join(' | ').slice(0, 220)}`)
    } finally {
      await client.send('Page.removeScriptToEvaluateOnNewDocument', { identifier: rec.identifier }, sessionId)
    }
  }

  // ── 「/ 命令」按钮必须真的弹出候选；行首路径不得误弹（误弹 + Enter 会毁掉输入）──────
  //
  // 2026-10-20 修的缺陷（三条症状同一个根因，旧判据 `^\/…` 是**整串**开头）：
  //   ① 正文已有内容时点「/ 命令」→ `修复bug/` → 候选框根本不弹（点了没反应）；
  //   ② 先换行再打 `/go` → 也不弹；
  //   ③ 行首写路径 `/api/health` → **误弹菜单**，而 Enter 是「选中候选」的键 →
  //      实测 textarea 被替换成 `/apatch-module-dev `（整段路径丢了）。
  // 静态那半守卫在 `src/mention.test.mjs`；这里量真实点击/真实键盘。
  // ⚠ 本块**不得按 Enter**：修好后 Enter 是「发送」，会真的发起一条任务（浪费 token 且污染会话）。
  {
    const readPop = async () => JSON.parse(await evaluate(`(() => {
      const t = document.querySelector('textarea');
      const pop = document.querySelector('.mention-pop');
      return JSON.stringify({
        ta: t ? t.value : null,
        pop: !!pop,
        n: pop ? pop.querySelectorAll('.mention-item').length : 0,
      });
    })()`))
    const resetInput = async () => {
      await evaluate(`(() => { const x = document.querySelector('.gic-exit'); if (x) x.click(); return !!x })()`)
      await sleep(400)
      await evaluate(`(() => { const t = document.querySelector('textarea'); if (t) { t.focus(); t.setSelectionRange(0, t.value.length); } return !!t })()`)
      await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }, sessionId)
      await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }, sessionId)
      await sleep(350)
    }
    const setText = async (text) => {
      await evaluate(`(() => { const t = document.querySelector('textarea'); if (t) { t.focus(); t.setSelectionRange(0, 0); } return !!t })()`)
      await sleep(150)
      if (text) await client.send('Input.insertText', { text }, sessionId)
      await sleep(350)
    }
    const clickHint = async (label) => {
      const ok = await evaluate(`(() => {
        const el = [...document.querySelectorAll('.hint-key')].find((x) => (x.textContent || '').includes(${JSON.stringify(label)}));
        if (el) el.click();
        return !!el;
      })()`)
      await sleep(1200)
      return ok
    }

    await resetInput()
    await setText('')
    const hintsOk = await clickHint('/ 命令')
    const ctl = await readPop()
    check('@ 补全弹层的姊妹检查：空输入框点「/ 命令」弹出候选',
      hintsOk && ctl.pop && ctl.n > 0, JSON.stringify(ctl))

    await resetInput()
    await setText('修复bug')
    await clickHint('/ 命令')
    const withText = await readPop()
    check('「/ 命令」在**正文已有内容**时也弹出候选（触发符必须先补换行落到行首）',
      withText.pop && withText.n > 0 && /\n\/$/.test(withText.ta || ''),
      JSON.stringify(withText))

    // 行首路径：必须不弹（否则 Enter 会把整段文字替换成一条技能名）
    await resetInput()
    await setText('/api/health')
    const path = await readPop()
    check('行首写路径 `/api/health` 不得误弹命令菜单（误弹 + Enter = 丢输入）',
      !path.pop && path.n === 0, JSON.stringify(path))

    await resetInput()
    await setText('第一行\n/go')
    const line2 = await readPop()
    check('第二行行首的 `/go` 也能弹出候选（判据是当前行行首，不是整串开头）',
      line2.pop && line2.n > 0, JSON.stringify(line2))

    await resetInput()
    await setText('修复bug')
    await clickHint('@ 引用文件')
    const atText = await readPop()
    check('对照：「@ 引用文件」在正文已有内容时仍弹出候选（分隔符各自独立，未退化）',
      atText.pop && atText.n > 0, JSON.stringify(atText))

    await resetInput()
  }

  // ── 从候选里选 `/goal`：触发段必须被就地删掉（否则它成了目标正文的一部分）──────
  //
  // 2026-10-20 修的缺陷：`applyMention` 的内置命令分支依赖 `stripGoalTrigger` 删触发词，
  // 而那只认**字符串开头**的字面 `/goal`。用户选候选时输入框里通常只有 `/` 或 `/go`
  // （没打全）→ 前缀留在框里，与随后写的目标描述拼成 `/把登录修好`，成为目标正文。
  // 静态那半守卫在 `src/goalCard.test.mjs`；这里量的是**真实键盘 + 真实点击**的结果。
  {
    const readComposer = async () => JSON.parse(await evaluate(`(() => {
      const t = document.querySelector('textarea');
      return JSON.stringify({
        ta: t ? t.value : null,
        pop: !!document.querySelector('.mention-pop'),
        goalMode: !!document.querySelector('.goal-input-chip'),
      });
    })()`))
    const exitGoal = async () => {
      await evaluate(`(() => { const x = document.querySelector('.gic-exit'); if (x) x.click(); return !!x })()`)
      await sleep(500)
    }
    const clearComposer = async () => {
      await evaluate(`(() => { const t = document.querySelector('textarea'); if (t) { t.focus(); t.setSelectionRange(0, t.value.length); } return !!t })()`)
      await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }, sessionId)
      await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Backspace', code: 'Backspace', windowsVirtualKeyCode: 8 }, sessionId)
      await sleep(300)
    }
    await exitGoal()          // 上一条宽度检查留下的状态：确保从非 Goal 模式起跑
    await clearComposer()

    // ① 打 `/`，点候选里的 `/goal`
    await evaluate(`(() => { const t = document.querySelector('textarea'); t.focus(); t.setSelectionRange(t.value.length, t.value.length); return true })()`)
    await client.send('Input.insertText', { text: '/' }, sessionId)
    await sleep(1500)
    const beforePick = await readComposer()
    const picked = await evaluate(`(() => {
      const el = [...document.querySelectorAll('.mention-item')].find((x) => (x.innerText || '').includes('/goal'));
      if (el) el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
      return !!el;
    })()`)
    await sleep(1200)
    const afterPick = await readComposer()
    check('Goal：候选里点 /goal 后触发段被就地删掉（不留 `/` 在目标正文里）',
      picked && beforePick.pop && afterPick.goalMode && afterPick.ta === '',
      JSON.stringify({ picked, before: beforePick, after: afterPick }))

    // ② 打 `/go` + Enter（同一个缺陷的另一条入口：键选而不是点选）
    await exitGoal()
    await clearComposer()
    await evaluate(`(() => { const t = document.querySelector('textarea'); t.focus(); t.setSelectionRange(t.value.length, t.value.length); return true })()`)
    await client.send('Input.insertText', { text: '/go' }, sessionId)
    await sleep(1500)
    const beforeEnter = await readComposer()
    await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 }, sessionId)
    await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 }, sessionId)
    await sleep(1200)
    const afterEnter = await readComposer()
    check('Goal：手打 /go 用 Enter 选中 /goal 后触发段同样被删掉',
      beforeEnter.pop && afterEnter.goalMode && afterEnter.ta === '',
      JSON.stringify({ before: beforeEnter, after: afterEnter }))

    await exitGoal()          // 复位：后面的检查不该在 Goal 模式下跑
    await clearComposer()
  }

  // ── 窄屏：设置页任何分区都不得横向溢出（真实的静默裁剪读数）─────────────
  //
  // 判据来自 `.coder/memory/前端视图拆分.md` 铁律 9：`.settings-panel` 是
  // `overflow-x: hidden`，子内容比它宽时会被**静默裁掉** —— 没有横向滚动条、
  // `document.scrollWidth` 也不超标，页面上看不出任何异常，被裁的那部分永远够不到。
  //
  // 2026-10-20 实测到的第一条就是它：390px 视口上 `.model-head` 需要 430px，
  // 被裁的正是「删除（1 处引用）」的右半截（`.model-head` 之后补了 `flex-wrap: wrap`）。
  // 静态那半守卫在 `src/narrowLayout.test.mjs`；这里量的是**渲染后**的真实宽度。
  {
    await client.send('Page.navigate', { url: BASE }, sessionId)
    await sleep(6000)
    await evaluate(`(() => {
      const b = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('设置'));
      if (b) b.click(); return !!b;
    })()`)
    await sleep(1800)
    const labels = (await navOf()).map((x) => x.label)
    /// 面板自身是否被撑破 + 越界最多的那个元素（失败时直接点名，省得再开一次浏览器）
    const readPanelOverflow = async () => JSON.parse(await evaluate(`(() => {
      const p = document.querySelector('.settings-panel');
      if (!p) return JSON.stringify({ why: 'no-panel' });
      const pr = p.getBoundingClientRect();
      let worst = null;
      for (const e of p.querySelectorAll('*')) {
        const r = e.getBoundingClientRect();
        if (r.width === 0 || r.height === 0) continue;
        const over = Math.round(r.right - pr.right);
        if (over > 1 && (!worst || over > worst.over)) {
          const cls = (e.getAttribute('class') || '').trim().split(/\\s+/).filter(Boolean).slice(0, 3).join('.');
          worst = { over, el: e.tagName.toLowerCase() + (cls ? '.' + cls : ''),
            txt: (e.innerText || '').replace(/\\s+/g, ' ').trim().slice(0, 40) };
        }
      }
      return JSON.stringify({ sw: p.scrollWidth, cw: p.clientWidth, worst });
    })()`))
    for (const w of [390, 901]) {
      await client.send('Emulation.setDeviceMetricsOverride', {
        width: w, height: 900, deviceScaleFactor: 1, mobile: false,
      }, sessionId)
      await sleep(900)
      const bad = []
      for (const label of labels) {
        await openTab(label)
        const r = await readPanelOverflow()
        if (r.why) { bad.push(`${label}:${r.why}`); continue }
        if (!(r.sw <= r.cw + 1)) {
          bad.push(`${label}(scroll=${r.sw} client=${r.cw}` +
            `${r.worst ? ` 越界=${r.worst.el} +${r.worst.over}px「${r.worst.txt}」` : ''})`)
        }
      }
      check(`${w}px：设置页 ${labels.length} 个分区都不横向溢出（内容不被静默裁掉）`,
        bad.length === 0, bad.length ? bad.join(' | ') : `${labels.length} 个分区 scrollWidth==clientWidth`)
    }
    await client.send('Emulation.clearDeviceMetricsOverride', {}, sessionId)
    await sleep(600)
  }

  // ── 侧栏搜索：输入关键字不得白屏 ───────────────────────────────────────────
  //
  // 2026-10-20 用户报「搜索会导致网页全黑，刷新才会恢复」。根因是**求值顺序**：
  // `visibleSessions` 的过滤回调里调 `wsDisplayName` → 读 `wsLabelOf` / `wsNameMap`，
  // 而那两个当时声明在搜索过滤**之后**。`filter` 的回调立即执行 → 输入第一个字符就抛
  // `ReferenceError: Cannot access 'wsLabelOf' before initialization` → React 卸掉整棵树
  // → `#root` 变空（页面全黑），且只能 F5 恢复。
  //
  // 为什么必须用真实浏览器：四道静态检查全放行（`check-tdz` 只看同一函数作用域、
  // 且把「引用在函数体内」当作延迟执行，而本例的问题在**调用点**早于声明点）。
  // 静态侧另有一条 `wsName.test.mjs` 守卫顺序；这里验的是「真的点下去页面还在」。
  //
  // ⚠ 只输入**单个字符**、不按 Enter：搜索框的 Enter 没有绑定，但保持这条纪律
  //   （与 @ 补全相同：Enter 在输入区是「发送」，会真发起任务）。
  {
    await client.send('Page.navigate', { url: BASE }, sessionId)
    await sleep(6000)
    const rootCount = () => evaluate("document.querySelectorAll('#root > *').length")
    const before = await rootCount()
    const opened = await evaluate(`(() => {
      const btn = [...document.querySelectorAll('.side-action')].find((b) => /搜索/.test(b.innerText || ''));
      if (!btn) return 'NO_BUTTON';
      btn.click();
      return 'OK';
    })()`)
    await sleep(500)
    const inputReady = await evaluate(`(() => {
      const el = document.querySelector('.side-search input');
      if (!el) return 'NO_INPUT';
      el.focus();
      return 'OK';
    })()`)
    // 用 insertText 走真实输入路径（受控组件的 onChange 才会触发）
    await client.send('Input.insertText', { text: 'e' }, sessionId)
    await sleep(1200)
    const after1 = await rootCount()
    await client.send('Input.insertText', { text: 'o' }, sessionId)
    await sleep(1200)
    const after2 = await rootCount()
    const value = await evaluate("(document.querySelector('.side-search input') || {}).value || ''")
    check('侧栏搜索：能展开搜索框并聚焦（后续判定的前提）',
      opened === 'OK' && inputReady === 'OK', `${opened}/${inputReady}`)
    check('侧栏搜索：输入关键字后页面不得白屏（#root 仍有内容）',
      before > 0 && after1 > 0 && after2 > 0,
      `before=${before} after1=${after1} after2=${after2}`)
    check('侧栏搜索：输入真的进了受控组件（值 = "eo"）',
      value === 'eo', `value=${JSON.stringify(value)}`)
    // 清空并收起，恢复侧栏干净状态给后面的块用
    await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
    await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
    await sleep(700)
    const closed = await evaluate("!document.querySelector('.side-search input')")
    check('侧栏搜索：Esc 收起搜索框（不必再点一次按钮）', closed === true)
  }

  // ── 模态框的 Esc 关闭（键盘这条路原先没有）────────────────────────────
  //
  // 2026-10-20 实测缺陷（部署版 7610，真实 CDP 键事件）：点侧栏「新的任务」打开对话框后
  // 焦点仍在 BODY，按 Esc 对话框照旧开着；换成点「取消」才关。同一页面的阳性对照是侧栏
  // 重命名（Esc = 取消改名），说明键事件确实送达并被页面处理——缺的只是这两个模态的键盘出口
  // （其余弹层：模式选择器 / 目标修改 / 队列编辑 / 搜索框都支持 Esc）。
  // 叠层语义：目录选择器叠在「新建任务」之上（取消选择会回到「新建任务」），一次 Esc 只关栈顶。
  // 静态那半守卫在 `src/modalEsc.test.mjs`；这里量的是真实键盘行为。
  {
    await client.send('Page.navigate', { url: BASE }, sessionId)
    await sleep(6000)
    const escKey = async () => {
      await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
      await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
      await sleep(700)
    }
    const modalState = async () => JSON.parse(await evaluate(`(() => JSON.stringify({
      all: document.querySelectorAll('.modal').length,
      picker: document.querySelectorAll('.modal.dir-picker').length,
    }))()`))
    const openNew = () => evaluate(`(() => {
      const b = document.querySelector('.side-actions .side-action');
      if (b) { b.click(); return true }
      return false;
    })()`)

    const opened = await openNew()
    await sleep(1200)
    const s1 = await modalState()
    check('新建任务：侧栏「新的任务」打开对话框', opened === true && s1.all === 1, JSON.stringify(s1))

    await escKey()
    const s2 = await modalState()
    check('新建任务：Esc 关掉对话框（不必只能点「取消」）', s2.all === 0, JSON.stringify(s2))

    await openNew()
    await sleep(1200)
    const picked = await evaluate(`(() => {
      const d = document.querySelector('.modal');
      if (!d) return false;
      const b = [...d.querySelectorAll('button')].find((x) => /打开已有工作区/.test(x.innerText || ''));
      if (b) { b.click(); return true }
      return false;
    })()`)
    await sleep(1800)
    const s3 = await modalState()
    check('选择工作区：能从新建任务叠上来（两层同时在场）',
      picked === true && s3.picker === 1 && s3.all === 2, JSON.stringify(s3))

    await escKey()
    const s4 = await modalState()
    check('选择工作区：Esc 只关栈顶那一层（回到新建任务，不一按退到底）',
      s4.picker === 0 && s4.all === 1, JSON.stringify(s4))

    await escKey()
    const s5 = await modalState()
    check('再按一次 Esc：两层都退掉', s5.all === 0, JSON.stringify(s5))
  }

  // ── 设置页「任务监控」：两半数据各自失败时不得谎报读数 ────────────────────────
  //
  // 2026-10-20 修的缺陷：`TaskPanel.refresh()` 对 `/api/tasks` 的 `rejected` 分支**什么都不做**
  // （只有 `fulfilled` 分支），于是后台任务那半份静默失败 → 面板照旧写
  // 「共 0 · 运行中 0 / 当前没有后台任务」，而顶部连一条提示都没有。
  // 实测注入一次失败时后端其实有 6 个后台任务：用户点进「任务监控」找自己那个跑着的命令，
  // 得到的答案是「没有」——一个**由请求失败编造的事实**。
  // 任务历史那半份虽然 `setErr` 了，但统计行仍显示 0（同样是「读不到」冒充「没有」），
  // 所以两半一起按「未知显示 —」处理，且失败时不得声称「没有」。
  //
  // 注入方式同上一条：`Page.addScriptToEvaluateOnNewDocument` 在页面脚本前改写 fetch，
  // 只让**第一次**匹配请求失败，用完立刻 remove（否则后面每次导航都会再失败一次）。
  {
    const panelSnapshot = async () => JSON.parse(await evaluate(`(() => {
      const secs = [...document.querySelectorAll('.tp-sec')];
      const sec = (i) => {
        const s = secs[i];
        if (!s) return null;
        return {
          head: ((s.querySelector('.tp-sec-head') || {}).innerText || '').replace(/\\s+/g, ' ').trim(),
          rows: s.querySelectorAll('.tp-row').length,
          alerts: [...s.querySelectorAll('.tp-alert')].map((a) => (a.innerText || '').trim()),
          empty: ((s.querySelector('.tp-empty') || {}).innerText || '').trim(),
        };
      };
      return JSON.stringify({
        bar: ((document.querySelector('.tp-bar .tp-stat') || {}).innerText || '').replace(/\\s+/g, ' ').trim(),
        pageAlerts: [...document.querySelectorAll('.tp-wrap > .tp-alert')].map((a) => (a.innerText || '').trim()),
        hist: sec(0),
        tasks: sec(1),
        injected: window.__TPFAILD__ || 0,
      });
    })()`))
    /// 打开设置 → 任务监控；`pattern`（如 `/api/tasks?`）给了就先只让第一条匹配请求失败
    const openTasksPanel = async (pattern) => {
      let handle = null
      if (pattern) {
        handle = await client.send('Page.addScriptToEvaluateOnNewDocument', {
          source: `
            window.__TPFAILD__ = 0;
            (() => {
              const orig = window.fetch;
              window.fetch = function (input) {
                const url = typeof input === 'string' ? input : (input && input.url) || '';
                if (url.indexOf(${JSON.stringify(pattern)}) === 0 && window.__TPFAILD__ < 1) {
                  window.__TPFAILD__ += 1;
                  return Promise.reject(new TypeError('Failed to fetch (dom-check injected)'));
                }
                return orig.apply(this, arguments);
              };
            })();
          `,
        }, sessionId)
      }
      try {
        await client.send('Page.navigate', { url: BASE }, sessionId)
        await sleep(6000)
        await evaluate(`(() => {
          const b = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('设置'));
          if (b) b.click(); return !!b;
        })()`)
        await sleep(1600)
        await openTab('任务监控')
        await sleep(1600)
        return await panelSnapshot()
      } finally {
        if (handle) {
          await client.send('Page.removeScriptToEvaluateOnNewDocument', { identifier: handle.identifier }, sessionId)
        }
      }
    }

    const t1 = await openTasksPanel('/api/tasks?')
    check('任务监控：/api/tasks 失败时后台任务那半份必须显式报错（旧实现静默吞掉）',
      t1.injected === 1 && (t1.tasks?.alerts?.length || 0) > 0,
      JSON.stringify({ injected: t1.injected, alerts: t1.tasks?.alerts }))
    check('任务监控：后台任务读不到时显示 —，不得显示 0（读不到 ≠ 没有）',
      /共 —/.test(t1.tasks?.head || '') && /运行中 —/.test(t1.tasks?.head || '')
      && !/共 0/.test(t1.tasks?.head || ''),
      `head=${t1.tasks?.head}`)
    check('任务监控：后台任务读不到时不得声称「当前没有后台任务」',
      !/当前没有后台任务/.test(t1.tasks?.empty || '') && /读取失败/.test(t1.tasks?.empty || ''),
      `empty=${t1.tasks?.empty}`)
    check('任务监控：一路失败不得拖垮另一路（任务历史仍显示真实行数）',
      (t1.hist?.rows || 0) > 0,
      `histRows=${t1.hist?.rows} bar=${t1.bar}`)

    const t2 = await openTasksPanel('/api/runs?')
    check('任务监控：/api/runs 失败时统计行显示 —，且空态声明「不代表没有任务」',
      /执行中 —/.test(t2.bar) && /排队 —/.test(t2.bar)
      && /这不代表没有任务/.test(t2.hist?.empty || '')
      && (t2.pageAlerts?.length || 0) > 0,
      JSON.stringify({ bar: t2.bar, empty: t2.hist?.empty, alerts: t2.pageAlerts }))

    // 自愈：失败那一次之后再点「刷新」，两半都必须回到真实读数（失败态不得粘住）
    await evaluate(`(() => {
      const b = [...document.querySelectorAll('.tp-bar button')].find((x) => /刷新/.test(x.innerText || ''));
      if (b) b.click(); return !!b;
    })()`)
    await sleep(2500)
    const t3 = await panelSnapshot()
    check('任务监控：一次失败后再刷新就恢复真实读数（不粘住失败态）',
      /执行中 \d/.test(t3.bar) && (t3.hist?.rows || 0) > 0 && (t3.pageAlerts?.length || 0) === 0,
      JSON.stringify({ bar: t3.bar, histRows: t3.hist?.rows, alerts: t3.pageAlerts }))
  }

  // ── 设置页「工具与能力」：清单读取失败不得渲染成「没有」 ─────────────────────
  //
  // 2026-10-20 修的缺陷（与「任务监控」同一类，只是换了一处）：`CatalogSection` 的技能 /
  // 内置工具 / 插件工具三节把「读不到」直接渲染成事实陈述。实测读数（拦住请求后）：
  //   · `/api/skills` 失败 → 徽标 `0` + 「技能目录下暂无可加载技能」，而该时刻后端返回 **10** 个；
  //   · `/api/tools` 失败 → 「内置工具」写「（无）」，而内置工具恒有 17 个（编译期内嵌）。
  // 同分区的「子代理类型」「项目规则」两节本来就有「读取失败」分支，所以这是漏改而非设计。
  //
  // 注入同上：`Page.addScriptToEvaluateOnNewDocument` 在页面脚本前改写 fetch，用完立刻 remove。
  {
    const readCatalogGroups = async () => JSON.parse(await evaluate(`(() => {
      const gs = [...document.querySelectorAll('.catalog-group')].map((g) => ({
        title: ((g.querySelector('.catalog-group-title') || {}).textContent || '').trim(),
        count: ((g.querySelector('.badge') || {}).textContent || '').trim(),
        hints: [...g.querySelectorAll('.hint')].map((h) => (h.innerText || '').replace(/\\s+/g, ' ').trim()),
        items: g.querySelectorAll('.catalog-item').length,
      }));
      return JSON.stringify({ groups: gs, injected: window.__CATFAILD__ || 0 });
    })()`))
    const openCatalog = async (pattern, limit) => {
      let handle = null
      if (pattern) {
        handle = await client.send('Page.addScriptToEvaluateOnNewDocument', {
          source: `
            window.__CATFAILD__ = 0;
            (() => {
              const LIMIT = ${limit};
              const PREFIX = ${JSON.stringify(pattern)};
              const orig = window.fetch;
              window.fetch = function (input) {
                const url = typeof input === 'string' ? input : (input && input.url) || '';
                if (url.indexOf(PREFIX) === 0 && window.__CATFAILD__ < LIMIT) {
                  window.__CATFAILD__ += 1;
                  return Promise.reject(new TypeError('Failed to fetch (dom-check injected)'));
                }
                return orig.apply(this, arguments);
              };
            })();
          `,
        }, sessionId)
      }
      try {
        await client.send('Page.navigate', { url: BASE }, sessionId)
        await sleep(6000)
        // 打开会话（子代理 / 项目规则两节需要 current），再进设置 → 工具与能力
        await evaluate(`(async () => {
          const r = document.querySelector('.ws-row');
          if (r) r.click();
          await new Promise((res) => setTimeout(res, 800));
          const rows = [...document.querySelectorAll('.session-list .session')].filter((e) => !/ws-gone/.test(e.className));
          if (rows.length) { rows[0].click(); await new Promise((res) => setTimeout(res, 5000)); }
          return 'ok';
        })()`)
        await sleep(1200)
        await evaluate(`(() => {
          const b = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('设置'));
          if (b) b.click(); return !!b;
        })()`)
        await sleep(1600)
        await openTab('工具与能力')
        await sleep(2200)
        // 展开全部小节（默认只展开第一节）
        for (let i = 0; i < 6; i++) {
          await evaluate(`(() => {
            const hs = [...document.querySelectorAll('.catalog-group-head')];
            const h = hs[${i}];
            if (h && h.getAttribute('aria-expanded') === 'false') h.click();
            return hs.length;
          })()`)
          await sleep(300)
        }
        return await readCatalogGroups()
      } finally {
        if (handle) {
          await client.send('Page.removeScriptToEvaluateOnNewDocument', { identifier: handle.identifier }, sessionId)
        }
      }
    }
    const group = (r, title) => (r.groups || []).find((g) => g.title === title) || {}

    const c0 = await openCatalog(null, 0)
    const g0 = group(c0, '技能')
    const b0 = group(c0, '内置工具')
    check('工具与能力：对照组两侧都有真实数量（后续判定的基准）',
      Number(g0.count) > 0 && Number(b0.count) > 0 && g0.items > 0,
      `技能=${g0.count} 内置工具=${b0.count}`)

    const s1 = await openCatalog('/api/skills', 99)
    const g1 = group(s1, '技能')
    check('工具与能力：/api/skills 一直失败时技能节显示 —，不得显示 0',
      s1.injected >= 1 && g1.count === '—',
      `injected=${s1.injected} count=${g1.count}`)
    check('工具与能力：技能读不到时不得声称「暂无可加载技能」',
      (g1.hints || []).some((h) => /技能清单读取失败/.test(h))
      && !(g1.hints || []).some((h) => /暂无可加载技能/.test(h)),
      JSON.stringify(g1.hints))

    const t1 = await openCatalog('/api/tools?', 99)
    const bt = group(t1, '内置工具')
    check('工具与能力：/api/tools 一直失败时内置工具显示 —，不得显示（无）',
      t1.injected >= 1 && bt.count === '—'
      && (bt.hints || []).some((h) => /工具清单读取失败/.test(h))
      && !(bt.hints || []).some((h) => h === '（无）'),
      `count=${bt.count} hints=${JSON.stringify(bt.hints)}`)

    const s2 = await openCatalog('/api/skills', 1)
    const g2 = group(s2, '技能')
    check('工具与能力：技能首拉失败一次后，打开分区就会重取并显示真实数量（不必 F5）',
      s2.injected === 1 && Number(g2.count) === Number(g0.count),
      `injected=${s2.injected} count=${g2.count}（对照 ${g0.count}）`)
  }


  // ── 设置页「MCP 服务器」「工具插件」：清单读取失败不得渲染成「未配置」 ────────
  //
  // 2026-10-20 修的缺陷（与「工具与能力」同一类）：`useMcpPlugins` 的两份清单
  // 初值是 `[]`、失败走 `.catch(() => {})`，于是分区把「读不到」写成**事实陈述**。
  // 实测读数（拦住 `/api/mcp/servers` 后）：分区写「未配置 MCP server
  // （%APPDATA%\coder\mcp.json）」、导航徽标变 `0`，而同一时刻后端返回 **6** 个 server
  // （对照组 6 张 `.mcp-card`、徽标 6）；失败还完全不可见（无提示、无控制台错误）。
  //
  // 三条判据：失败态必须出现「读取失败」、不得出现「未配置」、徽标不得给 `0`。
  // 外加一条自愈：首拉失败一次后，**进入该分区**就要重取成功（原先只在 `ensureBaseData` 拉一次，
  // 失败后整页只能靠 F5）。
  {
    const readMcpPanel = async (tabLabel) => JSON.parse(await evaluate(`(() => {
      const p = document.querySelector('.settings-panel');
      const nav = [...document.querySelectorAll('.settings-nav-item')].find((x) =>
        ((x.querySelector('.sni-label') || {}).textContent || '').trim() === ${JSON.stringify(tabLabel)});
      return JSON.stringify({
        cards: p ? p.querySelectorAll('.mcp-card').length : -1,
        hints: p ? [...p.querySelectorAll('.hint')].map((h) => (h.innerText || '').replace(/\\s+/g, ' ').trim()) : [],
        badge: nav ? ((nav.querySelector('.badge') || {}).textContent || null) : null,
        injected: window.__MCPFAILD__ || 0,
      });
    })()`))

    const openMcpTab = async (tabLabel, pattern, limit) => {
      let handle = null
      if (pattern) {
        handle = await client.send('Page.addScriptToEvaluateOnNewDocument', {
          source: `
            window.__MCPFAILD__ = 0;
            (() => {
              const LIMIT = ${limit};
              const PREFIX = ${JSON.stringify(pattern)};
              const orig = window.fetch;
              window.fetch = function (input) {
                const url = typeof input === 'string' ? input : (input && input.url) || '';
                if (url.indexOf(PREFIX) === 0 && window.__MCPFAILD__ < LIMIT) {
                  window.__MCPFAILD__ += 1;
                  return Promise.reject(new TypeError('Failed to fetch (dom-check injected)'));
                }
                return orig.apply(this, arguments);
              };
            })();
          `,
        }, sessionId)
      }
      try {
        await client.send('Page.navigate', { url: BASE }, sessionId)
        await sleep(6000)
        await evaluate(`(() => {
          const b = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').includes('设置'));
          if (b) b.click(); return !!b;
        })()`)
        await sleep(1600)
        await openTab(tabLabel)
        await sleep(2000)
        // 再点一次同一个分区：验证「重新进入即重试」这条自愈路径（第一次进入已在上面发生）
        await openTab('常规')
        await openTab(tabLabel)
        await sleep(2000)
        return await readMcpPanel(tabLabel)
      } finally {
        if (handle) {
          await client.send('Page.removeScriptToEvaluateOnNewDocument', { identifier: handle.identifier }, sessionId)
        }
      }
    }

    const m0 = await openMcpTab('MCP 服务器', null, 0)
    check('MCP 分区：对照组无读取失败提示、徽标为数字（后续判定的基准）',
      m0.cards >= 0 && /^\d+$/.test(String(m0.badge ?? ''))
      && !m0.hints.some((h) => /清单读取失败/.test(h)),
      `cards=${m0.cards} badge=${m0.badge}`)

    const m1 = await openMcpTab('MCP 服务器', '/api/mcp/servers', 99)
    check('MCP 分区：/api/mcp/servers 一直失败时必须说读取失败，不得说「未配置」',
      m1.injected >= 1
      && m1.hints.some((h) => /MCP 清单读取失败/.test(h))
      && !m1.hints.some((h) => /未配置 MCP server/.test(h)),
      `injected=${m1.injected} hints=${JSON.stringify(m1.hints)}`)
    check('MCP 分区：清单读取失败时导航徽标为 —，不得给 0（0 = 一个都没配）',
      m1.badge === '—',
      `badge=${JSON.stringify(m1.badge)}`)

    const m2 = await openMcpTab('MCP 服务器', '/api/mcp/servers', 1)
    check('MCP 分区：首拉失败一次后，重新进入分区即重取成功（不必 F5）',
      m2.injected === 1 && !m2.hints.some((h) => /MCP 清单读取失败/.test(h))
      && /^\d+$/.test(String(m2.badge ?? '')),
      `injected=${m2.injected} badge=${m2.badge} hints=${JSON.stringify(m2.hints.slice(0, 3))}`)

    const p1 = await openMcpTab('工具插件', '/api/plugins/servers', 99)
    check('插件分区：/api/plugins/servers 一直失败时必须说读取失败，不得说「未配置」',
      p1.injected >= 1
      && p1.hints.some((h) => /插件清单读取失败/.test(h))
      && !p1.hints.some((h) => /未配置插件/.test(h)),
      `injected=${p1.injected} hints=${JSON.stringify(p1.hints)}`)
    check('插件分区：清单读取失败时导航徽标为 —，不得给 0',
      p1.badge === '—',
      `badge=${JSON.stringify(p1.badge)}`)
  }
  const errs = await evaluate('window.__ERRS__ || []')
  check('全程零页面异常', errs.length === 0, JSON.stringify(errs))
  check('零 console.error', consoleErrors.length === 0, consoleErrors.slice(0, 2).join(' | ').slice(0, 900))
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
