// 工作区显示名：目录名消歧 + 别名优先级。
//
// 为什么需要：不同工作区常以同名目录结尾（如 `\rust\coder` 与 `\go\coder`），
// 只取目录名会让侧栏出现两个一模一样的 `coder`，无法区分。做法是「仅在冲突时
// 才补足信息」——无同名时保持简洁的 `coder`，有同名时自动向上补父目录直到可区分
// （VS Code / IntelliJ 多根工作区的通行做法，遵循最小惊讶原则）。
//
// 纯函数、无依赖，便于单测（见同目录 wsName.test.mjs）。

/** 路径按 `\` 与 `/` 切段（去掉空段，兼容 `D:\a\` 尾斜杠与 UNC 前缀）。 */
function segments(path) {
  return String(path || '').split(/[\\/]+/).filter(Boolean)
}

/** 目录名（最后一段）；无段时回落原串。 */
export function basename(path) {
  const segs = segments(path)
  return segs.length ? segs[segs.length - 1] : String(path || '')
}

/** 用 sep 把 path 的末尾 depth 段拼起来（depth 超过段数时返回整串）。 */
function tail(path, depth, sep = ' / ') {
  const segs = segments(path)
  return segs.slice(-depth).join(sep)
}

/**
 * 计算「目录名 → 消歧显示名」映射。
 *
 * 规则（对每个路径独立判定，但判定需看到全部路径）：
 * 1. 默认显示目录名（最后一段）。
 * 2. 若目录名与其它路径重复，逐级向上补父目录段（`go / coder`），直到本路径的
 *    这段「后缀」在所有路径中唯一。
 * 3. 补到盘根/根仍冲突（例如 `\a\src\x` 与 `\b\src\x` 的段完全相同），
 *    退化为完整路径，保证一定能区分。
 *
 * `exclude` 中的路径不参与消歧、也不被消歧（用于已别名的工作区：别名优先，
 * 它既不占用「目录名唯一性」的判定，也不需要自动补前缀）。
 *
 * 返回 `Map<string, string>`（键为传入的原路径字符串）。
 */
export function disambiguateNames(cwds, exclude = new Set()) {
  const paths = []
  for (const p of cwds || []) {
    if (!p) continue
    if (exclude.has(p)) continue
    if (!paths.includes(p)) paths.push(p)
  }
  // 每个路径的段序列（用于逐级加长后缀）
  const segsOf = new Map(paths.map((p) => [p, segments(p)]))
  const result = new Map()
  for (const p of paths) {
    const segs = segsOf.get(p)
    let chosen = null
    // depth 从 1（仅目录名）逐级加长到全部段
    for (let depth = 1; depth <= segs.length; depth++) {
      const suffix = segs.slice(-depth)
      const clashes = paths.some((q) => {
        if (q === p) return false
        const qs = segsOf.get(q)
        if (qs.length < depth) return false
        const qSuffix = qs.slice(-depth)
        return qSuffix.every((s, i) => eqSeg(s, suffix[i]))
      })
      if (!clashes) {
        chosen = depth <= 1 ? segs[segs.length - 1] : tail(p, depth)
        break
      }
    }
    // 全部段都冲突：退化为完整路径（含盘符），一定唯一
    if (chosen == null) chosen = String(p)
    result.set(p, chosen)
  }
  return result
}

/** 段比较：Windows 路径大小写不敏感。 */
function eqSeg(a, b) {
  return String(a).toLowerCase() === String(b).toLowerCase()
}

/**
 * 组装最终显示名解析器：别名优先，其次消歧结果，最后回落目录名。
 *
 * `names` 为 `[{ cwd, name }]`（别名列表）；`labelOf` 为消歧结果查表函数。
 * 返回 `label(cwd)` 函数。匹配沿用与置顶/分组一致的路径归一（去尾斜杠 + 忽略大小写）。
 */
export function makeDisplayName(names, labelOf) {
  return (cwd) => {
    const alias = (names || []).find((a) => samePath(a.cwd, cwd))?.name
    if (alias) return alias
    return labelOf(cwd) || basename(cwd)
  }
}

/**
 * 路径归一比较，与 `crates/app/src/pins.rs::normalize` 逐字同源：
 * 统一正反斜杠为 `\` → 去尾斜杠 → 转小写。
 *
 * **必须统一正反斜杠**：同一个工作区在 DB 里可能同时存在
 * `D:\a\b` 与 `D:/a/b` 两种写法（不同入口写入），若只去尾斜杠+小写则二者不等，
 * 该工作区会被拆成两组（置顶组一个、工作区组一个），侧栏出现重复的同名分组。
 */
export function samePath(a, b) {
  const norm = (p) => String(p || '').replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase()
  return !!norm(a) && norm(a) === norm(b)
}
