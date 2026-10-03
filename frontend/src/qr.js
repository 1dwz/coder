// QR 码编码器（纯 JS，零依赖）：字节模式 + 纠错等级 M + 版本 1..10。
//
// 为什么自己写而不是用 npm 包 / 在线图床：
//   - 用途只有一个：把「局域网访问口令」交给手机（扫码即登录）。口令等同服务器 shell，
//     **绝不能**走第三方二维码图床（那等于把口令寄给外人）。
//   - 前端资源是编译期内嵌进 coder.exe 的，多一个依赖就多一份供应链与离线构建风险，
//     而这里需要的只是「字节模式 + 表 M + 版本 1..10」这一小块二十年没变过的算法。
//
// 实现口径（对齐 ISO/IEC 18004）：
//   - 模式：字节（8 bit/字符）。够编码 ASCII 的登录 URL；不支持宽字符不是缺陷——
//     本模块的唯一职责就是给 URL 编码。
//   - 纠错等级 M（约 15% 冗余）：屏幕上显示、手机摄像头扫描，M 是容错与密度的常见折中。
//   - 版本按内容长度自动选（1..10，等级 M 上限 213 字节）；超出直接抛错，不静默截断。
//   - 掩码按标准罚分规则自动选；也可用 `options.mask` 强制（测试要用，见 qr.test.mjs）。
//
// 正确性由 `frontend/src/qr.test.mjs` 钉住：那里嵌了由**独立实现**（Python segno）
// 生成的成品矩阵，逐模块比对——数据编码、RS 纠错、交错、排布、格式信息一处错就红。

