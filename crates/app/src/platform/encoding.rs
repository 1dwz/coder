//! 文本编码探测与转换 hook。
//!
//! read_file 读取任意文本文件时自动执行：
//! 1. **编码探测**：优先识别 UTF-8（兼容 ASCII）；带 BOM 的 UTF-8/16/32 按 BOM 裁决；
//!    非 UTF-8 用 chardetng 启发式检测（GBK / Big5 / Shift_JIS / EUC-KR / windows-1252 等）。
//!    注意：**没有**「无法判定时回退 GBK」这一步（旧文档写了但代码从未实现）；实测大 GBK/Big5
//!    文件会被猜成 windows-1252 而出乱码——那是 chardetng 的既有精度局限，详见 [`guess_encoding`]。
//! 2. **编码转换**：统一转为 UTF-8 文本返回。
//! 3. **换行符统一**：CRLF / 单独 CR 统一转为 LF（`\n`）。
//!
//! 前 4KB 用于 BOM 与启发式检测（见 [`DETECT_BYTES`]：两条读取路径必须用同一个长度，
//! 且实测**调大这个长度并不能**修好 GBK/Big5 的判定）。
//!
//! 读取入口只有 [`read_text_file_bounded`]（只读前缀，内存有上界）：面向任意用户路径的
//! 读取不能全量读盘——`read_file` 只需要前 256KB，而全量读一个数 GB 的日志/镜像
//! 会瞬时分配等量内存。（曾有 `read_text_file` 全量版，已随 `read_file` 改用有界读而删除。）

use std::path::Path;

/// 解码结果：转码后的 UTF-8 文本 + 检测到的编码名（供输出展示）。
pub struct Decoded {
    /// 统一为 UTF-8 且换行符统一为 LF 后的文本
    pub text: String,
    /// 检测到的原始编码（如 "UTF-8"、"GBK"、"UTF-16LE"、带 BOM 时附注）
    pub encoding: String,
    /// 检测到并剥离的 BOM 标记（如 "UTF-8 BOM"、"UTF-16LE BOM"），无则为空串
    pub bom: String,
}

/// BOM 判定表（**唯一来源**）：前缀字节 → BOM 标签、编码标签、码元位宽。
///
/// 为什么抽成表：判定链原先在 `decode_file_bytes` 与 `repair_tail` 各写一遍 `starts_with`
/// 长链，而新增的**行范围读取**第三次需要它（要据此判断「能不能按单字节 `\n` 切行」）。
/// 三处各写一份，改一个 BOM 就会漂移；顺序也必须**长的前缀先判**
/// （`FF FE 00 00` 与 `FF FE` 有前缀重叠）。
struct BomSpec {
    prefix: &'static [u8],
    bom: &'static str,
    encoding: &'static str,
    unit_bits: u8,
}

const BOMS: &[BomSpec] = &[
    BomSpec {
        prefix: &[0xFF, 0xFE, 0x00, 0x00],
        bom: "UTF-32LE BOM",
        encoding: "UTF-32LE",
        unit_bits: 32,
    },
    BomSpec {
        prefix: &[0x00, 0x00, 0xFE, 0xFF],
        bom: "UTF-32BE BOM",
        encoding: "UTF-32BE",
        unit_bits: 32,
    },
    BomSpec {
        prefix: &[0xEF, 0xBB, 0xBF],
        bom: "UTF-8 BOM",
        encoding: "UTF-8",
        unit_bits: 8,
    },
    BomSpec {
        prefix: &[0xFF, 0xFE],
        bom: "UTF-16LE BOM",
        encoding: "UTF-16LE",
        unit_bits: 16,
    },
    BomSpec {
        prefix: &[0xFE, 0xFF],
        bom: "UTF-16BE BOM",
        encoding: "UTF-16BE",
        unit_bits: 16,
    },
];

/// 命中的 BOM（表序即优先级：UTF-32 的 4 字节 BOM 先于 UTF-16 的 2 字节前缀）。
fn bom_of(bytes: &[u8]) -> Option<&'static BomSpec> {
    BOMS.iter().find(|s| bytes.starts_with(s.prefix))
}

