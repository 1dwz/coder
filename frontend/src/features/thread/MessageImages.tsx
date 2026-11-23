import { useMemo } from 'react'

/**
 * 消息气泡里的图片（用户上传 / 粘贴的那几张）。
 *
 * ## 为什么必须存在这个组件
 *
 * 2026-11 操作者报「我输入是带有图片的 前端没有图片反馈啊」「只输入图片的时候会卡住」。
 * 两次是同一个根因：`messages.images` 这一列**前端从来没渲染过**。
 * 后果按消息内容分两档，都不报错：
 * - 图 + 文字：正文照常显示，图**根本不存在**——用户以为图没发出去，会再发一遍；
 * - **只有图**（后端 `validate_input` 明确允许「空正文 + 有图」）：气泡里一个字都没有，
 *   屏幕上凭空多出一片空白。用户看到的是「发出去了，但什么都没发生」——被描述成「卡住」。
 *
 * 判据只能靠**这一列**：图片不进正文，`content` 里没有任何痕迹（`〔图片〕` 之类的占位
 * 也不存在），所以「渲染正文」永远补不出它。
 *
 * ## 三个必须吃住的形态
 *
 * 1. 空 / `null`：没有图，返回 `null`（不占 DOM）；
 * 2. 合法 JSON `[{mime,data}]`：`data` 是**不带 data URL 前缀**的 base64，要自己拼；
 * 3. **坏 JSON**（旧库 / 手工改过库）：**不抛**、不吞成「没有图」——保留一句可见说明，
 *    否则又回到「消息看起来是空的」这个原始缺陷。
 *
 * 图源一律用 data URL（库里的 base64 原样转）：不进任何 URL 请求，也就没有鉴权与
 * 路径穿越问题；代价是长会话的 DOM 会带 base64，所以缩略图按固定尺寸裁切渲染。
 */

type MessageImage = {
  mime: string
  /** base64（不含 data URL 前缀） */
  data: string
  /** 供 `<img src>` 用的完整 data URL */
  url: string
}

/**
 * 解析 `messages.images` 那一列（JSON 字符串）→ 可渲染的图列表。
 *
 * 逐条校验 `mime` / `data` 都是非空字符串：坏条目**丢弃而不是渲染成空图**
 * （空 `src` 会让浏览器按当前页面地址再发一次请求，那是纯噪声）。
 * `mime` 兜底 `image/png`：库里有历史行没写 mime 时，把图当 PNG 显示比整条丢掉更有用。
 */
export function parseMessageImages(raw: string | null | undefined): MessageImage[] {
  if (!raw) return []
  let v: unknown
  try {
    v = JSON.parse(raw)
  } catch {
    return []
  }
  if (!Array.isArray(v)) return []
  const out: MessageImage[] = []
  for (const item of v) {
    if (!item || typeof item !== 'object') continue
    const o = item as { mime?: unknown; data?: unknown }
    const data = typeof o.data === 'string' ? o.data : ''
    if (!data) continue
    const mime = typeof o.mime === 'string' && o.mime ? o.mime : 'image/png'
    out.push({ mime, data, url: `data:${mime};base64,${data}` })
  }
  return out
}

/**
 * 渲染一条消息附带的图片。
 *
 * `raw` 非空却解析不出任何图时，给一句「图片无法显示」而不是静默返回 `null`：
 * 那一行的正文往往也是空的（纯图片消息），静默等于整条消息消失。
 */
export function MessageImages({ raw }: { raw?: string | null }) {
  const imgs = useMemo(() => parseMessageImages(raw), [raw])
  if (imgs.length === 0) {
    return raw ? <p className="f-msg__img-note">（图片无法显示：数据已损坏）</p> : null
  }
  return (
    <div className="f-msg__images">
      {imgs.map((im, i) => (
        <button
          key={`${i}-${im.data.length}`}
          type="button"
          className="f-msg__img"
          // 点击放大：新标签页打开同一份 data URL（不值得为预览再加一层弹窗状态）
          onClick={() => window.open(im.url, '_blank')}
          title="点击放大预览"
          aria-label={`查看第 ${i + 1} 张图片（共 ${imgs.length} 张）`}
        >
          <img src={im.url} alt="" />
        </button>
      ))}
    </div>
  )
}
