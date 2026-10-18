// 后台任务回注正文的解析护栏（纯函数，不启浏览器）。
//   node frontend/src/backgroundTaskText.test.mjs
//
// 判据的权威源是 Rust 侧 `crates/app/src/background_inject.rs::render_finish_text`——
// 本文件里的样例**逐字抄自它生成的那几种形态**，并断言前端解析出同名同值的字段。
// 形态变了而前端没跟上时，下面的用例会红（而不是静默退化成卡片壳、丢字段）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { parseBackgroundTask, BACKGROUND_TASK_KIND } from './backgroundTaskText.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])

const FULL = `[后台任务结束] t1792abc-0185
命令: cd D:/x; python verify.py
状态: completed（退出码 0）
耗时: 38.0s（超时上限 600s）
输出尾部（末 40 行）:
line1
line2
`

const FAILED = `[后台任务结束] t1792abc-0186
命令: pwsh ./check.ps1
状态: failed（退出码 1）
耗时: 2m 3.4s（超时上限 1800s）
输出尾部（末 40 行）:
some stdout
错误尾部（末 40 行）:
boom: something went wrong
`

const NO_OUTPUT = `[后台任务结束] t1
命令: echo hi
状态: timeout（无退出码）
耗时: N/A（超时上限 60s）
输出: （无输出）
`

t('完整形态：五个字段都取到（与 render_finish_text 逐字对应）', () => {
  const p = parseBackgroundTask(FULL)
  assert.ok(p, '必须认得出这个形态')
  assert.equal(p.id, 't1792abc-0185')
  assert.equal(p.command, 'cd D:/x; python verify.py')
  assert.equal(p.status, 'completed')
  assert.equal(p.exitCode, 0)
  assert.equal(p.duration, '38.0s')
  assert.equal(p.timeout, '600')
  assert.equal(p.outTail, 'line1\nline2')
  assert.equal(p.errTail, '')
  assert.equal(p.truncated, false)
  assert.equal(p.empty, false)
})

t('失败形态：退出码与错误尾部都如实取到（状态不得只报成功）', () => {
  const p = parseBackgroundTask(FAILED)
  assert.ok(p)
  assert.equal(p.exitCode, 1, '非零退出码必须解析出来（界面据此标红）')
  assert.equal(p.status, 'failed')
  assert.equal(p.outTail, 'some stdout')
  assert.equal(p.errTail, 'boom: something went wrong', '错误尾部与输出尾部必须分开取，不得串段')
  assert.equal(p.timeout, '1800')
})

t('无退出码 / 无输出形态：如实留空，不编造默认值', () => {
  const p = parseBackgroundTask(NO_OUTPUT)
  assert.ok(p)
  assert.equal(p.exitCode, null, '「无退出码」必须解析成 null，不得编成 0（那是谎报成功）')
  assert.equal(p.status, 'timeout')
  assert.equal(p.empty, true)
  assert.equal(p.outTail, '')
  assert.equal(p.duration, 'N/A')
})

t('截断提示被识别（不是被当成尾部正文的一部分）', () => {
  const p = parseBackgroundTask(FULL + '\n[输出超过缓冲上限，仅保留尾部；完整输出可用 get_task_output 查看]\n')
  assert.equal(p.truncated, true)
  assert.equal(p.outTail, 'line1\nline2', '截断提示不得混进尾部正文')
})

t('认不出的形态返回 null（渲染侧据此退化为卡片壳，不丢内容）', () => {
  for (const bad of ['', '普通消息', '[后台任务结束]\n', null, undefined,
    '[后台任务结束]xx\n命令: y\n',            // 标题后没有换行分隔 id
  ]) {
    assert.equal(parseBackgroundTask(bad), null, `必须不认: ${JSON.stringify(bad)}`)
  }
})

