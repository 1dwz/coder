// 设置页「模式」分区的纯逻辑（与渲染分离，便于单测）。
//
// 语义：每个模式对应 <工作区>/.coder/modes/<name>.md，整份覆盖写入。
// 字段：description / read_only / external / lock / tools / prompt。
// tools 三态：null = 不限制（全部内置工具可用）；[] = 白名单为空（全拒，只剩协议工具）；
// 非空数组 = 显式勾选的白名单。

/// 模式名校验：后端文件名约束，不得为空、含路径分隔符/点前缀/特殊字符。
export function validateModeName(name) {
  const s = String(name || '').trim()
  if (!s) return '模式名不能为空'
  if (s.length > 64) return '模式名不得超过 64 字符'
  if (s === '.' || s === '..') return '模式名不能是 . 或 ..'
  if (s.includes('/') || s.includes('\\') || s.includes(':') || s.includes('*') ||
      s.includes('?') || s.includes('"') || s.includes('<') || s.includes('>') ||
      s.includes('|') || s.includes('\n') || s.includes('\r')) {
    return '模式名不得包含路径分隔符或特殊字符（/ \\ : * ? " < > |）'
  }
  return ''
}

/// 服务端模式定义 → 可编辑草稿。
/// 关键规则：`tools: []` 必须映成 'list'，绝不能当成「不限制」。
export function modeDraft(mode) {
  const tools = Array.isArray(mode?.tools) ? mode.tools : null
  return {
    name: String(mode?.name || ''),
    description: String(mode?.description || ''),
    read_only: !!mode?.read_only,
    external: mode?.external !== undefined ? !!mode.external : true,
    lock: !!mode?.lock,
    toolsMode: tools === null ? 'all' : 'list',
    tools: Array.isArray(tools) ? [...tools] : [],
    prompt: String(mode?.prompt || ''),
  }
}

/// 草稿 → PUT payload。
/// 规则：all → tools: null；list → 数组（含空数组）。
export function modePayload(draft) {
  const toolsMode = draft?.toolsMode === 'list' ? 'list' : 'all'
  return {
    description: String(draft?.description || ''),
    read_only: !!draft?.read_only,
    external: !!draft?.external,
    lock: !!draft?.lock,
    tools: toolsMode === 'all' ? null : normalizeNames(draft?.tools),
    prompt: String(draft?.prompt || ''),
  }
}

/// 名字数组归一：去空白、丢空项、去重、排序。
/// 排序是为了让「勾选集合」成为可直接比较的值，后端落盘也按排序写。
export function normalizeNames(list) {
  const arr = Array.isArray(list) ? list : []
  const seen = new Set()
  for (const raw of arr) {
    const n = typeof raw === 'string' ? raw.trim() : ''
    if (n) seen.add(n)
  }
  return [...seen].sort()
}

/// 基线 vs 草稿 是否有改动。
/// 关键规则：`[]` ≠ `null`；顺序不算改动；无基线返回 false。
export function modeDirty(baseline, draft) {
  if (!baseline) return false
  // 基线 tools 字段先归一化排序，乱序数组不算改动
  const aToolsRaw = baseline?.tools
  const aTools = aToolsRaw === null || aToolsRaw === undefined
    ? null
    : normalizeNames(Array.isArray(aToolsRaw) ? aToolsRaw : [])
  // 草稿 tools 字段归一化排序：直接读 draft.toolsMode，不经过 modePayload。
  //
  // `toolsMode` **未定义**时按「跟随基线」处理，不得当成 `'list'`：草稿缺该键（未经过
  // `modeDraft` 造的草稿、或子集草稿）时把它当空白名单，会让「没改任何东西」报成有改动
  // （实测：`{description:'d'}` 对 `{description:'d', tools:null}` 会返回 true）。
  const bTools = draft?.toolsMode === undefined
    ? (aToolsRaw === null || aToolsRaw === undefined
        ? null
        : normalizeNames(Array.isArray(aToolsRaw) ? aToolsRaw : []))
    : draft.toolsMode === 'all'
      ? null
      : normalizeNames(Array.isArray(draft?.tools) ? draft.tools : [])
  if (String(baseline.description || '') !== String(draft.description || '')) return true
  if (!!baseline.read_only !== !!draft.read_only) return true
  if (!!baseline.external !== !!draft.external) return true
  if (!!baseline.lock !== !!draft.lock) return true
  // tools 字段比较：null vs 空数组 是不同的
  if (aTools === null && bTools === null) {
    // 都为 null，相等
  } else if (aTools === null || bTools === null) {
    // 一个 null 一个非 null，不等
    return true
  } else {
    // normalizeNames 已经返回排序后的数组，直接比较即可
    // 测试用例：baseline.tools = ['b','a'], draft.tools = ['a','b'] → 归一化后都是 ['a','b']，返回 false
    if (aTools.length !== bTools.length) return true
    // 两边都是排序后的数组，直接逐元素比较
    for (let i = 0; i < aTools.length; i++) {
      if (aTools[i] !== bTools[i]) return true
    }
  }
  if (String(baseline.prompt || '') !== String(draft.prompt || '')) return true
  return false
}

