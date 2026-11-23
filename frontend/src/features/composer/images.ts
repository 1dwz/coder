/**
 * 图片处理：粘贴 / 拖拽 / 文件选择 → 压缩 → base64。
 *
 * 三条入口（粘贴 / 拖拽 / 「+」按钮）**共用这一份**，任何分叉都会让压缩、大小校验、
 * 超限提示在这些入口之间不一致——旧实现正是靠「三条入口都调 `addImageFiles`」来保证一致。
 *
 * 纯函数部分（`imageMimeOf` / `pickImageFiles` / `ACCEPT_IMAGE_ATTR`）可在 node 单测里
 * 直接跑；`fileToImage` / `compressImage` 依赖 FileReader / canvas / Image，属浏览器环境，
 * 由真实浏览器验收覆盖。
 */

/** 允许的图片 MIME（粘贴/拖拽过滤，非图片直接忽略）。 */
const IMAGE_MIME_RE = /^image\/(png|jpe?g|gif|webp|bmp)$/i

/**
 * 文件名后缀 → MIME。
 *
 * 为什么需要它：部分剪贴板来源（截图工具、Office、某些浏览器）给出的 `File.type`
 * 是空串，只能靠扩展名判定是否图片；同时把后缀映射为 MIME 供 data URL 使用。
 */
export const IMAGE_EXT_MIME: Record<string, string> = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  gif: 'image/gif',
  webp: 'image/webp',
  bmp: 'image/bmp',
}

/**
 * `<input type="file" accept>` 的取值：由 `IMAGE_EXT_MIME` **派生**，保证「选择器允许的类型」
 * 与「`imageMimeOf` 实际接受的类型」永远一致。
 *
 * 不要手写这个字符串：一旦与 `imageMimeOf` 不一致，用户能选中文件却被静默忽略，
 * 表现为「点了 + 选图没反应」。`images.test.ts` 把守这条闭环。
 */
export const ACCEPT_IMAGE_ATTR = Object.keys(IMAGE_EXT_MIME)
  .map((e) => `.${e}`)
  .join(',')

/**
 * 后端对「一条消息随附全部图片的 base64 总和」的硬上限。
 *
 * 权威源：`crates/app/src/routes/chat.rs::MAX_CHAT_IMAGE_BYTES`（8 MiB），
 * 由 `/api/chat`、`/api/runs/:id/input`、`/api/sessions/:id/queue` 三处共用
 * （`validate_input`）。**前端必须在提交前就守住它**：让后端拒绝的话，用户拿到的
 * 是一条与图片无关的提示（旧文案指向「长文本请改用粘贴落盘」），无法自行归因。
 */
export const BACKEND_IMAGE_BUDGET_BYTES = 8 * 1024 * 1024

/**
 * 单张图（**原始文件字节**）的上限。
 *
 * 必须明显小于 [`BACKEND_IMAGE_BUDGET_BYTES`]：文件转 base64 约放大到 1.37 倍，
 * 若单图上限 ≥ 预算，一张图就能单独把整条消息顶成 413。取 5 MiB 的依据是
 * `8 MiB ÷ 1.37 ≈ 5.8 MiB`，留出余量；而正常情况下图片会先被压缩到
 * [`IMAGE_TARGET_BYTES`]（1.5 MB），这条上限只在压缩失效时（GIF 跳过压缩、
 * BMP 解码失败）才起作用。
 */
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024

/** 已选图片的 base64 总和上限（直接与后端同一判据比较，留 64 KiB 余量）。 */
export const MAX_TOTAL_IMAGE_BYTES = BACKEND_IMAGE_BUDGET_BYTES - 64 * 1024

/**
 * 主动压缩的长边基准。
 *
 * 1568 是主流视觉模型（GPT-4o / Claude）的分块基准，超过这一边长的分辨率对模型
 * 没有额外收益，只会把请求体与每轮上下文一起撑大。
 */
export const IMAGE_MAX_DIM = 1568

/** 压缩后的目标体积：超过则逐步降质。 */
export const IMAGE_TARGET_BYTES = 1.5 * 1024 * 1024

import type { PendingImage } from '@/state/ui'

/** 归一化图片 MIME：优先 `File.type`；为空或非 `image/*` 时按扩展名推断。非图片返回 null。 */
export function imageMimeOf(file: { type?: string; name?: string } | null | undefined): string | null {
  if (!file) return null
  const t = (file.type || '').toLowerCase()
  if (IMAGE_MIME_RE.test(t)) return t
  const name = (file.name || '').toLowerCase()
  const ext = name.includes('.') ? name.slice(name.lastIndexOf('.') + 1) : ''
  return IMAGE_EXT_MIME[ext] ?? null
}

/**
 * 读一个设计令牌（`--x`）的计算值，取不到时用 `fallback`。
 *
 * 为什么 canvas 的填充色也要走令牌：`gates/tokens.test.mjs` 把守「除 tokens.css 外
 * 不得出现颜色字面量」，而它同时扫描 `.ts` —— canvas API 没有例外。
 */
function cssToken(name: string, fallback: string): string {
  if (typeof document === 'undefined') return fallback
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim()
  return v || fallback
}

/**
 * 图片解码的超时（毫秒）。
 * 为什么必须有：`new Image()` 的 `onload` / `onerror` **都可能永远不触发**——
 * 无法解码的 data URL、被 CSP 拦下的图、某些 SVN/EMF 变体都会静默挂住。
 * 不加超时的话 `fileToImage` 的 Promise 永不 resolve：用户看到的是「选了图没反应」，
 * 而且连错误横幅都没有（await 后面的代码根本没执行）。happy-dom 下实测就是这一形态。
 */
