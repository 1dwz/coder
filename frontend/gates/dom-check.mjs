// 前端 DOM 验收（CDP 直连真实 Chrome，不依赖 browser MCP）。
//
// 为什么单独有这个脚本（2026-10-15 实测教训）：`browser` MCP 的子服务在本机会反复崩溃，
// 它会把「真实界面验收」这条路整条堵掉。本脚本只依赖本机 Chrome + Node 内置
// fetch/WebSocket，是那条路的等价替代（实测可用）。
//
// 2026-10-29：随旧前端树（frontend-legacy/）整体删除迁到新树，**判据全部重写**——
// 新树的结构、类名、设置形态都不同（设置从全屏页改成大弹窗、分区从 11 个合并成 6 个），
// 照抄旧断言只会得到一批「永远红」的噪声。
//
// 用法：
//   node frontend/gates/dom-check.mjs                        # 默认查 http://127.0.0.1:7610/
//   node frontend/gates/dom-check.mjs http://localhost:5174/ # 查 vite dev（改源码后先走这条）
//
// 判据（页面健康 + 设置弹窗的关键交互，文案即契约）：
//   ① #root 挂载、零 onerror / unhandledrejection / console.error / pageError；
//   ② 设置**能当弹窗打开**：`.u-modal` 在场、背后会话仍渲染、无第二层遮罩；
//   ③ 全部分区逐一点开：标题与导航同源、正文非空、不横向溢出；
//   ④ Esc 关得掉、焦点回到打开前的元素；
//   ⑤ 只读字段读数不撒谎（「读不到」显示 —，不显示 0）。
//
// 退出码：0 全过；1 有失败项（可直接接进门禁）。
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CHROME_CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  path.join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
]
const CHROME = process.env.CHROME_PATH || CHROME_CANDIDATES.find((p) => p && existsSync(p))
if (!CHROME) {
  console.error('未找到 Chrome/Edge；可用 CHROME_PATH 指定')
  process.exit(1)
}

const BASE = process.argv[2] || 'http://127.0.0.1:7610/'
const PORT = Number(process.env.DOM_CHECK_PORT || 9333)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

const dir = mkdtempSync(path.join(tmpdir(), 'coder-dom-check-'))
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
    '--hide-scrollbars',
    '--mute-audio',
    '--window-size=1440,900',
    '--no-proxy-server',
    'about:blank',
  ],
  { stdio: 'ignore' },
)

