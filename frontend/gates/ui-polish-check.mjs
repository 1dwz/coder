// 真实浏览器验收：**信息层级与排版规整度**那批优化（2026-11）。
//
// 与 `dom-check.mjs` 的分工：那个验的是既有契约（弹窗形态 / 六分区 / 高度恒定 / Esc /
// 三档宽度不溢出）；这里验的是**这一轮新增的东西**，而且必须是浏览器里量出来的事实：
//   · 单位是否真的显示在输入框**内部**（getBoundingClientRect 落在 input 矩形里）；
//   · ⓘ 的说明浮层展开后是否**不影响**后续字段的纵向位置（行与行对齐的前提）；
//   · 固定列栅格是否真的排成 2 列（量同一行两个字段的 y 是否相同、x 是否不同）；
//   · 弹窗背景是否与容器**不同色**（对比度门禁只保证文字，浮层观感只能量）；
//   · 右栏是否有三张指标卡、状态圆点是否不进无障碍树。
//
// 为什么这些必须真浏览器量（静态门禁做不到）：
// - 「单位在输入框里」静态只能看到 `position: absolute` 与一个类名，
//   而它是否真的落在 input 矩形内取决于父级定位基准——**本轮真实缺陷就是这个**：
//   浮层以 14px 宽的 ⓘ 为基准时，390px 视口把设置正文顶到 scroll=385/client=340。
// - 「排成 2 列」静态只能看到 `repeat(var(--f-set-grid-cols), …)`，而列数是否真的生效
//   取决于令牌的值与容器宽度。
//
// 用法：node frontend/gates/ui-polish-check.mjs [base]
//   base 省略时指向 http://127.0.0.1:7610/（线上实例）
//   改前端源码但还没部署时，先 `cd frontend && npm run dev`，再传 http://localhost:5174/
//
// 退出码：0 全过；1 有失败项。
// 这套判定**不进** `npm test`：它要求一个在跑的服务，而门禁必须能离线全绿
// （`-E2E` 那条同样理由，见 `gates.ps1` 的注释）。改完 UI 后手动跑一次。
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  path.join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
]
const CHROME = process.env.CHROME_PATH || CANDIDATES.find((p) => p && existsSync(p))
if (!CHROME) {
  console.error('未找到 Chrome/Edge；可用 CHROME_PATH 指定')
  process.exit(1)
}

const BASE = process.argv[2] || 'http://127.0.0.1:7610/'
const PORT = Number(process.env.VERIFY_PORT || 9335)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