/// 工具白名单项的三种形态（**与后端 `routes/modes_admin::validate_tools` 同口径**）。
///
/// - `external`：完整的外部工具全名（`mcp__github__list_issues`）；
/// - `wildcard`：外部来源前缀通配（`mcp__github__*` / `mcp__*`）——见 `isWildcardEntry`；
/// - `builtin`：内置 / 协议工具名（其余一切，由后端精确校验）。
export function classifyEntry(name) {
  const n = String(name || '').trim()
  if (isWildcardEntry(n)) return 'wildcard'
  if (n.startsWith('mcp__') || n.startsWith('ex__')) return 'external'
  return 'builtin'
}

/// 通配后缀（与后端 `tools::restriction::WILDCARD_SUFFIX` 同一字符）。
export const WILDCARD_SUFFIX = '*'

/// 是否为「外部来源前缀通配」项：末尾一个 `*`，前缀是 `mcp__` / `ex__` 打头且非空。
///
/// **必须与后端 `wildcard_prefix` 判据一致**：前端放行而后端 400，用户会拿到一个
/// 「按钮亮着、一点就报错」的界面；反过来（后端收下、前端不认）会让读回的定义在编辑器里
/// 显示成一条看不懂的普通工具名，用户一保存就把它当内置名送回去 → 400。
///
/// 收紧点（与后端一一对应）：不给内置工具开通配（`read_*` 无表达力增益）、
/// 不许 `*` 在中间（语义不唯一）、不许纯 `*`（表达「不限制」要用 `tools: null`）。
export function isWildcardEntry(name) {
  const n = String(name || '').trim()
  if (!n.endsWith(WILDCARD_SUFFIX)) return false
  const prefix = n.slice(0, -1)
  if (!prefix || prefix.includes(WILDCARD_SUFFIX)) return false
  return prefix.startsWith('mcp__') || prefix.startsWith('ex__')
}

/// 通配项的前缀（无 `*`）；非通配项返回 `''`。
export function wildcardPrefix(name) {
  return isWildcardEntry(name) ? String(name).trim().slice(0, -1) : ''
}

/// 某个工具全名是否被「精确项 + 通配项」这条白名单覆盖。
///
/// 与后端 `ToolRestriction::permits` 的 allow 侧同一语义（`*` 只做前缀匹配）。
/// 前端用它给清单项打「已放行」标记——**不能**简化成 `list.includes(name)`：
/// 那样在写着 `mcp__*` 的模式里，整个清单都会显示成「未启用」，而它们实际全部可用。
export function entryCovers(name, list) {
  const n = String(name || '').trim()
  const arr = Array.isArray(list) ? list : []
  for (const raw of arr) {
    const p = String(raw || '').trim()
    if (!p) continue
    if (isWildcardEntry(p)) {
      if (n.startsWith(wildcardPrefix(p))) return true
    } else if (p === n) {
      return true
    }
  }
  return false
}