t('解析实现必须能对上 Rust 侧的字面前缀（跨语言契约）', () => {
  // 判据：前缀改了而前端没跟上 → 解析恒返回 null → 卡片永不出现（静默退化）。
  // 从 Rust 源码取真实字面量，而不是在本文件里再抄一遍。
  const rs = readFileSync(new URL('../../crates/app/src/background_inject.rs', import.meta.url), 'utf8')
  // 至少必须先断言「源码里真的有那几段」（防正则没匹配上导致下面恒真）
  const marks = ['[后台任务结束] ', '命令: ', '状态: ', '耗时: ', '输出尾部（末 ', '错误尾部（末 ', '输出: （无输出）']
  for (const mk of marks) {
    assert.ok(rs.includes(mk), `Rust 源码里找不到字面量「${mk}」——取样判据失配，本条会变假绿`)
  }
  const js = readFileSync(new URL('./backgroundTaskText.js', import.meta.url), 'utf8')
  for (const mk of ['[后台任务结束]', '命令:', '状态:', '耗时:', '输出尾部（末 ', '错误尾部（末 ', '输出:']) {
    assert.ok(js.includes(mk) || /输出:\\s\*（无输出）/.test(js), `解析器里找不到「${mk}」——Rust 改了文案而前端没跟上`)
  }
})

t('BACKGROUND_TASK_KIND 必须与后端 db::BACKGROUND_TASK_MESSAGE_KIND 逐字一致', () => {
  // kind 是渲染分流的唯一判据：前端写错不会报错，只会「卡片永不出现、退回气泡」。
  // 后端常量改名同样不会让这边红 —— 所以直接解析 Rust 源码，不抄一份字面量了事。
  const rs = readFileSync(new URL('../../crates/app/src/db/mod.rs', import.meta.url), 'utf8')
  const m = /pub const BACKGROUND_TASK_MESSAGE_KIND: &str = "([^"]+)"/.exec(rs)
  assert.ok(m, 'Rust 侧找不到 pub const BACKGROUND_TASK_MESSAGE_KIND —— 本条会变假绿')
  assert.equal(BACKGROUND_TASK_KIND, m[1], 'kind 字面量漂移：后端改名即静默失效')
})

t('卡片判据必须覆盖三档（实时 / 待生效 / 已落库），且不再残留气泡分支', () => {
  // 守的是本次修的根因：`fromBgTask` 旧判据带 `!pending`，于是「已提交、轮边界未到」与
  // 「实时已注入」两档退回气泡，同一条结果在三个时刻长三种样子。
  // 反向对照：把 messages.jsx 里改回 `!pending && msg.kind === BACKGROUND_TASK_KIND` → 本条红。
  const src = readFileSync(new URL('./messages.jsx', import.meta.url), 'utf8')
  assert.match(
    src,
    /const fromBgTask = msg\.kind === BACKGROUND_TASK_KIND/,
    '卡片判据不得再看 pending（三档统一成卡片）',
  )
  // 气泡分支不得再留 bg-task 类名（走到那里已不可能是后台任务回注）
  assert.doesNotMatch(src, /msg-user[^`]*bg-task/, '不得再有后台任务气泡样式分支')
  // 待生效档必须在卡片头部说清楚，而不是伪装成用户插话
  assert.match(src, /btc-wait/, '待生效档要在卡片头部标注')
})

t('样式：.btc-wait 必须 flex:none（否则窄屏被压成竖条）', () => {
  // `.btc-head` 是 flex 行；行内文字子项若不写 flex 约束，就会成为唯一可收缩项，
  // 窄屏被压成竖条（本仓 `.bar-hint` 实测过同一类事故）。
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8')
  const at = css.indexOf('.btc-wait {')
  assert.ok(at > 0, 'styles.css 里找不到 .btc-wait（改名时请同步本用例）')
  const body = css.slice(at, css.indexOf('}', at))
  assert.match(body, /flex:\s*none/, '.btc-wait 必须 flex:none')
  assert.match(body, /white-space:\s*nowrap/, '.btc-wait 必须不换行')
})

await runCases(cases)
