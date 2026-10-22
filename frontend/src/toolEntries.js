// 工具白名单条目的纯逻辑：精确名 / 外部前缀通配 / 整组切换。
//
// 从原「模式编辑器」抽出：单系统之后没有模式编辑器，但子代理类型的 tools 白名单
// 仍然需要这组判据。唯一实现，`settingsToolPicker` / `toolPreview` / 测试共用。

import { normalizeNames, isExternalToolName } from './toolsCatalog.js'

/// 通配后缀（与后端 `tools::restriction::WILDCARD_SUFFIX` 同一字符）。
export const WILDCARD_SUFFIX = '*'

/// 是否为「外部来源前缀通配」项：末尾一个 `*`，前缀是外部命名空间前缀打头且非空。
export function isWildcardEntry(name) {
  const n = String(name || '').trim()
  if (!n.endsWith(WILDCARD_SUFFIX)) return false
  const prefix = n.slice(0, -1)
  if (!prefix || prefix.includes(WILDCARD_SUFFIX)) return false
  return isExternalToolName(prefix)
}

/// 通配项的前缀（无 `*`）；非通配项返回 `''`。
export function wildcardPrefix(name) {
  return isWildcardEntry(name) ? String(name).trim().slice(0, -1) : ''
}

/// 某个工具全名是否被「精确项 + 通配项」这条白名单覆盖。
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

/// 工具白名单项的三种形态（与后端 `routes::agents_admin::validate_tools` 同口径）。
export function classifyEntry(name) {
  const n = String(name || '').trim()
  if (isWildcardEntry(n)) return 'wildcard'
  return isExternalToolName(n) ? 'external' : 'builtin'
}

/// 清单一组条目的整组切换值：把 `names` 全部加入 / 全部移出 `list`。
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

/// 白名单里被勾选的具体工具名（去掉通配项）。
export function concreteEntries(list) {
  return normalizeNames(Array.isArray(list) ? list : []).filter((n) => !isWildcardEntry(n))
}

/// 白名单里的通配项（去重排序）。
export function wildcardEntries(list) {
  return normalizeNames(Array.isArray(list) ? list : []).filter(isWildcardEntry)
}
