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
