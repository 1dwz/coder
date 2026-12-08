/**
 * `ahk_diagnostics` 的展示器（AutoHotkey v2 静态诊断）。
 *
 * ## 结果形态
 *
 * 成功时是一段**多段文本**（`render_auto` 拼的）：先是总览一行
 * 「── AHK 诊断（自动，LSP）：N 个文件有错误 ──」，然后每个文件一块
 * 「── 文件名 ── 」加若干 `行:列 严重级 消息`；失败时是 `{ok:false, error}`。
 *
 * 所以它走 `bodyText(env)` 那条路（`output` 与 `error` 都认），
 * 读数格从文本里数出**文件块个数**与**错误条数**——两个都是固定标题格式，
 * 数不出来就把对应格留空（空串是「没有内容」，不是 0）。
 *
 * ## 为什么需要它
 *
 * 通用卡把这段文本原样塞进 `kv`，折叠态两格读数全空。而用户扫这一行时要知道的
 * 就两件事：扫了几个文件、有几个错误。
 */

import { argsOf, bodyText, parseEnvelope, strArg, type Stat, type ToolView } from '@/features/thread/toolview/types'

/**
 * 从结果文本里数出两个读数。
 *
 * ## 两种输出格式（`tools/ahk_lsp/mod.rs`）
 *
 * - **自动模式**（`render_auto`，写入 `.ahk` 后宿主自动跑）：总览一行
 *   「── AHK 诊断（自动，LSP）：N 个文件有错误 ──」，后面逐文件「── 名字 ──」
 *   + 「  N 个错误、M 个警告」（**单文件时没有名字行**）。
 * - **直接模式**（`render_plain`，工具被显式调用）：总览一行
 *   「AHK 诊断（AutoHotkey v2 语言服务 x）：N 个文件，N 个错误、M 个警告」——
 *   **总数就在这一行**，而每文件块里也有各自的计数。
 *
 * 所以不能无脑累加：直接模式下累加会**双倍**（总览算一次、明细再算一次）。
 * 先认直接模式的总览，拿不到再按自动模式累加明细。
 */
function counts(text: string): { files?: number; errors?: number } {
  // ── 直接模式：总览带总数 ──
  const head = text.match(/^AHK 诊断（AutoHotkey.*?）：(\d+) 个文件，(\d+) 个错误、\d+ 个警告/m)
  if (head) return { files: Number(head[1]), errors: Number(head[2]) }

  // ── 自动模式：逐文件明细各自计数，累加 ──
  const files = (text.match(/^── (?!AHK 诊断).+ ──$/gm) ?? []).length
  const perFile = [...text.matchAll(/(\d+) 个错误、\d+ 个警告/g)]
  if (perFile.length > 0) {
    return { files: files > 0 ? files : undefined, errors: perFile.reduce((a, m) => a + Number(m[1]), 0) }
  }
  // ── 自动模式且一个错误都没有：总览写的是「：无错误 ──」──
  if (/：无错误 ──/.test(text)) return { files: files > 0 ? files : undefined, errors: 0 }

  // 数不出来（超时未判定 / 未能执行）：两格都留空。
  // 写 0 会把「不知道」冒充成「没有错误」，而那是最危险的一种误报。
  return { files: files > 0 ? files : undefined }
}

export function ahkDiagnosticsView(args: unknown, result: string | undefined): ToolView {
  const a = argsOf(args)
  const env = parseEnvelope(result)
  const text = bodyText(env)
  const path = strArg(a, 'path')
  const maxFiles = typeof a.max_files === 'number' ? a.max_files : undefined

  const { files, errors } = counts(text)

  // 两格：`[0]` 本次规模（诊断了几个文件），`[1]` 问题量（几个错误）。
  // 没有内容时放空串——`0 个错误` 只在真的数出 0 时才写出来。
  const stats: Stat[] = [
    { text: files === undefined ? '' : `${files} 个文件` },
    { text: errors === undefined ? '' : errors > 0 ? `${errors} 个错误` : '无错误' },
  ]

  const failed = result !== undefined && !env.ok
  return {
    glyph: '⌘',
    verb: 'AHK诊断',
    // 路径完整不省略（折叠态由 CSS 单行省略，`title` 给全文）
    target: path || '（未指定路径）',
    detail: maxFiles === undefined ? undefined : `最多 ${maxFiles} 个`,
    role: 'row',
    stats,
    state: result === undefined ? undefined : failed ? { label: '失败', tone: 'fail' } : undefined,
    sev: failed ? 2 : 0,
    body: { kind: 'text', text: text.trim() || '（无内容）' },
  }
}
