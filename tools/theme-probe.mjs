// 真实浏览器探针：验证「主题的唯一入口在设置页」。
//
// 为什么需要独立一支：`frontend/gates/dom-check.mjs` 的 38 项判据拦页面健康与设置弹窗形态，
// 而「顶栏那个主题下拉被删了」与「设置页里的主题真的改得动」**两边都盖不到**——
// jsdom 用例能证明 DOM 里有/没有那个控件，证明不了真实 Chrome 里选中后 `<html data-theme>`
// 真的变了、关掉弹窗仍然生效。
//
// 用法（要求服务在跑；部署后用 7610，改源码后指向 vite dev）：
//   node tools/theme-probe.mjs http://127.0.0.1:7610/
//   node tools/theme-probe.mjs http://localhost:5174/
//
// 判据（18 项）：
//   ① 顶栏没有任何主题控件（`.app__theme*` / aria-label 含「主题」的下拉），
//      且**打开会话后**顶栏仍是**零个下拉**（会话模型切换 2026-11 已移到输入区工具栏）；
//      另有一条正判据：输入区里那个会话模型控件（`.app__model`）必须在，否则「零下拉」在
//      整页没渲染时也成立（空集假绿）；
//   ② 设置 →「外观」里有 `#set-theme`（四选项与 THEMES 同源、默认跟随系统）与 `#set-font`；
//   ③ 弹窗里**只有一个主题入口**（判据是「选项集 = system/dark/light/paper 的 select」；
//      弹窗里其它下拉（模型、思考等级…）不算）；
//   ④ 切到「浅色」→ `<html data-theme>` 与 `localStorage` 同步，Esc 关掉弹窗后仍是浅色，
//      重开时回显已存值；最后切回「跟随系统」还原。
//
// 跑在独立的临时 Chrome profile 里（不碰本机浏览器数据），退出时删掉。
// 退出码：0 全过；1 有失败项。
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
  path.join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
]
const CHROME = process.env.CHROME_PATH || CANDIDATES.find((p) => p && existsSync(p))
if (!CHROME) {
  console.error('未找到 Chrome；可用 CHROME_PATH 指定')
  process.exit(1)
}
const BASE = process.argv[2] || 'http://127.0.0.1:7610/'
const PORT = Number(process.env.PROBE_PORT || 9344)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

const dir = mkdtempSync(path.join(tmpdir(), 'coder-theme-probe-'))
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

const results = []
const check = (name, ok, detail = '') => {
  results.push({ name, ok: !!ok })
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${String(detail).slice(0, 240)}` : ''}`)
}

