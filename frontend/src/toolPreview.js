// 生效预览的**共享纯逻辑**（模式端点与子代理类型端点共用）。
//
// 两个端点（`GET /api/modes/:name/effective` 与 `GET /api/agents/:name/effective`）的响应
// 同形，前端要做的事也完全一样。放在这里而不是各自一份：两份判据必然漂移，而漂移的症状是
// 「同一个工具在模式页被标成未命中、在子代理页却是正常的」——**同一事实两处不同答案**，
// 是最难被用户发现的一类缺陷。
//
// 后端负责的部分：候选集、放行/拦截、拦截的层归属（都调与真实运行相同的判据）。
// 本文件负责的部分：把「白名单里哪些项**命中不了任何工具**」算出来。那是配置**唯一的静默
// 失效形态**——名单里写错一项，工具只是静默消失，用户看不到任何报错。

import { isWildcardEntry, wildcardPrefix } from './modeEditor.js'
import { normalizeNames, EXTERNAL_TOOL_PREFIXES } from './toolsCatalog.js'

/// 外部来源前缀 → 来源类别（与后端 `mcp::TOOL_PREFIX` / `plugins::TOOL_PREFIX` 逐字一致）。
///
/// 这里是**转出**而不是自己写一份：唯一实现在 `toolsCatalog.js`
/// （本模块与 modeEditor / toolsCatalog 三处共用），
/// 由 `toolPreview.test.mjs` 解析 Rust 源码把守。
export const EXTERNAL_SOURCE_PREFIXES = EXTERNAL_TOOL_PREFIXES

/// 把端点的 `external_sources`（`{mcp:[…], plugins:[…]}`）摊平成
/// `[{kind, name, status, enabled, toolCount}]`——`entryReachability` 要按「来源」查状态，
/// 而端点给的是按类别分的两组。
///
/// 未连接时 `tools` 是空数组（工具名只在握手之后存在），因此 `toolCount` 只表示**已连接**
/// 来源的实测数量；**不得**据此推断「未连接的来源没有工具」。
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
///   必须与「未命中」分开：前者下一步是「把服务接上」或「先别改」，后者是「这名字写错了」。
/// - `reason`：人读原因（由本函数给出，界面直接渲染，**不得另写一版**）。
///
/// 反向判据（做错就会误报）：未连接的来源**不代表**白名单项写错了——`mcp__github__*` 在
/// github 断开时一个工具都匹配不到，但那正是它该有的样子。照着「匹配数为 0 即报错」实现，
/// 会在每次外部服务重启期间把用户正确的配置标成错误。
export function entryReachability(entry, universe, sources = []) {
  const n = String(entry || '').trim()
  const names = (Array.isArray(universe) ? universe : []).map((x) => String(x))
  if (!n) {
    return {
      entry: n, kind: 'empty', matched: false, unresolved: false, hits: [],
      reason: '空项：保存时会被忽略',
    }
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

/// 预览响应里「工具全集」的取法（**唯一实现**）。
///
/// 全量工具名 = `allowed ∪ blocked`。两个页面必须用同一个取法：预览响应的两种形态里，
/// 模式端点有 `roster`（模式的名单）、子代理端点有 `declared_tools`（类型的名单），
/// 两者都可能为 `null` / 空数组，因此**不能用它们当全集**。
export function universeOf(effective) {
  const allowed = Array.isArray(effective?.allowed) ? effective.allowed : []
  const blocked = Array.isArray(effective?.blocked) ? effective.blocked : []
  return [...allowed.map((a) => a?.name), ...blocked.map((b) => b?.name)].filter(
    (n) => typeof n === 'string' && n,
  )
}

/// 预览结果的一句话结论（数字来自端点读数，界面不得另算一遍）。
///
/// 两种端点共用。差异里**唯一需要分支的是「谁的白名单拦的」**——模式端点里那个类型是用户
/// 指定的（`agent` 字段，可能为空），子代理端点里就是**正在预览的这个类型自己**。
/// 判据用后端显式下发的 `subject`（`"mode"` / `"agent"`），**不靠猜字段在不在**：
/// 猜的判据在字段改名后会静默走错分支，而症状是一句读起来像
/// 「explore 的白名单拦下了 explore」的文案——不报错，只是说错话。
export function effectiveSummary(effective) {
  if (!effective) return ''
  const c = effective.counts || {}
  const allowed = Number(c.allowed) || 0
  const blocked = Number(c.blocked) || 0
  const cand = Number(c.candidates) || 0
  const parts = []
  if (effective.workspace_missing) {
    parts.push('工作区目录不存在，宿主会强制按只读（plan）运行，这里就是那时的实际能力')
  }
  const agentBlocked = (Array.isArray(effective.blocked) ? effective.blocked : [])
    .filter((b) => b.layer === 'agent_type').length
  let line = `候选 ${cand} 项：放行 ${allowed} 项，拦截 ${blocked} 项`
  if (agentBlocked > 0) {
    line += effective.subject === 'agent'
      ? `（其中 ${agentBlocked} 项被子代理类型自己的白名单拦下）`
      : `（其中 ${agentBlocked} 项是被子代理类型「${effective.agent}」的白名单拦的）`
  }
  parts.push(line)
  if (effective.external === false) {
    parts.push('该模式不加载外部资源：MCP / 插件 / 技能连装配阶段都不参与（清单里的外部项不会生效）')
  }
  if (effective.unrestricted === true) {
    parts.push('该类型未声明工具白名单 → 不限制（能调用放行集合里的全部工具）')
  }
  return parts.join('；')
}
