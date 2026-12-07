import { describe, expect, it } from 'vitest'

import {
  COMMAND_SUMMARY_CHARS,
  commandView,
  summarizeCommand,
} from '@/features/thread/toolview/presenters/shell'

/**
 * 命令卡的折叠态必须是**一行摘要**，不能把整条命令铺开。
 *
 * 2026-11-17 用户报（实际截图）：一条 PowerShell 命令
 * `Write-Output '=== ... ===' ; $p = ... ; [System.IO.File]::WriteAllText(...)`
 * 在折叠态被压成 5~8 行长文本，信息密度极低，还把「这一轮做了什么」挤出视野。
 *
 * 判据三条，缺一条就不算修好：
 * ① 摘要里**没有换行**（多行命令也不许把卡片撑成好几行）；
 * ② 超长命令被截断并带 `…`（让人知道「后面还有」，而不是以为命令就这么短）；
 * ③ 完整命令仍在 `body.command` 里（一个字符都没丢——这是「降级显示」不是「丢信息」）。
 *
 * **反向对照踩过一次假绿**（已修正判据）：第一版只断言 `target` 不含 `\n`，
 * 而测试用的长命令本身就没有换行——把 `summarizeCommand` 去掉照样绿。
 * 现在同时断言「长度不超上限」「以 `…` 结尾」「不等于原文」，
 * 这三条合起来才区分「原样给整条命令」与「压成摘要」。
 */
describe('命令卡的折叠态摘要', () => {
  const longCmd =
    "Write-Output '=== env ===' ; $p = Get-Item Env:PATH ; [System.IO.File]::WriteAllText('C:/tmp/out.txt', $p.Value) ; Write-Output 'done'"

  it('多行命令压成一行（不许把卡片撑成好几行）', () => {
    const multi = 'line one\nline two\nline three'
    expect(summarizeCommand(multi)).toBe('line one line two line three')
    expect(summarizeCommand(multi)).not.toContain('\n')
  })

  it('超长命令截断并带省略号', () => {
    const s = summarizeCommand(longCmd)
    expect(Array.from(s).length).toBeLessThanOrEqual(COMMAND_SUMMARY_CHARS + 1) // +1 = 省略号
    expect(s.endsWith('…')).toBe(true)
    expect(longCmd.startsWith(s.slice(0, -1))).toBe(true) // 是原文前缀，不是重排过的东西
  })

  it('短命令原样保留（别把正常命令也加上省略号）', () => {
    expect(summarizeCommand('cargo test -q')).toBe('cargo test -q')
    expect(summarizeCommand('cargo test -q')).not.toContain('…')
  })

  it('空命令给占位而不是空串', () => {
    expect(summarizeCommand('')).toBe('(无命令)')
    expect(summarizeCommand('   \n  ')).toBe('(无命令)')
  })

  it('折叠态用摘要，展开体仍有完整命令（信息一个字符都不丢）', () => {
    const view = commandView({ command: longCmd }, 'hello\n', 'run_command')
    // 折叠行只有一格文字（`info` 优先，否则命令摘要）；两种情况都不折行
    expect(view.target).not.toContain('\n')
    expect(Array.from(view.target).length).toBeLessThanOrEqual(COMMAND_SUMMARY_CHARS + 1)
    expect(view.target.endsWith('…')).toBe(true)
    expect(view.target).not.toBe(longCmd)
    // ③ 完整原文在 body 里
    expect(view.body.kind).toBe('terminal')
    if (view.body.kind === 'terminal') {
      expect(view.body.command).toBe(longCmd)
    }
  })

  it('多行命令在折叠态也不换行（这是卡片被撑高的主因）', () => {
    const multi = 'echo a\necho b\necho c'
    const view = commandView({ command: multi }, '', 'run_command')
    expect(view.target).not.toContain('\n')
    expect(view.target).toBe('echo a echo b echo c')
  })
})

