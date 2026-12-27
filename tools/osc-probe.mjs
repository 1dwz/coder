// 生产验证：OSC 超链接必须被剥除（ANSI 修复的端到端取证）。
//
// 为什么需要它：`ansi剥除覆盖OSC与其它ESC序列` 是单元级判据（直接喂字符串），
// 而真实链路是「进程输出 → decode → compose/lines_view → strip_ansi_str → 工具结果」。
// 中间任何一环改动（比如有人把剥除挪到写入侧）都会让单元用例继续绿、端到端变红。
//
// 前置：`.tmp/osc-probe.txt` 必须存在（由 `tools/make-osc-probe-file.py` 生成）。
// 用法：node tools/osc-probe.mjs [baseUrl]
// 退出码：0 通过；1 失败。

const base = process.argv[2] || 'http://127.0.0.1:7610'
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

const ESC = '\u001b'
const BACKSLASH = String.fromCharCode(92)
const BEL = '\u0007'

// 造一个含 OSC 8 超链接 + OSC 标题（BEL 结尾）+ CSI 颜色的文件
const ansiFile = [
  'A' + ESC + ']8;;https://example.com/x' + ESC + BACKSLASH + 'LINK' + ESC + ']8;;' + ESC + BACKSLASH + 'B',
  'C' + ESC + ']0;TITLE' + BEL + 'D',
  ESC + '[31mRED' + ESC + '[0m E',
].join('\n')

async function post(path, body) {
  const r = await fetch(base + path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
  return { status: r.status, json: await r.json().catch(() => null) }
}

async function main() {
  const sid = (await post('/api/session', { cwd: process.cwd().replace(/\\/g, '/') + '/.tmp' })).json.id
  const run = (await post('/api/chat', {
    session_id: sid,
    content:
      '用 background_run 运行 `powershell -NoProfile -Command "Get-Content .tmp/osc-probe.txt -Raw"`，' +
      '然后用 background_output 拿到输出，把 stdout 逐字贴回来。最后 finish_task。',
  })).json

  for (let i = 0; i < 80; i += 1) {
    await sleep(2000)
    const st = await (await fetch(`${base}/api/runs/${run.id}/status`)).json()
    if (st.terminal) break
  }

  const msgs = (await (await fetch(`${base}/api/sessions/${sid}/messages`)).json()).messages
  // 取**最后一条**：模型可能自己多跑一轮（list_dir → background_run → background_output），
  // 第一条 background_output 可能是它自己探路时产生的，与本次探针无关（实测踩到）。
  const tool = msgs.filter((m) => m.role === 'tool' && m.tool_name === 'background_output').pop()
  const out = tool?.tool_result ?? ''

  const results = []
  const check = (name, ok, detail) => {
    results.push({ name, ok })
    console.log(`${ok ? '  ok' : 'FAIL'}  ${name}${detail ? ` — ${detail}` : ''}`)
  }
  // 前置：输出确实来自那个文件（否则本探针零检测力）
  check('前置：读到文件内容', out.includes('LINK') && out.includes('RED'), '')
  check('OSC 8 超链接已被剥除', !out.includes(']8;;'), '')
  check('OSC 标题（BEL 结尾）已被剥除', !out.includes('TITLE'), '')
  check('结果里不再含任何 ESC 字节', !out.includes(ESC), '')
  check('可见文本仍在（净化不得吞正文）', out.includes('A') && out.includes('B') && out.includes('RED'), '')

  await fetch(`${base}/api/sessions/${sid}`, { method: 'DELETE' })
  const failed = results.filter((r) => !r.ok)
  console.log(`\n共 ${results.length} 项，失败 ${failed.length} 项`)
  process.exit(failed.length ? 1 : 0)
}

main().catch((e) => {
  console.error('ERR', e)
  process.exit(1)
})
