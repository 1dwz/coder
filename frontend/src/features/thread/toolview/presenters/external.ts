/**
 * 外部工具（MCP / 插件）与**未知工具**的兜底展示器。
 *
 * ## 兜底不是「打回 JSON」
 *
 * 宿主不知道一个远端工具返回什么，所以不替它猜语义（`tools/presentation.rs`
 * 里同样的取向：外部工具一律 `Generic`）。但**「不知道语义」不等于「只能显示 JSON」**：
 * - 参数按 `键 = 值` 列出来（短值一行，长值给可断行的代码块）；
 * - 结果按纯文本排（它本来就是文本或一个对象）。
 *
 * 少一点结构，但从不出现花括号——这就是「人类不该看到 JSON」的落点。
 */

import {
  argsOf,
  bodyText,
  parseEnvelope,
  type ToolView,
} from '@/features/thread/toolview/types'

/** 名字里带命名空间前缀的外部工具（顺序即判定顺序：`mcp__` 先于 `ex__`）。 */
const MCP_PREFIX = 'mcp__'
const PLUGIN_PREFIX = 'ex__'

/**
 * 前缀 → 折叠行动词列里的**一族词**。
 *
 * 为什么是族名而不是 server / plugin 名（2026-11 操作者截图：`windows-mcp` 压在目标上）：
 * 动词列是**定宽**的（`styles/feature/thread.css` 的 `--f-verb`），它只能装短词；而 server 名是
 * 开式的（`windows-mcp` 实测墨迹 89px，比格子宽 27px），放进去就会盖住下一列。
 * 族名进定宽列、开式标识符进弹性目标列（`detail: '<server>/'`），两件事分家。
 */
const FAMILY_OF: Array<[string, string]> = [
  [MCP_PREFIX, 'MCP'],
  [PLUGIN_PREFIX, '插件'],
]

function familyOf(name: string): string | null {
  for (const [prefix, family] of FAMILY_OF) {
    if (name.startsWith(prefix)) return family
  }
  return null
}

/** 拆 `mcp__<server>__<tool>` / `ex__<plugin>__<tool>`。 */
export function splitExternalName(name: string): { source: string; tool: string } | null {
  for (const p of [MCP_PREFIX, PLUGIN_PREFIX]) {
    if (!name.startsWith(p)) continue
    const rest = name.slice(p.length)
    const i = rest.indexOf('__')
    if (i <= 0) return null
    const source = rest.slice(0, i)
    const tool = rest.slice(i + 2)
    if (!source || !tool) return null
    return { source, tool }
  }
  return null
}

/** 参数压成键值项：短值一行，长值（含换行或 >80 字）给代码块。 */
export function argItems(args: unknown): Array<{ k: string; v: string; pre?: boolean }> {
  const a = argsOf(args)
  const out: Array<{ k: string; v: string; pre?: boolean }> = []
  for (const [k, v] of Object.entries(a)) {
    if (v === null || v === undefined) continue
    let text: string
    if (typeof v === 'string') text = v
    else if (typeof v === 'number' || typeof v === 'boolean') text = String(v)
    else text = JSON.stringify(v)
    // 长值/多行值给 `pre`：挤成一行会让它不可读（脚本、查询语句常是这样）
    out.push({ k, v: text, pre: text.includes('\n') || text.length > 80 })
  }
  return out
}

export function externalView(name: string, args: unknown, result: string | undefined): ToolView {
  const env = parseEnvelope(result)
  const split = splitExternalName(name)
  const items = argItems(args)
  const text = bodyText(env)

  return {
    glyph: split ? '⇄' : '◻',
    // 族名进定宽动词列；server / plugin 名随目标走（`windows-mcp/Snapshot`）：
    // 前者是封闭词表，后者是开式标识符——把后者塞进定宽格子就是重叠的成因。
    verb: familyOf(name) ?? '调用',
    target: split ? split.tool : name,
    // server 名住这里（`.f-tool__dir`，淡一档），与 fs 的「目录 + 文件名」同构：
    // 前面是归属，后面是这一行真正落在哪个工具上。折叠行的 `title` 由
    // `ToolCard` 拼 `detail + target`，所以完整名字（含 server）仍在那里。
    detail: split ? `${split.source}/` : undefined,
    role: 'row',
    // 两格：参数个数与返回规模。外部工具的语义宿主不知道，但「传了几个参数」
    // 与「返回了多少行」都是确定的，且这两格是白拿的（结果就在手上）。
    stats: [
      { text: items.length > 0 ? `${items.length} 个参数` : '' },
      { text: text ? `${text.split('\n').length} 行` : '' },
    ],
    // 成败只在这里说一次，**胶囊与语义条同源**（同一处 `env.ok`）。
    //
    // 2026-11 修：此前本函数只给了 `sev: env.ok ? 0 : 3` 而没有 `state`，于是失败的
    // MCP / 插件调用渲染成「红色语义条 + 绿色 ok 胶囊」——`resolveState` 在展示器
    // 没自报时回落成 `ok`，而语义条已经亮了。那正是 `types.ts::ToolState` 与
    // `.coder/memory/前端展示.md` 反复禁止的「胶囊说 ok、读数说失败」。
    // 同文件的 `genericView` 一直是对的（同一对判断写在一起），本处漏同步。
    state: env.ok ? undefined : { label: '失败', tone: 'fail' },
    sev: env.ok ? 0 : 3,
    body: {
      kind: 'text',
      text: text || '（无输出）',
    },
  }
}

/**
 * **未知工具**的统一入口：参数进 `kv`，结果进纯文本。
 *
 * 与 `externalView` 的区别：未知工具的名字没有任何结构可拆，所以它连「server」
 * 都猜不出来——折叠态就叫「调用」，目标就是那个名字本身。
 */
export function genericView(name: string, args: unknown, result: string | undefined): ToolView {
  const env = parseEnvelope(result)
  const items = argItems(args)
  const text = bodyText(env)
  return {
    glyph: '◻',
    verb: '调用',
    target: name,
    detail: undefined,
    role: 'row',
    stats: [
      { text: items.length > 0 ? `${items.length} 个参数` : '' },
      { text: env.ok ? (text ? `${text.split('\n').length} 行` : '') : '' },
    ],
    // 「失败」不占读数格：它与胶囊是同一条判断（见 `types.ts::ToolState`）
    state: env.ok ? undefined : { label: '失败', tone: 'fail' },
    sev: env.ok ? 0 : 3,
    body: {
      kind: 'kv',
      items,
      tail: { label: '结果', text: text || '（无输出）' },
    },
  }
}