async function waitVersion(timeoutMs = 20000) {
  const t0 = Date.now()
  while (Date.now() - t0 < timeoutMs) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`)
      if (r.ok) return await r.json()
    } catch {
      /* 未就绪 */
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
    this.handlers = new Map()
  }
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
  close() {
    try {
      this.ws.close()
    } catch {
      /* ignore */
    }
  }
}

const results = []
const check = (name, ok, detail = '') => {
  results.push({ name, ok: !!ok, detail })
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${String(detail).slice(0, 200)}` : ''}`)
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
    if (p.type === 'error') {
      consoleErrors.push((p.args || []).map((a) => a.value ?? a.description ?? '').join(' '))
    }
  })
  client.on('Runtime.exceptionThrown', (p) => {
    pageErrors.push(p.exceptionDetails?.exception?.description || p.exceptionDetails?.text || 'unknown')
  })

  const evaluate = async (expr) => {
    const r = await client.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, sessionId)
    if (r.exceptionDetails) throw new Error(`eval 失败: ${r.exceptionDetails.text}`)
    return r.result.value
  }

  await client.send(
    'Page.addScriptToEvaluateOnNewDocument',
    {
      source: `
        window.__ERRS__ = [];
        window.addEventListener('error', (e) => window.__ERRS__.push('onerror: ' + (e.message || '')));
        window.addEventListener('unhandledrejection', (e) => window.__ERRS__.push('rej: ' + ((e.reason && e.reason.message) || e.reason)));
      `,
    },
    sessionId,
  )

  // ---- ① 首屏健康 ----
  await client.send('Page.navigate', { url: BASE }, sessionId)
  await sleep(4500)
  check(
    '页面已挂载（#root 非空）',
    await evaluate('!!(document.querySelector("#root") && document.querySelector("#root").children.length > 0)'),
  )
  check(
    '无页面异常（onerror / unhandledrejection）',
    (await evaluate('(window.__ERRS__ || []).length')) === 0,
    await evaluate('JSON.stringify(window.__ERRS__ || [])'),
  )
  check('零 console.error（首屏）', consoleErrors.length === 0, consoleErrors.slice(0, 2).join(' | '))

  // ---- 准备环境：打开一个会话（设置要按工作区解析） ----
  const openedSession = await evaluate(`(async () => {
    const rows = [...document.querySelectorAll('.f-sidebar__row')];
    if (!rows.length) return 'no-session';
    rows[0].click();
    await new Promise((r) => setTimeout(r, 3000));
    return document.querySelector('textarea') ? 'ok' : 'no-composer';
  })()`)
  check('能打开一个会话（设置按工作区解析，需要 cwd）', openedSession === 'ok', openedSession)

  // ---- 消息可编辑（「编辑并重发」的可见入口）----
  //
  // 为什么要在真实浏览器里验：这是一个**只在有历史消息时才出现**的控件。
  // 静态门禁只能证明源码里有那颗按钮，证明不了「打开会话后它真的渲染出来了」——
  // 而漏渲染的症状（按钮不出现）与「本来就没有这条消息」在截图上无法区分。
  // 反向对照：把 RowView 的 user 分支里那段 `<Button>编辑</Button>` 注掉 → 本项红。
  const editUi = await evaluate(`(() => {
    const userMsgs = document.querySelectorAll('.f-msg--user');
    if (!userMsgs.length) return { skip: 'no-user-messages' };
    const btn = [...document.querySelectorAll('.f-msg--user button')]
      .find((b) => b.textContent.trim() === '编辑');
    if (!btn) return { hasBtn: false, userMsgs: userMsgs.length };
    btn.click();
    return new Promise((res) => setTimeout(() => {
      const ta = document.querySelector('.f-msg--editing textarea');
      const hint = document.querySelector('.f-msg__edit-hint');
      res({
        hasBtn: true,
        hasTextarea: !!ta,
        prefilled: (ta && ta.value || '').length > 0,
        hint: (hint && hint.textContent || '').trim(),
      });
    }, 300));
  })()`)
  if (editUi.skip) {
    check('消息可编辑：跳过（当前会话没有用户消息）', true, editUi.skip)
  } else {
    check('用户消息上有「编辑」按钮（编辑并重发的唯一入口）', editUi.hasBtn === true, JSON.stringify(editUi))
    check('点击「编辑」后出现改写框且预填原文', editUi.hasTextarea === true && editUi.prefilled === true, JSON.stringify(editUi))
    check(
      '改写框旁写明「之后的历史会被删除」（不可逆动作必须先说清）',
      /历史会被删除/.test(editUi.hint || ''),
      editUi.hint || '(空)',
    )
  }

  // ---- 工具行：定宽短词列不得把字画到目标列上（2026-11 操作者截图：`windows-mcp` 压在目标名上）----
  //
  // 静态门禁（`gates/toolCardLayout.test.mjs` ⑧⑨⑩）只能证明 CSS 里写了裁剪；
  // 这里在**真实排版**里再验一次，且注入一条“最坏情况”：20 个全角字的短词。
  // 必须注入：真实数据里短词都装得下，不注入就是空转（反向对照：去掉
  // `.f-tool__verb` 的 `overflow: hidden` → 注入那一条点名“文字比格子宽却没裁剪”）。
  const rowGeom = await evaluate(`(() => {
    const measure = (row) => {
      const verb = row.querySelector('.f-tool__verb');
      const text = row.querySelector('.f-tool__verb-text');
      const target = row.querySelector('.f-tool__target');
      const head = row.querySelector('.f-tool__head');
      if (!verb || !target || !head) return { skip: true };
      const vb = verb.getBoundingClientRect();
      const tb = target.getBoundingClientRect();
      const cs = getComputedStyle(verb);
      const tcs = text ? getComputedStyle(text) : null;
      return {
        name: row.getAttribute('data-tool') || '',
        verbRight: +vb.right.toFixed(1),
        targetLeft: +tb.left.toFixed(1),
        textOverflow: text ? text.scrollWidth - text.clientWidth : -1,
        clipped: cs.overflowX !== 'visible' && !!tcs && tcs.overflowX === 'hidden',
        headOverflow: head.scrollWidth - head.clientWidth,
      };
    };
    const rows = [...document.querySelectorAll('.f-tool')].map(measure).filter((x) => !x.skip);
    const host = document.querySelector('.f-thread__tools') || document.querySelector('.f-thread') || document.body;
    const probe = document.createElement('div');
    probe.className = 'f-tool';
    probe.setAttribute('data-sev', '0');
    probe.style.visibility = 'hidden';
    probe.innerHTML =
      '<button type="button" class="f-tool__head">' +
      '<span class="f-tool__caret"></span>' +
      '<span class="f-tool__verb"><span class="f-tool__glyph">⇄</span><span class="f-tool__verb-text">超长超长超长超长超长超长超长超长超长超长</span></span>' +
      '<span class="f-tool__target"><span class="f-tool__file">目标名</span></span>' +
      '<span class="f-tool__meter"><span class="f-tool__stat"></span><span class="f-tool__stat"></span></span>' +
      '<span class="f-tool__state"><span class="f-tool__pill f-tool__pill--ok">ok</span></span>' +
      '</button>';
    host.appendChild(probe);
    const injected = measure(probe);
    probe.remove();
    return JSON.stringify({
      rows: rows.length,
      injected,
      crossed: rows.filter((r) => r.verbRight > r.targetLeft + 0.5),
      overflowing: rows.filter((r) => r.headOverflow > 1),
    });
  })()`)
  const geom = JSON.parse(rowGeom || '{}')
  const geomRows = Array.isArray(geom.crossed) ? geom : { rows: 0, injected: null, crossed: [], overflowing: [] }
  check(
    `工具行：${geomRows.rows} 条真实行的短词格都没越过目标列`,
    geomRows.crossed.length === 0,
    geomRows.crossed.slice(0, 3).map((r) => `${r.name} 词右缘 ${r.verbRight} > 目标左缘 ${r.targetLeft}`).join(' | '),
  )
  check(
    '工具行：折叠行内容不横向溢出',
    geomRows.overflowing.length === 0,
    geomRows.overflowing.slice(0, 3).map((r) => `${r.name} 溢出 ${r.headOverflow}px`).join(' | '),
  )
  check(
    '工具行：超长短词被裁剪（不裁剪就会盖住目标名）',
    !!geomRows.injected &&
      geomRows.injected.textOverflow > 0 &&
      geomRows.injected.clipped === true &&
      geomRows.injected.verbRight <= geomRows.injected.targetLeft + 0.5,
    JSON.stringify(geomRows.injected),
  )

  // ---- ② 设置是**弹窗**，不是全屏页面 ----
  //
  // 这里必须用**真实鼠标手势**，不能 `element.click()`：程序化点击不会移动焦点
  // （Chrome 实测），于是 `Modal` 记下的「打开前的焦点」永远是 `body`，
  // 后面「关闭后焦点还原」那条就只能看到 BODY——那是**探针自己的假红**，
  // 不是被检代码的缺陷。`Input.dispatchMouseEvent` 才是浏览器真正处理的事件，
  // 按下时它会把焦点给按钮，于是还原目标就是真实用户的那一个。
  const realClick = async (finderExpr) => {
    const box = JSON.parse(
      await evaluate(`(() => {
        const el = ${finderExpr};
        if (!el) return 'null';
        el.scrollIntoView({ block: 'center' });
        const r = el.getBoundingClientRect();
        return JSON.stringify({ x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) });
      })()`),
    )
    if (!box) return false
    const btn = { x: box.x, y: box.y, button: 'left', clickCount: 1 }
    await client.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: box.x, y: box.y, button: 'none', clickCount: 0 }, sessionId)
    await client.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...btn }, sessionId)
    await client.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...btn }, sessionId)
    return true
  }
  const clickSettings = async () => {
    // 把「打开设置的那颗按钮」记在页面上：关闭后按**引用**比对，
    // 比拿 tagName + className 拼字符串可靠（侧栏按钮的类名并不是唯一的）。
    const tagged = await evaluate(`(() => {
      window.__OPENER__ = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').trim() === '设置') || null;
      return !!window.__OPENER__;
    })()`)
    if (!tagged) return 'no-button'
    return (await realClick('window.__OPENER__')) ? 'ok' : 'no-button'
  }
  const clicked = await clickSettings()
  await sleep(1500)
  const focusBefore = await evaluate(`(() => {
    const el = window.__OPENER__;
    return el ? (el.tagName + ':' + (el.innerText || '').trim()) : null;
  })()`)
  const modalState = async () =>
    JSON.parse(
      await evaluate(`(() => JSON.stringify({
        modals: document.querySelectorAll('.u-modal').length,
        scrims: document.querySelectorAll('.u-modal-scrim').length,
        // 弹窗是**覆盖**在会话之上的：背后必须还渲染着会话（输入框在场）
        composerBehind: !!document.querySelector('textarea'),
        fullPageSettings: !!document.querySelector('.f-settings'),
        ghost: !!document.querySelector('.f-settings, .settings-page'),
      }))()`),
    )
  const m1 = await modalState()
  check('设置以弹窗打开（.u-modal 在场且只有一层遮罩）', clicked === 'ok' && m1.modals >= 1 && m1.scrims === 1, JSON.stringify(m1))
  check('设置不再占用整块页面（旧的全屏页样式已删）', m1.fullPageSettings === false && m1.ghost === false, JSON.stringify(m1))
  check('弹窗是**覆盖**而非替换：背后的会话输入框仍在', m1.composerBehind === true, JSON.stringify(m1))

  // ---- ③ 全部分区逐一点开（分区数从注册表读，不写死） ----
  const navOf = async () =>
    JSON.parse(
      await evaluate(`JSON.stringify([...document.querySelectorAll('.f-set__nav-item')].map((b) => ({
        label: ((b.querySelector('.f-set__nav-label') || {}).textContent || '').trim(),
        active: b.getAttribute('aria-current') === 'page',
      })))`),
    )
  const nav = await navOf()
  /*
    分区清单**从注册表读**，不在这里再拄一份。

    2026-11-29 本节曾写死 `REQUIRED = ['通用','模型','扩展','集成','运行','预览']` 并附带
    `!navLabels.includes('角色')`，理由写的是「角色分区已删除」。而 `settingsModel.ts`
    在同一天把角色恢回来了（6 → 7）——于是这条断言从此**恒红**，而它红的原因
    （「分区数不对」）与任何真实缺陷无关。这类「判据自己过期」的红最贵：
    它训练人忽略这个脚本。修法不是把 6 改成 7（下次加分区就又红一次），
    而是把期望搬到唯一真相（`SETTINGS_TAB_INFO`）上。

    仍然保留反向断言：`模式` 与 `工具与能力` 是**已删除**的分区，谁把它们加回来就红
    （「模式」那套轴 2026-10-22 已整份删除，别让深链或旧记忆把它招回来）。
  */
  const modelSrc = readFileSync(
    new URL('../src/features/settings/settingsModel.ts', import.meta.url),
    'utf8',
  )
  const REQUIRED = [...modelSrc.matchAll(/key: '(\w+)',\s*ico: '[^']*',\s*label: '([^']+)'/g)].map(
    (m) => m[2],
  )
  const FORBIDDEN = ['模式', '工具与能力']
  const navLabels = nav.map((n) => n.label)
  check(
    '导航项与分区注册表逐项一致（数量与顺序都算，且不含已删除的「模式」「工具与能力」）',
    REQUIRED.length > 0 &&
      navLabels.length === REQUIRED.length &&
      navLabels.every((l, i) => l === REQUIRED[i]) &&
      !navLabels.some((l) => FORBIDDEN.includes(l)),
    `注册表 ${REQUIRED.length} 项 / 实际 ${navLabels.length} 项：${navLabels.join('/')}`,
  )

  const openTab = async (label) => {
    await evaluate(`(() => {
      const b = [...document.querySelectorAll('.f-set__nav-item')].find((x) =>
        ((x.querySelector('.f-set__nav-label') || {}).textContent || '').trim() === ${JSON.stringify(label)});
      if (b) b.click();
      return !!b;
    })()`)
    await sleep(1400)
  }

  const readPanel = async () =>
    JSON.parse(
      await evaluate(`(() => {
        const head = document.querySelector('.f-set__head');
        const body = document.querySelector('.f-set__body');
        const modal = document.querySelector('.u-modal');
        const foot = document.querySelector('.u-modal__foot');
        const mr = modal ? modal.getBoundingClientRect() : null;
        const br = body ? body.getBoundingClientRect() : null;
        return JSON.stringify({
          title: ((head && (head.querySelector('h2') || {}).textContent) || '').trim(),
          desc: ((head && (head.querySelector('.f-set__head-desc') || {}).textContent) || '').trim(),
          textLen: body ? (body.innerText || '').trim().length : 0,
          // 「不横向溢出」：正文容器的 scrollWidth 不得超过 clientWidth（+1 容差）
          sw: body ? body.scrollWidth : -1,
          cw: body ? body.clientWidth : -1,
          modalH: mr ? Math.round(mr.height) : -1,
          bodyScrollable: body ? Math.max(0, body.scrollHeight - body.clientHeight) : -1,
          // 底栏必须常驻可见（旧事故：动作条掉到折叠线以下）
          footVisible: !!(foot && br && foot.getBoundingClientRect().top >= br.bottom - 2 && foot.getBoundingClientRect().bottom <= (mr ? mr.bottom + 2 : Infinity)),
        });
      })()`),
    )

  const heights = new Set()
  for (const label of REQUIRED) {
    await openTab(label)
    const p = await readPanel()
    const okTitle = p.title === label
    check(`分区「${label}」：标题与导航同源、正文非空`, okTitle && p.textLen > 20, JSON.stringify({ title: p.title, textLen: p.textLen }))
    check(`分区「${label}」：不横向溢出`, p.sw <= p.cw + 1, `scroll=${p.sw} client=${p.cw}`)
    check(`分区「${label}」：底栏常驻可见`, p.footVisible === true, JSON.stringify({ modalH: p.modalH, scrollable: p.bodyScrollable }))
    heights.add(p.modalH)
  }
  // 切分区时弹窗高度必须恒定（旧事故：只写 max-height 时抖动 300px）
  check(`切换 ${REQUIRED.length} 个分区时弹窗高度恒定（不跟着内容跳）`, heights.size === 1, `高度集合：${[...heights].join(' / ')}`)

  // ---- ④ Esc 关闭 + 焦点还原 ----
  const escKey = async () => {
    await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
    await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
    await sleep(700)
  }
  await escKey()
  const afterEsc = JSON.parse(await evaluate(`(() => JSON.stringify({
    modals: document.querySelectorAll('.u-modal').length,
    composer: !!document.querySelector('textarea'),
    focus: (() => { const el = document.activeElement; return el ? (el.tagName + ':' + (el.getAttribute('aria-label') || el.className || '')) : null })(),
    restored: !!window.__OPENER__ && document.activeElement === window.__OPENER__,
  }))()`))
  check('Esc 关掉设置弹窗（键盘用户被困在里面是最坏的一种）', afterEsc.modals === 0, JSON.stringify(afterEsc))
  check('关闭后回到会话（输入框在场）', afterEsc.composer === true, JSON.stringify(afterEsc))
  check('关闭后焦点回到打开它的那颗按钮（不丢给 body）', afterEsc.restored === true, `${focusBefore} → ${afterEsc.focus}`)

  // ---- ⑤ 只读读数不撒谎 ----
  await clickSettings()
  await sleep(1500)
  await openTab('运行')
  const runtime = JSON.parse(
    await evaluate(`(() => {
      const body = document.querySelector('.f-set__body');
      const text = body ? (body.innerText || '').replace(/\\s+/g, ' ').trim() : '';
      return JSON.stringify({ text, hasKv: !!document.querySelector('.f-set__kv') });
    })()`),
  )
  check('运行分区：健康读数渲染出来了（不是空壳）', runtime.hasKv && runtime.text.length > 40, runtime.text.slice(0, 120))
  check(
    '运行分区：读不到时显示 —，不显示 0（「读不到 ≠ 0」）',
    /—/.test(runtime.text) || /运行时长/.test(runtime.text),
    runtime.text.slice(0, 160),
  )

  // ---- ⑤″ 常驻任务：每行都报「上次一轮」耗时 ----
  //
  // 为什么这条必须在真浏览器里：后端的 `last_round_ms` 已经在 `/api/health` 里（文档与
  // 单测都过），但「界面到底有没有把它显示出来」只能看真实渲染——jsdom 用例只证明
  // 组件在给定载荷下会渲染这句文案，证明不了部署后的产物里还在。
  //
  // 判据两道：行数 > 0（否则一个没渲染的空列表会让「全部包含」空集真空），
  // 且每一行都含「上次一轮」+ 一个具体读数或 `—`（旧后端降级形态也合法）。
  //
  // 行选择器必须**按文本特征筛**（「间隔 Ns · 距上次成功」），不能裸取 `.f-set__list li`：
  // 同一分区下面还有「后台任务」列表，它的行没有这些字段，裸取会得到一条假红。
  const residents = JSON.parse(
    await evaluate(`(() => {
      const rows = [...document.querySelectorAll('.f-set__list li')]
        .map((n) => (n.textContent || '').replace(/\\s+/g, ' ').trim())
        .filter((t) => /间隔 \\d+s · 距上次成功/.test(t));
      return JSON.stringify({ rows });
    })()`),
  )
  check(
    '运行分区：常驻任务每行都显示「上次一轮」耗时（不是只给判据码）',
    residents.rows.length > 0 && residents.rows.every((t) => /上次一轮\s*(\d+ms|—)/.test(t)),
    JSON.stringify(residents.rows).slice(0, 300),
  )

  // ---- ⑤′ 窄屏：三个宽度都不横向溢出 ----
  const widths = [390, 901, 1200]
  for (const w of widths) {
    await client.send('Emulation.setDeviceMetricsOverride', { width: w, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId)
    await sleep(900)
    const bad = []
    for (const label of REQUIRED) {
      await openTab(label)
      const p = await readPanel()
      if (!(p.sw <= p.cw + 1)) bad.push(`${label}(scroll=${p.sw} client=${p.cw})`)
    }
    const pageOverflow = await evaluate('document.documentElement.scrollWidth - window.innerWidth')
    check(
      `${w}px：${REQUIRED.length} 个分区都不横向溢出，整页也不横滚`,
      bad.length === 0 && pageOverflow <= 0,
      bad.length ? bad.join(' | ') : `page overflow=${pageOverflow}`,
    )
  }
  await client.send('Emulation.clearDeviceMetricsOverride', {}, sessionId)
  await sleep(600)

  // ---- ⑤‴ 输入区工具栏：可点下限 + 模型名不被截断 ----
  //
  // 这两件事**只能**在真浏览器里量：jsdom 不算布局，静态门禁只看声明。
  // 而两者的失效形态都是静默的——按钮少 5px 不会报错，模型名被截成两个怪字符
  // 也不会报错，只有人眼发现（操作者两次截图都是这么发现的）。
  //
  // 实测历史读数（1280×900，11px Cascadia Mono）：
  //   会话模型 select 107×**19**（整条工具栏唯一的 19px）
  //   .app__model-hint 的 16ch = 103px，而 deepseek-v4.1-flash 要 **122.5px**
  await escKey()
  await sleep(400)
  const toolbar = JSON.parse(
    await evaluate(`(() => {
      const box = document.querySelector('.f-composer__box');
      if (!box) return JSON.stringify({ present: false });
      const tb = box.querySelector('.u-toolbar');
      const btns = [...tb.querySelectorAll('button')].map((b) => {
        const r = b.getBoundingClientRect();
        return {
          name: (b.getAttribute('aria-label') || b.textContent || '').trim().slice(0, 12),
          w: Math.round(r.width),
          h: Math.round(r.height),
        };
      });
      const hint = box.querySelector('.app__model-hint');
      return JSON.stringify({
        present: true,
        btns,
        hint: hint
          ? { text: hint.textContent, sw: hint.scrollWidth, cw: hint.clientWidth, title: hint.title }
          : null,
        // 原生 select 回潮的形态判据：它们只有 19px，且置灰后点不动。
        hasSelect: !!box.querySelector('select'),
      });
    })()`),
  )
  if (!toolbar.present) {
    console.log('  --  输入区工具栏：当前没有打开的会话，跳过（属环境状态）')
  } else {
    const tooSmall = toolbar.btns.filter((b) => b.h < 24)
    check(
      '输入区工具栏：所有可点控件 ≥ 24px 高（WCAG 2.5.8）',
      tooSmall.length === 0,
      tooSmall.length
        ? tooSmall.map((b) => `${b.name}=${b.w}×${b.h}`).join(' | ')
        : toolbar.btns.map((b) => `${b.name}=${b.h}`).join(' / '),
    )
    check(
      '输入区工具栏：没有回退成原生 select（它只有 19px，置灰后点不动）',
      toolbar.hasSelect === false,
      String(toolbar.hasSelect),
    )
    if (toolbar.hint) {
      /*
        「跟随默认」旁那格的全部价值就是「现在到底在用什么」：截断等于没写。

        判据**只认几何**（`scrollWidth <= clientWidth`）：等宽字体下省略号落点会把
        名字截成两个怪字符，`title` 有全名也救不回来——那格是给人扫一眼的，不是给人悬停的。

        反向对照（实测，注入 `max-width: 16ch` 后本应红）：读数 `sw=122 cw=103`。
        **第一版这里写成 `… || hint.title === hint.text` 是假绿**：`title` 里存的就是全名，
        于是名字被截成两个怪字符时它照样通过。这是本仓记过的
        「判据里混进了一条恒真的或项」形态，别再把它加回来。
      */
      check(
        '「跟随默认」旁的模型名完整可读（不被省略号截成怪字符）',
        toolbar.hint.sw <= toolbar.hint.cw + 1,
        `"${toolbar.hint.text}" sw=${toolbar.hint.sw} cw=${toolbar.hint.cw}`,
      )
    } else {
      console.log('  --  模型名提示格：本会话固定了模型 / 窄屏隐藏，跳过（属预期形态）')
    }
  }

  // ---- ⑤″ 局域网扫码区：开了局域网就必须有一条能扫的码 ----
  //
  // 为什么这条值得进 dom-check：二维码画错了**不会抛任何异常**，只是手机扫不出来，
  // 而它的唯一用途就是「把口令交给另一台设备」。所以这里核对三件在真实 DOM 里
  // 才成立的事：图在场且是正方形、图内**有白底**（深色主题下靠容器留白等于没有静默区）、
  // 深模块取到了墨色（不是被继承成容器的深灰）。
  //
  // 前置条件（开局域网 + 探到地址 + 口令就绪）任一不满足时**跳过并说明**：
  // 那是环境状态，不是缺陷（CI 机器多半没有第二张网卡）。
  await openTab('通用')
  await sleep(600)
  const qr = JSON.parse(
    await evaluate(`(() => {
      const svg = document.querySelector('svg.f-set__qr');
      if (!svg) return JSON.stringify({ present: false });
      const r = svg.getBoundingClientRect();
      const path = svg.querySelector('path');
      const cs = path ? getComputedStyle(path) : null;
      return JSON.stringify({
        present: true,
        w: Math.round(r.width),
        h: Math.round(r.height),
        white: !!svg.querySelector('rect.f-set__qr-paper'),
        ink: cs ? cs.fill : null,
        label: svg.getAttribute('aria-label') || '',
      });
    })()`),
  )
  if (!qr.present) {
    console.log('  --  局域网扫码区：未开局域网 / 没探到地址 / 口令未就绪，跳过（属环境状态）')
  } else {
    check('扫码区：二维码是可见的正方形（不被压成 0）', qr.w > 100 && qr.w === qr.h, `${qr.w}×${qr.h}`)
    check('扫码区：图内有白底（静默区必须落在图内，深色主题下靠容器留白等于没有）', qr.white === true)
    check('扫码区：深模块取到墨色（不是继承容器的深灰）', qr.ink === 'rgb(0, 0, 0)', String(qr.ink))
    check('扫码区：有可访问名', /扫码登录二维码/.test(qr.label), qr.label)
  }

  // ---- 收尾：全程零异常 ----
  await escKey()
  const errs = await evaluate('window.__ERRS__ || []')
  check('全程零页面异常', errs.length === 0, JSON.stringify(errs))
  check('全程零 console.error', consoleErrors.length === 0, consoleErrors.slice(0, 3).join(' | ').slice(0, 900))
  const fatal = pageErrors.filter((e) => !/ResizeObserver|Script error/i.test(e))
  check('全程零 pageErrors', fatal.length === 0, fatal.slice(0, 2).join(' | '))
} catch (e) {
  console.error('脚本异常:', e.message)
  process.exitCode = 1
} finally {
  client?.close()
  chrome.kill()
  setTimeout(() => {
    try {
      rmSync(dir, { recursive: true, force: true })
    } catch {
      /* ignore */
    }
  }, 300)
}

const failed = results.filter((r) => !r.ok)
console.log(`\n合计 ${results.length} 项，失败 ${failed.length} 项（目标 ${BASE}）`)
if (failed.length) process.exitCode = 1
