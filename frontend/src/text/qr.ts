/**
 * 二维码编码器（纯函数，零依赖）：字节模式 + 纠错等级 M + 版本 1..10。
 *
 * 用途只有一个：把「局域网访问口令」交给手机（扫码即登录）。三件事决定了它必须自己写
 * 而不是装包或走图床：
 *
 * 1. **口令等同于这台机器的命令行**（`auth.rs` 的注释写清了：拿到口令就能 `POST /api/chat`
 *    驱动 `run_command`）。所以二维码内容**绝不能**经任何第三方图床生成。
 * 2. 前端资源是编译期内嵌进 `coder.exe` 的（`routes/mod.rs` 的 `RustEmbed`），多一个依赖
 *    就多一份供应链与离线构建风险，而这里需要的只是「字节模式 + 等级 M + 版本 1..10」
 *    这一小块二十年没变过的算法（ISO/IEC 18004）。
 * 3. 二维码**画错了不会抛异常**：只是手机扫不出来。因此正确性不能靠「看起来像二维码」，
 *    必须由独立实现逐模块钉住——见 `qr.fixtures.ts`（基准矩阵来源）与 `qr.test.ts`。
 *
 * 实现口径（对齐 ISO/IEC 18004）：
 * - 模式：字节（8 bit/字符）。本模块的唯一职责是给 URL 编码，不支持宽字符不是缺陷。
 * - 纠错等级 M（约 15% 冗余）：屏幕显示 + 手机摄像头，M 是容错与密度的常见折中。
 * - 版本按内容长度自动选（1..10，等级 M 上限 213 字节）；超出直接抛错，**不静默截断**
 *   ——截断出来的码扫出来是个能打开但登录失败的地址，比报错难查得多。
 * - 掩码按标准罚分规则自动选；也可用 `options.mask` 强制（测试要用）。
 *
 * 移植自旧树 `frontend-legacy/src/qr.js`（已随旧树删除），算法与常量表逐条保持不变；
 * 那份实现的矩阵曾与 python-qrcode 逐模块比对过 480 个用例。这次移植由
 * `qr.test.ts` 重新钉住（fixture 是重新生成的，不是搬过来的）。
 */

/** 纠错等级 M 的分块结构：`[每块纠错码字数, [[块数, 每块数据码字数], …]]`（版本 1..10 全量）。 */
type BlockSpec = readonly [
  ecPerBlock: number,
  groups: readonly (readonly [count: number, per: number])[],
]

const BLOCKS_M: Record<number, BlockSpec> = {
  1: [10, [[1, 16]]],
  2: [16, [[1, 28]]],
  3: [26, [[1, 44]]],
  4: [18, [[2, 32]]],
  5: [24, [[2, 43]]],
  6: [16, [[4, 27]]],
  7: [18, [[4, 31]]],
  8: [22, [[2, 38], [2, 39]]],
  9: [22, [[3, 36], [2, 37]]],
  10: [26, [[4, 43], [1, 44]]],
}

/** 校正图形中心坐标（两轴共用同一组）。 */
const ALIGN_CENTERS: Record<number, readonly number[]> = {
  1: [],
  2: [6, 18],
  3: [6, 22],
  4: [6, 26],
  5: [6, 30],
  6: [6, 34],
  7: [6, 22, 38],
  8: [6, 24, 42],
  9: [6, 26, 46],
  10: [6, 28, 50],
}

/** 本编码器支持的最大版本（等级 M / v10 = 213 字节容量，够放局域网 URL + 32 位口令）。 */
export const MAX_VERSION = 10

/** 等级 M 在格式信息里的 2 bit 值（L=1, M=0, Q=3, H=2）。 */
const LEVEL_BITS_M = 0

// ---------- GF(256)：RS 纠错用 ----------
// 本原多项式 0x11D（x^8+x^4+x^3+x^2+1）。
const EXP = new Uint8Array(512)
const LOG = new Uint8Array(256)
{
  let x = 1
  for (let i = 0; i < 255; i++) {
    EXP[i] = x
    LOG[x] = i
    x <<= 1
    if (x & 0x100) x ^= 0x11d
  }
  for (let i = 255; i < 512; i++) EXP[i] = EXP[i - 255] as number
}

