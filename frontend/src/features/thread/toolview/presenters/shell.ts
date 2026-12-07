/**
 * 命令类工具的展示器：`run_command` / `run_background` / `wait_task` /
 * `get_task_output` / `kill_task`。
 *
 * ## 结果格式（`tools/exec/mod.rs::finish_output`，逐字依据源码）
 *
 * - 只有 stdout：原样就是 stdout；
 * - 只有 stderr：`--- stderr ---\n<err>`；
 * - 两者都有：`--- stdout ---\n<out>\n--- stderr ---\n<err>`；
 * - 都没有：`(命令已执行成功，没有产生任何输出)`（2026-11-24 起；旧值是 `(无输出)`，
 *   那句只说了「空」，没说是成功跑完——模型无法与「失败且未捕获」区分）；
 * - 非零退出码：末尾追加 `\n\nExit code: N`（**同一段文本里**，不是独立字段）。
 *
 * ## 为什么必须分段
 *
 * 失败原因几乎总在 stderr，而成功输出在 stdout。糊成一段时，用户在一屏里
 * 找不到「为什么挂了」——只能自己逐行读。
 */

import {
  argsOf,
  bodyText,
  parseEnvelope,
  strArg,
  type Stat,
  type ToolView,
} from '@/features/thread/toolview/types'

/** 拆 `--- stdout ---` / `--- stderr ---` / `Exit code: N` 三段。 */
type CommandOutput = { stdout: string; stderr?: string; exit?: number }

/**
 * 解析命令输出。
 *
 * `Exit code: N` 只在**行首**才算（正文里出现「Exit code:」是可能的，
 * 例如模型在讨论本仓的这个格式）。
 */
export function parseCommandOutput(text: string): CommandOutput {
  let out = text
  let exit: number | undefined
  const exitRe = /\n*Exit code:\s*(-?\d+)\s*$/
  const em = exitRe.exec(out)
  if (em) {
    exit = Number(em[1])
    out = out.slice(0, em.index)
  }

  const so = out.indexOf('--- stdout ---\n')
  const se = out.indexOf('--- stderr ---\n')
  // 两者都有：stdout 段在 stderr 之前（后端固定顺序）
  if (se >= 0) {
    const stderr = out.slice(se + '--- stderr ---\n'.length)
    if (so >= 0) {
      const stdout = out.slice(so + '--- stdout ---\n'.length, se).replace(/\n$/, '')
      return { stdout, stderr, exit }
    }
    return { stdout: '', stderr, exit }
  }
  if (so >= 0) {
    return { stdout: out.slice(so + '--- stdout ---\n'.length), exit }
  }
  return { stdout: out, exit }
}