const DECODE_TIMEOUT_MS = 3000

/**
 * 用 canvas 等比缩放到长边 ≤ `maxDim` 并重编码为 JPEG（体积远小于原始 PNG/BMP）。
 *
 * 无法解码（如 SVG）、环境不支持 canvas 或解码超时时返回 null，调用方回退原图。
 */
async function compressImage(
  dataUrl: string,
  maxDim: number = IMAGE_MAX_DIM,
  targetBytes: number = IMAGE_TARGET_BYTES,
): Promise<{ dataUrl: string; mime: string } | null> {
  const img = await new Promise<HTMLImageElement | null>((resolve) => {
    const el = new Image()
    let settled = false
    const done = (v: HTMLImageElement | null) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolve(v)
    }
    // 超时不是错误：压缩是「能压就压」的优化，失败就回退原图（原图仍可用）
    const timer = setTimeout(() => done(null), DECODE_TIMEOUT_MS)
    el.onload = () => done(el)
    el.onerror = () => done(null)
    el.src = dataUrl
  })
  if (!img || !img.width || !img.height) return null
  const scale = Math.min(1, maxDim / Math.max(img.width, img.height))
  const w = Math.max(1, Math.round(img.width * scale))
  const h = Math.max(1, Math.round(img.height * scale))
  const canvas = document.createElement('canvas')
  canvas.width = w
  canvas.height = h
  const ctx = canvas.getContext('2d')
  if (!ctx) return null
  // 白底：PNG 的透明区域转 JPEG 会变黑，先铺白避免出现黑块。
  // 取值走设计令牌（`tokens.test.mjs` 把守「颜色只在 tokens.css 里出现」，它也扫 .ts）；
  // 读不到时回落 CSS 命名色 `white` —— 命名色不是字面量，不破坏那条判据。
  ctx.fillStyle = cssToken('--img-flatten', 'white')
  ctx.fillRect(0, 0, w, h)
  ctx.drawImage(img, 0, 0, w, h)
  let quality = 0.85
  let out = canvas.toDataURL('image/jpeg', quality)
  while (out.length * 0.75 > targetBytes && quality > 0.5) {
    quality -= 0.1
    out = canvas.toDataURL('image/jpeg', quality)
  }
  return { dataUrl: out, mime: 'image/jpeg' }
}

/**
 * `File` → `{ mime, data, url }`。读入后主动压缩；压缩失败或压缩后更大则回退原图。
 *
 * 返回值第三种形态是 `{ error }`（超限）：由调用方弹一条可读的错误横幅，
 * **不要**静默丢弃——「选了图没反应」是用户无法自行归因的失败。
 */
export async function fileToImage(
  file: File,
): Promise<PendingImage | { error: string } | null> {
  return new Promise((resolve) => {
    const mime = imageMimeOf(file)
    if (!mime) return resolve(null)
    if (file.size > MAX_IMAGE_BYTES) {
      return resolve({
        error: `图片过大（${(file.size / 1048576).toFixed(1)}MB > ${MAX_IMAGE_BYTES / 1048576}MB），请先裁剪或用截图工具重截`,
      })
    }
    const reader = new FileReader()
    reader.onload = async () => {
      const rawUrl = String(reader.result || '')
      const comma = rawUrl.indexOf(',')
      const rawData = comma >= 0 ? rawUrl.slice(comma + 1) : ''
      if (!rawData) return resolve(null)
      // data URL 自带真实 MIME（`data:image/png;base64,…`）：比 `File.type` 更可靠。
      const urlMime = /^data:([^;,]+)[;,]/.exec(rawUrl)?.[1]
      const origMime = urlMime && /^image\//i.test(urlMime) ? urlMime : mime
      let finalUrl = rawUrl
      let finalMime = origMime
      // GIF（动图）跳过压缩：canvas 重编码会丢动画，宁可大一点也要保住它。
      if (!/gif/i.test(origMime)) {
        try {
          const small = await compressImage(rawUrl)
          if (small && small.dataUrl.length < rawUrl.length) {
            finalUrl = small.dataUrl
            finalMime = small.mime
          }
        } catch {
          // 压缩失败：回退原图（不是错误——原图仍可用）
        }
      }
      const c = finalUrl.indexOf(',')
      const data = c >= 0 ? finalUrl.slice(c + 1) : rawData
      if (!data) return resolve(null)
      resolve({ mime: finalMime, data, url: finalUrl })
    }
    reader.onerror = () => resolve(null)
    reader.readAsDataURL(file)
  })
}

/**
 * 从粘贴/拖拽的 DataTransfer 里提取图片 `File` 列表（只筛选，不转换）。
 *
 * 兼容真实剪贴板的多种形态：`items(kind=file)` → `files`；两者的 `File.type` 都可能是
 * 空串，统一走 `imageMimeOf`（type + 扩展名兜底）判定。`items` 已有图片时**不再取 files**，
 * 否则同一文件会进两份。
 */
export function pickImageFiles(dt: DataTransfer | null | undefined): File[] {
  const out: File[] = []
  const pushIfImage = (f: File | null | undefined) => {
    if (f && imageMimeOf(f)) out.push(f)
  }
  const items = dt?.items
  if (items) {
    for (const it of Array.from(items)) {
      if (it.kind !== 'file') continue
      pushIfImage(it.getAsFile ? it.getAsFile() : null)
    }
  }
  if (out.length === 0 && dt?.files?.length) {
    for (const f of Array.from(dt.files)) pushIfImage(f)
  }
  return out
}