/// 编码探测用的样本字节数（**两条读取路径共用同一个常量**）。
///
/// 本常量的目的**不是**提高检测精度，而是保证「同一文件同标签」：
/// 整份读（[`decode_without_bom`]）与行范围流式读（[`plan_for`]）都调 [`guess_encoding`]，
/// 它只取前 `DETECT_BYTES` 字节，两边输入逐字节相同 ⇒ 结果必然相同。
///
/// **实测：把样本调大并不能修好判定**（同一份文本分别取 4/16/64/256 KiB 喂 chardetng）：
/// - GBK、Big5 的中文文件：四个样本长度**全部**被判成 `windows-1252`（没有哪个长度能判对）；
/// - Shift_JIS：4 KiB → windows-1252、16 KiB → Shift_JIS、64/256 KiB → 又回到 windows-1252
///   （非单调：调到某个长度能对，不代表下一个长度也能对）。
///
/// 所以**不要**靠改这个数去治乱码（看着能过手上那个样本，实际不稳定）。
/// 真要做稳定得设专门的回退判据 + 多语种对照样本，见 [`guess_encoding`] 的已知局限。
/// 取 4096 与改动前保持一致（本次只收敛入口，不改判定行为）。
const DETECT_BYTES: usize = 4096;

/// 启发式猜编码（无 BOM 且不是合法 UTF-8 时）——**两条读取路径的唯一入口**。
///
/// 为什么只能有一个入口：整份读（`decode_without_bom`）与行范围流式读（`plan_for`）
/// 若各自拿不同长度的样本去问 chardetng，同一个文件就可能得到两个不同标签；模型无从
/// 分辨，只会拿到乱码却以为是原文，并据此改错代码。收敛到一个函数、一个样本长度后，
/// 同一文件的前缀逐字节相同 ⇒ 结果必然相同。
///
/// **已知局限（不要当成已解决）**：chardetng 对大 GBK / Big5 文件会猜成 `windows-1252`，
/// 于是 `read_file` 返回 mojibake（实测：同一份 GBK / Big5 在 4 / 16 / 64 / 256 KiB 样本上
/// 全部误判，加大样本无效）。旧文档那句「无法判定时回退 GBK」在代码里**从来没实现过**。
/// 我试过两个回退判据，都不成立：
/// ① 用 `guess.decode().had_errors` 分不开两者——GBK 的双字节高位大多落在 windows-1252 的
///    **已定义**区（D5→`Õ`、E2→`â`），误猜的解码会「成功无错」；
/// ② 用「相邻高字节成对」的结构签名——样本尾部正好切在半个汉字上时 `GBK.decode(head)` 会因
///    截断而 `had_errors`，反而把正确的回退挡掉（要先对样本本身跑 `repair_tail` 才可用）。
/// 真要修得专门设回退判据 + 多语种对照样本，会动到 latin-1 / Big5 / Shift_JIS 的判定，
/// 属独立的检测精度改动，本次只保证两条路径同源。结论见
/// `.coder/memory/读工具与编码探测.md`。
fn guess_encoding(bytes: &[u8]) -> &'static encoding_rs::Encoding {
    let head = &bytes[..bytes.len().min(DETECT_BYTES)];
    let mut det = chardetng::EncodingDetector::new();
    det.feed(head, true);
    det.guess(None, true)
}

/// 无 BOM 时的编码判定 + 解码（UTF-8 优先，失败退回 chardetng 启发式）。
///
/// 单独成函数是为了让**行范围读取**（[`plan_for`]）与全文解码走同一个判定入口：
/// 两套各判一次，就只能靠「两边恰好写了同样的样本长度」面命保证一致——
/// 一旦有人改其中一处就会默地分叉。返回 `(编码标签, 文本)`。
fn decode_without_bom(bytes: &[u8]) -> (String, String) {
    match std::str::from_utf8(bytes) {
        Ok(s) => ("UTF-8".to_string(), s.to_string()),
        // 尾部不完整 ≠ 编码不是 UTF-8。`from_utf8` 用 `error_len() == None` 精确表示
        // 「输入在序列中途结束」（即尾部是一个合法序列的前缀），此时前面的字节**已证明**
        // 是合法 UTF-8。旧实现不看这个标记，直接交给 chardetng——实测：一段合法 UTF-8
        // 文本去掉末尾 2 字节后会被判成 `windows-1252`，**整份中文变乱码**。
        // 这在真实文件里很常见：日志写入中、上传中断、或被截断的文件。
        Err(e) if e.error_len().is_none() => {
            let valid = &bytes[..e.valid_up_to()];
            let s = std::str::from_utf8(valid).unwrap_or_default().to_string();
            ("UTF-8".to_string(), s)
        }
        Err(_) => {
            // 非 UTF-8：走与行范围流式读完全同一个 [`guess_encoding`]（同样本长度、同入口）。
            let enc = guess_encoding(bytes);
            let label = enc.name().to_string();
            let (cow, _used_encoding, _had_errors) = enc.decode(bytes);
            (label, cow.into_owned())
        }
    }
}