/// 清单一组条目的**整组切换值**：把 `names` 全部加入 / 全部移出 `list`。
///
/// 供「勾选整个 MCP server」使用：把该 server 下**当前清单里的工具逐条列出**，
/// 而不是写一条 `mcp__server__*`——前者用户在编辑器里看得见每一条，后者是一个需要
/// 记住语法的抽象。通配留给「这个 server 的工具以后还会增删」的场景，由用户显式选择。
export function toggleAll(list, names, on) {
  const next = new Set(normalizeNames(Array.isArray(list) ? list : []))
  for (const raw of Array.isArray(names) ? names : []) {
    const n = String(raw || '').trim()
    if (!n) continue
    if (on) next.add(n)
    else next.delete(n)
  }
  return [...next].sort()
}

/// 白名单里被勾选的**具体工具名**（去掉通配项）。
export function concreteEntries(list) {
  return normalizeNames(Array.isArray(list) ? list : []).filter((n) => !isWildcardEntry(n))
}

/// 白名单里的通配项（去重排序）。
export function wildcardEntries(list) {
  return normalizeNames(Array.isArray(list) ? list : []).filter(isWildcardEntry)
}

/// 模式摘要文案：一句话说明该模式的工具裁剪状态。
///
/// 通配项**单独计数**：「白名单：已启用 3 项」在一个还写着 `mcp__*` 的模式上是**误导**——
/// 用户会以为外部工具全被挡住了，而实际整个来源都放行。故 `wildcards` 非空时如实追加一句。
export function toolsSummary(mode, wildcards = []) {
  const tools = mode?.tools
  const wild = (Array.isArray(wildcards) ? wildcards : []).filter(Boolean)
  const tail = wild.length ? `；另有 ${wild.length} 条外部来源通配：${wild.join('、')}` : ''
  if (tools === null || tools === undefined) {
    return `不限制：全部内置工具可用${tail}`
  }
  if (Array.isArray(tools)) {
    if (tools.length === 0) {
      return `白名单为空：仅保留 update_plan / finish_task 两个协议工具，无任何实操能力${tail}`
    }
    return `白名单：已列出 ${tools.length} 项${tail}`
  }
  return ''
}

/// 模式面板三态：ok / no-session / missing。
/// 与旧工具开关面板同守卫文案，保持界面体验一致。
export function modePanelState(hasSession, cwdMissing) {
  if (!hasSession) return 'no-session'
  return cwdMissing ? 'missing' : 'ok'
}

/// 该模式是否允许删除：有**文件载体**的模式均可删——项目级（`workspace`）或全局（`global`）。
/// 内置模式无文件不能删（`builtin` 且无 file）。`file` 字段由服务端按生效层给出，故以它为准。
export function canDelete(mode) {
  return mode?.source === 'workspace' || mode?.source === 'global'
}

/// 模式定义的作用域（层级）：`'project'`（项目级，写 `<cwd>/.coder/modes/`）或
/// `'global'`（全局，写 `<数据目录>/modes/`，所有工作区共用）。
///
/// 与后端 `source` 字面值的映射：后端用 `workspace` 表示项目级（历史字面值），本函数把两套
/// 口径收敛到一处，避免「前端一个词、后端另一个词」各自判一半。
export function scopeOfSource(source) {
  return source === 'global' ? 'global' : 'project'
}

/// 某条模式是否可在**某一作用域**下编辑/删除（即该层是否有文件）。
///
/// 判据只看「这条此刻生效的定义来自哪一层」：`source` 是 `global` 就只能在全局层删/改
/// （项目级那条文件根本不存在），反之亦然。内置（无文件）哪一层都不能改。
export function editableInScope(mode, scope) {
  if (!mode) return false
  if (mode.builtin === true && !mode.file) return false
  return scopeOfSource(mode?.source) === scope
}

/// 该模式是否**可编辑/可保存**：内置模式只读（定义由宿主代码声明，不得从界面改写）。
///
/// 判据是 `builtin` 标记（服务端下发，与「当前来源是 workspace/global 还是 builtin」无关）：
/// 手写一份 `<内置名>.md` 后 `source` 变成对应层级，但那条模式**依然是内置模式**，
/// 界面仍不得提供编辑入口（后端 `PUT` 也会 400）。
/// 缺 `builtin` 字段（老服务端 / 造出来的测试对象）时按「可编辑」处理，
/// 避免整块界面突然变成只读。
export function canEdit(mode) {
  if (!mode) return false
  return mode.builtin !== true
}

