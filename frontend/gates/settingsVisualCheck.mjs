// 设置页打磨的**真实浏览器**验证（2026-11）。
//
// 与既有两支探针的分工：
// - `dom-check.mjs` 验既有契约（弹窗形态 / 六分区 / 高度恒定 / Esc / 三档宽度不溢出）；
// - `ui-polish-check.mjs` 验上一轮那批（固定列栅格 / 单位内嵌 / ⓘ 浮层 / 三张指标卡）；
// - **本文**验这一轮新修的东西，而且必须是浏览器里**量出来**的事实。
//
// 为什么这些量必须靠真浏览器（静态门禁只能证明「声明存在」，证明不了「看起来对」）：
//   · 「标题层级可辨」= 三级字号的**计算值**严格递减（解析 var() 链的结果）；
//   · 「分区是卡片」= 相邻两块之间的 `getBoundingClientRect` 有间隔 + 边框宽度 > 0；
//   · 「可点尺寸够」= 逐个控件的 `width/height` 实测值（不能只查 CSS 声明：
//      `.u-btn--sm` 的 `min-height` 会被 `.u-btn` 的 `padding` 与行高共同影响结果）；
//   · 「焦点有第二通道」= focus 前后的 `outline-width` 计算值（`:focus-visible`
//      在脚本 `.focus()` 下**不触发**，必须用真实键盘 Tab 才能测到 —— 本文件用
//      `Input.dispatchKeyEvent` 发 Tab）；
//   · 「滑块不是空输入框」= `.f-set__range` 的 `appearance` / `border-width` /
//      `background-color` 计算值 + 伪元素拇指的实测宽度；
//   · 「窄屏导航放得下」= 六项右端 vs 容器右边（390px 下修前溢出 18px）。
//
// ## 界面缩放（`<html>` 的 `zoom`）与「量到的是什么单位」
//
// 2026-12 起 `<html>` 上默认带 `zoom: 1.1`（设置页「界面缩放」，缺省 110%）。
// 它改变取数口径，是本文件最容易集体假红的地方：
//
//   · `getBoundingClientRect()` 返回**视觉**像素（布局值 × zoom）；
//   · `getComputedStyle()` 的 `width` / `border-width` 返回**布局**像素（不乘 zoom）。
//
// 混着比就是拿放大后的数去比没放大的数。实测症状：`.f-set__nav-item` 的
// `border-left: 2px` 报成 `1.81818px`（= 2 / 1.1），而屏幕上它比 2px **更粗**（2.2px）——
// 判据 `parseFloat(w) >= 2` 于是假红两条（选中态强调条、未选中项的 transparent 占位）。
//
// 规矩：**要么两边都取 rect，要么把 computed 的值乘回当前 zoom 再比。阈值一律不动**——
// 阈值表达的是「视觉上至少 N px」，这个语义在四档缩放下都不该变。
//   · 强调条：`parseFloat(borderLeftWidth) * zoom >= 2`
//   · 图标：字形墨迹（文本 Range 的 rect）vs 图标格子（span 的 rect），两边都是视觉像素
//
// 反向对照（每条都真跑过）：
//   · 把 `.f-set__nav-item` 的 `border-left` 改成 `1px` → 乘以 1.1 得 1.1 < 2 → 强调条那条红；
//   · 把未选中项的占位改成 `border-left: none`（去掉 transparent 占位）→ 占位那条红；
//   · 把 `.f-set__nav-ico` 的 `width` 改小到 `0.7em` → 墨迹 12.5 > 格子 10.6 → 图标那条红。
//   **不许**把 2 改成 1.8 或删断言：那等于承认「2px 强调条」这条判据不成立。
//
// 用法：node frontend/gates/settingsVisualCheck.mjs [base]
//   base 省略时指向 http://127.0.0.1:7610/（线上实例）
//   改前端源码但还没部署时，先 `cd frontend && npm run dev`，再传 http://localhost:5174/
//
// 退出码：0 全过；1 有失败项。
// 与 `ui-polish-check` 同理**不进** `npm test`：它要求一个在跑的服务，而门禁必须能离线全绿。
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
const PORT = Number(process.env.SETTINGS_VISUAL_PORT || 9351)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

