/**
 * 局域网扫码登录的**纯逻辑**（与渲染分离，便于单测）。
 *
 * 用途：设置页的二维码把「设备地址 + 访问口令」编码成一个链接，手机扫码打开后自动登录，
 * 省掉在手机键盘上敲 32 位十六进制。
 *
 * 三条安全约束（每一条都有对应的失败形态，不是洁癖）：
 *
 * 1. **口令只走 URL 哈希（`#t=`），不走查询串**。哈希只在浏览器本地存在，永不随请求
 *    发给服务端——放查询串会让口令进服务端访问日志、`Referer` 与中间代理的请求行。
 * 2. **读到就立刻从地址栏抹掉**（`history.replaceState`），否则它会写进浏览历史与书签，
 *    下一个人在这台手机上打开浏览器就能直接进（`stripTokenHash`）。
 * 3. **口令轮换后旧二维码立即失效**：那时扫码会落到口令门并提示重新扫码
 *    （`tokenFromHash` 取出的旧口令换不到 Cookie，`POST /api/auth` 返回 401）。
 */

/**
 * 扫码登录链接：`<设备地址>/#t=<口令>`。
 *
 * 缺任一半都返回空串而不是拼出「半截链接」：扫出来只会是打不开的地址或注定失败的口令，
 * 而用户会以为是网络问题。
 *
 * 地址末尾的斜杠先剥掉再拼：`http://x:7610` 与 `http://x:7610/` 两种写法都会得到
 * `http://x:7610/#t=…`，不剥会出现 `//#t=` 这种能打开但语义含糊的地址。
 */
export function loginUrl(base: string, token: string): string {
  const b = String(base ?? '').trim().replace(/\/+$/, '')
  const t = String(token ?? '').trim()
  if (!b || !t) return ''
  return `${b}/#t=${encodeURIComponent(t)}`
}

/**
 * 从 `location.hash` 里取出口令；不是扫码进来的（哈希里没有 `t`）时返回空串。
 *
 * `URLSearchParams` 会对 `%XX` 解码，与 `loginUrl` 的 `encodeURIComponent` 对称。
 * 用 try 包住是因为某些极端输入会让它抛错（例如孤立的 `%`），而这条路径在首屏——
 * 抛出去就是白屏，代价与收益完全不成比例。
 */
export function tokenFromHash(hash: string): string {
  const raw = String(hash ?? '').trim().replace(/^#/, '')
  if (!raw) return ''
  let v = ''
  try {
    v = new URLSearchParams(raw).get('t') ?? ''
  } catch {
    return ''
  }
  return v.trim()
}

/**
 * 清掉地址栏里的口令（保留 path 与 query，只去掉 hash）。
 *
 * 必须在取出令牌**之后、提交之前**调用：提交要一次往返，那时用户看得见地址栏，
 * 而截图/录屏随时可能发生。
 *
 * 不依赖 `new URL()`：`replaceState` 接受的本来就是**相对地址**（这正是我们要的，
 * 它不改变 origin），而 `new URL(href)` 在少数环境（happy-dom 的桩、`about:blank`）
 * 会因缺少 base 抛错——一条安全清理路径不该有抛错分支。
 */
export function stripTokenHash(href: string): string {
  const noHash = String(href ?? '').split('#')[0] ?? ''
  // 绝对地址交给 URL 拆 path/query；不合法时退回「去掉 origin 前缀」的近似
  // （此时它的唯一用途是喂给 replaceState，仍然是同一个源）
  try {
    const u = new URL(noHash)
    return u.pathname + u.search
  } catch {
    const m = /^[a-z][a-z0-9+.-]*:\/\/[^/]*/i.exec(noHash)
    return m ? noHash.slice(m[0].length) || '/' : noHash || '/'
  }
}

/**
 * 多网卡时的**二维码首选地址**。
 *
 * 为什么需要挑：`settings.lan_urls` 是后端枚举出的全部候选（可能有线 + 无线 + 热点），
 * 而手机只连得上其中一个。默认取第一个（后端按默认路由排过序，见 `lan_urls`），
 * 用户可在界面上切换；选过的地址若从候选里消失（拔了网线），必须回落到第一个——
 * 否则二维码会指向一个已经不存在的地址，而界面看起来完全正常。
 */
export function pickQrUrl(urls: readonly string[], preferred: string): string {
  if (urls.length === 0) return ''
  return urls.includes(preferred) ? preferred : (urls[0] as string)
}