/// prompt 最大字节数：后端校验 32 KiB，前端先拦。
export const PROMPT_MAX_BYTES = 32 * 1024

/// 计算 prompt 文本的 UTF-8 字节数。
export function promptBytes(text) {
  return new Blob([String(text || '')]).size
}

/// prompt 是否超长。
export function promptTooLong(text) {
  return promptBytes(text) > PROMPT_MAX_BYTES
}

// ---------------------------------------------------------------------------
// 生效预览（`GET /api/modes/:name/effective` 的消费侧纯逻辑）
//
// 后端回答「这个模式下实际会下发哪些工具」，判据与真实下发完全同源。前端在这里做的只有
// 一件事：把「白名单里哪些项**命中不了任何工具**」算出来。那是模式配置**唯一的静默失效形态**
// ——名单里写错一项，工具只是静默消失，用户看不到任何报错。
// ---------------------------------------------------------------------------

/// 外部来源前缀 → 来源类别（与后端 `mcp::TOOL_PREFIX` / `plugins::TOOL_PREFIX` 逐字一致）。
export const EXTERNAL_SOURCE_PREFIXES = [
  ['mcp__', 'mcp'],
  ['ex__', 'plugin'],
]

/// 把端点的 `external_sources`（`{mcp:[…], plugins:[…]}`）摊平成
/// `[{kind, name, status, toolCount}]`——`entryReachability` 要按「来源」查状态，
/// 而端点给的是按类别分的两组。
///
/// 未连接时 `tools` 是空数组（工具名只在握手之后存在），因此 `toolCount` 只表示**已连接**来源
/// 的实测数量；不得据此推断「未连接的来源没有工具」。
export function flattenSources(effective) {
  const out = []
  const collect = (list, kind) => {
    for (const s of Array.isArray(list) ? list : []) {
      if (!s || typeof s.name !== 'string') continue
      out.push({
        kind,
        name: s.name,
        status: typeof s.status === 'string' ? s.status : '',
        enabled: s.enabled !== false,
        toolCount: Array.isArray(s.tools) ? s.tools.length : 0,
      })
    }
  }
  collect(effective?.external_sources?.mcp, 'mcp')
  collect(effective?.external_sources?.plugins, 'plugin')
  return out
}

/// 一条白名单项指向的外部来源（`{kind, name, source}`）；不是外部项 / 推不出来源名时返回 `null`。
///
/// `mcp__github__list_issues` → `{kind:'mcp', name:'github'}`；
/// `mcp__github__*` → 同上（通配项的来源名在 `__` 之前）；
/// `mcp__*` → 推不出具体来源（`name` 为空），返回 `null`——它表达的是「整个来源类别」。
function sourceOfEntry(entry, sources) {
  const n = String(entry || '').trim()
  for (const [prefix, kind] of EXTERNAL_SOURCE_PREFIXES) {
    if (!n.startsWith(prefix)) continue
    const rest = n.slice(prefix.length)
    const sep = rest.indexOf('__')
    const name = (sep >= 0 ? rest.slice(0, sep) : rest.replace(/\*$/, '')).trim()
    if (!name) return null
    const hit = (Array.isArray(sources) ? sources : []).find(
      (s) => s.kind === kind && s.name === name,
    )
    return { kind, name, source: hit || null }
  }
  return null
}

