// 局域网设置相关的纯逻辑（与渲染分离，便于单测）。

/// 从 `POST /api/auth/rotate` 的响应里取出新口令。
///
/// 为什么不能容忍空值：轮换成功后，旧口令立即失效。若此时界面仍显示旧口令，
/// 用户照着它去配手机就会发现「口令明明对却连不上」——这是轮换路径里唯一
/// 会把用户引进死路的分支，必须显式失败。
export function tokenFromRotateResponse(res) {
  const t = typeof res?.token === 'string' ? res.token.trim() : ''
  if (!t) {
    throw new Error('服务端未返回新口令，请勿按界面上的旧口令配置设备')
  }
  return t
}

/// 口令是否已经就绪（后端启动时保证生成；空值只可能是老库或读失败）。
export function hasToken(settings) {
  return typeof settings?.lan_token === 'string' && settings.lan_token.trim() !== ''
}

/// 扫码登录链接：`<设备地址>/#t=<口令>`。
///
/// 口令放在 **URL 哈希**里而不是查询串：哈希只在浏览器本地存在，永不随请求发给服务端，
/// 因此口令不会出现在服务端访问日志、`Referer`，也不会被中间代理记进请求行。
/// 前端读到后立刻用 `history.replaceState` 抹掉地址栏里那一份（见 `App.jsx` 的扫码流程）。
export function loginUrl(base, token) {
  const b = String(base || '').trim().replace(/\/+$/, '')
  const t = String(token || '').trim()
  // 缺任一半都不生成「半截链接」：扫出来只会是打不开的地址或注定失败的口令。
  if (!b || !t) return ''
  return `${b}/#t=${encodeURIComponent(t)}`
}

/// 从 `location.hash` 里取出口令；不是扫码进来的（哈希里没有 `t`）时返回空串。
export function tokenFromHash(hash) {
  const raw = String(hash || '').trim().replace(/^#/, '')
  if (!raw) return ''
  let v = ''
  try {
    v = new URLSearchParams(raw).get('t') || ''
  } catch {
    return ''
  }
  return v.trim()
}