/// 解码文件字节（保留原始换行符，不做 LF 归一化）：供需要识别行尾风格的调用方使用。
///
/// 与 [`decode_file_bytes`] 共用同一套 BOM/编码判定（[`decode_file_bytes`] 只是在其结果上
/// 调 `normalize_newlines`）；按码元解码后扫描 `\r\n` / `\r` / `\n`，UTF-16/32 不会把
/// `0D 00 0A 00` 误拆成 CR 与 LF。
pub fn decode_text_preserving_newlines(bytes: &[u8]) -> String {
    match bom_of(bytes) {
        Some(spec) => {
            let body = &bytes[spec.prefix.len()..];
            match spec.unit_bits {
                8 => String::from_utf8_lossy(body).into_owned(),
                16 => decode_utf16(body, spec.encoding.ends_with("LE")),
                _ => decode_utf32(body, spec.encoding.ends_with("LE")),
            }
        }
        None => decode_without_bom(bytes).1,
    }
}

/// 编码转换 hook：读取文件字节 → 探测编码 → 转为 UTF-8 → 统一换行符。
pub fn decode_file_bytes(bytes: &[u8]) -> Decoded {
    let (encoding, bom, text) = match bom_of(bytes) {
        Some(spec) => {
            let body = &bytes[spec.prefix.len()..];
            let text = match spec.unit_bits {
                8 => String::from_utf8_lossy(body).into_owned(),
                16 => decode_utf16(body, spec.encoding.ends_with("LE")),
                _ => decode_utf32(body, spec.encoding.ends_with("LE")),
            };
            (spec.encoding.to_string(), spec.bom, text)
        }
        None => {
            let (enc, text) = decode_without_bom(bytes);
            (enc, "", text)
        }
    };
    Decoded {
        text: normalize_newlines(&text),
        encoding,
        bom: bom.to_string(),
    }
}

/// 有界读取的结果：解码文本 + 编码名 + BOM + **文件总字节数** + 是否被截断。
pub struct BoundedRead {
    pub text: String,
    pub encoding: String,
    pub bom: String,
    /// 文件真实大小（字节）。用 `metadata` 取，因此即便只读前缀也知道「原文有多大」。
    pub total_bytes: u64,
    /// true = 只读到前 `max_bytes` 字节（内容被截断）。
    pub truncated: bool,
}

/// 读文件**前缀**（最多 `max_bytes` 字节）与文件总长，`EINTR` 重试。
///
/// **唯一实现**：本模块的 [`read_text_file_bounded`]（解码用）与 `tools::fs::peek_head`
/// （魔数判定用）需要同一条循环。此前两份副本各写一遍，差别只在错误怎么处理
/// （`Err` 还是 `None`）——那本来该由调用方决定，而不是把循环抄两遍。
///
/// `max_bytes` 是**字节级**上界，不做对齐补偿：切在多字节字符中间时宁可少返几个字节
/// （最多 3），由 [`repair_tail`] 退回。总长取 `metadata`，失败按 0（调用方只会因此
/// 判「未截断」）。
pub fn read_head(path: &Path, max_bytes: usize) -> std::io::Result<(Vec<u8>, u64)> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(path)?;
    let total_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
    let want = max_bytes.min(usize::try_from(total_bytes).unwrap_or(usize::MAX));
    let mut buf = vec![0u8; want];
    let mut filled = 0usize;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    buf.truncate(filled);
    Ok((buf, total_bytes))
}

/// 只读文件**前缀**并解码（内存占用上界 ≈ `max_bytes`）。
///
/// 为什么要它：`read_file` 面向任意用户路径，而它只需要返回前 256KB。旧实现先
/// `std::fs::read` 全量读（为了看魔数）再全量读一次（`read_text_file`），实测一个
/// 512MB 文件产生 ~1GB 瞬时分配——而结果只截取前 256KB。指向数 GB 的日志/镜像时，
/// 这是**进程级**风险（7x24 不重启的服务被一次工具调用顶穿内存）。
///
/// **为何不能只读前缀了事**：多字节编码的文件前缀可能切断在字符中间（UTF-8 中部、
/// UTF-16 半个码元）。实测：1MiB 合法 UTF-8 文本砍掉末尾 2 字节后 `from_utf8` 直接失败，
/// chardetng 据此判成 `windows-1252` —— 整份中文内容变成乱码。因此这里在**未达文件末尾**时
/// 先把尾部不完整的编码单元退回（[`repair_tail`]），再交给 [`decode_file_bytes`] 判定。
/// 退回只影响末尾几个字节，远小于提示里那 256KB。
pub fn read_text_file_bounded(path: &Path, max_bytes: usize) -> std::io::Result<BoundedRead> {
    // 前缀读取与总长判定收在 [`read_head`]（`tools::fs::peek_head` 用同一份实现）。
    let (mut buf, total_bytes) = read_head(path, max_bytes)?;
    let truncated = total_bytes > buf.len() as u64;
    if truncated {
        buf.truncate(repair_tail(&buf));
    }
    let d = decode_file_bytes(&buf);
    Ok(BoundedRead {
        text: d.text,
        encoding: d.encoding,
        bom: d.bom,
        total_bytes,
        truncated,
    })
}