export function commandView(args: unknown, result: string | undefined, toolName: string): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const command = strArg(a, 'command')
  // 模型给的**一句话说明**（`run_command` / `run_background` 的 `description` 参数）。
  // 它替代命令原文成为折叠态标题：回看时「这步在干什么」比「跑了哪条命令」更有用，
  // 而完整命令仍在展开体的 `TerminalView` 里逐字可见（2026-11-17 操作者要求）。
  const described = strArg(a, 'description')
  const parsed = parseCommandOutput(bodyText(env))
  // `exit_code` 顶层字段优先（`run_command` 会单独放进响应对象）；否则取文本里的 `Exit code: N`
  const exit = env.exitCode ?? parsed.exit
  /**
   * 「命令本身失败了」——**唯一判据**（胶囊与左侧语义条共用）。
   *
   * 注意它跟 `ok` 不是一回事：`ok:true` 只说「工具跑完了」，而退出码非零说的是
   * 「那条命令没成功」。折叠行上看成败的入口是状态胶囊（`退出 1`），不是读数格。
   */
  const failed = exit !== undefined && exit !== 0

  const stats: Stat[] = []
  // 两格：**都是规模读数**（2026-11 版式）。
  //
  // 行数口径：非空行；**0 行也报**——空白输出确实可能是 0 行，不报会让这一行
  // 看起来像「这个工具没有行数这个概念」。
  //
  // 但 **`result === undefined`（还没有结果：在跑、或被中断）不是「0 行」**：
  // 那时两格都该空着。旧实现无条件数行，于是一个刚发出、或永远不会有结果的命令
  // 在折叠行上写着「0 行」（2026-12 审查 P3）。判据与其余展示器一致——它们
  // 都拿 `result === undefined` 当「没结果」，不自报成功，也不自报体积。
  const hasResult = result !== undefined
  const total = hasResult
    ? [...parsed.stdout.split('\n'), ...(parsed.stderr ?? '').split('\n')].filter((l) => l !== '').length
    : undefined
  stats.push({ text: total === undefined ? '' : `${total} 行` })
  // 第二格给 stderr 行数（没有 stderr 就空着）。**退出码不进读数格**：
  // 成败只归状态胶囊与左侧语义条，同一件事画两处会出现「胶囊说 ok、读数说失败」。
  //
  // 文案用「异常 N 行」而不是 `err N 行`：整行其余部分全是中文（`读 100–200 行` /
  // `共 4785 行`），夹一个英文缩写读起来是两个系统拼的；而且它更宽——真机实测
  // `err 100 行`（6 字符）63px vs `异常 100 行` 59px，而格子是按最宽读数定的。
  const errLines = hasResult
    ? (parsed.stderr ?? '').split('\n').filter((l) => l !== '').length
    : undefined
  stats.push({
    text: errLines !== undefined && errLines > 0 ? `异常 ${errLines} 行` : '',
    tone: errLines !== undefined && errLines > 0 ? 'del' : undefined,
  })

  const target =
    command ??
    (toolName === 'wait_task' || toolName === 'get_task_output' || toolName === 'kill_task'
      ? (strArg(a, 'task_id') ?? '')
      : '')

  const verb =
    toolName === 'run_background'
      ? '后台'
      : toolName === 'wait_task'
        ? '等待'
        : toolName === 'get_task_output'
          ? '读输出'
          : toolName === 'kill_task'
            ? '终止'
            : '命令'

  return {
    glyph: toolName === 'wait_task' ? '⧗' : '❯',
    verb,
    // 折叠态只有一格文字：
    // **有 `description` → 放 `info`（说明），命令正文退到展开体与 `title`**；
    // 没有 → 放命令摘要。两种情况都不折行（CSS 单行 + 省略号），所以一条
    // 带 `;` 与管道 PowerShell 命令再也不会把折叠行铺成 5~8 行（2026-11-17 用户报）。
    // 截断不按首个 `;` 切：`;` 在引号里是普通字符，按它切会把命令断在一句话中间。
    target: described ? '' : summarizeCommand(target),
    info: described ? summarizeCommand(described) : undefined,
    role: 'row',
    stats,
    // 非零退出码 → 左侧语义条亮起（与胶囊同源：都看 `exit !== 0`）
    sev: failed ? 3 : 0,
    // 失败档换成中文胶囊文案——`ok` 只说「工具跑完了」，不说「命令成功了」，
    // 所以这里把退出码的含义直接说出来（`退出 1`），而不是让用户去翻展开体。
    state: failed ? { label: `退出 ${exit}`, tone: 'fail' } : undefined,
    body: {
      kind: 'terminal',
      command,
      stdout: parsed.stdout,
      stderr: parsed.stderr,
      exit,
    },
  }
}

/** 折叠态里命令摘要的字符上限（一行能放下的量级，4K 下也不会撑开）。 */
export const COMMAND_SUMMARY_CHARS = 72

/**
 * 把命令压成**一行摘要**：折叠换行为空格、连续空白折成一个、超长截断补 `…`。
 *
 * 为什么要把换行也换掉：多行命令（heredoc / 用反引号续行的 PowerShell）在折叠态
 * 会变成好几行短句，读者的眼睛要跟着跳，反而比一条长行更难扫。
 */
export function summarizeCommand(command: string): string {
  const flat = command.replace(/\s+/g, ' ').trim()
  if (!flat) return '(无命令)'
  const chars = Array.from(flat)
  if (chars.length <= COMMAND_SUMMARY_CHARS) return flat
  return `${chars.slice(0, COMMAND_SUMMARY_CHARS).join('')}…`
}

/**
 * 后台任务类结果里的 `键:    值` 对齐块（`tasks/mod.rs::fmt_task`）。
 *
 * 它是**读数表**，不是正文：`任务 / 命令 / 状态 / 退出码 / 耗时` 五行 + 可选的输出尾段。
 */
type TaskReadings = { kv: Array<{ k: string; v: string }>; tail?: { label: string; text: string } }

export function parseTaskReadings(text: string): TaskReadings | null {
  const kv: Array<{ k: string; v: string }> = []
  let tail: TaskReadings['tail']
  const lines = text.split('\n')
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!
    // 尾段从「最近输出（尾 N 行）:」或「最近错误:」开始，其后的全部是输出正文
    if (/^最近输出（尾\s*\d+\s*行）[:：]/.test(line) || /^最近错误[:：]/.test(line)) {
      tail = { label: line.replace(/[:：]\s*$/, ''), text: lines.slice(i + 1).join('\n') }
      break
    }
    // `键:      值`（后端用空格对齐到固定列宽）
    const m = /^([\u4e00-\u9fa5A-Za-z][^:：]{0,9})[:：]\s+(.*)$/.exec(line)
    if (m) kv.push({ k: m[1]!.trim(), v: m[2]! })
  }
  // 少于两行读数时不当成读数表（避免把普通输出里的 `a: b` 误判成表格）
  if (kv.length < 2) return null
  return { kv, tail }
}