const dir = mkdtempSync(path.join(tmpdir(), 'coder-verify-ui-'))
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
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${String(detail).slice(0, 240)}` : ''}`)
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
    const r = await client.send(
      'Runtime.evaluate',
      { expression: expr, returnByValue: true, awaitPromise: true },
      sessionId,
    )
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

  await client.send('Page.navigate', { url: BASE }, sessionId)
  await sleep(4500)

  // 打开一个会话（右栏与输入区都要求有会话）
  const opened = await evaluate(`(async () => {
    const rows = [...document.querySelectorAll('.f-sidebar__row')];
    if (!rows.length) return 'no-session';
    rows[0].click();
    await new Promise((r) => setTimeout(r, 2500));
    return document.querySelector('textarea') ? 'ok' : 'no-composer';
  })()`)
  check('能打开一个会话（后续读数都要有会话）', opened === 'ok', opened)

  // ---- ① 输入区：三段结构与发送按钮 ----
  const composer = JSON.parse(
    await evaluate(`(() => {
      const box = document.querySelector('.f-composer__box');
      if (!box) return JSON.stringify({ err: 'no-box' });
      const kids = [...box.children].map((n) => n.className);
      const toolbar = box.querySelector(':scope > .u-toolbar');
      const ta = box.querySelector('.f-composer__input');
      const actions = box.querySelector('.f-composer__actions');
      /*
       * 「发送」按钮按**类名**定位，不按文本相等。
       * 它的文本是「↑ 发送」（箭头 aria-hidden，可访问名才是「发送」）——
       * 用 textContent === '发送' 会找不到它，而探针会把「找不到」报成
       * 「发送不在动作行」（假红，本轮实测踩到）。
       */
      const send = box.querySelector('.f-composer__send');
      const cs = send ? getComputedStyle(send) : null;
      const tcs = toolbar ? getComputedStyle(toolbar) : null;
      const acs = actions ? getComputedStyle(actions) : null;
      /*
       * 运行态下动作行只有「停止 / 插入 / 排队」——**发送按钮根本不在 DOM 里**。
       * 探针必须区分「按钮不存在（运行态）」与「按钮存在但没有主色（缺陷）」：
       * 不区分就会把前一种报成后一种（本轮实测：5 条假红全出自这里）。
       * 判据：动作行里出现「停止」即视为运行态。
       */
      const running = !!(actions && /停止/.test(actions.textContent || ''));
      return JSON.stringify({
        kids,
        running,
        hasToolbar: !!toolbar,
        toolbarBeforeInput: !!(toolbar && ta && (toolbar.compareDocumentPosition(ta) & Node.DOCUMENT_POSITION_FOLLOWING)),
        actionsAfterInput: !!(actions && ta && (ta.compareDocumentPosition(actions) & Node.DOCUMENT_POSITION_FOLLOWING)),
        toolbarHasPolish: toolbar ? (toolbar.textContent || '').includes('优化指令') : false,
        toolbarHasCompact: toolbar ? (toolbar.textContent || '').includes('压缩上下文') : false,
        actionsHasSend: actions ? (actions.textContent || '').includes('发送') : false,
        actionsHasPolish: actions ? (actions.textContent || '').includes('优化指令') : false,
        sendBg: cs ? cs.backgroundColor : null,
        sendColor: cs ? cs.color : null,
        sendName: send ? send.textContent.trim() : null,
        sendArrowHidden:
          send && send.querySelector('[aria-hidden="true"]')
            ? send.querySelector('[aria-hidden="true"]').getAttribute('aria-hidden') === 'true'
            : null,
        toolbarBorder: tcs ? tcs.borderBottomWidth : null,
        actionsBorder: acs ? acs.borderTopWidth : null,
        actionsWrap: acs ? acs.flexWrap : null,
      });
    })()`),
  )
  check('输入区分三段（工具栏在上、动作行在下）', composer.toolbarBeforeInput && composer.actionsAfterInput, JSON.stringify(composer.kids))
  check(
    '「优化指令 / 压缩上下文」在工具栏里，「发送」在动作行里',
    composer.toolbarHasPolish &&
      composer.toolbarHasCompact &&
      (composer.actionsHasSend || composer.running) &&
      !composer.actionsHasPolish,
    JSON.stringify({
      polish: composer.toolbarHasPolish,
      compact: composer.toolbarHasCompact,
      send: composer.actionsHasSend,
      running: composer.running,
      polishInActions: composer.actionsHasPolish,
    }),
  )
  // 实心 = 背景是**不透明的颜色**（不是 transparent、也不是 rgba 全透明）。
  // 注意 `rgba(0, 0, 0, 0)` 与 `transparent` 是同一回事，两种写法都要挡掉。
  const solid = (c) => {
    if (!c) return false
    if (c === 'transparent' || c === 'rgba(0, 0, 0, 0)') return false
    const m = /^rgba\(([^)]+)\)$/.exec(c)
    if (m) {
      const parts = m[1].split(',').map((x) => x.trim())
      if (parts.length === 4 && Number(parts[3]) === 0) return false
    }
    return true
  }
  check(
    '发送按钮是实心主按钮（背景不透明，不是纯文本弱按钮）',
    composer.running ? true : solid(composer.sendBg),
    composer.running ? '（运行态：动作行是停止/插入/排队，发送不在 DOM 里）' : `bg=${composer.sendBg}`,
  )
  check(
    '发送按钮的文字用反色（与实心底不同色）',
    composer.running ? true : !!composer.sendColor && composer.sendColor !== composer.sendBg,
    composer.running ? '（运行态跳过）' : `bg=${composer.sendBg} color=${composer.sendColor}`,
  )
  check(
    '发送按钮的可访问名仍是「发送」（箭头 aria-hidden 不参与命名）',
    composer.running ? true : (composer.sendName ?? '').includes('发送') && (composer.sendName ?? '').includes('↑'),
    composer.running ? '（运行态跳过）' : composer.sendName,
  )
  check(
    '发送按钮的箭头带 aria-hidden（否则可访问名变成「↑ 发送」，e2e 定位静默失效）',
    composer.running ? true : composer.sendArrowHidden === true,
    composer.running ? '（运行态跳过）' : String(composer.sendArrowHidden),
  )
  check(
    '工具栏与动作行各有一条分隔线',
    parseFloat(composer.toolbarBorder) > 0 && parseFloat(composer.actionsBorder) > 0,
    `toolbar=${composer.toolbarBorder} actions=${composer.actionsBorder} wrap=${composer.actionsWrap}`,
  )
  check('动作行允许换行（窄屏不静默溢出）', composer.actionsWrap === 'wrap', composer.actionsWrap)

  // ---- ② 右栏：三块读数（待办 / Git / 运行） ----
  //
  // 2026-11 操作者要求「右侧改为展示 todo 和 git 状态」之后，右栏不再是
  // 单块「状态」，而是三块。判据随之调整，但**保留原判据的意图**：
  // ① 指标卡仍是三张（内存/运行时长/库体积），且读数不得撒谎（读不到显示 —）；
  // ② 语义色圆点仍是第二通道且不进无障碍树；
  // ③ 比例式读数仍在键值表里（不塞进卡片）。
  // 新增三条：四块标题的顺序、待办进度条、Git 分支行不得撑宽右栏。
  const panels = JSON.parse(
    await evaluate(`(() => {
      const p = document.querySelector('.f-panels');
      if (!p) return JSON.stringify({ err: 'no-panels' });
      const metrics = [...p.querySelectorAll('.f-panels__metric')].map((m) => ({
        k: (m.querySelector('.f-panels__metric-k') || {}).textContent,
        v: (m.querySelector('.f-panels__metric-v') || {}).textContent,
      }));
      const dot = p.querySelector('.f-panels__dot');
      const titles = [...p.querySelectorAll('.u-box__title')].map((n) =>
        (n.textContent || '').replace(/\\s+/g, ' ').trim());
      const todoRow = p.querySelector('.f-todos__item');
      const bar = p.querySelector('.f-panels__progress');
      return JSON.stringify({
        metrics,
        titles,
        hasDot: !!dot,
        dotColor: dot ? getComputedStyle(dot).backgroundColor : null,
        dotHidden: dot ? dot.getAttribute('aria-hidden') : null,
        hasKv: !!p.querySelector('.f-panels__kv'),
        hasTodoBlock: !!todoRow || !!p.querySelector('.f-panels__hint'),
        barW: bar ? Math.round(bar.getBoundingClientRect().width) : null,
        barFillW: bar && bar.firstElementChild
          ? Math.round(bar.firstElementChild.getBoundingClientRect().width) : null,
        panelOverflow: p.scrollWidth - p.clientWidth,
      });
    })()`),
  )
  check('右栏至少三块读数（待办 / Git / 运行）',
    (panels.titles ?? []).length >= 3, JSON.stringify(panels.titles))
  check('第一块是待办（工作面在前、机器面在后）',
    (panels.titles ?? [])[0]?.startsWith('待办') === true, JSON.stringify(panels.titles))
  check('标题里必有 Git 与 运行两块',
    (panels.titles ?? []).some((t) => t.startsWith('Git')) &&
      (panels.titles ?? []).some((t) => t.startsWith('运行')),
    JSON.stringify(panels.titles))
  check('右栏有三张指标卡（内存 / 运行时长 / 库体积）', panels.metrics?.length === 3, JSON.stringify(panels.metrics))
  check(
    '指标卡读数不撒谎（读不到显示 —，不显示 0）',
    (panels.metrics ?? []).every((m) => m.v && m.v !== '0 MB' && m.v !== ''),
    JSON.stringify(panels.metrics),
  )
  check(
    '状态有语义色圆点且不进无障碍树（文字才是第一通道）',
    panels.hasDot && solid(panels.dotColor) && panels.dotHidden === 'true',
    `color=${panels.dotColor} aria-hidden=${panels.dotHidden}`,
  )
  check('比例式读数仍在键值表里', panels.hasKv === true, JSON.stringify(panels.hasKv))
  /*
   * 右栏自己的滚动容器**不得横向溢出**：待办正文、git 路径都是长字符串，
   * 一行 `white-space: nowrap` 就能把 268px 的列顶到几千像素（本仓实测过同一形态：
   * 一条 767 字符的排队指令把主区隐式列顶到 6672px）。而整页 `scrollWidth` 不会超标
   * ——溢出被 `.f-panels` 自己的 `overflow: auto` 吸收了，页面上看不出被裁。
   */
  check(
    '右栏自身不横向溢出（长待办/长路径必须折行）',
    (panels.panelOverflow ?? 0) <= 1,
    `overflow=${panels.panelOverflow}px`,
  )

  // ---- ②′ 主区不得伸到右栏底下，排队条不得横向溢出（2026-11 真实缺陷）----
  //
  // 操作者报「右侧状态面板覆盖主聊天流内容 + 底部任务队列文本单行溢出截断」。
  // 真实根因不是浮层：一条 767 字符的排队指令（当时 `white-space: nowrap`）
  // 把 `.app__main` 的**隐式**栅格列从 680px 顶到 6672px，主区自己长到右栏底下。
  //
  // 为什么必须有这一条（静态门禁不够）：`narrowLayout` 只能证明「CSS 里写了
  // `grid-template-columns`」，证明不了「计算出来的主区宽等于它那一列」。
  // 而当时 `documentElement.scrollWidth == innerWidth`、`.f-composer__box`
  // 的 `scrollWidth == clientWidth` —— 上面那几条既有判据**全是绿的**，
  // 因为溢出被父级 `minmax(0,1fr)` 夹在 `.app__main` 内部裁掉了。
  //
  // 排队那一支必须先**找一条真的有排队的会话**：没排队的会话会让这一条静默跳过，
  // 而「跳过 = 绿」正是上表那类假绿的入口。
  const queuedSession = await evaluate(`(async () => {
    const r = await fetch('/api/sessions');
    if (!r.ok) return '';
    const list = await r.json();
    const hit = (list || []).find((s) => (s.queued ?? 0) > 0);
    return hit ? hit.id : '';
  })()`)
  if (queuedSession) {
    const cur = await evaluate('location.pathname')
    if (!String(cur).includes(queuedSession)) {
      await client.send('Page.navigate', { url: `${BASE.replace(/\/$/, '')}/s/${encodeURIComponent(queuedSession)}` }, sessionId)
      await sleep(4000)
    }
  }
  check(
    '找到一个有排队任务的会话（否则排队条那条判据会被静默跳过）',
    !!queuedSession,
    queuedSession ? `session=${queuedSession}` : '本机当前没有任何排队任务：这条判据本轮未取证',
  )
  const layout = JSON.parse(
    await evaluate(`(() => {
      const main = document.querySelector('.app__main');
      const body = document.querySelector('.app__body');
      const panels = document.querySelector('.f-panels');
      const scroll = document.querySelector('.f-thread__scroll');
      if (!main || !body) return JSON.stringify({ err: 'no-main' });
      const cs = getComputedStyle(body);
      /*
       * 判据一：主区**内部溢出**（scrollWidth − clientWidth）。
       *
       * 这是唯一能证伪的量。第一版判据写成「主区盒子宽 ≤ 它那一列」——那是同义反复：
       * 父级 .app__body 的 minmax(0,1fr) 已经把主区盒子夹住了，它永远等于列宽，
       * 不管内部炸成什么样。反向对照实测：把 5 处列夹住全部去掉 + 排队改回 nowrap
       * （= 缺陷原状），那条判据仍然 PASS，而真实读数是 mainScrollW=6686。
       *
       * 为什么 .f-thread__scroll / .f-queue 的 scrollWidth 也拦不住它：
       * 长文本撑开的是 .f-queue__list 的隐式轨道，溢出到 .f-queue 边界就被裁了，
       * 所以 queueOverflow 会跳到 5792，而 scrollOverflow（正文区）仍是 0。
       * 也就是说「量错容器」会同时产生假红和假绿，必须量主区本身。
       *
       * （本段故意不用反引号：它嵌在 JS 模板字符串里，反引号会提前闭合外层。）
       */
      const cols = cs.gridTemplateColumns.split(' ').filter(Boolean).map(parseFloat);
      const bodyW = Math.round(body.getBoundingClientRect().width);
      const mainW = Math.round(main.getBoundingClientRect().width);
      const mainCol = cols.length <= 1 ? bodyW : bodyW - (cols.reduce((a, b) => a + b, 0) - Math.max(...cols));
      const mainOverflow = main.scrollWidth - main.clientWidth;
      const panelsRect = panels && getComputedStyle(panels).display !== 'none' ? panels.getBoundingClientRect() : null;
      // 正文里有没有元素画到了右栏左边界之外（= 被右栏盖住）
      const intruders = [];
      if (scroll && panelsRect) {
        for (const el of scroll.children) {
          const r = el.getBoundingClientRect();
          if (r.width === 0 || r.height === 0) continue;
          if (r.right > panelsRect.left + 1) {
            intruders.push(String(el.className || el.tagName).slice(0, 40) + ' right=' + Math.round(r.right));
          }
        }
      }
      // 排队条：正文必须折行；每一条都不能横向溢出
      const texts = [...document.querySelectorAll('.f-queue__text')];
      const queueBad = [];
      for (const t of texts) {
        const ts = getComputedStyle(t);
        const item = t.closest('.f-queue__item');
        const ir = item ? item.getBoundingClientRect() : null;
        const tr = t.getBoundingClientRect();
        if (ts.whiteSpace !== 'normal') queueBad.push('white-space=' + ts.whiteSpace);
        if (item && item.scrollWidth > item.clientWidth + 1) {
          queueBad.push('item scroll ' + item.scrollWidth + '>' + item.clientWidth);
        }
        // 文本盒不得比容器宽（撑宽父级的形态）
        if (ir && tr.right > ir.right + 1) queueBad.push('text right ' + Math.round(tr.right) + '>' + Math.round(ir.right));
      }
      return JSON.stringify({
        cols, bodyW, mainCol, mainW, mainOverflow,
        panelsLeft: panelsRect ? Math.round(panelsRect.left) : null,
        mainRight: Math.round(main.getBoundingClientRect().right),
        intruders, queueCount: texts.length, queueBad,
      });
    })()`),
  )
  /*
   * 两条判据分工必须说清（否则很容易写成同义反复）：
   *
   * ① **主区内部不得溢出**（`scrollWidth > clientWidth`）——这一条才是真的守缺陷。
   *    缺陷原状实测 `mainOverflow=5783`，修好后 `0`。
   * ② **正文不得伸到右栏左边界右边**——这一条守「看起来被右栏盖住」的观感，
   *    但它单独不可靠：缺陷原状下 `intruders=[]`（溢出早就被 `.f-thread__scroll`
   *    的内部裁切挡住了，没有任何元素真的画到右栏上），所以**不能只留这一条**。
   *
   * 而「主区盒子宽 ≤ 它那一列」是**同义反复**，已删：父级 `.app__body` 的
   * `minmax(0,1fr)` 早就夹住了盒子，缺陷原状下它照样 PASS。
   */
  check(
    '主区内部不溢出（scrollWidth ≤ clientWidth）',
    layout.err ? false : layout.mainOverflow <= 1,
    layout.err ??
      `mainOverflow=${layout.mainOverflow} main=${layout.mainW} 应为≈${Math.round(layout.mainCol)} ` +
        `body=${layout.bodyW} cols=${JSON.stringify(layout.cols)}`,
  )
  check(
    '正文没有伸到右栏底下（右栏是栅格列，不是浮层）',
    (layout.intruders ?? []).length === 0,
    (layout.intruders ?? []).join(' | ') || `panels.left=${layout.panelsLeft}`,
  )
  check(
    layout.queueCount ? '排队条：正文折行且不横向溢出' : '排队条：当前会话无排队任务（跳过读数）',
    layout.queueCount === 0 || (layout.queueBad ?? []).length === 0,
    layout.queueCount === 0 ? 'no-queue' : (layout.queueBad ?? []).join(' | ') || `${layout.queueCount} 条`,
  )

  // ---- ③ 设置弹窗：固定列栅格 + 单位内嵌 + ⓘ 浮层 + 底栏 ----
  await evaluate(`(() => {
    const b = [...document.querySelectorAll('button')].find((x) => (x.textContent || '').trim() === '设置');
    if (b) b.click();
    return !!b;
  })()`)
  await sleep(2000)

  const set1 = JSON.parse(
    await evaluate(`(() => {
      const body = document.querySelector('.f-set__body');
      if (!body) return JSON.stringify({ err: 'no-settings' });
      // 「提问超时」字段：单位必须落在 input 的矩形内
      const input = body.querySelector('#set-ask-timeout');
      const field = input ? input.closest('.u-field') : null;
      const unit = field ? field.querySelector('.u-field__unit') : null;
      const ir = input ? input.getBoundingClientRect() : null;
      const ur = unit ? unit.getBoundingClientRect() : null;
      const label = field ? field.querySelector('.u-field__label') : null;
      const info = field ? field.querySelector('summary.u-field__info') : null;
      const foot = document.querySelector('.f-set__foot');
      const saved = document.querySelector('.f-set__saved');
      const done = foot ? [...foot.querySelectorAll('button')].map((b) => (b.textContent || '').trim()) : [];
      return JSON.stringify({
        unitInside: !!(ir && ur && ur.left >= ir.left && ur.right <= ir.right + 1 && ur.top >= ir.top - 1 && ur.bottom <= ir.bottom + 1),
        unitText: unit ? unit.textContent : null,
        unitPointerEvents: unit ? getComputedStyle(unit).pointerEvents : null,
        labelText: label ? label.textContent : null,
        hasInfo: !!info,
        infoTitle: info ? info.getAttribute('title') : null,
        savedMinWidth: saved ? getComputedStyle(saved).minWidth : null,
        savedText: saved ? saved.textContent : null,
        doneButtons: done,
      });
    })()`),
  )
  check('单位显示在输入框**内部**右端', set1.unitInside === true, `unit=${set1.unitText} label=${set1.labelText}`)
  check('单位不吃点击（pointer-events: none）', set1.unitPointerEvents === 'none', set1.unitPointerEvents)
  check('说明收进 ⓘ，且带悬停预览', set1.hasInfo === true && !!set1.infoTitle, set1.infoTitle)
  check(
    '底栏有显式「完成」出口，回执有固定占位（不抖动）',
    (set1.doneButtons ?? []).includes('完成') && parseFloat(set1.savedMinWidth) > 0,
    `buttons=${JSON.stringify(set1.doneButtons)} savedMinWidth=${set1.savedMinWidth}`,
  )

  // ⓘ 展开：说明浮起来，**不得**推动后续字段（行与行对齐的前提）
  const expand = JSON.parse(
    await evaluate(`(() => {
      const body = document.querySelector('.f-set__body');
      const input = body.querySelector('#set-ask-timeout');
      const field = input.closest('.u-field');
      const next = field.nextElementSibling;
      const before = next ? Math.round(next.getBoundingClientRect().top) : null;
      const info = field.querySelector('summary.u-field__info');
      info.click();
      const hint = field.querySelector('p.u-field__hint');
      const after = next ? Math.round(next.getBoundingClientRect().top) : null;
      const hr = hint ? hint.getBoundingClientRect() : null;
      const cs = hint ? getComputedStyle(hint) : null;
      return JSON.stringify({
        before, after,
        position: cs ? cs.position : null,
        visible: hr ? Math.round(hr.height) > 0 : false,
        zIndex: cs ? cs.zIndex : null,
        shadow: cs ? cs.boxShadow : null,
        text: hint ? hint.textContent.slice(0, 40) : null,
      });
    })()`),
  )
  check(
    'ⓘ 展开的说明是浮层（绝对定位 + 有高度）',
    expand.position === 'absolute' && expand.visible === true,
    `position=${expand.position} height>0=${expand.visible} z=${expand.zIndex}`,
  )
  check(
    'ⓘ 展开**不推动**后续字段（对齐不被破坏）',
    expand.before === expand.after,
    `next field top: ${expand.before} → ${expand.after}`,
  )
  check('浮层有阴影（与底区分开，不只靠边框）', !!expand.shadow && expand.shadow !== 'none', String(expand.shadow).slice(0, 60))

  // 弹窗与容器不同色（浮层感）
  const layered = JSON.parse(
    await evaluate(`(() => {
      const modal = document.querySelector('.u-modal');
      const panel = document.querySelector('.f-sidebar') || document.querySelector('.f-panels');
      const mcs = modal ? getComputedStyle(modal) : null;
      const pcs = panel ? getComputedStyle(panel) : null;
      return JSON.stringify({
        modalBg: mcs ? mcs.backgroundColor : null,
        panelBg: pcs ? pcs.backgroundColor : null,
        modalShadow: mcs ? mcs.boxShadow : null,
      });
    })()`),
  )
  check(
    '弹窗背景与容器不同色（有深度差，不只靠 1px 边框）',
    !!layered.modalBg && layered.modalBg !== layered.panelBg,
    `modal=${layered.modalBg} panel=${layered.panelBg}`,
  )
  check('弹窗带阴影', !!layered.modalShadow && layered.modalShadow !== 'none', String(layered.modalShadow).slice(0, 60))

  // ---- ④ 固定列栅格：在「模型 → 编辑端点」子弹窗里取证 ----
  /*
   * 为什么取样点搬到这里（2026-11-25）：
   *
   * 原来取的是通用分区里第一个 `.f-set__grid--fixed`——那两处（「提问」「持久目标」）
   * 都写成 `cols={2}` 却各只有一个字段，于是那个输入框只占半宽（实测 565/1146），
   * 与同页整宽的「程序路径」并排看就是「这行怎么短了一截」。修成单列之后，
   * 页面第一个固定栅格只剩一个子项，「排成 2 列」这条判据就失去了取证对象。
   *
   * 判据要守的仍然是「多字段行真的排成两列、两个字段同 y 不同 x」。真正有这个形态
   * 的是模型端点表单（显示名称 / Model ID），所以改为显式打开那个子弹窗再量——
   * 这也顺带证明了第二层弹窗能开（嵌套弹窗的 Esc 栈另有 `modalEsc` 守着）。
   *
   * **取哪一个 `.u-modal`（2026-12 修正取证指针）**：设置页自己就是一个 `.u-modal`
   * （`.u-modal--xl.f-set`），编辑端点子弹窗是排在它**之后**的 `.u-modal--md`。原先
   * 写 `document.querySelector('.u-modal')` 拿到的是设置弹窗，而设置弹窗在「模型」分区下
   * 一个固定栅格都没有 → 三项判据永久假红（实测 `fixedInside=0`，子弹窗里是
   * `f-set__group-body` 下的 `346px 346px` / 两个子项）。改成取**最后一个**（最上层）。
   *
   * 反向对照：把点「编辑」那一步改成不点 → 报 `no-fixed-grid`（因为此时文档里唯一的
   * 栅格也不存在了）；把 `Grid cols={2}` 改成 `cols={1}` → 报「排成 2 列」失败，
   * `grid-template-columns` 只剩一段宽度。
   */
  const openedModel = await evaluate(`(async () => {
    history.pushState({}, '', '/settings/models');
    window.dispatchEvent(new PopStateEvent('popstate'));
    await new Promise((r) => setTimeout(r, 1500));
    const btn = [...document.querySelectorAll('.f-set__model button')]
      .find((b) => (b.textContent || '').trim() === '编辑');
    if (!btn) return 'no-edit-button';
    btn.click();
    await new Promise((r) => setTimeout(r, 900));
    return document.querySelector('.u-modal') ? 'ok' : 'no-modal';
  })()`)
  check('模型分区：能打开「编辑端点」子弹窗（固定列栅格的取证点）', openedModel === 'ok', openedModel)

  const grid2 = JSON.parse(
    await evaluate(`(() => {
      const modals = [...document.querySelectorAll('.u-modal')];
      const modal = modals.length ? modals[modals.length - 1] : null;
      const grid = modal ? modal.querySelector('.f-set__grid--fixed') : null;
      if (!grid) return JSON.stringify({ err: 'no-fixed-grid', modals: modals.length });
      const cols = getComputedStyle(grid).gridTemplateColumns;
      const fields = [...grid.children].slice(0, 2).map((n) => {
        const r = n.getBoundingClientRect();
        return { x: Math.round(r.left), y: Math.round(r.top) };
      });
      return JSON.stringify({ cols, fields });
    })()`),
  )
  const colCount = (grid2.cols ?? '').split(' ').filter(Boolean).length
  check('编辑端点表单有固定列栅格', !!grid2.cols, grid2.err ?? grid2.cols)
  check('固定列栅格真的排成 2 列', colCount === 2, `grid-template-columns=${grid2.cols}`)
  check(
    '同一行两个字段的 y 相同、x 不同（这才是「对齐」）',
    grid2.fields?.length === 2 && grid2.fields[0].y === grid2.fields[1].y && grid2.fields[0].x !== grid2.fields[1].x,
    JSON.stringify(grid2.fields),
  )
  // 关掉子弹窗，回到设置主弹窗（后面的三档宽度检查要量主弹窗的正文）
  await evaluate(`(() => {
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    return true;
  })()`)
  await sleep(700)

  // 三档宽度：设置弹窗与主界面都不横向溢出（本轮加了固定列栅格与工具栏，最容易在这里翻车）
  for (const w of [390, 901, 1200]) {
    await client.send('Emulation.setDeviceMetricsOverride', { width: w, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId)
    await sleep(700)
    const bad = JSON.parse(
      await evaluate(`(() => {
        const body = document.querySelector('.f-set__body');
        const box = document.querySelector('.f-composer__box');
        const out = [];
        if (body && body.scrollWidth > body.clientWidth + 1) out.push('settings:' + body.scrollWidth + '>' + body.clientWidth);
        if (box && box.scrollWidth > box.clientWidth + 1) out.push('composer:' + box.scrollWidth + '>' + box.clientWidth);
        const page = document.documentElement.scrollWidth - window.innerWidth;
        if (page > 0) out.push('page+' + page);
        return JSON.stringify(out);
      })()`),
    )
    check(`${w}px：设置正文与输入区都不横向溢出`, bad.length === 0, bad.join(' | '))
  }
  await client.send('Emulation.clearDeviceMetricsOverride', {}, sessionId)
  await sleep(500)

  const errs = await evaluate('window.__ERRS__ || []')
  check('全程零页面异常', errs.length === 0, JSON.stringify(errs))
  check('全程零 console.error', consoleErrors.length === 0, consoleErrors.slice(0, 3).join(' | ').slice(0, 600))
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
