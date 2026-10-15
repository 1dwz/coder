// 工具清单分组的纯逻辑（从旧 toolPolicy.js 迁出，不再含 MCP/开关相关逻辑）。

/// 分组显示顺序（分组名与后端 `tool_policy::group_of` 逐字一致）。
export const GROUP_ORDER = ['文件', '命令', '交互', '扩展能力']
/// 后端未归类工具的兜底分组名（与 `group_of` 的 `_` 分支同值）。
export const FALLBACK_GROUP = '扩展能力'

/// 外部工具命名空间前缀 → 来源类别。
///
/// **唯一实现**（本模块无任何 import，处在依赖链最底层）：模式白名单判据
/// （`modeEditor.js`）、生效预览（`toolPreview.js`）、清单分组（本文件的
/// `groupExternalTools`）三处共用它。
///
/// ⚠️ 权威在后端：`crates/app/src/mcp/mod.rs::TOOL_PREFIX`（`mcp__`）与
/// `plugins/mod.rs::TOOL_PREFIX`（`ex__`）。两者**必须互不重叠**——同名 MCP server 与
/// 插件会产生完全相同的工具名，上游以 400 拒收（后端注释里的实测结论）。
/// 前端这几处只是副本，由 `toolPreview.test.mjs` 解析 Rust 源码把守（改前缀即红）。
export const EXTERNAL_TOOL_PREFIXES = [
  ['mcp__', 'mcp'],
  ['ex__', 'plugin'],
]

/// 全部外部前缀字符串（判「这个名字是不是外部工具」用）。
export const EXTERNAL_PREFIXES = EXTERNAL_TOOL_PREFIXES.map(([p]) => p)

/// `mcp__<server>__<tool>` / `ex__<plugin>__<tool>` 的**分隔符**
/// （后端 `mcp::TOOL_SEPARATOR` / `plugins::TOOL_SEPARATOR`，两处同为 `__`）。
export const EXTERNAL_TOOL_SEPARATOR = '__'

/// 名字是否带外部工具命名空间前缀（`mcp__` / `ex__` 打头）。
///
/// 用于「这一项是外部工具还是内置名」的分类；**不判断它是否合法**——
/// 合法性由后端 `validate_tools` 判（前端只做分类与提示）。
export function isExternalToolName(name) {
  const n = String(name ?? '')
  return EXTERNAL_PREFIXES.some((p) => n.startsWith(p))
}

/// 来源类别（`'mcp'` / `'plugin'`）→ 它的命名空间前缀。未知类别返回 mcp 之外的空串。
export function prefixOfKind(kind) {
  const hit = EXTERNAL_TOOL_PREFIXES.find(([, k]) => k === kind)
  return hit ? hit[0] : ''
}

/// 名字数组归一：去空白、丢空项、去重、排序。
///
/// 排序是为了让「勾选集合」成为可直接比较的值：后端落盘也按排序写，
/// 两边口径一致才能判断「有没有改动」而不必先请求一次。
export function normalizeNames(list) {
  const arr = Array.isArray(list) ? list : []
  const seen = new Set()
  for (const raw of arr) {
    const n = typeof raw === 'string' ? raw.trim() : ''
    if (n) seen.add(n)
  }
  return [...seen].sort()
}

/// 按 `group` 分组并稳定排序：分组顺序固定，组内按工具名排序。
///
/// 后端 `catalog` 的顺序来自 `gated_names()`（已排序），但**不保证**分组相邻；
/// 界面按分组渲染，若照原顺序塞进去会出现「文件、命令、文件」的碎片。
/// 未知分组名排在已知分组之后（后端新增分组时，工具不会在界面上凭空消失）。
export function groupCatalog(catalog) {
  const rows = (Array.isArray(catalog) ? catalog : []).filter((c) => c && typeof c.name === 'string')
  const buckets = new Map()
  for (const item of rows) {
    const g = typeof item.group === 'string' && item.group ? item.group : FALLBACK_GROUP
    if (!buckets.has(g)) buckets.set(g, [])
    buckets.get(g).push(item)
  }
  const groups = []
  for (const g of GROUP_ORDER) {
    if (buckets.has(g)) {
      groups.push({ group: g, items: buckets.get(g) })
      buckets.delete(g)
    }
  }
  for (const [g, items] of buckets) groups.push({ group: g, items })
  for (const g of groups) g.items.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
  return groups
}

/// 工具描述取第一句。
///
/// 描述是给模型看的长文（含用法、参数、注意事项），整段铺在清单里会把「这个工具到底启没启用」挤出视野。
export function briefDescription(text, max = 80) {
  const flat = String(text ?? '').replace(/\s+/g, ' ').trim()
  if (!flat) return ''
  let cut = flat.length
  const zh = flat.search(/[。！？]/)
  if (zh >= 0) {
    cut = zh + 1
  } else {
    const en = flat.search(/[!?]|\.(?=\s|$)/)
    if (en >= 0) cut = en + 1
  }
  let out = flat.slice(0, cut).trim()
  if (out.length > max) out = `${out.slice(0, max).replace(/\s+\S*$/, '')}…`
  return out
}