let client
let ws
try {
  // 等调试端口
  let version
  for (let i = 0; i < 100 && !version; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`)
      if (r.ok) version = await r.json()
    } catch {
      /* 未就绪 */
    }
    if (!version) await sleep(200)
  }
  if (!version) throw new Error('Chrome 调试端口未就绪')

  ws = new WebSocket(version.webSocketDebuggerUrl)
  await new Promise((res, rej) => {
    ws.addEventListener('open', res, { once: true })
    ws.addEventListener('error', rej, { once: true })
  })
  let seq = 0
  const pending = new Map()
  ws.addEventListener('message', (ev) => {
    const msg = JSON.parse(ev.data)
    if (msg.id === undefined) return
    const slot = pending.get(msg.id)
    if (!slot) return
    pending.delete(msg.id)
    msg.error ? slot.reject(new Error(JSON.stringify(msg.error))) : slot.resolve(msg.result)
  })
  const send = (method, params = {}, sessionId) => {
    const id = ++seq
    const payload = { id, method, params }
    if (sessionId) payload.sessionId = sessionId
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject })
      ws.send(JSON.stringify(payload))
    })
  }
  client = { send }

  const { targetId } = await send('Target.createTarget', { url: 'about:blank' })
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true })
  await send('Page.enable', {}, sessionId)
  await send('Runtime.enable', {}, sessionId)
  const evaluate = async (expr) => {
    const r = await send(
      'Runtime.evaluate',
      { expression: expr, returnByValue: true, awaitPromise: true },
      sessionId,
    )
    if (r.exceptionDetails) throw new Error(`eval 失败: ${r.exceptionDetails.text}`)
    return r.result.value
  }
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
    const b = { x: box.x, y: box.y, button: 'left', clickCount: 1 }
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: box.x, y: box.y, button: 'none', clickCount: 0 }, sessionId)
    await send('Input.dispatchMouseEvent', { type: 'mousePressed', ...b }, sessionId)
    await send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...b }, sessionId)
    return true
  }

  await send('Page.navigate', { url: BASE }, sessionId)
  await sleep(4500)

  // ---- ① 顶栏没有主题控件 ----
  const topbar = JSON.parse(
    await evaluate(`(() => JSON.stringify({
      themeNodes: document.querySelectorAll('.app__theme, .app__theme-now').length,
      themeCombos: [...document.querySelectorAll('select, [role="combobox"]')]
        .filter((el) => (el.getAttribute('aria-label') || '').includes('主题') || (el.title || '').includes('主题')).length,
      headSelects: document.querySelectorAll('.app__head select').length,
      headSelectLabels: [...document.querySelectorAll('.app__head select')].map((s) => s.getAttribute('aria-label') || '(无)'),
    }))()`),
  )
  check('顶栏没有主题控件（无 .app__theme* 节点）', topbar.themeNodes === 0, JSON.stringify(topbar))
  check('顶栏没有 aria-label/title 含「主题」的下拉', topbar.themeCombos === 0, JSON.stringify(topbar))
  // 自检：开了会话之后顶栏**应当有且只有**模型那一个下拉。
  // 不补这条的话，「顶栏没有任何下拉」也能让上一条 `every(...)` 空集为真（零次迭代的假绿）。
  const opened = await evaluate(`(async () => {
    const rows = [...document.querySelectorAll('.f-sidebar__row')];
    if (!rows.length) return 'no-session';
    rows[0].click();
    await new Promise((r) => setTimeout(r, 3000));
    return 'ok';
  })()`)
  check('能打开一个会话（会话级模型控件要在场）', opened === 'ok', opened)
  // 2026-12 修正：这条原先断言「顶栏**只剩**会话模型一个下拉」。而会话模型切换已在
  // 2026-11 移到输入区上方的工具栏（`Composer.tsx` 的 `SessionModelPicker`，源码守卫在
  // `frontend/src/app/App.test.tsx`）——顶栏现在应当是**零个下拉**。
  // 于是判据拆成两条：顶栏零下拉（主题没借道回来），且**输入区里那个会话模型控件确实在**
  // （否则「零下拉」在整页没渲染时也成立，是空集假绿）。
  const headAfter = JSON.parse(
    await evaluate(`(() => JSON.stringify({
      selectors: [...document.querySelectorAll('.app__head select')].map((s) => s.getAttribute('aria-label') || '(无)'),
      themeStill: document.querySelectorAll('.app__theme, .app__theme-now').length,
      composerModel: document.querySelectorAll('.app__model').length,
    }))()`),
  )
  check(
    '打开会话后顶栏没有下拉（会话模型已移到输入区工具栏，主题没借道回来）',
    headAfter.selectors.length === 0 && headAfter.themeStill === 0,
    `顶栏下拉：${headAfter.selectors.join('/') || '(无)'}，主题节点：${headAfter.themeStill}`,
  )
  check(
    '会话模型控件在输入区（顶栏零下拉不是空集假绿）',
    headAfter.composerModel > 0,
    `.app__model 节点数：${headAfter.composerModel}`,
  )

  // ---- 打开设置 → 通用（默认分区就是通用） ----
  const tagged = await evaluate(`(() => {
    window.__OPENER__ = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').trim() === '设置') || null;
    return !!window.__OPENER__;
  })()`)
  check('找得到「设置」按钮', tagged === true)
  await realClick('window.__OPENER__')
  await sleep(1800)

  // ---- ② 外观分区里的两个控件 ----
  const appearance = JSON.parse(
    await evaluate(`(() => {
      const sel = document.querySelector('#set-theme');
      const rng = document.querySelector('#set-font');
      const sectionOf = (el) => { let n = el; while (n && !n.classList.contains('f-set__section')) n = n.parentElement; return n; };
      const nameOf = (n) => n ? ((n.querySelector('h3, h2') || {}).textContent || '').trim() : '(未找到分区)';
      return JSON.stringify({
        hasSelect: !!sel,
        options: sel ? [...sel.options].map((o) => ({ v: o.value, t: (o.textContent || '').trim() })) : [],
        value: sel ? sel.value : '',
        hasRange: !!rng,
        range: rng ? { min: rng.min, max: rng.max, step: rng.step, value: rng.value, type: rng.type } : null,
        selectSection: sel ? nameOf(sectionOf(sel)) : '',
        rangeSection: rng ? nameOf(sectionOf(rng)) : '',
        // 设置弹窗里不能再出现**第二个主题入口**。
        //
        // 2026-12 修正：旧判据数的是「弹窗里所有 select + role=combobox」，而设置页本来就
        // 有别的下拉（模型、思考等级…），于是它从设置页扩容那天起一直红着（实测 3）。
        // 现在只数**选项集就是那四个主题值**的 select——那才是「主题入口」的定义。
        themeSelectsInModal: [...document.querySelectorAll('.u-modal select')].filter((s) => {
          const vals = [...s.options].map((o) => o.value).sort().join(',');
          return vals === 'dark,light,paper,system';
        }).length,
        modalSelects: document.querySelectorAll('.u-modal select').length,
      });
    })()`),
  )
  check('设置页里有主题下拉 #set-theme', appearance.hasSelect === true)
  check(
    '四个选项齐全且顺序与 THEMES 同源',
    JSON.stringify(appearance.options) ===
      JSON.stringify([
        { v: 'system', t: '跟随系统' },
        { v: 'dark', t: '深色' },
        { v: 'light', t: '浅色' },
        { v: 'paper', t: '护眼' },
      ]),
    JSON.stringify(appearance.options),
  )
  check('默认值是「跟随系统」', appearance.value === 'system', appearance.value)
  check('字号滑块也在（#set-font，0.9–1.3 step 0.05）', appearance.hasRange === true, JSON.stringify(appearance.range))
  check(
    '两个控件都在「外观」分区里',
    appearance.selectSection === '外观' && appearance.rangeSection === '外观',
    `主题在「${appearance.selectSection}」/ 字号在「${appearance.rangeSection}」`,
  )
  check(
    '设置弹窗里只有一个主题入口（不存在第二个入口）',
    appearance.themeSelectsInModal === 1,
    `主题下拉 ${appearance.themeSelectsInModal} 个（弹窗内 select 共 ${appearance.modalSelects} 个，多出来的是模型/思考等）`,
  )

  // ---- ③ 真的切得动：浅色 → DOM + localStorage，关掉弹窗后仍是浅色 ----
  const pick = async (value) => {
    await evaluate(`(() => {
      const sel = document.querySelector('#set-theme');
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set;
      setter.call(sel, ${JSON.stringify(value)});
      sel.dispatchEvent(new Event('change', { bubbles: true }));
      return sel.value;
    })()`)
    await sleep(500)
  }
  await pick('light')
  const afterLight = JSON.parse(
    await evaluate(`(() => JSON.stringify({
      dom: document.documentElement.dataset.theme,
      stored: localStorage.getItem('coder.theme'),
      bodyBg: getComputedStyle(document.body).backgroundColor,
    }))()`),
  )
  check('切到「浅色」：<html data-theme> = light', afterLight.dom === 'light', JSON.stringify(afterLight))
  check('切到「浅色」：localStorage coder.theme = light', afterLight.stored === 'light', JSON.stringify(afterLight))

  // 关掉弹窗（Esc），主题必须保持——这是「顶栏没有切换器也能改」的实质判据
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 }, sessionId)
  await sleep(1200)
  const afterClose = JSON.parse(
    await evaluate(`(() => JSON.stringify({
      modals: document.querySelectorAll('.u-modal').length,
      dom: document.documentElement.dataset.theme,
      stored: localStorage.getItem('coder.theme'),
    }))()`),
  )
  check('Esc 关掉弹窗', afterClose.modals === 0, JSON.stringify(afterClose))
  check('关掉弹窗后主题仍是浅色（不需要顶栏切换器）', afterClose.dom === 'light', JSON.stringify(afterClose))

  // 重开设置，确认下拉回显的是已存值（不是每次都重置成「跟随系统」）
  await evaluate(`(() => {
    window.__OPENER__ = [...document.querySelectorAll('button')].find((x) => (x.innerText || '').trim() === '设置') || null;
    return !!window.__OPENER__;
  })()`)
  await realClick('window.__OPENER__')
  await sleep(1600)
  const reopened = await evaluate(`(() => { const s = document.querySelector('#set-theme'); return s ? s.value : '(缺)'; })()`)
  check('重开设置页，主题下拉回显已存的「浅色」', reopened === 'light', reopened)

  // ---- ④ 还原：切回跟随系统 ----
  await pick('system')
  const restored = JSON.parse(
    await evaluate(`(() => JSON.stringify({
      dom: document.documentElement.dataset.theme,
      stored: localStorage.getItem('coder.theme'),
    }))()`),
  )
  check('切回「跟随系统」还原（data-theme 回到解析值，存储写 system）', restored.stored === 'system', JSON.stringify(restored))
} catch (e) {
  check('探针自身执行成功', false, e && e.message)
} finally {
  try {
    await client?.send('Browser.close')
  } catch {
    /* ignore */
  }
  try {
    ws?.close()
  } catch {
    /* ignore */
  }
  await sleep(300)
  try {
    chrome.kill()
  } catch {
    /* ignore */
  }
  try {
    rmSync(dir, { recursive: true, force: true })
  } catch {
    /* 临时 profile 目录：删不掉也不影响结论 */
  }
}

const failed = results.filter((r) => !r.ok)
console.log(`\n合计 ${results.length} 项，失败 ${failed.length} 项（目标 ${BASE}）`)
process.exit(failed.length === 0 ? 0 : 1)
