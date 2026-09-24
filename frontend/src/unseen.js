// 「用户此刻没在看这个页面」的判定与提醒构造（纯函数，可单测）。
//
// 为什么需要：这台服务器是 7x24 跑的，日常用法是「提交任务 → 切去干别的 → 回来看结果」。
// 但界面此前在后台标签页里跑完任务**什么信号都不给**（没有标题徽标、没有桌面通知），
// 用户只能靠反复切回来确认「跑完了没」。
//
// ⚠️ 这里的判据是 **isForeground（可见且有焦点）**，与「要不要继续轮询/同步」的判据
// （`isPageHidden`，仅 hidden 才停）**刻意不同**，两者不能互相"对齐"：
// - 轮询判据用 hidden，是因为浏览器只节流 hidden 页面；用 hasFocus 会造成
//   「明明看着却不同步」（已实测踩过的缺陷，见 visibility.js 顶部注释）。
// - 提醒判据反过来：用户在同屏另一个窗口里操作时，**确实没在看我们**，
//   此时给一个标题徽标正是它该有的行为。
// 把两者写成同一个判据，就会得到「切到别的窗口就再也收不到提醒」或「看着屏幕也弹通知」。

/** 页面标题的基础值（首次挂载时从 document.title 取，之后由徽标函数派生）。 */
export function baseTitle(current) {
  const t = String(current || '').replace(/^\(\d+\)\s*/, '')
  return t || 'Coder'
}

/** 把未读计数写进标题。0 时**原样返回**基础标题（不留 "(0)" 这种残留）。 */
export function titleWithBadge(base, count) {
  const n = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0
  return n > 0 ? `(${n}) ${base}` : base
}

/**
 * 这一条**已结束**的任务该不该计入「没被看到」。
 *
 * 只在正常结束路径上问一次（done / error / cancelled / interrupted 都算「有结果」——
 * 用户关心的恰恰是「它失败了没有」）。`foreground === true` 时不计数：人就盯着屏幕，
 * 再叠一个徽标是噪声。
 */
export function shouldCountUnseen({ foreground, ended }) {
  if (!ended) return false
  return foreground !== true
}

/**
 * 桌面通知的正文。不带 emoji、不带「Coder」前缀（系统会显示来源），
 * `detail`（调用方给的是**会话标题**，即「哪条任务」）缺失时只说状态，
 * 不编造成「任务完成：（空）」。
 */
export function notificationBody({ status, detail }) {
  const label = STATUS_LABEL[status] || '已结束'
  const s = typeof detail === 'string' ? detail.trim() : ''
  return s ? `${label}：${s}` : label
}

const STATUS_LABEL = {
  done: '任务完成',
  error: '任务失败',
  cancelled: '任务已取消',
  interrupted: '任务被中断',
}

/**
 * 能不能发桌面通知。**必须**同时满足：用户显式开过开关 + 权限已授予 + 环境支持。
 *
 * 权限只在用户**点开关的那一刻**申请（见 App 侧）——静默 requestPermission 会被
 * 浏览器拒绝并把功能永久标记为「打扰」，而且那是在用户没同意的情况下做的。
 */
export function canNotify({ enabled, permission }) {
  if (enabled !== true) return false
  return permission === 'granted'
}

/** 权限状态的中文说明（设置页要如实显示，不能只显示「已开启」）。 */
export function permissionText(permission) {
  switch (permission) {
    case 'granted':
      return '已授权'
    case 'denied':
      return '被浏览器拒绝（需在地址栏的站点设置里放行，界面上无法绕过）'
    // 规范里初始值是 **"default"**（不是 'prompt'——那是旧文档里的叫法）。
    // 两者都按「还没申请过」处理，实测 Chrome 报的是 default。
    case 'default':
    case 'prompt':
      return '尚未授权：点开关时会向浏览器申请'
    default:
      return '这台设备的浏览器不支持桌面通知'
  }
}