const gfMul = (a: number, b: number): number =>
  a === 0 || b === 0 ? 0 : (EXP[(LOG[a] as number) + (LOG[b] as number)] as number)

/** 生成多项式 g(x) = ∏(x - α^i)，i = 0..degree-1；系数按**降幂**排列。 */
function generatorPoly(degree: number): number[] {
  let g: number[] = [1]
  for (let i = 0; i < degree; i++) {
    const next = new Array<number>(g.length + 1).fill(0)
    for (let j = 0; j < g.length; j++) {
      const coef = g[j] as number
      next[j] = (next[j] as number) ^ coef // ×x：次数不变，系数位置右移一位
      next[j + 1] = (next[j + 1] as number) ^ gfMul(coef, EXP[i] as number) // ×α^i
    }
    g = next
  }
  return g
}

/** 取 RS 余式（即该块的纠错码字）。 */
function rsRemainder(data: readonly number[], ecLen: number): number[] {
  const g = generatorPoly(ecLen)
  const buf = [...data, ...new Array<number>(ecLen).fill(0)]
  for (let i = 0; i < data.length; i++) {
    const coef = buf[i] as number
    if (coef === 0) continue
    for (let j = 0; j < g.length; j++) {
      buf[i + j] = (buf[i + j] as number) ^ gfMul(g[j] as number, coef)
    }
  }
  return buf.slice(data.length)
}

// ---------- 码字组装 ----------

function specOf(version: number): BlockSpec {
  const spec = BLOCKS_M[version]
  if (!spec) throw new Error(`不支持的二维码版本: ${version}`)
  return spec
}

/** 该版本的数据码字总数（= 全部分块的数据容量之和）。 */
function dataCodewords(version: number): number {
  const [, groups] = specOf(version)
  return groups.reduce((sum, [count, per]) => sum + count * per, 0)
}

/** 按「4 个模式位 + 计数位 + 数据位 + 终止符 + 填充」装出数据码字。 */
function encodeDataCodewords(bytes: readonly number[], version: number): number[] {
  const bits: number[] = []
  const push = (value: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bits.push((value >> i) & 1)
  }
  push(0b0100, 4) // 字节模式
  push(bytes.length, version >= 10 ? 16 : 8)
  for (const b of bytes) push(b, 8)

  const totalBits = dataCodewords(version) * 8
  push(0, Math.min(4, totalBits - bits.length)) // 终止符（0000，不够就少写几位）
  while (bits.length % 8 !== 0) bits.push(0) // 补齐到码字边界

  const out: number[] = []
  for (let i = 0; i < bits.length; i += 8) {
    let v = 0
    for (let j = 0; j < 8; j++) v = (v << 1) | (bits[i + j] as number)
    out.push(v)
  }
  // 交替填充码字：0xEC / 0x11（标准规定的两个填充字节）
  let toggle = true
  while (out.length < dataCodewords(version)) {
    out.push(toggle ? 0xec : 0x11)
    toggle = !toggle
  }
  return out
}

/** 按分块做 RS 纠错，再交错成一个码字序列（读码器按同样规则还原）。 */
function interleaveCodewords(dataCw: readonly number[], version: number): number[] {
  const [ecPerBlock, groups] = specOf(version)
  const blocks: { data: number[]; ec: number[] }[] = []
  let pos = 0
  for (const [count, per] of groups) {
    for (let i = 0; i < count; i++) {
      const data = dataCw.slice(pos, pos + per)
      pos += per
      blocks.push({ data, ec: rsRemainder(data, ecPerBlock) })
    }
  }
  const out: number[] = []
  const maxData = Math.max(...blocks.map((b) => b.data.length))
  for (let i = 0; i < maxData; i++) {
    for (const b of blocks) {
      const v = b.data[i]
      if (v !== undefined) out.push(v)
    }
  }
  for (let i = 0; i < ecPerBlock; i++) {
    for (const b of blocks) out.push(b.ec[i] as number)
  }
  return out
}

// ---------- 矩阵排布 ----------

