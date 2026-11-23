/**
 * 展示格式化：token 数、缓存命中率。**纯函数**，无状态无副作用。
 *
 * 为什么单列一个模块：这些是「展示口径」的唯一定义点。底栏、设置页、目标卡
 * 都显示 token；各算一套的症状是同一组数字在两处显示成不同样子（`150k` vs `150,000`），
 * 用户无法判断该信哪个。口径变动只应改这里。
 *
 * 移植自旧树 `frontend-legacy/src/format.js`，但**修掉了它自身的一处矛盾**：
 * 那边的注释写「≥10m → 8.1m」，而代码的 `m` 分支实际只在 ≥10,000,000 时命中，
 * 于是 `8_100_000` 显示成 `8100k`（注释举的例子根本不可达）。这里按代码的真实
 * 分段写文档，例子都是实测算得出的值。
 */

/**
 * Token 数紧凑格式，四档（阈值与旧树逐条一致，换掉会让熟悉旧界面的人觉得数字变了）：
 *
 * | 输入 | 输出 | 说明 |
 * |---|---|---|
 * | `< 1000` | `950` | 原样 |
 * | `< 10_000` | `9.5k` | 一位小数，`.0` 去掉 |
 * | `< 100_000` | `12.3k` | 一位小数 |
 * | `< 10_000_000` | `150k` / `8100k` | 取整（此档位数已经够多，小数无意义） |
 * | `≥ 10_000_000` | `10m` | 只有这一档才用 `m` |
 *
 * 为什么分段：底栏空间固定，而单个会话的累计 token 很容易到百万级；
 * 一律用千分位会让 `12,345,678` 挤占掉别的读数。
 */
export const fmtToken = (n: number): string => {
  const v = Math.max(0, Number(n) || 0)
  if (v < 1000) return String(v)
  if (v < 10_000) return `${(v / 1000).toFixed(1).replace(/\.0$/, '')}k`
  if (v < 10_000_000) return `${(v / 1000).toFixed(v < 100_000 ? 1 : 0).replace(/\.0$/, '')}k`
  return `${(v / 1_000_000).toFixed(1).replace(/\.0$/, '')}m`
}

/**
 * 百分比文本的**统一口径**：整数就不写小数，否则保留 1 位。
 *
 * 为什么不是「≥10% 一律取整」：800/1000 命中会被舍入成 `88%`——把 87.5% 说成 88%
 * 是无谓的信息损失，而 `87.5%` 只多一个字符。反过来 `90%` 也不该写成 `90.0%`。
 * 这条规则同时用于 `cacheHitRate` 与 `fmtPermille`，保证两个入口对同一组数字
 * 给出同一个字符串。
 */
function pctText(pct: number): string {
  const rounded = Math.round(pct)
  return Math.abs(pct - rounded) < 0.05 ? `${rounded}%` : `${pct.toFixed(1)}%`
}

/**
 * 缓存命中率（百分比文本）。入参是「全部输入」的构成三件套：
 * 命中 `cache_read` / 实收 `billed` / 新写 `cache_write`，命中率 = 命中 / 三者之和。
 *
 * 分母为 0（没有任何输入）时返回 `'—'`，**不谎报 0%**：0% 会被读成
 * 「缓存完全没命中」，而事实是「还没跑过」。
 */
export const cacheHitRate = (read: number, billed: number, write: number): string => {
  const r = Math.max(0, Number(read) || 0)
  const total = r + Math.max(0, Number(billed) || 0) + Math.max(0, Number(write) || 0)
  if (total <= 0) return '—'
  return pctText((r / total) * 100)
}

/**
 * 后端给的 `cache_hit_permille`（**千分比整数**，875 = 87.5%）→ 百分比文本。
 *
 * 为什么需要这个而不复用 `cacheHitRate`：汇总端点直接给千分比（合并值），此时
 * 前端手上没有三件套明细可用于重算。**不要**把它当百分比直接加 `%`——
 * 那会把 875 显示成 `875%`。
 */
export const fmtPermille = (permille: number): string => {
  const v = Math.max(0, Number(permille) || 0)
  if (v <= 0) return '—'
  return pctText(v / 10)
}

/**
 * 上下文占用比例 → 百分比文本（**向下取整**，不是四舍五入）。
 *
 * 为什么向下取整：这是「还剩多少空间」的读数。99.6% 四舍五入成 `100%` 会让用户
 * 以为已经满了（而他其实还有 0.4% 可用）；反过来 0.4% 舍成 `0%` 会让人以为
 * 上下文是空的。向下取整两头都保守：既不会谎报「满」，也不会把占用说成「空」——
 * 有占用时最少显示 `1%`（见下面的下限）。
 *
 * `window <= 0`（未知 / 不限制）返回 `'—'`：没有分母就没有比例，
 * 不能按 0 处理（那会显示 `0%`，与「空上下文」不可区分）。
 */
export const fmtContextPercent = (used: number, window: number): string => {
  const u = Math.max(0, Number(used) || 0)
  const w = Math.max(0, Number(window) || 0)
  if (w <= 0) return '—'
  if (u <= 0) return '0%'
  const floor = Math.floor((u / w) * 100)
  // 有占用就至少显示 1%：否则 0.4% 会显示成 `0%`，读起来像「上下文是空的」
  return `${Math.max(1, floor)}%`
}

/**
 * 上下文占用文案：`100/200k`（占用/窗口）。
 *
 * 窗口未知（`window <= 0`）时返回 `''`——**整段不渲染**。
 * 只显示 `100/` 或 `100/0` 是残缺读数，比不显示更差：用户会去猜分母。
 */
export const fmtContextUsage = (used: number, window: number): string => {
  const u = Math.max(0, Number(used) || 0)
  const w = Math.max(0, Number(window) || 0)
  if (w <= 0) return ''
  return `${fmtToken(u)}/${fmtToken(w)}`
}

/**
 * 毫秒 → 人读（`1.2s` / `2m05s`）。
 *
 * 唯一实现：结论卡的耗时、工具行的耗时、诊断面板都显示毫秒读数，
 * 各算一套的症状是同一段耗时在两处显示成不同样子。
 */
export const fmtMs = (ms: number | undefined): string => {
  if (ms === undefined || ms < 0) return ''
  if (ms < 1000) return `${Math.round(ms)}ms`
  const s = Math.round(ms / 1000)
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  const r = s % 60
  return r ? `${m}m${String(r).padStart(2, '0')}s` : `${m}m`
}

/**
 * 32 位字符串散列（`h*31 + charCode`，与 Java 的 `String.hashCode` 同式）。
 *
 * 为什么住在这里：它原本在 `live/finalize.ts` 与 `text/markdown.ts` 各有一份
 * **逐字相同**的实现（2026-11-24 扫出）。两份散列只要有一处改了乘数，同一段文本在
 * 「渲染缓存」与「占位消息 id」两条路径上就会算出不同的键——那种漂移不会报错，
 * 只会让缓存永远打不中（表现为「markdown 每次重渲染都重新解析」）。
 *
 * 用途：① markdown 渲染结果的缓存键；② 乐观插入消息的临时负 id（同 run 内稳定即可）。
 * 非加密用途，不做碰撞防护。
 */
export function hash32(s: string): number {
  let h = 0
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0
  return h
}