/**
 * 模型给了 `description` 时，折叠态必须显示**那句说明**而不是命令原文。
 *
 * 2026-11-17 操作者要求：「我想添加一个参数，用来输入命令说明，这样可以直接展示命令说明，
 * 不用看复杂的命令内容」。典型场景是那种多层引号包裹的 PowerShell 命令（截图里 4 分钟量级
 * 的构建），折叠后只剩一堆 `$` 与转义反斜杠，看不出这一步在干什么。
 *
 * 判据三条：有 description 时用它；没有时退回命令摘要（既有行为不能坏）；
 * 完整命令仍在 `body.command`（信息一个字符都不丢）。
 */
describe('命令卡的 description 参数', () => {
  const gnarly =
    "cd \"D:/x\" && python - <<'PYEOF'\nimport re\np='a.py'\ns=open(p).read()\nPYEOF"
  const described = '修正 import 并重新构建'

  it('有 description 时折叠态显示说明而不是命令', () => {
    const v = commandView({ command: gnarly, description: described }, '', 'run_command')
    expect(v.info).toBe(described)
    // 目标不再承担说明：命令正文不占折叠行的那一格
    expect(v.target).toBe('')
    expect(v.target).not.toContain('python')
  })

  it('没有 description 时退回命令摘要（既有行为）', () => {
    // 用一条**确实超过上限**的命令：`gnarly` 压平后不足 72 字符，不会带省略号
    // （第一版拿它断言 `endsWith('…')` 当场红——判据要对得上构造）。
    const longCmd = "powershell -NoProfile -Command \"Get-ChildItem -Recurse | Where-Object { \$_.Length -gt 1MB }\""
    const v = commandView({ command: longCmd }, '', 'run_command')
    expect(v.info).toBeUndefined()
    expect(v.target).not.toBe(described)
    // 压平后必须仍是**单行**（换行会让这一行被撑高，这正是本组用例守的）
    expect(v.target.indexOf(String.fromCharCode(10))).toBe(-1)
    expect(Array.from(v.target).length).toBeLessThanOrEqual(COMMAND_SUMMARY_CHARS + 1)
    expect(v.target.endsWith('…')).toBe(true)
  })

  it('空白 description 视为未提供（别把空间浪费在空标题上）', () => {
    const v = commandView({ command: 'cargo test -q', description: '   ' }, '', 'run_command')
    expect(v.target).toBe('cargo test -q')
  })

  it('完整命令始终在展开体里，一个字符都不丢', () => {
    const v = commandView({ command: gnarly, description: described }, '', 'run_command')
    expect(v.body.kind).toBe('terminal')
    if (v.body.kind === 'terminal') expect(v.body.command).toBe(gnarly)
  })

  it('run_background 同样支持', () => {
    const v = commandView({ command: 'npm run dev', description: '起开发服务器' }, '', 'run_background')
    expect(v.info).toBe('起开发服务器')
    expect(v.verb).toBe('后台')
  })
})

/**
 * 还没有结果时不得报「0 行」。
 *
 * `result === undefined` 说的是「这次调用没有结果」（仍在跑、或被中断），与「跑完了但
 * 一个字都没输出」（`''`）是两件事。旧实现两者不分，于是刚发出的命令在折叠行上就写着
 * 「0 行」——读起来像「它已经跑完了，只是没有输出」（2026-12 审查 P3）。
 *
 * 反向对照：把 `hasResult` 那层判断删掉（回到无条件数行）→ 第一条红，
 * 而第二条（空串确实报 0 行）在两种实现下都绿——它守的是另一头，不能省。
 */
describe('commandView · 无结果时的读数', () => {
  it('没有结果时两格都空着', () => {
    const v = commandView({ command: 'cargo test' }, undefined, 'run_command')
    expect(v.stats.map((s) => s.text)).toEqual(['', ''])
  })

  it('有结果但输出为空，仍如实报 0 行', () => {
    const v = commandView({ command: 'cargo test' }, '', 'run_command')
    expect(v.stats[0]?.text).toBe('0 行')
  })
})