type Matrix = boolean[][]

const grid = (size: number, fill: boolean): Matrix =>
  Array.from({ length: size }, () => new Array<boolean>(size).fill(fill))

/**
 * 建出功能图形（定位/校正/定位线/格式与版本信息区），并标出「非数据模块」。
 * 返回的 `fixed` 同时用于两件事：数据排布时跳过、掩码时跳过。
 */
function buildFunctionPatterns(version: number): { size: number; modules: Matrix; fixed: Matrix } {
  const size = version * 4 + 17
  const modules = grid(size, false)
  const fixed = grid(size, false)
  const setFixed = (x: number, y: number, dark: boolean) => {
    ;(modules[y] as boolean[])[x] = dark
    ;(fixed[y] as boolean[])[x] = true
  }

  // 三个定位图形 + 分隔符（分隔符就是 7×7 外那一圈浅色，靠 dx/dy 越界自然得到）
  for (const [ox, oy] of [[0, 0], [size - 7, 0], [0, size - 7]] as const) {
    for (let dy = -1; dy <= 7; dy++) {
      for (let dx = -1; dx <= 7; dx++) {
        const x = ox + dx
        const y = oy + dy
        if (x < 0 || y < 0 || x >= size || y >= size) continue
        const inRing = dx >= 0 && dx <= 6 && dy >= 0 && dy <= 6
        const dark =
          inRing &&
          (dx === 0 || dx === 6 || dy === 0 || dy === 6 || (dx >= 2 && dx <= 4 && dy >= 2 && dy <= 4))
        setFixed(x, y, dark)
      }
    }
  }

  // 定位线（第 6 行 / 第 6 列），偶数模块为深色
  for (let i = 8; i <= size - 9; i++) {
    setFixed(i, 6, i % 2 === 0)
    setFixed(6, i, i % 2 === 0)
  }

  // 校正图形：中心亮、外圈深（跳过与定位图形重叠的三个角）
  const centers = ALIGN_CENTERS[version] ?? []
  const last = size - 7
  for (const cy of centers) {
    for (const cx of centers) {
      if ((cx === 6 && cy === 6) || (cx === 6 && cy === last) || (cx === last && cy === 6)) continue
      for (let dy = -2; dy <= 2; dy++) {
        for (let dx = -2; dx <= 2; dx++) {
          setFixed(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1)
        }
      }
    }
  }

  // 格式信息区（两处，共 30 个模块）+ 恒深模块
  for (let i = 0; i <= 5; i++) setFixed(8, i, false)
  setFixed(8, 7, false)
  setFixed(8, 8, false)
  setFixed(7, 8, false)
  for (let i = 9; i <= 14; i++) setFixed(14 - i, 8, false)
  for (let i = 0; i < 8; i++) setFixed(size - 1 - i, 8, false)
  for (let i = 8; i <= 14; i++) setFixed(8, size - 15 + i, false)
  setFixed(8, size - 8, true)

  // 版本信息区（v7+）：右上与左下各 6×3
  if (version >= 7) {
    for (let i = 0; i < 18; i++) {
      const a = size - 11 + (i % 3)
      const b = Math.floor(i / 3)
      setFixed(a, b, false)
      setFixed(b, a, false)
    }
  }

  return { size, modules, fixed }
}

/** 版本信息（v7+）的 BCH(18,6) 编码与排布。 */
function drawVersionInfo(modules: Matrix, version: number): void {
  if (version < 7) return
  const size = modules.length
  let rem = version
  for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25)
  const bits = (version << 12) | rem
  for (let i = 0; i < 18; i++) {
    const dark = ((bits >>> i) & 1) === 1
    const a = size - 11 + (i % 3)
    const b = Math.floor(i / 3)
    ;(modules[b] as boolean[])[a] = dark
    ;(modules[a] as boolean[])[b] = dark
  }
}