/// 一条白名单项在**工具全集**里的命中情况。
///
/// - `matched`：它此刻至少覆盖到 1 个真实工具；
/// - `unresolved`：核对不了（它指向的外部来源**未连接**，工具名此刻不存在于任何地方）。
///   与「未命中」必须分开：前者下一步是「把服务接上」或「先别改」，后者是「这名字写错了」。
/// - `reason`：人读原因（由本函数给出，界面直接渲染，**不得另写一版**）。
///
/// 反向判据（做错就会误报）：未连接的来源**不代表**白名单项写错了——`mcp__github__*` 在
/// github 断开时一个工具都匹配不到，但那正是它该有的样子。照着「匹配数为 0 即报错」实现，
/// 会在每次外部服务重启期间把用户正确的配置标成错误。
export function entryReachability(entry, universe, sources = []) {
  const n = String(entry || '').trim()
  const names = (Array.isArray(universe) ? universe : []).map((x) => String(x))
  if (!n) {
    return { entry: n, kind: 'empty', matched: false, unresolved: false, hits: [], reason: '空项：保存时会被忽略' }
  }
  if (isWildcardEntry(n)) {
    const prefix = wildcardPrefix(n)
    const hits = names.filter((x) => x.startsWith(prefix))
    if (hits.length) return { entry: n, kind: 'wildcard', matched: true, unresolved: false, hits }
    const src = sourceOfEntry(n, sources)
    if (src && src.source && src.source.status !== 'connected') {
      return {
        entry: n, kind: 'wildcard', matched: false, unresolved: true, hits: [],
        reason: `来源 ${src.name} 当前未连接（${src.source.status}），核对不了它覆盖了哪些工具`,
      }
    }
    return {
      entry: n, kind: 'wildcard', matched: false, unresolved: false, hits: [],
      reason: '当前没有任何工具名匹配这个前缀',
    }
  }
  if (names.includes(n)) {
    return { entry: n, kind: 'exact', matched: true, unresolved: false, hits: [n] }
  }
  const src = sourceOfEntry(n, sources)
  if (src && src.source && src.source.status !== 'connected') {
    return {
      entry: n, kind: 'exact', matched: false, unresolved: true, hits: [],
      reason: `来源 ${src.name} 当前未连接（${src.source.status}），核对不了这个工具是否存在`,
    }
  }
  if (src) {
    return {
      entry: n, kind: 'exact', matched: false, unresolved: false, hits: [],
      reason: src.source
        ? `来源 ${src.name} 里没有叫这个名字的工具（可能拼错）`
        : `来源 ${src.name} 未配置（或已被禁用），这个名字不会生效`,
    }
  }
  return {
    entry: n, kind: 'exact', matched: false, unresolved: false, hits: [],
    reason: '不在当前工具全集里（可能拼错，或它所属的外部来源没接上）',
  }
}

/// 白名单里**命中不了任何工具**的项（含核对不了的），按名单顺序返回。
///
/// `universe` = 端点的 `allowed` + `blocked` 两项的工具名（候选集被完整分成这两半，
/// 因此两者之和就是全集）。**不得**只用 `allowed`：那会把「被模式拦下、但真实存在」的工具
/// 当成不存在，于是每个被拦的工具都在白名单里被标成「未命中」。
export function unreachableEntries(list, universe, sources = []) {
  return normalizeNames(list)
    .map((e) => entryReachability(e, universe, sources))
    .filter((r) => !r.matched)
}

/// 预览结果的一句话结论（数字来自端点读数，界面不得另算一遍）。
export function effectiveSummary(effective) {
  if (!effective) return ''
  const c = effective.counts || {}
  const allowed = Number(c.allowed) || 0
  const blocked = Number(c.blocked) || 0
  const cand = Number(c.candidates) || 0
  const parts = []
  if (effective.workspace_missing) {
    parts.push(`工作区目录不存在，宿主会强制按只读（plan）运行，这里就是那时的实际能力`)
  }
  const agentBlocked = (Array.isArray(effective.blocked) ? effective.blocked : [])
    .filter((b) => b.layer === 'agent_type').length
  let line = `候选 ${cand} 项：放行 ${allowed} 项，拦截 ${blocked} 项`
  if (agentBlocked > 0) line += `（其中 ${agentBlocked} 项是被子代理类型「${effective.agent}」的白名单拦的）`
  parts.push(line)
  if (!effective.external) {
    parts.push('该模式不加载外部资源：MCP / 插件 / 技能连装配阶段都不参与（清单里的外部项不会生效）')
  }
  return parts.join('；')
}
