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
/// `.coder/memory/文件读取与编码探测.md`。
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
    use std::io::Read as _;
    let mut f = std::fs::File::open(path)?;
    let total_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
    // 读多少就多少：`max_bytes` 是**字节级**上界，读满就不再读。
    // 不做 `+4` 之类的对齐补偿——那样返回值可能超出调用方声明要的上限；
    // 切在多字节字符中间时宁可少返几个字节（最多 3），由 `repair_tail` 退回。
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
    let truncated = total_bytes > filled as u64;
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
        for (i, l) in all.iter().enumerate().take(to).skip(from) {
            let cost = l.len() + 1;
            if used + cost > max_bytes {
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
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf32(bytes: &[u8], little_endian: bool) -> String {
    let mut out = String::new();
    for c in bytes.chunks_exact(4) {
        let cp = if little_endian {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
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
mod tests {
    use super::*;

    #[test]
    fn utf8_plain() {
        let d = decode_file_bytes("你好 hello".as_bytes());
        assert_eq!(d.text, "你好 hello");
        assert_eq!(d.encoding, "UTF-8");
        assert_eq!(d.bom, "");
    }

    #[test]
    fn utf8_bom_stripped() {
        let mut b = vec![0xEF, 0xBB, 0xBF];
        b.extend_from_slice("中文abc".as_bytes());
        let d = decode_file_bytes(&b);
        assert_eq!(d.text, "中文abc");
        assert_eq!(d.encoding, "UTF-8");
        assert_eq!(d.bom, "UTF-8 BOM");
    }

    #[test]
    fn utf16le_bom() {
        let mut b = vec![0xFF, 0xFE];
        for u in "中文abc".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        let d = decode_file_bytes(&b);
        assert_eq!(d.text, "中文abc");
        assert_eq!(d.encoding, "UTF-16LE");
        assert_eq!(d.bom, "UTF-16LE BOM");
    }

    #[test]
    fn gbk_decoded() {
        // "中文GBK测试" 的 GBK 字节
        let gbk = [
            0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0xB2, 0xE2, 0xCA, 0xD4,
        ];
        let d = decode_file_bytes(&gbk);
        assert_eq!(d.text, "中文GBK测试");
        assert!(
            d.encoding.eq_ignore_ascii_case("GBK"),
            "期望 GBK，实际 {}",
            d.encoding
        );
    }

    #[test]
    fn newlines_normalized() {
        let d = decode_file_bytes("a\r\nb\rc\n".as_bytes());
        assert_eq!(d.text, "a\nb\nc\n");
    }

    /// 回归护栏：GBK 文本按源编码写回必须还原 GBK 字节（旧实现落到 UTF-8——
    /// 编辑 GBK 文件会静默转码：read_file 报 GBK、写回却变 UTF-8，编码并未保留）。
    #[test]
    fn gbk_roundtrip_preserves_bytes() {
        let original_gbk = [0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0x0A]; // "中文GBK\n"
        let d = decode_file_bytes(&original_gbk);
        assert_eq!(d.text, "中文GBK\n");
        let back = encode_text(&d.text, &d.encoding, &d.bom);
        assert_eq!(back, original_gbk, "GBK 往返应逐字节还原");
        // windows-1252 同理
        let latin = b"caf\xe9\n"; // café in windows-1252
        let d2 = decode_file_bytes(latin);
        let back2 = encode_text(&d2.text, &d2.encoding, &d2.bom);
        assert_eq!(back2, latin.to_vec(), "windows-1252 往返应逐字节还原");
        // UTF-8 行为不变
        let u = encode_text("hi", "UTF-8", "");
        assert_eq!(u, b"hi");
    }

    #[test]
    fn no_newline_change() {
        let d = decode_file_bytes("a\nb\n".as_bytes());
        assert_eq!(d.text, "a\nb\n");
    }

    #[test]
    fn empty_file() {
        let d = decode_file_bytes(b"");
        assert_eq!(d.text, "");
        assert_eq!(d.encoding, "UTF-8");
    }

    /// UTF-16BE（带 BOM）：与 LE 同族但字节序相反，必须按 BE 解码而不是误当 LE 出乱码。
    #[test]
    fn utf16be_bom() {
        let mut b = vec![0xFE, 0xFF]; // BE BOM
        for u in "中文abc".encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        let d = decode_file_bytes(&b);
        assert_eq!(d.text, "中文abc");
        assert_eq!(d.encoding, "UTF-16BE");
        assert_eq!(d.bom, "UTF-16BE BOM");
        // 往返应逐字节还原（含 BOM）
        assert_eq!(encode_text(&d.text, &d.encoding, &d.bom), b);
    }

    /// UTF-32LE / UTF-32BE：四字节码位，两者字节序相反，且 BOM 与 UTF-16 有前缀重叠，
    /// 必须靠更长的 BOM 先判别（`FF FE 00 00` 是 UTF-32LE、`FF FE` 是 UTF-16LE）。
    #[test]
    fn utf32_both_endians() {
        // UTF-32LE
        let mut le = vec![0xFF, 0xFE, 0x00, 0x00];
        for c in "中文A".chars() {
            le.extend_from_slice(&(c as u32).to_le_bytes());
        }
        let d = decode_file_bytes(&le);
        assert_eq!(d.text, "中文A");
        assert_eq!(d.encoding, "UTF-32LE");
        assert_eq!(d.bom, "UTF-32LE BOM");
        assert_eq!(
            encode_text(&d.text, &d.encoding, &d.bom),
            le,
            "LE 往返应逐字节还原"
        );

        // UTF-32BE
        let mut be = vec![0x00, 0x00, 0xFE, 0xFF];
        for c in "中文A".chars() {
            be.extend_from_slice(&(c as u32).to_be_bytes());
        }
        let d2 = decode_file_bytes(&be);
        assert_eq!(d2.text, "中文A");
        assert_eq!(d2.encoding, "UTF-32BE");
        assert_eq!(d2.bom, "UTF-32BE BOM");
        assert_eq!(
            encode_text(&d2.text, &d2.encoding, &d2.bom),
            be,
            "BE 往返应逐字节还原"
        );

        // 关键回归：`FF FE 00 00` 必须被识别为 UTF-32LE，不得错误降级到 UTF-16LE
        assert_eq!(
            decode_file_bytes(&[0xFF, 0xFE, 0x00, 0x00]).encoding,
            "UTF-32LE"
        );
    }

    /// UTF-32 的非法码位（> U+10FFFF 或代理区）不得 panic；无法表示的位降级为 U+FFFD。
    #[test]
    fn utf32_非法码位降级不panic() {
        let mut b = vec![0xFF, 0xFE, 0x00, 0x00];
        b.extend_from_slice(&0x11_0000u32.to_le_bytes()); // 超出 Unicode 范围
        b.extend_from_slice(&0x00_0041u32.to_le_bytes()); // 'A'
        let d = decode_file_bytes(&b);
        assert!(d.text.contains('A'), "合法码位应正常解码: {:?}", d.text);
        assert!(
            d.text.contains('\u{FFFD}'),
            "越界码位应降级为 U+FFFD 而非 panic: {:?}",
            d.text
        );
    }

    /// 非 UTF-8 且非 BOM 开头的文本：走 chardetng 启发式；无论判定为何种编码，
    /// 往返都必须逐字节还原（否则编辑文件会静默改编码）。
    #[test]
    fn 启发式检测的往返保真() {
        // 大段 GBK 中文（足够长，让启发式有把握）——比短串更能代表真实文本文件
        let src = "这是一段足够长的简体中文文本，用于让编码检测器做出稳定判断。它包含标点、数字 12345 与英文 mixed content，并重复若干次以增加样本量。"
            .repeat(4);
        let (gbk, _, had_errors) = encoding_rs::GBK.encode(&src);
        assert!(!had_errors);
        let d = decode_file_bytes(&gbk);
        assert_eq!(
            d.text, src,
            "解码内容应与原始文本一致（编码={}）",
            d.encoding
        );
        let back = encode_text(&d.text, &d.encoding, &d.bom);
        assert_eq!(
            back,
            gbk.to_vec(),
            "往返必须逐字节还原（编码={}）",
            d.encoding
        );
    }

    /// 有界读：超出上限的文件只读前缀，不得把整份读进内存。
    ///
    /// 为什么值得钉：`read_file` 面向**任意用户路径**，而它只需要前 256KB。旧实现先
    /// `std::fs::read` 全量读（只为看 12 字节魔数）再全量读一次，实测 512MB 文件产生
    /// ~1GB 瞬时分配；指向数 GB 的日志/镜像时是进程级风险（7x24 不重启的服务被一次
    /// 工具调用顶穿内存）。本用例断言「返回正文 ≤ 上限」且「原文大小仍是真实值」。
    #[test]
    fn 有界读只返回前缀且报出真实大小() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-bounded");
        let big = dir.join("big.txt");
        // 中文每字 3 字节，总量远超上限；总字节数刻意不是 3 的整数倍
        let content = "测".repeat(super::super::fs::MAX_READ_BYTES / 3 + 5000);
        std::fs::write(&big, &content).unwrap();
        let total = std::fs::metadata(&big).unwrap().len() as usize;
        let cap = super::super::fs::MAX_READ_BYTES;
        assert!(total > cap, "前置条件：文件必须超限");

        let r = read_text_file_bounded(&big, cap).unwrap();
        assert!(r.truncated, "超限必须报 truncated");
        assert_eq!(
            r.total_bytes as usize, total,
            "原文大小取 metadata，必须准确"
        );
        assert!(
            r.text.len() <= cap,
            "返回正文不得超上限：{} > {cap}",
            r.text.len()
        );
        // 尾部被退回后仍应是原文前缀（退回只为避开半个汉字，不得产生替换字符）
        assert!(!r.text.contains('\u{FFFD}'), "不得出现替换字符");
        assert!(content.starts_with(&r.text), "必须是原文前缀");
        // 关键：编码不被误判（截断造成 from_utf8 失败时 chardetng 会判成 windows-1252）
        assert_eq!(
            r.encoding, "UTF-8",
            "截断不得让编码探测退化成 windows-1252（实测过的乱码形态）"
        );

        // 未超限的文件必须完整返回（确认非误伤）
        let small = dir.join("small.txt");
        std::fs::write(&small, "小文件内容").unwrap();
        let r2 = read_text_file_bounded(&small, super::super::fs::MAX_READ_BYTES).unwrap();
        assert!(!r2.truncated);
        assert_eq!(r2.text, "小文件内容");
        assert_eq!(r2.total_bytes, 15, "「小文件内容」5 个汉字 = 15 字节");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 截断造成「恰好砍在多字节字符中间」时，编码探测不得被带偏。
    ///
    /// 这是只读前缀方案最容易踩的坑（实测：1MiB 合法 UTF-8 砍掉末尾 2 字节 → `from_utf8`
    /// 失败 → chardetng 判成 `windows-1252` → 整份中文变乱码）。`repair_tail` 负责退回
    /// 不完整的尾部，因此三种偏移（砍 1/2/3 字节）都必须仍判为 UTF-8。
    #[test]
    fn 截断在多字节字符中间不误判编码() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-midcut");
        for cut in 1..=3usize {
            let body = "中文内容".repeat(2000);
            let mut full = body.into_bytes();
            full.truncate(full.len() - cut); // 砍在最后一个汉字中间
            let p = dir.join(format!("cut{cut}.txt"));
            std::fs::write(&p, &full).unwrap();
            // 上限取「整份字节数 + 1」→ 不触发截断分支，直接把整份交给探测器
            let r = read_text_file_bounded(&p, full.len() + 1).unwrap();
            assert!(!r.truncated);
            assert_eq!(
                r.encoding, "UTF-8",
                "砍 {cut} 字节后仍应判为 UTF-8（否则中文全成乱码）"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// UTF-16 文件被有界读截断时，必须按**码元**对齐（半个码元会让解码出替换字符）。
    #[test]
    fn 有界读对utf16按码元对齐() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-utf16-cut");
        let mut bytes = vec![0xFF, 0xFE]; // UTF-16LE BOM
        for u in "甲乙丙丁".repeat(300).encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let p = dir.join("u16.txt");
        std::fs::write(&p, &bytes).unwrap();
        // 取一个奇数长的上限：恰好切断半个码元
        let cap = 101;
        let r = read_text_file_bounded(&p, cap).unwrap();
        assert!(r.truncated);
        assert_eq!(r.encoding, "UTF-16LE", "BOM 决定的编码不得漂移");
        assert!(
            !r.text.contains('\u{FFFD}'),
            "半个码元必须被退回，不得解出替换字符: {:?}",
            &r.text[r.text.len().saturating_sub(20)..]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **P0 回归**：非 UTF-8 的大文件（超有界读上限）不得读出「空正文」。
    ///
    /// 实测旧行为：一个 516,890 字节的 GBK 文件经 `read_text_file_bounded(256KB)` 返回
    /// **正文 0 字节**、`encoding = "UTF-8"`、`truncated = true`——工具报成功而内容全丢。
    /// 根因在 `repair_tail` 无条件退到 `valid_up_to()`：GBK 第一个中文就令 `from_utf8`
    /// 失败且 `valid_up_to() == 0`，于是整个前缀被截成零长度。对模型的后果是致命的：
    /// 它看到「读取成功但没内容」，只能改用 shell 去读（用户报的现象）。
    ///
    /// 反向对照：把 `repair_tail` 改回 `Err(e) => e.valid_up_to()` → 本用例红（正文 0 字节）。
    #[test]
    fn 非UTF8大文件有界读不得返回空正文() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-gbk-big");
        let mut big = String::new();
        for i in 0..12000 {
            big.push_str(&format!("这是第 {i} 行简体中文内容，用于填充体积。\n"));
        }
        let (gbk, _, had_errors) = encoding_rs::GBK.encode(&big);
        assert!(!had_errors);
        let p = dir.join("big-gbk.txt");
        std::fs::write(&p, &gbk).unwrap();
        let cap = super::super::fs::MAX_READ_BYTES;
        assert!(gbk.len() > cap, "前置条件：必须触发截断分支");

        let r = read_text_file_bounded(&p, cap).unwrap();
        assert!(r.truncated);
        // ① 正文必须非空（旧行为：0 字节）——本用例的唯一核心断言
        assert!(
            r.text.len() > cap / 2,
            "非 UTF-8 大文件不得被截成空正文，实际 {} 字节",
            r.text.len()
        );
        // ② 编码不得漂到 UTF-8（那意味着把 GBK 字节当 UTF-8 硬解）
        assert_ne!(r.encoding, "UTF-8", "GBK 文件不得报 UTF-8");
        // ③ 报的是真实文件大小，不是读到的字节数
        assert_eq!(r.total_bytes as usize, gbk.len());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 两条路径同源（标签 + 正文逐字一致）。
    ///
    /// 为什么要单独钉：小文件走 `read_text_file_bounded` 整份解码后切行，大文件走
    /// `plan_for` 的流式逐行解码。两套判定一旦分叉，就会出现「同一文件加几行就不乱码」
    /// 或反过来，而模型无从分辨，只会拿到与行号错位的代码。
    ///
    /// 实测分叉确实发生过（本次改动前）：同一个 GBK 文件，整份路径报 `UTF-8` 且正文 0 字节
    /// （`repair_tail` 把前缀截空的 bug，见 `非UTF8大文件有界读不得返回空正文`），
    /// 而流式路径报 `windows-1252` 并真给出行——一个「空而标签错」、一个「有内容而乱码」。
    /// 本用例只断言「两边一致」（不要求猜对）：实测 GBK / Big5 / Shift_JIS 大文件都会被猜成
    /// `windows-1252`，那是 chardetng 的既有精度局限（见 [`guess_encoding`] 与
    /// `.coder/memory/文件读取与编码探测.md`），**不在本次改动范围**；调大样本也不能修
    /// （实测 4/16/64/256 KiB 全错），所以此处刻意不断言「一定猜成 GBK」。
    #[test]
    fn 两条路径的编码判定必须同源() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-agree");
        let cases: Vec<(&str, String, &'static encoding_rs::Encoding)> = vec![
            (
                "gbk",
                {
                    let mut s = String::new();
                    for i in 0..12000 {
                        s.push_str(&format!("这是第 {i} 行简体中文内容，用于填充体积。\n"));
                    }
                    s
                },
                encoding_rs::GBK,
            ),
            (
                "big5",
                {
                    let mut s = String::new();
                    for i in 0..12000 {
                        s.push_str(&format!("這是第 {i} 行繁體中文內容，用於填充體積。\n"));
                    }
                    s
                },
                encoding_rs::BIG5,
            ),
            (
                "sjis",
                {
                    let mut s = String::new();
                    for i in 0..12000 {
                        s.push_str(&format!("これは日本語のテキスト第 {i} 行です。\n"));
                    }
                    s
                },
                encoding_rs::SHIFT_JIS,
            ),
        ];
        for (tag, body, enc) in cases {
            let bytes = enc.encode(&body).0.into_owned();
            assert!(
                bytes.len() > super::super::fs::MAX_READ_BYTES,
                "前置条件：{tag} 必须走流式路径"
            );
            let p = dir.join(format!("{tag}.txt"));
            std::fs::write(&p, &bytes).unwrap();

            // 整份路径：把整个文件读进来（不截断）；流式路径：只请求第 1-2 行
            let whole = decode_file_bytes(&bytes);
            let streamed =
                read_text_file_lines(&p, 1, Some(2), super::super::fs::MAX_READ_BYTES).unwrap();
            assert_eq!(
                whole.encoding, streamed.encoding,
                "{tag}：同一文件的整份读与按行读不得给出不同编码标签"
            );
            assert_eq!(
                whole.text.lines().next().unwrap_or("").trim_end(),
                streamed.lines[0].1.trim_end(),
                "{tag}：两条路径的第 1 行正文必须逐字一致（行号与内容错位比乱码更难发现）"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 有界读（截断路径）与整份读（不截断路径）也必须同源——同一条 `decode_file_bytes`，
    /// 但喂进去的字节长度不同（256KB vs 全量），因此这条断言不是同义反复。
    #[test]
    fn 有界读与整份读的编码标签一致() {
        let dir = crate::test_support::fresh_temp_dir("coder-enc-bounded-agree");
        let mut body = String::new();
        for i in 0..12000 {
            body.push_str(&format!("这是第 {i} 行简体中文内容，用于填充体积。\n"));
        }
        let (gbk, _, _) = encoding_rs::GBK.encode(&body);
        let p = dir.join("g.txt");
        std::fs::write(&p, &gbk).unwrap();

        let cap = super::super::fs::MAX_READ_BYTES;
        let bounded = read_text_file_bounded(&p, cap).unwrap();
        let full = read_text_file_bounded(&p, gbk.len()).unwrap();
        assert!(
            bounded.truncated && !full.truncated,
            "前置条件：两侧走不同分支"
        );
        assert_eq!(
            bounded.encoding, full.encoding,
            "截断与否不得改变编码标签（有界读只少给尾部，不该改判编码）"
        );
        assert!(
            full.text.starts_with(&bounded.text),
            "有界读的正文必须是整份读的开头（同一解码口径）"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bom_往返保留() {
        for (bytes, enc, bom) in [
            (vec![0xEF, 0xBB, 0xBF], "UTF-8", "UTF-8 BOM"),
            (vec![0xFF, 0xFE], "UTF-16LE", "UTF-16LE BOM"),
            (vec![0xFE, 0xFF], "UTF-16BE", "UTF-16BE BOM"),
            (vec![0xFF, 0xFE, 0x00, 0x00], "UTF-32LE", "UTF-32LE BOM"),
            (vec![0x00, 0x00, 0xFE, 0xFF], "UTF-32BE", "UTF-32BE BOM"),
        ] {
            let mut full = bytes.clone();
            if enc == "UTF-8" {
                full.extend_from_slice("x".as_bytes());
            } else if enc.starts_with("UTF-32") {
                full.extend_from_slice(
                    &(if enc.ends_with("LE") {
                        ('x' as u32).to_le_bytes()
                    } else {
                        ('x' as u32).to_be_bytes()
                    }),
                );
            } else if enc.ends_with("LE") {
                full.extend_from_slice(&('x' as u16).to_le_bytes());
            } else {
                full.extend_from_slice(&('x' as u16).to_be_bytes());
            }
            let d = decode_file_bytes(&full);
            assert_eq!(d.bom, bom, "应识别 {bom}");
            assert_eq!(d.encoding, enc, "应识别 {enc}");
            assert_eq!(d.text, "x", "BOM 应被剥离，正文为 x");
            assert_eq!(
                encode_text(&d.text, &d.encoding, &d.bom),
                full,
                "{enc} 往返应逐字节还原（含 BOM）"
            );
        }
    }
}
