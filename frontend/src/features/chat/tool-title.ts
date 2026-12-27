/**
 * 工具卡折叠行标题的唯一判据：从参数里挑出「哪一段文字说清这次调用在做什么」。
 *
 * 命令类卡（`run_command` / `run_background`）优先用模型写的「命令简介」（`description`）：
 * 折叠态只有一行，一长串命令行铺在那里读不出意图（`docs/CONFIGURATION.md` 对这两个工具的
 * 说明也是这个口径）。**没写简介才回落到命令原文**；命令本身在展开区始终逐字可见。
 *
 * 纯函数、零依赖：前端门禁直接 import（`gates/tool-title.test.mjs`）——两处判据会分叉，
 * 所以判据只住在这里一份。
 */

/** 简介优先的视图（命令类）。其余工具仍按 `TITLE_KEYS` 取目标。 */
const DESCRIPTION_FIRST = ['run_command', 'run_background']

/** 其余工具的目标字段，按优先级取第一个非空字符串。 */
const TITLE_KEYS = ['path', 'file_path', 'command', 'pattern', 'query', 'objective', 'name', 'url']

/** 读一个字符串字段并去空白。`args` 可能是对象，也可能是模型给的 JSON 字符串。 */
function field(args: unknown, key: string): string {
  let obj: unknown = args
  if (typeof obj === 'string') {
    try {
      obj = JSON.parse(obj)
    } catch {
      return ''
    }
  }
  if (!obj || typeof obj !== 'object' || Array.isArray(obj)) return ''
  const v = (obj as Record<string, unknown>)[key]
  return typeof v === 'string' ? v.trim() : ''
}

/** 折叠行标题。取不到任何字段时回落到原始参数的截断串（历史行可能只有一段文本）。 */
export function toolTitle(input: { tool: string; view?: string; args?: unknown }): string {
  const view = input.view ?? input.tool
  if (DESCRIPTION_FIRST.includes(view)) {
    const desc = field(input.args, 'description')
    if (desc) return desc
  }
  for (const k of TITLE_KEYS) {
    const v = field(input.args, k)
    if (v) return v
  }
  return typeof input.args === 'string' ? input.args.slice(0, 160) : ''
}