/// 行范围读取时**顺序扫描**的字节上限（对外可报的具体值）。
///
/// 为什么需要：「读第 40000 行」要求先把前面 40000 行**读过去**（文本文件没有行索引）。
/// 内存仍然有界（窗口只有 [`LINE_WINDOW`]），但时间与「一次工具调用肯读多少盘」必须有上界，
/// 否则指向一个 1 GB 的转储文件就能把 worker 堵几十秒（7x24 服务上同进程的 SSE 与其它 run 一起付）。
/// 取 16 MiB：实测覆盖「巨型日志/转储里定位一处」，而顺序读 16 MiB 在 NVMe 上是十毫秒级。
pub const LINE_SCAN_LIMIT_BYTES: u64 = 16 * 1024 * 1024;

/// 流式读取的单次窗口字节数（会变成码元宽度的整数倍，见 [`read_text_file_lines`] 的对齐前提）。
const LINE_WINDOW: usize = 64 * 1024;

/// 行扫描的解码方案：由文件头（BOM / 编码探测）**一次确定**，后续逐行沿用。
///
/// 为什么不逐行重新探测：`chardetng` 需要足够长的样本，单独一行（可能只有几个字节）
/// 会被误判成单字节编码——与本文档开头那条「截断导致中文变乱码」是同一类错。
struct ScanPlan {
    /// 码元字节宽度：8 位编码族 = 1，UTF-16 = 2，UTF-32 = 4
    unit: usize,
    /// 换行标记字节（只在码元边界上比对，见 [`find_marker`]）
    marker: Vec<u8>,
    /// 解码用的编码标签（WHATWG 名）
    label: String,
    /// 是否小端（仅 `unit > 1` 时有意义）
    little: bool,
    /// BOM 字节长度（正文起始偏移）
    bom_len: usize,
}

/// 由文件头给出行扫描方案。
///
/// 关键安全前提：**行分隔必须在码元边界上找**。8 位编码族（UTF-8 / GBK / Big5 /
/// Shift_JIS / windows-1252）的后续字节都不会等于 `0x0A`，所以按单字节切行是精确的；
/// UTF-16/32 则必须只在偶/四字节偏移上比对 `0x000A` 这个码位，否则多字节字符里的
/// `0A 00` 会被当成换行。
fn plan_for(head: &[u8]) -> ScanPlan {
    let (unit, little, label, bom_len) = match bom_of(head) {
        Some(spec) => (
            spec.unit_bits as usize / 8,
            spec.encoding.ends_with("LE") || spec.encoding == "UTF-8",
            spec.encoding.to_string(),
            spec.prefix.len(),
        ),
        None => {
            match std::str::from_utf8(head) {
                Ok(_) => (1, true, "UTF-8".to_string(), 0usize),
                Err(e) if e.error_len().is_none() => (1, true, "UTF-8".to_string(), 0),
                Err(_) => {
                    // 与 `decode_without_bom` 走同一个 [`guess_encoding`]：同一个入口 + 同一段
                    // 字节（head 就是文件前 DETECT_BYTES 字节），因此两条路径不可能给不同标签。
                    let label = guess_encoding(head).name().to_string();
                    let upper = label.to_ascii_uppercase();
                    // 无 BOM 的 UTF-16/32：`encoding_rs` 只认带字节的 LE/BE 名，
                    // 单一宽度不能假定字节序（默认 LE，与 `decode_file_bytes` 同一口径）。
                    if upper.starts_with("UTF-16") {
                        (2, !upper.ends_with("BE"), label, 0)
                    } else if upper.starts_with("UTF-32") {
                        (4, !upper.ends_with("BE"), label, 0)
                    } else {
                        (1, true, label, 0)
                    }
                }
            }
        }
    };
    // 换行码位 U+000A 在对应码元宽度与字节序下的字节形态
    let marker = match unit {
        2 => {
            let u = 0x000Au16;
            if little {
                u.to_le_bytes().to_vec()
            } else {
                u.to_be_bytes().to_vec()
            }
        }
        4 => {
            let u = 0x0000_000Au32;
            if little {
                u.to_le_bytes().to_vec()
            } else {
                u.to_be_bytes().to_vec()
            }
        }
        _ => vec![0x0A],
    };
    ScanPlan {
        unit,
        marker,
        label,
        little,
        bom_len,
    }
}