/** 格式信息的 BCH(15,5) 编码与两处排布（掩码号进数据位，故每个候选掩码各画一次）。 */
function drawFormatInfo(modules: Matrix, levelBits: number, mask: number): void {
  const size = modules.length
  const data = (levelBits << 3) | mask
  let rem = data
  for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537)
  const bits = ((data << 10) | rem) ^ 0x5412
  const bit = (i: number) => ((bits >>> i) & 1) === 1

  for (let i = 0; i <= 5; i++) (modules[i] as boolean[])[8] = bit(i)
  ;(modules[7] as boolean[])[8] = bit(6)
  ;(modules[8] as boolean[])[8] = bit(7)
  ;(modules[8] as boolean[])[7] = bit(8)
  for (let i = 9; i <= 14; i++) (modules[8] as boolean[])[14 - i] = bit(i)

  for (let i = 0; i < 8; i++) (modules[8] as boolean[])[size - 1 - i] = bit(i)
  for (let i = 8; i <= 14; i++) (modules[size - 15 + i] as boolean[])[8] = bit(i)
  ;(modules[size - 8] as boolean[])[8] = true // 恒深模块
}

/** 数据按「右起两列一组、上下交替的蛇形」填入，跳过功能模块。 */
function placeData(modules: Matrix, fixed: Matrix, bytes: readonly number[]): void {
  const size = modules.length
  let i = 0
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5 // 第 6 列是定位线，整列跳过（列对整体左移一格）
    for (let vert = 0; vert < size; vert++) {
      for (let j = 0; j < 2; j++) {
        const x = right - j
        const upward = ((right + 1) & 2) === 0
        const y = upward ? size - 1 - vert : vert
        if ((fixed[y] as boolean[])[x]) continue
        const byte = bytes[i >> 3]
        ;(modules[y] as boolean[])[x] =
          byte === undefined ? false : ((byte >> (7 - (i & 7))) & 1) === 1
        i++
      }
    }
  }
}

