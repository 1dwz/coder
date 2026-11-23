import { useMemo } from 'react'

import { qrMatrix, qrPathData } from '@/text/qr'

/**
 * 扫码登录二维码（纯展示件：只接受 `text`，不发请求、不读全局状态）。
 *
 * ## 为什么自己画 SVG 而不是生成图片
 *
 * 内容里带着访问口令，而**拿到口令等价于拿到这台机器的命令行**（见 `crates/app/src/auth.rs`
 * 的口径：`POST /api/chat` 能驱动 `run_command`）。所以它绝不能经任何第三方二维码图床——
 * 那等于把口令寄给外人。本地生成也不引依赖：编码器在 `text/qr.ts`（零依赖，有独立实现
 * 逐模块钉住的基准，见 `qr.test.ts`）。
 *
 * ## 白底与静默区都必须画在图内
 *
 * 深色主题下容器是深灰，**留白留在容器上等于没有静默区**，手机很难定位。所以 `<rect>`
 * 铺满整块白、`qrPathData` 的 `margin`（4 模块）落在 viewBox 内部。
 *
 * 颜色走两个**不随主题变**的令牌（`--qr-ink` / `--qr-paper`，见 `tokens.css` 的注释）：
 * 扫码器要的是绝对对比度，而浅色/护眼主题的表面色是米白，与深模块够不上规范余量。
 * 令牌而不是字面量，是因为 `gates/tokens.test.mjs` 把守「除 tokens.css 外没有颜色字面量」。
 *
 * `shapeRendering="crispEdges"` 是必须的：默认抗锯齿会把模块边缘糊成灰，
 * 在低分辨率屏幕上吃掉「深/浅」判据的一两个像素。
 */
export function QrCode({ text, size = 148 }: { text: string; size?: number }) {
  /** 编码失败（载荷超出本编码器支持的版本上限）时显式说出来，而不是画一个扫不出来的方块。 */
  const qr = useMemo(() => {
    try {
      return qrMatrix(text)
    } catch {
      return null
    }
  }, [text])

  if (!qr) {
    return (
      <p className="f-set__dim" role="alert">
        这个地址太长，超出二维码容量（213 字节）。请改用候选里较短的地址，或手动复制口令。
      </p>
    )
  }
  const margin = 4
  const extent = qr.size + margin * 2
  return (
    <svg
      className="f-set__qr"
      width={size}
      height={size}
      viewBox={`0 0 ${extent} ${extent}`}
      role="img"
      aria-label="扫码登录二维码（链接里含访问口令）"
    >
      <rect width={extent} height={extent} className="f-set__qr-paper" />
      <path d={qrPathData(qr.modules, margin)} className="f-set__qr-ink" shapeRendering="crispEdges" />
    </svg>
  )
}