/// 在码元边界上找换行标记，返回**字节偏移**（而非码元序号）。
fn find_marker(buf: &[u8], plan: &ScanPlan) -> Option<usize> {
    if plan.unit == 1 {
        return buf.iter().position(|&b| b == 0x0A);
    }
    (0..=buf.len().saturating_sub(plan.marker.len()))
        .step_by(plan.unit)
        .find(|&i| buf[i..].starts_with(&plan.marker))
}

/// 按方案解码一行（已不含换行标记）。
fn decode_line(raw: &[u8], plan: &ScanPlan) -> String {
    let mut text = match plan.unit {
        2 => decode_utf16(raw, plan.little),
        4 => decode_utf32(raw, plan.little),
        _ => {
            if plan.label.eq_ignore_ascii_case("UTF-8") {
                String::from_utf8_lossy(raw).into_owned()
            } else {
                match encoding_rs::Encoding::for_label(plan.label.as_bytes()) {
                    Some(enc) => enc.decode_without_bom_handling(raw).0.into_owned(),
                    None => String::from_utf8_lossy(raw).into_owned(),
                }
            }
        }
    };
    // CRLF：换行标记只吃了 LF，行尾还挂着一个 CR
    if text.ends_with('\r') {
        text.pop();
    }
    text
}

/// 行范围读取的结果。
pub struct LinesRead {
    /// `(行号, 正文)`：行号从 1 起，**跟着原文走**，模型拿到的就是绝对行号
    pub lines: Vec<(usize, String)>,
    pub encoding: String,
    pub bom: String,
    /// 全文总行数：仅在**已扫到文件尾**时为 Some（否则不知道也不臆造）
    pub total_lines: Option<usize>,
    /// 正文确实读到了文件尾（与 `total_lines` 同一判据，给渲染用）
    pub reached_end: bool,
    /// 因**字节上限**而未读完请求范围（不是「文件就这么长」）
    pub capped: bool,
    /// `capped` 时**最后一条 `lines` 是残行**（被字节上限切断，原文里它更长）。
    ///
    /// 为什么要单独一位（2026-11-17 实测）：调用方要把「继续读从哪一行开始」告诉模型，
    /// 而两种 `capped` 情形的答案是**相反**的——最后一条完整 → 从下一行继续；
    /// 最后一条是残行 → 必须**重读那一行**，`+1` 会把它的后半截永久跳过。
    /// 从 `lines` 本身猜不出来（「长度接近上限」的启发式在 `used` 已占预算时不成立，
    /// 实测漏判），所以由产出方直接给出事实。
    pub last_line_partial: bool,
    /// 因 [`LINE_SCAN_LIMIT_BYTES`] 而未扫到请求范围
    pub scan_limited: bool,
    /// 内容含 NUL 字节（= 二进制，调用方应拒按文本读）
    pub binary: bool,
    /// 文件总字节数（无论读到哪都能报）：未逐行读完时，模型靠它知道「后面还有多大」。
    pub total_bytes: u64,
}