/// 纠错等级 M 的分块结构表：`[每块纠错码字数, [[块数, 每块数据码字数], ...]]`。
/// 版本 1..10 的全部取值（等级 M 每块的纠错码字数随版本变化，不是常数）。
const BLOCKS_M = {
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

/// 校正图形中心坐标（两轴共用同一组）：版本 × 坐标列表。
const ALIGN_CENTERS = {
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

export const MAX_VERSION = 10

/// 等级 M 在格式信息里的 2 bit 值（L=1, M=0, Q=3, H=2）。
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
  for (let i = 255; i < 512; i++) EXP[i] = EXP[i - 255]
}

const gfMul = (a, b) => (a === 0 || b === 0 ? 0 : EXP[LOG[a] + LOG[b]])

/// 生成多项式 g(x) = ∏(x - α^i)，i = 0..degree-1；系数按**降幂**排列。
function generatorPoly(degree) {
  let g = [1]
  for (let i = 0; i < degree; i++) {
    const next = new Array(g.length + 1).fill(0)
    for (let j = 0; j < g.length; j++) {
      next[j] ^= g[j] // ×x：次数不变，系数位置右移一位
      next[j + 1] ^= gfMul(g[j], EXP[i]) // ×α^i
    }
    g = next
  }
  return g
}

/// 取 RS 余式（即该块的纠错码字）。
function rsRemainder(data, ecLen) {
  const g = generatorPoly(ecLen)
  const buf = data.concat(new Array(ecLen).fill(0))
  for (let i = 0; i < data.length; i++) {
    const coef = buf[i]
    if (coef === 0) continue
    for (let j = 0; j < g.length; j++) buf[i + j] ^= gfMul(g[j], coef)
  }
  return buf.slice(data.length)
}

// ---------- 码字组装 ----------

/// 该版本的数据码字总数（= 全部分块的数据容量之和）。
function dataCodewords(version) {
  const [, groups] = BLOCKS_M[version]
  return groups.reduce((sum, [count, per]) => sum + count * per, 0)
}

/// 按「4 个模式位 + 计数位 + 数据位 + 终止符 + 填充」装出数据码字。
function encodeDataCodewords(bytes, version) {
  const bits = []
  const push = (value, len) => {
    for (let i = len - 1; i >= 0; i--) bits.push((value >> i) & 1)
  }
  push(0b0100, 4) // 字节模式
  push(bytes.length, version >= 10 ? 16 : 8)
  for (const b of bytes) push(b, 8)

  const totalBits = dataCodewords(version) * 8
  push(0, Math.min(4, totalBits - bits.length)) // 终止符（0000，不够就少写几位）
  while (bits.length % 8 !== 0) bits.push(0) // 补齐到码字边界

  const out = []
  for (let i = 0; i < bits.length; i += 8) {
    let v = 0
    for (let j = 0; j < 8; j++) v = (v << 1) | bits[i + j]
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

/// 按分块做 RS 纠错，再交错成一个码字序列（读码器按同样规则还原）。
function interleaveCodewords(dataCw, version) {
  const [ecPerBlock, groups] = BLOCKS_M[version]
  const blocks = []
  let pos = 0
  for (const [count, per] of groups) {
    for (let i = 0; i < count; i++) {
      const data = dataCw.slice(pos, pos + per)
      pos += per
      blocks.push({ data, ec: rsRemainder(data, ecPerBlock) })
    }
  }
  const out = []
  const maxData = Math.max(...blocks.map((b) => b.data.length))
  for (let i = 0; i < maxData; i++) {
    for (const b of blocks) if (i < b.data.length) out.push(b.data[i])
  }
  for (let i = 0; i < ecPerBlock; i++) {
    for (const b of blocks) out.push(b.ec[i])
  }
  return out
}

// ---------- 矩阵排布 ----------

/// 建出功能图形（定位/校正/定位线/格式与版本信息区），并标出「非数据模块」。
/// 返回的 `fixed` 同时用于两件事：数据排布时跳过、掩码时跳过。
function buildFunctionPatterns(version) {
  const size = version * 4 + 17
  const grid = (fill) => Array.from({ length: size }, () => new Array(size).fill(fill))
  const modules = grid(false)
  const fixed = grid(false)
  const setFixed = (x, y, dark) => {
    modules[y][x] = dark
    fixed[y][x] = true
  }

  // 三个定位图形 + 分隔符（分隔符就是 7×7 外那一圈浅色，靠 dx/dy 越界自然得到）
  for (const [ox, oy] of [[0, 0], [size - 7, 0], [0, size - 7]]) {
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

  // 校正图形：中心亮、外圈深、最外圈深（跳过与定位图形重叠的三个角）
  const centers = ALIGN_CENTERS[version]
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

/// 版本信息（v7+）的 BCH(18,6) 编码与排布。
function drawVersionInfo(modules, version) {
  if (version < 7) return
  const size = modules.length
  let rem = version
  for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25)
  const bits = (version << 12) | rem
  for (let i = 0; i < 18; i++) {
    const dark = ((bits >>> i) & 1) === 1
    const a = size - 11 + (i % 3)
    const b = Math.floor(i / 3)
    modules[b][a] = dark
    modules[a][b] = dark
  }
}

/// 格式信息的 BCH(15,5) 编码与两处排布（掩码号进数据位，故每个候选掩码各画一次）。
function drawFormatInfo(modules, levelBits, mask) {
  const size = modules.length
  const data = (levelBits << 3) | mask
  let rem = data
  for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537)
  const bits = ((data << 10) | rem) ^ 0x5412
  const bit = (i) => ((bits >>> i) & 1) === 1

  for (let i = 0; i <= 5; i++) modules[i][8] = bit(i)
  modules[7][8] = bit(6)
  modules[8][8] = bit(7)
  modules[8][7] = bit(8)
  for (let i = 9; i <= 14; i++) modules[8][14 - i] = bit(i)

  for (let i = 0; i < 8; i++) modules[8][size - 1 - i] = bit(i)
  for (let i = 8; i <= 14; i++) modules[size - 15 + i][8] = bit(i)
  modules[size - 8][8] = true // 恒深模块
}

/// 数据按「右起两列一组、上下交替的蛇形」填入，跳过功能模块。
/// `bytes` 位数可能多于可用模块（remainder bits 留白，标准允许）。
function placeData(modules, fixed, bytes) {
  const size = modules.length
  let i = 0
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5 // 第 6 列是定位线，整列跳过（列对整体左移一格）
    for (let vert = 0; vert < size; vert++) {
      for (let j = 0; j < 2; j++) {
        const x = right - j
        const upward = ((right + 1) & 2) === 0
        const y = upward ? size - 1 - vert : vert
        if (fixed[y][x]) continue
        const hasBit = i < bytes.length * 8
        modules[y][x] = hasBit ? ((bytes[i >> 3] >> (7 - (i & 7))) & 1) === 1 : false
        i++
      }
    }
  }
}

/// 8 个标准掩码：返回「该模块是否取反」。
function maskInvert(mask, x, y) {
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

/// 标准罚分规则 1~4：规则 1 连续同色、规则 2 同色 2×2、规则 3 疑似定位图形、规则 4 深浅失衡。
function penalty(mods) {
  const size = mods.length
  let score = 0

  // 规则 1：行 / 列上连续同色 ≥ 5（5 个记 3 分，其后每多 1 个加 1 分）
  const runs = (rowAt) => {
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
  score += runs((y, x) => mods[y][x])
  score += runs((x, y) => mods[y][x])

  // 规则 2：任意 2×2 同色记 3 分
  for (let y = 0; y < size - 1; y++) {
    for (let x = 0; x < size - 1; x++) {
      const c = mods[y][x]
      if (c === mods[y][x + 1] && c === mods[y + 1][x] && c === mods[y + 1][x + 1]) score += 3
    }
  }

  // 规则 3：出现「1:1:3:1:1 且一侧有 4 个浅色」的 11 位窗口记 40 分
  const P1 = 0b10111010000
  const P2 = 0b00001011101
  const window11 = (at) => {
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
  score += window11((y, x) => mods[y][x])
  score += window11((x, y) => mods[y][x])

  // 规则 4：深色占比每偏离 50% 满 5 个百分点记 10 分
  let dark = 0
  for (const row of mods) for (const c of row) if (c) dark++
  const total = size * size
  const dev = Math.abs(dark * 100 - total * 50) / total // 百分点
  score += Math.floor(dev / 5) * 10
  return score
}

/// 选版本：能装下就取最小版本；装不下直接抛错（不静默截断）。
function pickVersion(byteLen) {
  for (let v = 1; v <= MAX_VERSION; v++) {
    const countBits = v >= 10 ? 16 : 8
    if (4 + countBits + 8 * byteLen <= dataCodewords(v) * 8) return v
  }
  throw new Error(`二维码内容过长（${byteLen} 字节），超出等级 M / 版本 ${MAX_VERSION} 的容量`)
}

/// 把文本编成 QR 矩阵。
/// @param {string} text 待编码内容（按 UTF-8 取字节）
/// @param {{version?: number, mask?: number}} [options] 强制版本 / 掩码（测试用；一般不传）
/// @returns {{version: number, mask: number, size: number, modules: boolean[][]}}
export function qrMatrix(text, options = {}) {
  const bytes = Array.from(new TextEncoder().encode(String(text ?? '')))
  const version = options.version || pickVersion(bytes.length)
  if (!BLOCKS_M[version]) throw new Error(`不支持的二维码版本: ${version}`)
  const countBits = version >= 10 ? 16 : 8
  if (4 + countBits + 8 * bytes.length > dataCodewords(version) * 8) {
    throw new Error(`内容放不进版本 ${version}（${bytes.length} 字节）`)
  }

  const codewords = interleaveCodewords(encodeDataCodewords(bytes, version), version)
  const { size, modules, fixed } = buildFunctionPatterns(version)
  drawVersionInfo(modules, version)
  placeData(modules, fixed, codewords)

  let best = null
  const candidates = Number.isInteger(options.mask) ? [options.mask] : [0, 1, 2, 3, 4, 5, 6, 7]
  for (const mask of candidates) {
    const m = modules.map((row) => row.slice())
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        if (!fixed[y][x] && maskInvert(mask, x, y)) m[y][x] = !m[y][x]
      }
    }
    drawFormatInfo(m, LEVEL_BITS_M, mask)
    const p = penalty(m)
    if (!best || p < best.penalty) best = { mask, penalty: p, modules: m }
  }
  return { version, mask: best.mask, size, modules: best.modules }
}

/// 深色模块的 SVG 路径（按行合并成连续横条，模块数为图内尺寸）。
/// `margin` 为静默区宽度（模块数），坐标一并偏移——静默区必须落在图内，
/// 否则容器背景（可能是深色主题）会把它吃掉，导致扫码失败。
export function qrPathData(modules, margin = 4) {
  const parts = []
  for (let y = 0; y < modules.length; y++) {
    const row = modules[y]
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
