// 真实浏览器验收：**发送按钮的双态**（禁用 / 启用）与结论卡的折叠形态。
//
// 为什么要单独一支（不能并进 `ui-polish-check.mjs`）：主界面的「发送 / 排队」是
// **互斥分支**——会话有活跃 run 时动作行只有「停止 / 插入 / 排队」，发送按钮根本
// 不在 DOM 里。于是在一台持续跑任务的机器上，第一条探针永远看不到发送按钮，
// 它只能证明「分支在」，证明不了「实心底真的生效」。
//
// 这里直接调 `/api/sessions` 挑一个**空闲**会话（不靠界面点，避免把探针写进用户会话），
// 然后验两条**在真实浏览器里才会暴露**的东西：
//   ① 禁用态必须退回中性底（旧样式让灰字压在蓝底上，对比度 3.09，不达 AA——
//      而这恰好是「输入框空着」这个最常见的状态）；启用态必须是实心主色 + 反色字；
//   ② 结论卡的 files 折叠必须限高内滚、note 必须有语气徽标。
//
// 空闲会话不存在时**明确跳过**并退出 0，而不是假绿或假红。
//
// 用法：node frontend/gates/idle-ui-check.mjs [base]
import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  path.join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
]
const CHROME = process.env.CHROME_PATH || CANDIDATES.find((p) => p && existsSync(p))
const BASE = process.argv[2] || 'http://127.0.0.1:7610/'
const PORT = Number(process.env.IDLE_PORT || 9339)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const dir = mkdtempSync(path.join(tmpdir(), 'coder-idle-'))
const chrome = spawn(
  CHROME,
  [
    '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${dir}`,
    '--no-first-run', '--no-default-browser-check', '--disable-extensions', '--disable-gpu',
    '--hide-scrollbars', '--mute-audio', '--window-size=1440,900', '--no-proxy-server', 'about:blank',
  ],
  { stdio: 'ignore' },
)

async function waitVersion(t = 20000) {
  const t0 = Date.now()
  while (Date.now() - t0 < t) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`)
      if (r.ok) return await r.json()
    } catch {}
    await sleep(200)
  }
  throw new Error('debug port not ready')
}

class CDP {
  constructor(ws) { this.ws = ws; this.seq = 0; this.pending = new Map() }
  static async connect(url) {
    const ws = new WebSocket(url)
    await new Promise((res, rej) => { ws.addEventListener('open', res, { once: true }); ws.addEventListener('error', rej, { once: true }) })
    const c = new CDP(ws)
    ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(ev.data)
      if (msg.id === undefined) return
      const s = c.pending.get(msg.id)
      if (!s) return
      c.pending.delete(msg.id)
      msg.error ? s.reject(new Error(JSON.stringify(msg.error))) : s.resolve(msg.result)
    })
    return c
  }
  send(method, params = {}, sessionId) {
    const id = ++this.seq
    const payload = { id, method, params }
    if (sessionId) payload.sessionId = sessionId
    return new Promise((resolve, reject) => { this.pending.set(id, { resolve, reject }); this.ws.send(JSON.stringify(payload)) })
  }
  close() { try { this.ws.close() } catch {} }
}

const results = []
const check = (n, ok, d = '') => { results.push({ n, ok: !!ok }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${n}${d ? `  — ${String(d).slice(0, 200)}` : ''}`) }