/// 只返回 `[start_line, end_line]`（1 起、双端包含）这个行范围，**不把整文件读进内存**。
///
/// 为什么必须有自己的实现而不能「先 `read_text_file_bounded` 再切行」：后者只有前
/// 256KB，而需要行范围的恰恰是**超过 256KB 的大文件**（否则 `read_file` 已经给全了）。
/// 两条路径：
/// - **全文 ≤ `max_bytes`**：直接走 [`read_text_file_bounded`] 的整份解码后切行——
///   编码判定与换行归一全部复用现有口径，不多一套解码逻辑（绝大多数源码文件在这条路上）。
/// - **全文 > `max_bytes`**：按 [`LINE_WINDOW`] 窗口流式读 + 码元对齐切行，
///   只解码落在范围内的那几行。目标行之前只**扫**不解码，也不驻留内存。
///
/// `end_line == None` 表示「从 `start_line` 往下尽量给」，体积上限仍是 `max_bytes`。
pub fn read_text_file_lines(
    path: &Path,
    start_line: usize,
    end_line: Option<usize>,
    max_bytes: usize,
) -> std::io::Result<LinesRead> {
    use std::io::{Read as _, Seek as _};
    let mut f = std::fs::File::open(path)?;
    let total_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
    // 小文件：整份解码后切行（编码判定零分叉）。
    if total_bytes <= max_bytes as u64 {
        let r = read_text_file_bounded(path, max_bytes)?;
        if r.text.contains('\0') {
            return Ok(LinesRead {
                lines: Vec::new(),
                encoding: r.encoding,
                bom: r.bom,
                total_lines: None,
                reached_end: r.total_bytes == total_bytes,
                capped: false,
                last_line_partial: false,
                scan_limited: false,
                binary: true,
                total_bytes,
            });
        }
        let mut all: Vec<&str> = r.text.split('\n').collect();
        // 文件以换行结尾时 `split` 会多出一个空尾元素（与 `str::lines()` 对齐）
        if all.last().is_some_and(|l| l.is_empty()) {
            all.pop();
        }
        let total = all.len();
        let from = (start_line - 1).min(total);
        let to = end_line.unwrap_or(total).min(total);
        let mut lines = Vec::new();
        let mut used = 0usize;
        let mut capped = false;
        let mut last_line_partial = false;
        for (i, l) in all.iter().enumerate().take(to).skip(from) {
            let cost = l.len() + 1;
            if used + cost > max_bytes {
                // 与流式路径同一处置（见那边的说明）：超长单行不能一行都不给。
                let budget = max_bytes.saturating_sub(used).saturating_sub(1);
                if budget > 0 {
                    lines.push((
                        i + 1,
                        crate::platform::text::truncate_bytes(l, budget).to_string(),
                    ));
                    last_line_partial = true;
                }
                capped = true;
                break;
            }
            used += cost;
            lines.push((i + 1, l.to_string()));
        }
        return Ok(LinesRead {
            lines,
            encoding: r.encoding,
            bom: r.bom,
            total_lines: Some(total),
            reached_end: true,
            capped,
            last_line_partial,
            scan_limited: false,
            binary: false,
            total_bytes,
        });
    }

    // 大文件：流式。先读**探测样本**定方案（BOM / 编码），再把游标拨回「正文真正开始的地方」：
    // 不这样做的话，探测用的头会被当作「已读过」而整段丢失。样本长度与整份路径共用
    // [`DETECT_BYTES`]，否则同一文件可能两条路径上拿到不同编码标签。
    let mut head = vec![0u8; DETECT_BYTES];
    let mut filled = 0usize;
    while filled < head.len() {
        match f.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    head.truncate(filled);
    let plan = plan_for(&head);
    let encoding = plan.label.clone();
    let bom = bom_of(&head).map(|s| s.bom.to_string()).unwrap_or_default();
    let mut scanned = plan.bom_len as u64;
    f.seek(std::io::SeekFrom::Start(scanned))?;

    let mut buf: Vec<u8> = Vec::with_capacity(LINE_WINDOW + plan.unit);
    let mut lineno = 1usize;
    let mut lines: Vec<(usize, String)> = Vec::new();
    let mut used = 0usize;
    let mut capped = false;
    // `capped` 时最后一条是否残行（见 `LinesRead::last_line_partial`）。
    let mut last_line_partial = false;
    let mut scan_limited = false;
    let mut binary = false;
    let mut reached_end = false;
    let mut eof = false;

    while !capped {
        if scanned >= LINE_SCAN_LIMIT_BYTES {
            scan_limited = true;
            break;
        }
        // 窗口必须是码元宽度的整数倍，否则可能把半个码元留在 buf 里而错位。
        let want = LINE_WINDOW - (LINE_WINDOW % plan.unit);
        let mut win = vec![0u8; want];
        let mut got = 0usize;
        while got < win.len() {
            match f.read(&mut win[got..]) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        win.truncate(got);
        scanned += got as u64;
        buf.extend_from_slice(&win);

        while let Some(pos) = find_marker(&buf, &plan) {
            let raw: Vec<u8> = buf.drain(..pos + plan.marker.len()).collect();
            let body = &raw[..pos];
            if plan.unit == 1 && body.contains(&0) {
                binary = true;
                break;
            }
            if lineno >= start_line && end_line.is_none_or(|e| lineno <= e) && !capped {
                let text = decode_line(body, &plan);
                let cost = text.len() + 1;
                if used + cost > max_bytes {
                    // 该行**本身**就装不下（超长单行：min.js / 单行 CSV / 压缩包注释）。
                    // 旧实现直接 `capped = true` 丢掉整行，于是调用方只看到「一行也没有」，
                    // 而它会把这读成「这一行是空的」——内容明明在（2026-11-17 实测）。
                    // 改为**给出开头 + 如实说截断**：至少让模型看到内容与真因，
                    // 而不是一个它无法与「空行」区分的结果。
                    let budget = max_bytes.saturating_sub(used).saturating_sub(1);
                    if budget > 0 {
                        lines.push((
                            lineno,
                            crate::platform::text::truncate_bytes(&text, budget).to_string(),
                        ));
                        last_line_partial = true;
                    }
                    capped = true;
                } else {
                    used += cost;
                    lines.push((lineno, text));
                }
            }
            lineno += 1;
            if capped || end_line.is_some_and(|e| lineno > e) {
                break;
            }
        }
        if binary {
            break;
        }
        // 目标行已跨过（尚未进入范围）或范围已读完 → 早退，不多读盘。
        if capped || end_line.is_some_and(|e| lineno > e) {
            break;
        }
        // **超长单行的早退（2026-11-17）**：`buf` 里攒不出换行，说明当前这一行本身就
        // 比整个窗口还长。此时继续读下去只有两个结局：撞上 `LINE_SCAN_LIMIT_BYTES`
        // 报「没扫到」（把「装不下」说成「那里没有」），或者一直读到 eof 才把它当作
        // 「最后一段」处理（一个 200 MiB 的单行文件要读完 200 MiB 才发现放不下）。
        //
        // 判据：已经到 eof，**或** `buf` 已明显超出本次预算 —— 两种情况这一行都不可能
        // 整行放进 `max_bytes`。此时立刻给出前缀并标 `capped`，与窗口切行分支里
        // 「一行装不下」的处置完全一致（两条路径不能各说一套）。
        let want_this_line = lineno >= start_line && end_line.is_none_or(|e| lineno <= e);
        let over_budget = buf.len() > max_bytes.saturating_sub(used).max(LINE_WINDOW);
        if want_this_line && !capped && (over_budget || (eof && !buf.is_empty())) {
            let budget = max_bytes.saturating_sub(used).saturating_sub(1);
            let whole = decode_line(&buf, &plan);
            if whole.len() < max_bytes.saturating_sub(used) {
                // 这一行装得下（eof 分支的常规情形）：原样给出，不标 capped。
                // 不必再累加 `used`：这条分支紧接着就 `break`，`used` 没有下一个消费者。
                lines.push((lineno, whole));
                lineno += 1;
                buf.clear();
                reached_end = true;
                break;
            }
            if budget > 0 {
                lines.push((
                    lineno,
                    crate::platform::text::truncate_bytes(&whole, budget).to_string(),
                ));
                last_line_partial = true;
            }
            capped = true;
            break;
        }
        if eof {
            // 最后一段没有换行结尾：它也是一行
            if !buf.is_empty() {
                if plan.unit == 1 && buf.contains(&0) {
                    binary = true;
                } else if lineno >= start_line && end_line.is_none_or(|e| lineno <= e) {
                    let text = decode_line(&buf, &plan);
                    // 与主循环同一口径：行本身 + 一个换行位都计入体积上限
                    if used + text.len() < max_bytes {
                        lines.push((lineno, text));
                    } else {
                        capped = true;
                    }
                }
                lineno += 1;
            }
            buf.clear();
            reached_end = true;
            break;
        }
    }

    Ok(LinesRead {
        lines,
        encoding,
        bom,
        total_lines: reached_end.then_some(lineno.saturating_sub(1)),
        reached_end,
        capped,
        last_line_partial,
        scan_limited,
        binary,
        total_bytes,
    })
}

/// 把尾部**不完整**的编码单元退回，返回可安全解码的字节数。
///
/// 判据来自文件已经自证的编码线索，不靠猜：
/// - **带 BOM 的 UTF-16 / UTF-32**：码元宽度由 BOM 唯一确定，按宽度向下取整即可
///   （先判 4 字节的 UTF-32，再判 2 字节的 UTF-16——两者的 BOM 有前缀重叠）。
/// - **UTF-8 但尾部不完整**（`error_len() == None`）：退到 `valid_up_to`。
///   这一支是实测逼出来的：1MiB 合法 UTF-8 文本砍掉末尾 2 字节后 `from_utf8` 失败，
///   chardetng 据此判成 `windows-1252`，**整份中文变乱码**。
/// - **根本不是 UTF-8**（`error_len() == Some`，即存在非法字节）：**一个字节也不退**。
///
/// 第三条是实测补上的严重 bug（不是防御性代码）：旧实现无条件退到 `valid_up_to()`，
/// 而 GBK 文件的第一个中文就已让 `from_utf8` 失败且 `valid_up_to() == 0`——于是
/// `buf.truncate(0)` 把整个前缀清空。实测（516890 字节的 GBK 文件）：
/// `read_text_file_bounded` 返回**正文 0 字节**却报 `encoding = "UTF-8"`。
/// 即：任何 >256KB 的非 UTF-8 文件经 `read_file` 读出来都是「空文件」，而工具说它成功了。
/// 这不只是报告不准：模型拿不到内容却看不到失败，只能去写 shell 切片（用户报的现象）。
/// 对单字节编码族（windows-1252）截断本无影响，退 0 字节更是纯损失。
fn repair_tail(bytes: &[u8]) -> usize {
    let n = bytes.len();
    // BOM 决定码元宽度（`bom_of` 的表序已保证 UTF-32 先于 UTF-16 命中）
    if let Some(spec) = bom_of(bytes) {
        if spec.unit_bits > 8 {
            let unit = spec.unit_bits as usize / 8;
            return spec.prefix.len() + ((n - spec.prefix.len()) / unit) * unit;
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => n,
        // 只在「尾部不完整」时退回；「存在非法字节」= 这不是 UTF-8 文件，
        // 一个字节都不能退（否则 GBK / Big5 大文件会被截成空文本）。
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => n,
    }
}

/// Encode edited text back to the detected source encoding and BOM.
///
/// 未知编码标签（非 WHATWG 标准名）时降级为 UTF-8：宁可转码也不能丢字节。
pub fn encode_text(text: &str, encoding: &str, bom: &str) -> Vec<u8> {
    let mut out: Vec<u8> = match encoding.to_ascii_uppercase().as_str() {
        "UTF-16LE" => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        "UTF-16BE" => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        "UTF-32LE" => text
            .chars()
            .flat_map(|c| (c as u32).to_le_bytes())
            .collect(),
        "UTF-32BE" => text
            .chars()
            .flat_map(|c| (c as u32).to_be_bytes())
            .collect(),
        "UTF-8" => text.as_bytes().to_vec(),
        label => {
            // GBK/Big5/Shift_JIS/windows-1252 等：按源编码写回（chardetng 的 name() 即
            // WHATWG 标签，encoding_rs::for_label 可直接使用）。旧实现落到 `_ =>` 写
            // UTF-8——编辑 GBK 文件会静默转成 UTF-8（编码并未保留）。
            match encoding_rs::Encoding::for_label(label.as_bytes()) {
                Some(enc) => enc.encode(text).0.into_owned(),
                None => text.as_bytes().to_vec(),
            }
        }
    };
    let prefix: &[u8] = match bom {
        "UTF-8 BOM" => &[0xEF, 0xBB, 0xBF],
        "UTF-16LE BOM" => &[0xFF, 0xFE],
        "UTF-16BE BOM" => &[0xFE, 0xFF],
        "UTF-32LE BOM" => &[0xFF, 0xFE, 0x00, 0x00],
        "UTF-32BE BOM" => &[0x00, 0x00, 0xFE, 0xFF],
        _ => &[],
    };
    if prefix.is_empty() {
        out
    } else {
        let mut result = prefix.to_vec();
        result.append(&mut out);
        result
    }
}

/// 统一换行符：CRLF 与单独 CR 一律转为 LF。
fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_string()
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    // 按下标切而不是 `chunks_exact(2)`：后者会被 clippy 要求换 `as_chunks::<2>()`，
    // 而那个 API 仍是 nightly（本仓钉 stable），两样都占不上。
    let units: Vec<u16> = (0..bytes.len() - bytes.len() % 2)
        .step_by(2)
        .map(|i| {
            let pair = [bytes[i], bytes[i + 1]];
            if little_endian {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf32(bytes: &[u8], little_endian: bool) -> String {
    let mut out = String::new();
    // 同 `decode_utf16`：下标遍历而非 `chunks_exact(4)`（理由见那里）
    for i in (0..bytes.len() - bytes.len() % 4).step_by(4) {
        let quad = [bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]];
        let cp = if little_endian {
            u32::from_le_bytes(quad)
        } else {
            u32::from_be_bytes(quad)
        };
        if cp <= 0x10FFFF {
            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
        } else {
            out.push('\u{FFFD}');
        }
    }
    out
}

#[cfg(test)]
mod tests;