/// 工具清单按来源拆分（内置 / MCP / 插件）。
///
/// 判据是后端 `GET /api/tools` 的三个数组各自打的标记位（`mcp` / `plugin`），
/// **不按名字前缀猜**：前缀是命名空间约定，而这里要回答的是「它由谁提供」，
/// 标记位才是权威（且它同时覆盖了「服务端把某类工具混进 tools 数组」的情形）。
/// 条目不是对象时**直接丢弃**：它进不了任何一组，若落进内置组，渲染层读 `t.name` 会抛错、
/// 整页白屏。
/// 任何输入都必须返回三个数组——调用方直接 `.length` 与 `.map`，兜底缺失会让整页空白。
export function splitTools(tools) {
  const list = (Array.isArray(tools) ? tools : []).filter((t) => t && typeof t === 'object')
  return {
    builtin: list.filter((t) => !t.mcp && !t.plugin),
    mcp: list.filter((t) => t.mcp),
    plugin: list.filter((t) => t.plugin),
  }
}

/// 外部工具（MCP / 插件）按**提供方**分组：一个 server / 插件一组。
///
/// 为什么要按提供方分组而不是平铺：模式白名单里勾外部工具时，用户的意图单位是
/// 「允许用 github 这个 server」，不是「允许 `mcp__github__list_issues` 这一个函数」。
/// 平铺几十条会让「这个 server 的工具我都放行」变成逐个点选；分组后可以整组勾。
///
/// 组名从**工具全名**里剥命名空间前缀（`mcp__<server>__<tool>` → `<server>`），
/// 因为后端 `GET /api/tools` 的 mcp_tools 条目只带 `name`/`description`/`mcp`，
/// 不带 server 字段——按前缀剥是唯一可行且与 `mcp::split_full_name` 同口径的做法。
/// 前缀不匹配的条目回落组名「（未知来源）」，**不得丢弃**：丢掉会让一个已存在的工具
/// 在界面上凭空消失，用户无从得知它为什么不在（这与「已连接但列不出来」是同一类静默失效）。
export function groupExternalTools(tools) {
  const list = (Array.isArray(tools) ? tools : []).filter((t) => t && typeof t === 'object')
  /// 剥命名空间前缀与结尾的 `__<tool>`：只保留提供方那一段。
  const providerOf = (name, prefix) => {
    const rest = typeof name === 'string' && name.startsWith(prefix) ? name.slice(prefix.length) : ''
    const cut = rest.indexOf(EXTERNAL_TOOL_SEPARATOR)
    return cut > 0 ? rest.slice(0, cut) : ''
  }
  const buckets = new Map()
  for (const t of list) {
    const kind = t.plugin ? 'plugin' : t.mcp ? 'mcp' : ''
    if (!kind) continue
    const provider = providerOf(t.name, prefixOfKind(kind)) || '（未知来源）'
    const key = `${kind}:${provider}`
    if (!buckets.has(key)) buckets.set(key, { kind, provider, items: [] })
    buckets.get(key).items.push(t)
  }
  const groups = [...buckets.values()]
  for (const g of groups) {
    g.items.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
  }
  // 稳定顺序：同一 kind 内按提供方名排序（不依赖工具清单的到达顺序）。
  groups.sort((a, b) => (a.kind === b.kind
    ? a.provider.localeCompare(b.provider, 'zh')
    : a.kind.localeCompare(b.kind)))
  return groups
}

/// 该组对应的**通配项**：`mcp__github__*` / `ex__demo__*`（模式白名单里可直接写的一条规则）。
/// 「未知来源」组没有可靠前缀，返回空串（调用方不提供通配按钮）。
export function wildcardForGroup(group) {
  const provider = String(group?.provider || '')
  if (!provider || provider === '（未知来源）') return ''
  return `${prefixOfKind(group?.kind)}${provider}${EXTERNAL_TOOL_SEPARATOR}*`
}

/// 该组工具的全名清单（整组勾选 / 判断组状态用）。
export function groupToolNames(group) {
  return (Array.isArray(group?.items) ? group.items : [])
    .map((t) => t?.name)
    .filter((n) => typeof n === 'string' && n)
}

/// 会话行/聊天区通用的「工作区已被删」说明。
///
/// 这句话要同时交代**事实**与**人的下一步**，因为「目录不存在」本身不足以让人知道
/// 该做什么（重开一个任务选目录？把目录恢复？还是在设置里改？）。
export function wsMissingNote(cwd) {
  const shown = String(cwd || '').trim()
  return `工作区目录不存在：${shown || '（路径为空）'}。本会话已按只读处理：不能写文件、不能执行命令` +
    `（它们的相对路径基准就是这个目录，目录没了之后任何写入都可能落到别处）。` +
    `请在电脑上恢复该目录，或新建一个任务重新选择工作区。`
}

/// 取要展示的错误文案。
///
/// 后端所有失败都是 `{ "error": "…" }`（`routes::respond::bad_request`），`api()` 已把它
/// 转成 `Error.message`；这里仍兜住「拿到裸响应体」与「只有 HTTP 状态码」两种形态——
/// 白名单保存失败必须说清是**哪个名字**被拒，只显示「400」等于没告诉用户改哪里。
export function errorMessage(e, fallback = '请求失败') {
  const raw = typeof e === 'string' ? e : (e?.error ?? e?.message)
  const text = typeof raw === 'string' ? raw.trim() : ''
  return text || fallback
}