/** 8 个标准掩码：返回「该模块是否取反」。 */
function maskInvert(mask: number, x: number, y: number): boolean {
  switch (mask) {
    case 0:
      return (x + y) % 2 === 0
    case 1:
      return y % 2 === 0
    case 2:
      return x % 3 === 0
    case 3:
      return (x + y) % 3 === 0
    case 4:
      return (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0
    case 5:
      return ((x * y) % 2) + ((x * y) % 3) === 0
    case 6:
      return (((x * y) % 2) + ((x * y) % 3)) % 2 === 0
    case 7:
      return (((x + y) % 2) + ((x * y) % 3)) % 2 === 0
    default:
      return false
  }
}

/** 标准罚分规则 1~4：连续同色、同色 2×2、疑似定位图形、深浅失衡。 */
function penalty(mods: Matrix): number {
  const size = mods.length
  let score = 0

  // 规则 1：行 / 列上连续同色 ≥ 5（5 个记 3 分，其后每多 1 个加 1 分）
  const runs = (rowAt: (i: number, j: number) => boolean) => {
    let s = 0
    for (let i = 0; i < size; i++) {
      let run = 1
      for (let j = 1; j < size; j++) {
        if (rowAt(i, j) === rowAt(i, j - 1)) {
          run++
          if (run === 5) s += 3
          else if (run > 5) s += 1
        } else run = 1
      }
    }
    return s
  }
  score += runs((y, x) => (mods[y] as boolean[])[x] as boolean)
  score += runs((x, y) => (mods[y] as boolean[])[x] as boolean)

  // 规则 2：任意 2×2 同色记 3 分
  for (let y = 0; y < size - 1; y++) {
    for (let x = 0; x < size - 1; x++) {
      const c = (mods[y] as boolean[])[x]
      if (c === (mods[y] as boolean[])[x + 1] && c === (mods[y + 1] as boolean[])[x] &&
        c === (mods[y + 1] as boolean[])[x + 1]) {
        score += 3
      }
    }
  }

  // 规则 3：出现「1:1:3:1:1 且一侧有 4 个浅色」的 11 位窗口记 40 分
  const P1 = 0b10111010000
  const P2 = 0b00001011101
  const window11 = (at: (i: number, j: number) => boolean) => {
    let s = 0
    for (let i = 0; i < size; i++) {
      let bits = 0
      for (let j = 0; j < size; j++) {
        bits = ((bits << 1) | (at(i, j) ? 1 : 0)) & 0x7ff
        if (j >= 10 && (bits === P1 || bits === P2)) s += 40
      }
    }
    return s
  }
  score += window11((y, x) => (mods[y] as boolean[])[x] as boolean)
  score += window11((x, y) => (mods[y] as boolean[])[x] as boolean)

  // 规则 4：深色占比每偏离 50% 满 5 个百分点记 10 分
  let dark = 0
  for (const row of mods) for (const c of row) if (c) dark++
  const total = size * size
  const dev = Math.abs(dark * 100 - total * 50) / total // 百分点
  score += Math.floor(dev / 5) * 10
  return score
}

/** 选版本：能装下就取最小版本；装不下直接抛错（不静默截断）。 */
function pickVersion(byteLen: number): number {
  for (let v = 1; v <= MAX_VERSION; v++) {
    const countBits = v >= 10 ? 16 : 8
    if (4 + countBits + 8 * byteLen <= dataCodewords(v) * 8) return v
  }
  throw new Error(`二维码内容过长（${byteLen} 字节），超出等级 M / 版本 ${MAX_VERSION} 的容量`)
}

type QrMatrix = {
  version: number
  mask: number
  size: number
  modules: boolean[][]
}

/**
 * 把文本编成 QR 矩阵。
 *
 * @param text 待编码内容（按 UTF-8 取字节）
 * @param options 强制版本 / 掩码（测试用；一般不传）
 */
export function qrMatrix(text: string, options: { version?: number; mask?: number } = {}): QrMatrix {
  const bytes = Array.from(new TextEncoder().encode(String(text ?? '')))
  const version = options.version || pickVersion(bytes.length)
  const [, groups] = specOf(version)
  const countBits = version >= 10 ? 16 : 8
  const capacity = groups.reduce((sum, [count, per]) => sum + count * per, 0) * 8
  if (4 + countBits + 8 * bytes.length > capacity) {
    throw new Error(`内容放不进版本 ${version}（${bytes.length} 字节）`)
  }

  const codewords = interleaveCodewords(encodeDataCodewords(bytes, version), version)
  const { size, modules, fixed } = buildFunctionPatterns(version)
  drawVersionInfo(modules, version)
  placeData(modules, fixed, codewords)

  let best: { mask: number; penalty: number; modules: Matrix } | null = null
  const candidates =
    options.mask !== undefined && Number.isInteger(options.mask)
      ? [options.mask]
      : [0, 1, 2, 3, 4, 5, 6, 7]
  for (const mask of candidates) {
    const m = modules.map((row) => row.slice())
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        if (!(fixed[y] as boolean[])[x] && maskInvert(mask, x, y)) {
          (m[y] as boolean[])[x] = !(m[y] as boolean[])[x]
        }
      }
    }
    drawFormatInfo(m, LEVEL_BITS_M, mask)
    const p = penalty(m)
    if (!best || p < best.penalty) best = { mask, penalty: p, modules: m }
  }
  // candidates 恒非空（上面两个分支都至少给一个掩码），所以 best 一定被赋值
  const chosen = best as { mask: number; penalty: number; modules: Matrix }
  return { version, mask: chosen.mask, size, modules: chosen.modules }
}

/**
 * 深色模块的 SVG 路径（按行合并成连续横条，模块数为图内尺寸）。
 *
 * `margin` 为静默区宽度（模块数），坐标一并偏移——静默区**必须落在图内**：
 * 容器背景在深色主题下是深灰，留白留在容器上等于没有静默区，手机很难定位。
 */
export function qrPathData(modules: readonly (readonly boolean[])[], margin = 4): string {
  const parts: string[] = []
  for (let y = 0; y < modules.length; y++) {
    const row = modules[y] as readonly boolean[]
    let x = 0
    while (x < row.length) {
      if (!row[x]) {
        x++
        continue
      }
      let len = 1
      while (x + len < row.length && row[x + len]) len++
      parts.push(`M${x + margin} ${y + margin}h${len}v1h-${len}z`)
      x += len
    }
  }
  return parts.join('')
}
