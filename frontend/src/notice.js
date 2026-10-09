// 会话级提示/错误条的数据模型（纯逻辑，不依赖 React）。
//
// 为什么要有这一层（用户实测反馈「错误展示体验不好」）：原先只有一个 `error` 字符串 +
// 一条 `position:absolute` 铺满底部的红条，三个不同语义挤在同一通道里：
//   1. 失联横幅（`connectivity.js::createBannerMachine` 写入，恢复时自愈）；
//   2. 真实业务错误（后端 4xx/5xx 的正文，必须让人看见）；
//   3. 状态提示（如「当前没有正在运行的任务」）。
// 于是「提示」看起来像「故障」（全是红的），而且整条可点关闭 ⇒ **想选中复制错误文案
// 会顺手把它关掉**；长错误文案还会盖住整个输入区。
//
// 现在的口径：
//   - 两级：`info`（状态提示，中性色，`INFO_NOTICE_MS` 后自动消失）与
//     `error`（红色，常驻到人手动关闭，或由写入方自愈——失联横幅靠 `onRecover` 清）。
//   - 错误**不自动消失**：自动消失的错误等于没报（人可能正好在别的窗口）。
//   - 展示在 `noticeBar.jsx`，状态与定时器在 `useNotice.js`，样式在 `styles.css`。

export const NOTICE_KIND = { INFO: 'info', ERROR: 'error' }

/// 提示级（info）的存活时长。5 秒：够看清一句「状态已刷新」，又不至于一直占着输入区上方。
/// 错误级没有这个时限——它必须由人看见。
export const INFO_NOTICE_MS = 5000

/// 造一条提示。空文案 = 没有提示（返回 null，调用方据此收起条子）。
export function makeNotice(text, kind, now) {
  const t = String(text == null ? '' : text)
  if (!t) return null
  const k = kind === NOTICE_KIND.INFO ? NOTICE_KIND.INFO : NOTICE_KIND.ERROR
  return { text: t, kind: k, at: Number(now) || 0 }
}

/// 归约：把「要写的新提示」并进「当前提示」。
///
/// 同一条重复写入时**保留原对象**（连 `at` 一起保留）——两个后果都必须如此：
///   - 失联期间轮询会连续失败几十次，若每次都重置计时，info 级提示会被无限续期、
///     永远等不到自动消失；
///   - 每次写入都换对象会让 React 重渲染整条条子（长错误文案下是可见的抖动）。
export function nextNotice(prev, text, kind, now) {
  const next = makeNotice(text, kind, now)
  if (!next) return null
  if (prev && prev.text === next.text && prev.kind === next.kind) return prev
  return next
}

/// 是否该自动收起。只有提示级会过期；错误级必须由人关闭或由写入方自愈。
export function noticeExpired(n, now) {
  if (!n || n.kind !== NOTICE_KIND.INFO) return false
  return Number(now) - Number(n.at) >= INFO_NOTICE_MS
}

/// 无障碍语义：错误用 `alert`（读屏立即打断读出），提示用 `status`（和缓播报）。
export function noticeRole(kind) {
  return kind === NOTICE_KIND.INFO ? 'status' : 'alert'
}
