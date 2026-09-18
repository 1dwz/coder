// 图片处理：粘贴 / 拖拽 → base64，含主动压缩。
//
// 从 App.jsx 抽出：这组函数是**纯工具**（只有 fileToImage / pickImageFiles 触 DOM API），
// 不依赖任何组件状态，却是「输入框贴图」这条链路的全部逻辑。

/// 允许的图片 MIME（粘贴/拖拽过滤，非图片直接忽略）。
const IMAGE_MIME_RE = /^image\/(png|jpe?g|gif|webp|bmp)$/i
/// 文件名后缀兜底：部分剪贴板来源（截图工具、Office、某些浏览器）给出的 File.type 为空串，
/// 只能靠扩展名判定是否图片；同时把后缀映射为 MIME，供 image_url data URL 使用。
export const IMAGE_EXT_MIME = {
  png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg',
  gif: 'image/gif', webp: 'image/webp', bmp: 'image/bmp',
}
/// 归一化图片 MIME：优先用 File.type；为空/非 image/* 时按文件名后缀推断。
/// 返回 null 表示判定为非图片（应忽略）。
export function imageMimeOf(file) {
  if (!file) return null
  const t = (file.type || '').toLowerCase()
  if (IMAGE_MIME_RE.test(t)) return t
  // type 为空、或为不可识别的 image/* 时，用扩展名兜底
  const name = (file.name || '').toLowerCase()
  const ext = name.includes('.') ? name.slice(name.lastIndexOf('.') + 1) : ''
  return IMAGE_EXT_MIME[ext] || null
}

/// 超大图直接拒绝，避免请求体爆掉。
export const MAX_IMAGE_BYTES = 12 * 1024 * 1024
/// `<input type="file" accept>` 的取值：由 IMAGE_EXT_MIME 派生，保证「选择器允许的类型」
/// 与「imageMimeOf 实际接受的类型」永远一致（否则会出现「能选但被静默忽略」的怪象）。
export const ACCEPT_IMAGE_ATTR = Object.keys(IMAGE_EXT_MIME).map((e) => `.${e}`).join(',')
/// 主动压缩：长边超过该像素值时等比缩放（分辨率无关的比例压缩，不改变画面信息结构）。
/// 1568 是主流视觉模型（GPT-4o/Claude）的分块基准，超过后再大的分辨率收益递减。
export const IMAGE_MAX_DIM = 1568
/// 压缩后目标体积（字节）：JPEG 有损压缩的目标上限，超过则逐步降质。
export const IMAGE_TARGET_BYTES = 1.5 * 1024 * 1024

/// 用 canvas 把图片等比缩放到长边 ≤ maxDim，并以 JPEG 重新编码（体积远小于原始 PNG/BMP）。
/// 返回 { dataUrl, mime }；无法解码（如 SVG）或环境不支持时返回 null（调用方回退原图）。
export async function compressImage(dataUrl, maxDim = IMAGE_MAX_DIM, targetBytes = IMAGE_TARGET_BYTES) {
  const img = await new Promise((resolve) => {
    const el = new Image()
    el.onload = () => resolve(el)
    el.onerror = () => resolve(null)
    el.src = dataUrl
  })
  if (!img || !img.width || !img.height) return null
  const scale = Math.min(1, maxDim / Math.max(img.width, img.height))
  const w = Math.max(1, Math.round(img.width * scale))
  const h = Math.max(1, Math.round(img.height * scale))
  const canvas = document.createElement('canvas')
  canvas.width = w; canvas.height = h
  const ctx = canvas.getContext('2d')
  if (!ctx) return null
  // 白底填充：PNG 透明区域转 JPEG 会变黑，先铺白避免出现黑块
  ctx.fillStyle = '#fff'
  ctx.fillRect(0, 0, w, h)
  ctx.drawImage(img, 0, 0, w, h)
  // 逐步降质：先 0.85，仍超目标体积则继续降（下限 0.5）
  let quality = 0.85
  let out = canvas.toDataURL('image/jpeg', quality)
  while (out.length * 0.75 > targetBytes && quality > 0.5) {
    quality -= 0.1
    out = canvas.toDataURL('image/jpeg', quality)
  }
  return { dataUrl: out, mime: 'image/jpeg' }
}

/// File → { mime, data, url }：data 为 base64（不含 data URL 前缀，供后端发 image_url），
/// url 为完整 data URL（供前端 <img> 预览）。
/// 读入后**主动压缩**（等比缩放 + JPEG 重编码）以减小请求 body；压缩失败则回退原图。
export async function fileToImage(file) {
  return new Promise((resolve) => {
    const mime = imageMimeOf(file)
    if (!mime) return resolve(null)
    if (file.size > MAX_IMAGE_BYTES) return resolve({ error: `图片过大（${(file.size / 1048576).toFixed(1)}MB > 12MB）` })
    const reader = new FileReader()
    reader.onload = async () => {
      const rawUrl = String(reader.result || '')
      const comma = rawUrl.indexOf(',')
      const rawData = comma >= 0 ? rawUrl.slice(comma + 1) : ''
      if (!rawData) return resolve(null)
      // data URL 自带真实 MIME（`data:image/png;base64,...`）：优先采用它，比 File.type 更可靠
      const urlMime = /^data:([^;,]+)[;,]/.exec(rawUrl)?.[1]
      const origMime = (urlMime && /^image\//i.test(urlMime) ? urlMime : mime)
      // GIF（动图）跳过压缩：canvas 重编码会丢失动画，直接保留原图
      let finalUrl = rawUrl
      let finalMime = origMime
      if (!/gif/i.test(origMime)) {
        try {
          const small = await compressImage(rawUrl)
          if (small && small.dataUrl.length < rawUrl.length) {
            finalUrl = small.dataUrl
            finalMime = small.mime
          }
        } catch { /* 压缩失败：回退原图 */ }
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

/// 从粘贴/拖拽的 DataTransfer 提取图片 File 列表（不做类型转换，仅筛选）。
/// 兼容真实剪贴板的多种形态：items(kind=file) → files；两者的 File.type 可能为空，
/// 统一用 imageMimeOf（type + 扩展名兜底）判定。
export function pickImageFiles(dt) {
  const out = []
  const pushIfImage = (f) => { if (f && imageMimeOf(f)) out.push(f) }
  const items = dt?.items
  if (items) {
    for (const it of items) {
      if (it.kind !== 'file') continue
      pushIfImage(it.getAsFile ? it.getAsFile() : null)
    }
  }
  if (!out.length && dt?.files?.length) {
    for (const f of dt.files) pushIfImage(f)
  }
  return out
}