const dir = mkdtempSync(path.join(tmpdir(), 'coder-settings-visual-'))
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
    '--force-device-scale-factor=1',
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
  client.on('Runtime.consoleAPICalled', (p) => {
    if (p.type === 'error') consoleErrors.push((p.args || []).map((a) => a.value ?? a.description ?? '').join(' '))
  })

  const evaluate = async (expr) => {
    const r = await client.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, sessionId)
    if (r.exceptionDetails) {
      throw new Error(`eval 失败: ${r.exceptionDetails.text} ${r.exceptionDetails.exception?.description ?? ''} :: ${expr.slice(0, 200)}`)
    }
    return r.result.value
  }

  await client.send('Page.navigate', { url: BASE }, sessionId)
  await sleep(5000)

  // 打开一个会话（设置按工作区解析）
  const opened = await evaluate(`(async () => {
    const rows = [...document.querySelectorAll('.f-sidebar__row')];
    if (!rows.length) return 'no-session';
    rows[0].click();
    await new Promise((r) => setTimeout(r, 2500));
    return document.querySelector('textarea') ? 'ok' : 'no-composer';
  })()`)
  check('能打开一个会话（设置按工作区解析，需要 cwd）', opened === 'ok', opened)

  const openTab = async (tab) => {
    await evaluate(`(() => {
      const a = document.createElement('a');
      a.href = '/settings/${tab}';
      document.body.appendChild(a); a.click(); a.remove();
      return true;
    })()`)
    for (let i = 0; i < 40; i++) {
      if (await evaluate(`!!document.querySelector('.f-set__body')`)) break
      await sleep(250)
    }
    await sleep(900)
  }

  await openTab('general')

  // ---- ① 标题层级：三级字号严格递减 ----
  const titles = JSON.parse(
    await evaluate(`(() => {
      const px = (sel) => {
        const el = document.querySelector(sel);
        return el ? parseFloat(getComputedStyle(el).fontSize) : null;
      };
      return JSON.stringify({
        h2: px('.f-set__head h2'),
        h3: px('.f-set__section h3'),
        label: px('.u-field__label'),
        h2Text: (document.querySelector('.f-set__head h2') || {}).textContent,
      });
    })()`),
  )
  check(
    '三级标题字号严格递减（页面 > 分区 > 字段）',
    titles.h2 > titles.h3 && titles.h3 > titles.label,
    `h2=${titles.h2} h3=${titles.h3} label=${titles.label}`,
  )

  // ---- ② 分区是卡片：边框 + 底色 + 块间有间隔 ----
  const cards = JSON.parse(
    await evaluate(`(() => {
      const secs = [...document.querySelectorAll('.f-set__section')];
      if (!secs.length) return JSON.stringify({ err: 'no-section' });
      const first = secs[0];
      const cs = getComputedStyle(first);
      const body = document.querySelector('.f-set__body');
      const bcs = body ? getComputedStyle(body) : null;
      const gaps = [];
      for (let i = 1; i < secs.length; i++) {
        gaps.push(Math.round(secs[i].getBoundingClientRect().top - secs[i - 1].getBoundingClientRect().bottom));
      }
      const head = first.querySelector('.f-set__sec-head');
      return JSON.stringify({
        count: secs.length,
        borderTop: cs.borderTopWidth,
        bg: cs.backgroundColor,
        bodyBg: bcs ? bcs.backgroundColor : null,
        gaps,
        headBorderBottom: head ? getComputedStyle(head).borderBottomWidth : null,
      });
    })()`),
  )
  check(
    '分区是卡片：有 1px 边框 + 独立底色（不是一片平铺文字）',
    parseFloat(cards.borderTop) > 0 && !!cards.bg && cards.bg !== cards.bodyBg,
    `border=${cards.borderTop} bg=${cards.bg} bodyBg=${cards.bodyBg}`,
  )
  check(
    '分区标题与正文之间有一条分隔线（标题 = 表头）',
    parseFloat(cards.headBorderBottom) > 0,
    `sec-head border-bottom=${cards.headBorderBottom}`,
  )
  check(
    '相邻分区之间留有间距（块与块分得开）',
    (cards.gaps ?? []).every((g) => g >= 8),
    `gaps=${JSON.stringify(cards.gaps)}`,
  )

  // ---- ③ 可点尺寸：所有控件 ≥ 24px ----
  const targets = JSON.parse(
    await evaluate(`(() => {
      const pick = (sel, name) => {
        const el = document.querySelector(sel);
        if (!el) return { name, absent: true };
        const r = el.getBoundingClientRect();
        return { name, w: Math.round(r.width), h: Math.round(r.height) };
      };
      const all = [...document.querySelectorAll('.f-set button, .u-modal__head button')].map((b) => {
        const r = b.getBoundingClientRect();
        return { t: (b.textContent || '').trim().slice(0, 8), cls: b.className.slice(0, 32), w: Math.round(r.width), h: Math.round(r.height) };
      });
      return JSON.stringify({
        close: pick('.u-modal__x', '关闭'),
        icon: pick('.u-btn--icon', '步进'),
        sm: pick('.u-btn--sm', '小按钮'),
        sw: pick('.f-set__switch', '开关'),
        navItem: pick('.f-set__nav-item', '导航项'),
        small: all.filter((x) => x.h < 24),
      });
    })()`),
  )
  const tooSmall = [targets.close, targets.icon, targets.sm, targets.sw, targets.navItem]
    .filter((x) => x && !x.absent)
    .filter((x) => x.h < 24 || x.w < 24)
  check(
    '五类控件的实测尺寸都 ≥ 24×24（WCAG 2.5.8）',
    tooSmall.length === 0,
    tooSmall.length ? JSON.stringify(tooSmall) : JSON.stringify({ close: targets.close, icon: targets.icon, sw: targets.sw }),
  )
  check(
    '弹窗内**没有任何**按钮低于 24px 高',
    (targets.small ?? []).length === 0,
    (targets.small ?? []).map((x) => `${x.cls}(${x.t})=${x.w}×${x.h}`).join(' | ') || '全部达标',
  )

  // ---- ④ 键盘焦点有第二通道（真实 Tab 触发 :focus-visible） ----
  //
  // 必须用真实键盘事件：脚本 `el.focus()` 不触发 `:focus-visible`（Chrome 的
  // 启发式判定「这次聚焦是否来自键盘」），于是测出来永远是 `outline: none`——
  // 那是探针的假红，不是被检代码的缺陷。
  await evaluate(`(() => {
    // 从搜索框开始 Tab（它是弹窗里第一个可聚焦件，Tab 的第一站就是它之后的输入框）
    const s = document.querySelector('.f-set__search-input');
    if (s) s.focus();
    return true;
  })()`)
  const tab = async (n = 1) => {
    for (let i = 0; i < n; i++) {
      await client.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 }, sessionId)
      await client.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 }, sessionId)
      await sleep(120)
    }
  }
  await tab(6)
  const focusRing = JSON.parse(
    await evaluate(`(() => {
      const el = document.activeElement;
      const cs = el ? getComputedStyle(el) : null;
      return JSON.stringify({
        tag: el ? el.tagName : null,
        id: el ? (el.id || null) : null,
        cls: el ? String(el.className).slice(0, 40) : null,
        outlineStyle: cs ? cs.outlineStyle : null,
        outlineWidth: cs ? cs.outlineWidth : null,
        borderColor: cs ? cs.borderTopColor : null,
      });
    })()`),
  )
  const isInput = /INPUT|SELECT|TEXTAREA/.test(focusRing.tag ?? '')
  check(
    '键盘 Tab 到的控件有实心焦点环（不只 1px 边框变色）',
    !isInput || (focusRing.outlineStyle === 'solid' && parseFloat(focusRing.outlineWidth) >= 2),
    JSON.stringify(focusRing),
  )

  // ---- ⑤ 字号滑块是滑轨，不是空输入框 ----
  //
  // 拇指与轨道是**阴影树里的伪元素**：`getComputedStyle(el, '::-webkit-slider-thumb')`
  // 在 Chrome 里恒返回父元素的样式（实测 `thumb=rgba(0,0,0,0)`、`trackH=24px` 而
  // 真轨道是 4px）—— 拿它当判据会得到一条永远红的假红。
  // 唯一可靠的判据是**截图取像素**：滑轨那一行必须出现强调色/轨道色，
  // 而不是「与容器同色的空条」。见下面的 `Page.captureScreenshot` 判据。
  const slider = JSON.parse(
    await evaluate(`(() => {
      const el = document.querySelector('#set-font');
      if (!el) return JSON.stringify({ err: 'no-slider' });
      const cs = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      return JSON.stringify({
        w: Math.round(r.width), h: Math.round(r.height),
        left: Math.round(r.left), top: Math.round(r.top),
        appearance: cs.appearance,
        borderWidth: cs.borderTopWidth,
        bg: cs.backgroundColor,
      });
    })()`),
  )
  check('字号滑块不是空输入框：没边框、底色透明', slider.borderWidth === '0px' && /transparent|rgba\(0, 0, 0, 0\)/.test(slider.bg ?? ''), `border=${slider.borderWidth} bg=${slider.bg}`)
  check('字号滑块关掉了原生外观（三套主题一致）', slider.appearance === 'none', slider.appearance)
  check('字号滑块的轨道高度是 24px 的可抓区（拇指 16px 能居中）', slider.h >= 24, `h=${slider.h}`)

  // 像素判据：沿轨道中线横向采样，必须出现**两种以上**颜色
  // （轨道色 + 已走过段/拇指色）。全同色 = 轨道没画出来（原生外观关掉而没自绘的形态）。
  const shotB64 = (await client.send('Page.captureScreenshot', { format: 'png' }, sessionId)).data
  const colors = JSON.parse(
    await evaluate(`(async () => {
      const el = document.querySelector('#set-font');
      if (!el) return JSON.stringify({ err: 'no-slider' });
      const r = el.getBoundingClientRect();
      const y = Math.round(r.top + r.height / 2);
      const x0 = Math.round(r.left) + 4;
      const x1 = Math.round(r.right) - 4;
      const img = new Image();
      img.src = 'data:image/png;base64,${shotB64}';
      await img.decode();
      const cv = document.createElement('canvas');
      cv.width = img.naturalWidth; cv.height = img.naturalHeight;
      const ctx = cv.getContext('2d');
      ctx.drawImage(img, 0, 0);
      const px = ctx.getImageData(x0, y, Math.max(1, x1 - x0), 1).data;
      const counts = new Map();
      for (let i = 0; i < px.length; i += 4) {
        const k = px[i] + ',' + px[i + 1] + ',' + px[i + 2];
        counts.set(k, (counts.get(k) || 0) + 1);
      }
      const top = [...counts.entries()].sort((a, b) => b[1] - a[1]).slice(0, 5);
      return JSON.stringify({ distinct: counts.size, top, y, x0, x1, imgW: img.naturalWidth });
    })()`),
  )
  check(
    '滑轨真的画出来了（轨道那一行有 ≥2 种颜色，不是一条空透明带）',
    (colors.distinct ?? 0) >= 2,
    `distinct=${colors.distinct} top=${JSON.stringify((colors.top ?? []).slice(0, 3))}`,
  )

  // ---- ⑥ 导航选中态有形状通道 ----
  const navActive = JSON.parse(
    await evaluate(`(() => {
      const active = document.querySelector('.f-set__nav-item--active');
      const idle = [...document.querySelectorAll('.f-set__nav-item')].find((b) => b !== active);
      if (!active || !idle) return JSON.stringify({ err: 'no-active' });
      const a = getComputedStyle(active);
      const i = getComputedStyle(idle);
      /*
       * 界面缩放：computed style 的宽度是**布局**像素，而它会先被 <html> 的 zoom
       * 视觉放大一次（2px 在 110% 下报 1.81818px，屏幕上却更粗 = 2.2px）。
       * 判据要的是「视觉至少 2px」，所以乘回当前 zoom 再比，阈值 2 不动。
       * 反向对照见文件头（border-left 改 1px → 1.1 仍红）。
       * 注意本段在模板字符串里：注释中不能出现反引号（会在行内终止模板串）。
       */
      const z = parseFloat(getComputedStyle(document.documentElement).zoom) || 1;
      return JSON.stringify({
        zoom: z,
        activeBorderLeft: a.borderLeftWidth + ' ' + a.borderLeftColor,
        idleBorderLeft: i.borderLeftWidth + ' ' + i.borderLeftColor,
        activeVisual: Math.round(parseFloat(a.borderLeftWidth) * z * 1000) / 1000,
        idleVisual: Math.round(parseFloat(i.borderLeftWidth) * z * 1000) / 1000,
        activeBg: a.backgroundColor,
        idleBg: i.backgroundColor,
      });
    })()`),
  )
  check(
    '导航选中态有左侧强调条（第二通道，不只换底色）',
    navActive.activeVisual >= 2 && navActive.activeBorderLeft !== navActive.idleBorderLeft,
    `active=${navActive.activeBorderLeft}（视觉 ${navActive.activeVisual}px @zoom ${navActive.zoom}）` +
      ` idle=${navActive.idleBorderLeft}`,
  )
  check(
    '未选中项有同宽 transparent 占位（点一下不会位移）',
    navActive.idleVisual >= 2,
    `${navActive.idleBorderLeft}（视觉 ${navActive.idleVisual}px @zoom ${navActive.zoom}）`,
  )

  // ---- ⑦ 导航图标是普通符号字形（不是彩色 emoji） ----
  const icons = JSON.parse(
    await evaluate(`(() => {
      const z = parseFloat(getComputedStyle(document.documentElement).zoom) || 1;
      const els = [...document.querySelectorAll('.f-set__nav-ico')];
      return JSON.stringify(els.map((e) => {
        const t = (e.textContent || '').trim();
        const cp = t ? t.codePointAt(0) : 0;
        const cell = e.getBoundingClientRect().width;
        /*
         * 字形占多宽必须看**文本自身**的盒子：这个 span 有显式 width: 1.2em，
         * 它的 rect 恒等于格子宽——拿 rect 去比 computed style 的 width
         * 比的是同一个数的「视觉 px vs 布局 px」，110% 下必然得出 16.5 > 15 的假红。
         * 真实失败形态是「字形比格子宽，压到相邻标签上」，所以量 Range 的墨迹盒子。
         * 注意本段在模板字符串里：注释中不能出现反引号。
         */
        const rg = document.createRange();
        rg.selectNodeContents(e);
        const ink = rg.getBoundingClientRect().width;
        return {
          ch: t,
          cp: cp.toString(16),
          cell: Math.round(cell * 10) / 10,
          ink: Math.round(ink * 10) / 10,
          cssWidth: getComputedStyle(e).width,
          zoom: z,
        };
      }));
    })()`),
  )
  /*
   * 分区数**不写死**，与导航项数对照。
   *
   * 角色分区删除后分区回到六个；这里必须与 `SETTINGS_TABS` 同步：
   * 探针从此每次都红，红的原因（「图标数不对」）却与真正的改动毫无关系——
   * 这类「判据自己过期」的红最贵，它训练人忽略这个脚本。写死 7 只是把同一个
   * 问题推到下次加分区时。
   *
   * 判据改成两条各自成立的断言：① 每个导航项都有图标（数量自洽）；
   * ② 每颗图标都非空。「分区一共几个」由 `settingsContract` ④ 对着
   * `SETTINGS_TABS` 钉住，不该在这里再抄一份。
   */
  const navItems = await evaluate(`document.querySelectorAll('.f-set__nav-item').length`)
  check(
    '每个导航项都有一颗图标（数量与导航项自洽）',
    icons.length > 0 && icons.length === navItems && icons.every((i) => i.cp && i.cp !== '0'),
    `icons=${icons.length} navItems=${navItems} ${JSON.stringify(icons.map((i) => i.ch))}`,
  )
  check(
    '导航图标不是 emoji（U+1F300+ 是彩色位图，不跟随 color、宽度是符号的两倍）',
    icons.every((i) => parseInt(i.cp, 16) < 0x1f000),
    icons.map((i) => `${i.ch}=U+${i.cp.toUpperCase()}`).join(' '),
  )
  check(
    '字形不溢出图标格子（溢出会压到相邻标签上）',
    icons.every((i) => i.ink <= i.cell + 1),
    icons
      .map((i) => `${i.ch}: 字 ${i.ink} / 格 ${i.cell}（css ${i.cssWidth}，zoom ${i.zoom}）`)
      .join(' '),
  )

  // ---- ⑧ 搜索空态给下一步 ----
  await evaluate(`(() => {
    const i = document.querySelector('.f-set__search-input');
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    set.call(i, 'zzzz');
    i.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  })()`)
  await sleep(500)
  const empty = JSON.parse(
    await evaluate(`(() => {
      const sug = [...document.querySelectorAll('.f-set__nav-suggest')];
      return JSON.stringify({
        count: sug.length,
        labels: sug.map((b) => (b.textContent || '').trim()),
        clickable: sug.every((b) => b.tagName === 'BUTTON'),
        h: sug.map((b) => Math.round(b.getBoundingClientRect().height)),
      });
    })()`),
  )
  check(
    '搜索无结果时给出可点的分区入口（不能只报「没有匹配」）',
    empty.count >= 2 && empty.clickable,
    `count=${empty.count} labels=${JSON.stringify(empty.labels)}`,
  )
  check('建议入口的可点高度也 ≥ 24px', (empty.h ?? []).every((h) => h >= 24), JSON.stringify(empty.h))
  // 点一个建议入口应当真的换分区
  const jumped = await evaluate(`(async () => {
    const b = document.querySelector('.f-set__nav-suggest');
    if (!b) return false;
    b.click();
    await new Promise((r) => setTimeout(r, 800));
    return !document.querySelector('.f-set__nav-suggest');
  })()`)
  check('点建议入口真的换到那个分区（不是装饰）', jumped === true, String(jumped))

  // ---- ⑨ 窄屏：导航放得下、底栏不吃高度 ----
  for (const w of [390, 560, 901]) {
    await client.send('Emulation.setDeviceMetricsOverride', { width: w, height: 844, deviceScaleFactor: 1, mobile: false }, sessionId)
    await sleep(700)
    await openTab('general')
    const narrow = JSON.parse(
      await evaluate(`(() => {
        const nav = document.querySelector('.f-set__nav');
        const items = [...document.querySelectorAll('.f-set__nav-item')];
        const last = items[items.length - 1];
        const foot = document.querySelector('.u-modal__foot');
        const body = document.querySelector('.f-set__body');
        const nr = nav.getBoundingClientRect();
        return JSON.stringify({
          lastRight: last ? Math.round(last.getBoundingClientRect().right) : null,
          navRight: Math.round(nr.right),
          navOverflow: nav.scrollWidth - nav.clientWidth,
          footH: foot ? Math.round(foot.getBoundingClientRect().height) : null,
          bodyOverflow: body ? body.scrollWidth - body.clientWidth : null,
          savedVisible: !!document.querySelector('.f-set__saved'),
        });
      })()`),
    )
    check(
      `${w}px：导航六项全部放得下（末项不被裁）`,
      narrow.lastRight <= narrow.navRight + 1,
      `lastRight=${narrow.lastRight} navRight=${narrow.navRight} overflow=${narrow.navOverflow}`,
    )
    check(
      `${w}px：底栏不超过 52px（说明句在窄屏已隐藏）`,
      narrow.footH <= 52,
      `footH=${narrow.footH} savedVisible=${narrow.savedVisible}`,
    )
    check(`${w}px：正文不横向溢出`, narrow.bodyOverflow <= 1, `overflow=${narrow.bodyOverflow}`)
  }
  await client.send('Emulation.clearDeviceMetricsOverride', {}, sessionId)
  await sleep(500)

  // ---- ⑩ 长说明可收窄且能展开回全文 ----
  await openTab('extensions')
  const clamp = JSON.parse(
    await evaluate(`(async () => {
      const el = document.querySelector('.f-set__clamp');
      if (!el) return JSON.stringify({ absent: true });
      const before = { h: Math.round(el.getBoundingClientRect().height), open: el.classList.contains('f-set__clamp--open') };
      const btn = el.parentElement.querySelector('.f-set__clamp-btn');
      const btnLabel = btn ? (btn.textContent || '').trim() : null;
      const ariaBefore = btn ? btn.getAttribute('aria-expanded') : null;
      if (btn) btn.click();
      await new Promise((r) => setTimeout(r, 400));
      const el2 = document.querySelector('.f-set__clamp');
      const after = { h: Math.round(el2.getBoundingClientRect().height), open: el2.classList.contains('f-set__clamp--open') };
      const btn2 = el2.parentElement.querySelector('.f-set__clamp-btn');
      return JSON.stringify({
        before, after, btnLabel, ariaBefore,
        ariaAfter: btn2 ? btn2.getAttribute('aria-expanded') : null,
        btnLabelAfter: btn2 ? (btn2.textContent || '').trim() : null,
        display: getComputedStyle(el2).display,
      });
    })()`),
  )
  if (clamp.absent) {
    console.log('  --  长说明收窄：本机没有长到溢出的说明行，跳过（属数据状态）')
  } else {
    check(
      '长说明收起态是限行的（高度小于展开态）',
      clamp.before.h < clamp.after.h,
      `${clamp.before.h} → ${clamp.after.h}`,
    )
    check(
      '展开后 display 换回 block（这是关掉 line-clamp 的唯一手段）',
      clamp.display === 'block',
      `${clamp.display}`,
    )
    check(
      '展开/收起是真按钮且 aria-expanded 跟着变',
      clamp.btnLabel === '展开全文' && clamp.ariaBefore === 'false' && clamp.ariaAfter === 'true' && clamp.btnLabelAfter === '收起',
      `${clamp.btnLabel}(${clamp.ariaBefore}) → ${clamp.btnLabelAfter}(${clamp.ariaAfter})`,
    )
  }

  // ---- ⑪ 全程零 console.error（本轮改的是样式与组件，不该引入异常） ----
  const fatal = consoleErrors.filter((e) => !/ResizeObserver|Script error/i.test(e))
  check('全程零 console.error', fatal.length === 0, fatal.slice(0, 3).join(' | ').slice(0, 600))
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