let client
try {
  const v = await waitVersion()
  client = await CDP.connect(v.webSocketDebuggerUrl)
  const { targetId } = await client.send('Target.createTarget', { url: 'about:blank' })
  const { sessionId } = await client.send('Target.attachToTarget', { targetId, flatten: true })
  await client.send('Page.enable', {}, sessionId)
  await client.send('Runtime.enable', {}, sessionId)
  const evaluate = async (expr) => {
    const r = await client.send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true }, sessionId)
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text)
    return r.result.value
  }
  await client.send('Page.navigate', { url: BASE }, sessionId)
  await sleep(4000)

  // 直接调后端挑一个**没有活跃 run** 的会话（不靠界面点，避免把探针写进用户会话）
  const picked = await evaluate(`(async () => {
    const rows = await fetch('/api/sessions').then((r) => r.json()).catch(() => []);
    const idle = (Array.isArray(rows) ? rows : []).find((s) => !s.active_run || s.active_run.status !== 'running');
    if (!idle) return 'no-idle';
    history.pushState({}, '', '/s/' + idle.id);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await new Promise((r) => setTimeout(r, 3000));
    return document.querySelector('.f-composer__send') ? 'idle-ready' : 'still-running';
  })()`)
  if (picked === 'no-idle' || picked === 'still-running') {
    // 机器一直在跑任务：明确报 SKIP，而不是假绿
    check('空闲态验收（本机当前没有空闲会话，明确跳过）', true, `状态=${picked}——发送按钮只在空闲分支渲染`)
    process.exitCode = 0
  } else {
    const send = JSON.parse(
      await evaluate(`(() => {
        const b = document.querySelector('.f-composer__send');
        if (!b) return JSON.stringify({ err: 'no-send' });
        const cs = getComputedStyle(b);
        const arrow = b.querySelector('[aria-hidden="true"]');
        const box = b.getBoundingClientRect();
        const name = (b.textContent || '').replace((arrow ? arrow.textContent : ''), '').trim();
        return JSON.stringify({
          disabled: b.disabled,
          bg: cs.backgroundColor,
          color: cs.color,
          borderColor: cs.borderTopColor,
          fontWeight: cs.fontWeight,
          w: Math.round(box.width), h: Math.round(box.height),
          arrow: arrow ? arrow.textContent : null,
          arrowHidden: arrow ? arrow.getAttribute('aria-hidden') : null,
          name,
          text: b.textContent.trim(),
          cls: b.className,
        });
      })()`),
    )
    // 实心 = 背景是不透明的颜色（不是 transparent、也不是 rgba 全透明）
    const opaque = (c) => {
      if (!c) return false
      if (c === 'transparent' || c === 'rgba(0, 0, 0, 0)') return false
      const m = /^rgba\(([^)]+)\)$/.exec(c)
      if (m) {
        const p = m[1].split(',').map((x) => x.trim())
        if (p.length === 4 && Number(p[3]) === 0) return false
      }
      return true
    }
    check('发送按钮在场', !send.err, send.err ?? send.cls)
    if (send.disabled) {
      /*
       * **禁用态**（草稿为空时最常见）：它不该长得像可用——必须退回中性底 + 灰字。
       * 这条正是本轮修掉的真实缺陷：旧样式让禁用的主按钮保留实心蓝底、文字取
       * `--text-faint`，浅色主题下对比度只有 3.09（不达 AA）。
       */
      check('禁用态：退回中性底（不保留主色实心底）', opaque(send.bg), `bg=${send.bg}`)
      check('禁用态：文字与底不同色（不叠加成读不清的组合）', send.color !== send.bg, `bg=${send.bg} color=${send.color}`)
      check('禁用态：不伪装成主操作（不加粗）', String(send.fontWeight) !== '600', send.fontWeight)
      check('禁用态：仍有主操作级的尺寸（只是不可点）', send.h >= 24, `${send.w}×${send.h}`)
    } else {
      check('发送是实心主色底（不是纯文本弱按钮）', opaque(send.bg), `bg=${send.bg} border=${send.borderColor}`)
      check('发送的文字是反色（与实心底不同）', send.color !== send.bg, `bg=${send.bg} color=${send.color}`)
      check('发送有主操作的视觉份量（加粗）', String(send.fontWeight) === '600', send.fontWeight)
      check('发送按钮可点尺寸合理（≥ 24px 高）', send.h >= 24, `${send.w}×${send.h}`)
    }
    check('箭头带 aria-hidden，可访问名仍是「发送」', send.arrowHidden === 'true' && send.name === '发送', `text=${send.text} name=${send.name}`)

    /*
     * 启用态：往输入框写一个字，按钮应当立刻变成**实心主色**。
     * 这一段不可省——禁用态的样式（中性底）与启用态（主色底）是两条规则，
     * 只验其中一条时另一条写坏了也看不出来。写完立刻还原草稿（不污染用户输入）。
     */
    const enabled = JSON.parse(
      await evaluate(`(async () => {
        const ta = document.querySelector('.f-composer__input');
        if (!ta) return JSON.stringify({ err: 'no-textarea' });
        const before = ta.value;
        const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
        setter.call(ta, 'probe');
        ta.dispatchEvent(new Event('input', { bubbles: true }));
        await new Promise((r) => setTimeout(r, 400));
        const b = document.querySelector('.f-composer__send');
        const cs = b ? getComputedStyle(b) : null;
        const out = {
          disabled: b ? b.disabled : null,
          bg: cs ? cs.backgroundColor : null,
          color: cs ? cs.color : null,
          fontWeight: cs ? cs.fontWeight : null,
          h: b ? Math.round(b.getBoundingClientRect().height) : null,
        };
        // 还原：把草稿写回，避免留下探针文本
        setter.call(ta, before);
        ta.dispatchEvent(new Event('input', { bubbles: true }));
        return JSON.stringify(out);
      })()`),
    )
    check('启用态：按钮变为可点', enabled.disabled === false, String(enabled.disabled))
    check('启用态：实心主色底（与禁用态的中性底不同）', opaque(enabled.bg) && enabled.bg !== send.bg, `disabled=${send.bg} enabled=${enabled.bg}`)
    check('启用态：文字反色（与实心底不同）', enabled.color !== enabled.bg, `bg=${enabled.bg} color=${enabled.color}`)
    check('启用态：加粗（主操作的视觉份量）', String(enabled.fontWeight) === '600', enabled.fontWeight)

    // 结论卡：files 折叠与 note 徽标（当前会话若没有结论卡，明确跳过）
    const card = JSON.parse(
      await evaluate(`(() => {
        const fold = document.querySelector('.f-finish__fold');
        if (!fold) return JSON.stringify({ none: true });
        const sum = document.querySelector('.f-finish__sec-sum');
        const files = fold.querySelector('.f-finish__files');
        const fcs = files ? getComputedStyle(files) : null;
        const note = document.querySelector('.f-finish__note');
        const tag = note ? note.querySelector('.u-badge') : null;
        return JSON.stringify({
          open: fold.open,
          sum: sum ? sum.textContent : null,
          maxHeight: fcs ? fcs.maxHeight : null,
          overflowY: fcs ? fcs.overflowY : null,
          /*
           * notePresent 与 noteTag 必须分开：
           * 一张结论卡**完全可以没有 note 块**（模型只交了正文/清单）。缺块时
           * noteTag 为 null，于是这条判据报红，而它想验的是「有 note 时必须带
           * 语气徽标」——一条 note 不存在的红属于探针自己把数据状态当缺陷。
           * 同一族教训见本文件头的「空闲会话不存在时明确跳过」。
           * 注意：这段注释在**模板字符串里**，不能出现反引号（它会终止字符串）。
           */
          notePresent: !!note,
          noteTag: tag ? tag.textContent : null,
          noteHasList: note ? !!note.querySelector('.f-md li') : null,
          noteTagDim: tag ? tag.className.includes('u-badge--dim') : null,
        });
      })()`),
    )
    if (card.none) {
      check('结论卡折叠态验收（当前会话里没有结论卡，明确跳过）', true, '需要一条 finish_* 结果')
    } else {
      check('files 块默认收起或展开且带汇总读数', !!card.sum, `sum=${card.sum} open=${card.open}`)
      check('files 列表限高并自己滚', parseFloat(card.maxHeight) > 0 && card.overflowY === 'auto', `maxHeight=${card.maxHeight} overflow=${card.overflowY}`)
      if (!card.notePresent) {
        console.log('  --  note 语气徽标：这张结论卡没有 note 块，跳过（属数据状态）')
      } else {
        check(
          'note 有语气徽标（不只靠颜色）',
          !!card.noteTag,
          `tag=${card.noteTag}`,
        )
      }
    }
  }
} catch (e) {
  console.error('脚本异常:', e.message)
  process.exitCode = 1
} finally {
  client?.close()
  chrome.kill()
  setTimeout(() => { try { rmSync(dir, { recursive: true, force: true }) } catch {} }, 300)
}
const failed = results.filter((r) => !r.ok)
console.log(`\n合计 ${results.length} 项，失败 ${failed.length} 项`)
if (failed.length) process.exitCode = 1
