//! 文件操作工具：read_file / write_file / edit_file / list_dir。
//! 路径解析（[`resolve_path`]）不做限制：相对路径基于 cwd 解析，绝对路径直接使用。
//! **写侧可选的越界拒绝**在 [`super::sandbox`]（设置 `write_sandbox`，缺省 off），读侧不受它约束。

use std::path::{Path, PathBuf};

use common::{ExecuteResponse, ToolDef};
use serde_json::json;

use super::encoding;
use super::sandbox::{self, WriteSandbox};
use super::ToolContext;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "read_file".into(),
            description: "读取文本文件内容。自动检测并转换编码（UTF-8/UTF-16/UTF-32/GBK/Big5/Shift_JIS 等统一转为 UTF-8），并统一换行符为 LF。\n\
             参数：path 必填；start_line / end_line 可选（**1 起、双端包含**）只要文件某几行。\n\
             输出：内容为解码后的文本；encoding 为检测到的原始编码；bom 为 BOM 标记（如有）。\n\
             • 看大文件的**某一段**（函数 / 报错上下文 / 某个 test）请直接用 start_line + end_line——这是内置能力，\
               不要用 run_command 跑 `Get-Content` + 索引循环去切片（切片不中时还要反复重试，且 PowerShell 的引号/`$` 插值会报错）。\n\
             • 不传行范围时只返回前 256KB（上下文保护），尾部会给出「已读到第几行」与续读该用的 start_line 值，\
               而不是让你去 shell 里切。\n\
             • 不知道内容在哪先用 search_code（返回文件:行号），再拿行号过来读这一段。"
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "文件路径：相对工作目录的路径或任意绝对路径"},
                    "start_line": {"type": "integer", "description": "起始行号（1 起，包含）。省略则从第 1 行开始"},
                    "end_line": {"type": "integer", "description": "结束行号（包含）。省略则到文件末尾，且受 256KB 上限约束"}
                },
                "required": ["path"]
            }),
        },
        ToolDef {
            name: "write_file".into(),
            description: format!(
                "写入文本文件（自动创建父目录，覆盖已有内容）。内容上限 {}MB——超限会被拒绝，\
                 需要更大输出时请分段落盘（先 write_file 再 edit_file 追加）或交给 run_command 生成。",
                MAX_WRITE_BYTES / (1024 * 1024)
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "文件路径：相对工作目录的路径或任意绝对路径"},
                    "content": {"type": "string", "description": "要写入的内容"}
                },
                "required": ["path", "content"]
            }),
        },
        ToolDef {
            name: "list_dir".into(),
            description: "列出目录内容。输出：每行一个 JSON 对象，为 {\"name\":文件名,\"type\":\"dir\"|\"file\"|\"link\"|\"?\",\"size\":字节数}——目录 size 为 0，空文件 size 也为 0 但 type=file 可区分；符号链接/目录联接 type=link 并附 target（目标类型，悬空为 \"?\"）与目标 size；\n\
             空目录返回 (空目录)；路径省略时默认列出当前工作目录".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "目录路径：相对工作目录的路径（默认 .）或任意绝对路径"}
                }
            }),
        },
    ]
}

/// `read_file` 单次返回的**正文上限**（字节）。
///
/// 原本无上限：一次 `read_file` 可把数百 MB 的文件整段塞进工具结果 → 落库（DB 暴涨）
/// 并进入后续每轮 LLM 请求（上下文被一条结果挤爆）。项目对其它注入路径都有同类上限
/// （`@引用` 单文件 100KB / 规则单条 64KB / 技能正文 30KB），只读工具本身不该是例外。
///
/// 超限时**不是**把模型推向 shell：旧描述写「需要片段请用 run_command（grep/sed）定向读取」，
/// 后果就是用户看到的「AI 总是用 `Get-Content` + 索引循环去切片」。现在由 `start_line` /
/// `end_line` 自己接住（见 [`encoding::read_text_file_lines`]），截断提示也只指向这两个参数。
///
/// 它同时是**内存上界**：读取走 [`encoding::read_text_file_bounded`]，只读这么多字节，
/// 不再全量读盘（旧实现为看 12 字节魔数先全量读一次，实测 512MB 文件 ~1GB 瞬时分配）。
pub const MAX_READ_BYTES: usize = 256 * 1024;

/// 截断已由 [`encoding::read_text_file_bounded`] 在**字节层面**完成（只读了前 `MAX_READ_BYTES`），
/// 本函数只负责把「原文多大、只给了多少」说清楚。
///
/// `total_bytes` 取自 `metadata`，因此即便只读前缀也能报出真实大小；
/// `truncated` 由调用方给出（而不是拿 `text.len()` 与上限比）——多字节编码下
/// 解码后的字符数本就不等于字节数，用长度对比会把「正好读完的 UTF-16 文件」误判成截断。
///
/// 结尾建议必须是**内置参数**（`start_line` / `search_code`）而不是 `run_command`：
/// 工具描述就是模型的行动手册，写「用 shell 切片段」就会真的长出满屏
/// `Get-Content` + 索引循环（用户报的原始现象）。
fn truncate_read_text(text: String, total_bytes: usize, truncated: bool) -> String {
    if !truncated {
        return text;
    }
    // 已给出的行数：与行范围读取同一口径（末尾换行不额外算一行空行）。
    let newlines = text.matches('\n').count();
    let lines_delivered = if text.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    };
    format!(
        "{text}\n\n……（已截断：仅返回前 {MAX_READ_BYTES} 字节，即前 {lines_delivered} 行；\
         全文共 {total_bytes} 字节。接着读请再调一次本工具并给 start_line={}，\
         可配 end_line 限定结束行；找具体位置用 search_code。）",
        lines_delivered + 1
    )
}

/// 路径解析：相对路径基于 cwd，绝对路径原样使用（不做限制）。
/// Windows 根相对路径（如 \etc\hosts）挂到 cwd 所在盘符。
///
/// **写侧的越界判定不在这里**（见 [`super::sandbox::check_write_target`]）：读侧保持开放，
/// 写侧按设置可选收紧。
pub fn resolve_path(cwd: &Path, p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else if path.has_root() {
        match cwd.components().next() {
            Some(std::path::Component::Prefix(prefix)) => {
                let mut out = PathBuf::from(prefix.as_os_str());
                out.push(path);
                out
            }
            _ => path.to_path_buf(),
        }
    } else {
        cwd.join(path)
    }
}

/// 图片扩展名 → MIME（read_file 识别图片文件的扩展名兜底）。
fn image_mime_by_ext(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

/// 按魔数（文件头）判定图片 MIME——比扩展名更可靠（扩展名可缺失/错误）。
/// 返回 None 表示不是已识别的图片格式。
fn image_mime_by_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 2 && bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    None
}

/// read_file 的图片读取路径：魔数优先、扩展名兜底判定为图片后：
/// - 模型支持图片（vision=true）→ 返回说明文本 + 图片数据（base64，供上层作为图片投喂模型）；
/// - 模型不支持图片（vision=false）→ 返回明确错误，提示当前模型不支持图片输入。
pub fn read_image_file(full: &Path, vision: bool) -> ExecuteResponse {
    let bytes = match std::fs::read(full) {
        Ok(b) => b,
        Err(e) => return ExecuteResponse::err(format!("读取失败: {e}")),
    };
    let mime = image_mime_by_magic(&bytes)
        .or_else(|| image_mime_by_ext(full))
        .unwrap_or("application/octet-stream");
    if !vision {
        return ExecuteResponse::err(format!(
            "当前模型不支持图片输入，无法读取图片文件: {}（{}，{} 字节）。\
             请改用支持图片输入的模型，或提供文本形式的描述。",
            full.display(),
            mime,
            bytes.len()
        ));
    }
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let mut resp = ExecuteResponse::ok(format!(
        "已读取图片文件: {}（{}，{} 字节）。图片已作为多模态输入附在随后的消息中。",
        full.display(),
        mime,
        bytes.len()
    ));
    resp.images = vec![common::ImagePart {
        mime: mime.to_string(),
        data,
    }];
    resp
}

/// 判定「这是图片」所需的文件头字节数。
///
/// 取 12：最长的一个魔数判据是 WebP 的 `RIFF????WEBP`（需要 `bytes[8..12]`），
/// 再多读没有意义。旧实现为做这件事调用 `std::fs::read(&full)` **整份读盘**——
/// 读一张 4 GB 的镜像/视频就瞬时分配 4 GB（实测 512 MB 文件两次全量读合计 ~1 GB），
/// 而它只是想看前 12 个字节。
const MAGIC_PEEK_BYTES: usize = 12;

/// 只读文件头 `MAGIC_PEEK_BYTES` 字节用于魔数判定；文件比这短就返回实际读到的。
/// 打不开（不存在/无权限）时返回 `None`，由调用方走常规文本路径给出可读错误。
fn peek_head(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; MAGIC_PEEK_BYTES];
    let mut filled = 0usize;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    buf.truncate(filled);
    Some(buf)
}

/// 解析行号参数：缺省 → `None`；整数或纯数字字符串 → `Some(n)`；其它 → `Err`。
///
/// 为什么吃字符串：模型实际会写出 `"start_line": "820"`（JSON 里把数字当成字串），
/// 而「静默当成未传」会给出【全文前缀】而不是报错——模型以为它按行读了，
/// 错误会一直传到下游的 `edit_file`。报错比降级便宜。
fn parse_line_no(name: &str, v: Option<&serde_json::Value>) -> Result<Option<i64>, String> {
    let Some(v) = v else {
        return Ok(None);
    };
    if let Some(n) = v.as_i64() {
        return Ok(Some(n));
    }
    if let Some(s) = v.as_str().map(str::trim) {
        if let Ok(n) = s.parse::<i64>() {
            return Ok(Some(n));
        }
    }
    Err(format!(
        "{name} 必须是整数（行号从 1 起、包含边界），实际收到: {v}"
    ))
}

pub async fn read_file(ctx: &ToolContext, args: &serde_json::Value) -> ExecuteResponse {
    let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 path 参数");
    };
    // 行范围：1 起、双端包含。非法值（0 / 负数 / end < start / 非整数）一律**报错**，
    // 不静默当成未传：静默降级会让模型以为「按行读了」而实际拿到全文前缀。
    let start_raw = match parse_line_no("start_line", args.get("start_line")) {
        Ok(v) => v,
        Err(e) => return ExecuteResponse::err(e),
    };
    let end_raw = match parse_line_no("end_line", args.get("end_line")) {
        Ok(v) => v,
        Err(e) => return ExecuteResponse::err(e),
    };
    let start_line = start_raw.unwrap_or(1);
    if start_line < 1 {
        return ExecuteResponse::err(format!(
            "start_line 必须 ≥ 1（行号从 1 起），实际: {start_line}"
        ));
    }
    if let Some(e) = end_raw {
        if e < start_line {
            return ExecuteResponse::err(format!(
                "end_line({e}) 不得小于 start_line({start_line})：要读到末尾就删掉 end_line，\
                 否则把 start_line 改小。"
            ));
        }
    }
    let full = resolve_path(ctx.cwd(), path);
    // 图片文件：走多模态读取路径（魔数优先、扩展名兜底）；vision 由 ToolContext 带外传入
    // （不再从 args 读 `_vision`——那是旧实现把进程级能力伪装成调用参数的遗留，见 ToolContext 文档）。
    //
    // 只看文件头，**不做全量读**：见 `MAGIC_PEEK_BYTES`。扩展名命中时仍需读全量（那是真要把
    // 图片交给模型），但那种情况本来就只有图片，不会把 GB 级文本拖进来。
    if peek_head(&full).is_some_and(|head| image_mime_by_magic(&head).is_some())
        || image_mime_by_ext(&full).is_some()
    {
        if start_line != 1 || end_raw.is_some() {
            return ExecuteResponse::err(format!(
                "图片文件不是文本，不支持按行读取: {}",
                full.display()
            ));
        }
        return read_image_file(&full, ctx.vision);
    }
    // 请求了行范围 → 走行范围读取（内存/扫描都有界，不附 256KB 全文截断说明）。
    if start_line != 1 || end_raw.is_some() {
        return read_line_range(
            &full,
            path,
            start_line as usize,
            end_raw.map(|e| e as usize),
        );
    }
    match encoding::read_text_file_bounded(&full, MAX_READ_BYTES) {
        Ok(r) => {
            // 二进制文件（含 NUL）拒绝按文本读取——与 edit.rs / rules.rs / identity.rs 同一口径，
            // 否则模型拿到的是一堆乱码文本，误以为解码成功（文件实际是二进制）。
            if r.text.contains('\0') {
                return ExecuteResponse::err(format!(
                    "看起来是二进制文件（内容含 NUL 字节），无法按文本读取: {}",
                    full.display()
                ));
            }
            let mut resp = ExecuteResponse::ok(truncate_read_text(
                r.text,
                r.total_bytes as usize,
                r.truncated,
            ));
            resp.encoding = Some(r.encoding);
            if !r.bom.is_empty() {
                resp.bom = Some(r.bom);
            }
            resp
        }
        Err(e) => ExecuteResponse::err(format!("读取失败: {e}")),
    }
}

/// 行范围读取结果的渲染宽度：行号右对齐到此位数（与 `cat -n` / `grep -n` 同形，
/// 模型一看就知道「这是带行号的源码窗口」而不是正文）。
const LINE_NO_WIDTH: usize = 5;

/// 把 `(行号, 正文)` 渲染成 `行号\t正文`，并在开头说明本次范围与全文规模。
///
/// 开头那句必须说清**行号语义**与「全文共多少行」：否则模型会把行号当正文的一部分，
/// 并在下次 `edit_file` 时把 `123\t` 前缀一起塞进 `old_string`。
fn render_lines(
    lines: &[(usize, String)],
    start_line: usize,
    end_line: Option<usize>,
    total_lines: Option<usize>,
    total_bytes: u64,
) -> String {
    let range = match end_line {
        Some(e) => format!("{start_line}-{e}"),
        None => format!("{start_line}-"),
    };
    // 行数口径只有一个来源：已逐行读到末尾才报「全文共 N 行」；否则必须报**字节数**，
    // 并明说「未读到末尾、不知道还有多少行」。把「未读完」写成「全文共 N 行」
    // 会让模型误判文件就到这里，从而漏掉后面的同名函数。
    let mut out = match total_lines {
        Some(t) => format!(
            "[行 {range}，全文共 {t} 行；行号仅供定位，edit_file 的 old_string 不要带上行号与制表符]\n"
        ),
        None => format!(
            "[行 {range}，全文共 {total_bytes} 字节但未读到末尾（因此总行数未知）；\
             行号仅供定位，old_string 不要带上行号与制表符]\n"
        ),
    };
    for (no, text) in lines {
        out.push_str(&format!("{no:>LINE_NO_WIDTH$}\t{text}\n"));
    }
    out
}

/// 按行范围读取并包装成工具响应。
fn read_line_range(
    full: &Path,
    path: &str,
    start_line: usize,
    end_line: Option<usize>,
) -> ExecuteResponse {
    match encoding::read_text_file_lines(full, start_line, end_line, MAX_READ_BYTES) {
        Ok(r) => {
            if r.binary {
                return ExecuteResponse::err(format!(
                    "看起来是二进制文件（内容含 NUL 字节），无法按文本读取: {}",
                    full.display()
                ));
            }
            if r.lines.is_empty() && r.scan_limited {
                // 一行也没拿到，而且是因为**没扫到那里**。必须说清「不是那里没内容」，
                // 否则模型会把空结果当成「该函数不存在」而转去改写法。
                return ExecuteResponse::err(format!(
                    "start_line={start_line} 超出单次扫描上限（{} MiB 顺序扫描）: {}。\
                     先用 search_code 定位行号（它逐文件扫描，不受这个上限约束），再按行读。",
                    encoding::LINE_SCAN_LIMIT_BYTES / (1024 * 1024),
                    full.display()
                ));
            }
            if r.lines.is_empty() {
                // 范围内一行也没有。两种成因必须分开说，否则模型不知道该往前还是往后调。
                return ExecuteResponse::ok(match r.total_lines {
                    Some(t) if start_line > t => format!(
                        "{} 全文共 {t} 行；start_line={start_line} 已超出文件末尾（不是「内容为空」）。",
                        path
                    ),
                    Some(t) => format!(
                        "{} 第 {start_line}-{} 行区间内没有任何内容（全文共 {t} 行）。",
                        path,
                        end_line.unwrap_or(t)
                    ),
                    None => format!("{}：未读到该范围的任何内容。", path),
                });
            }
            let mut body =
                render_lines(&r.lines, start_line, end_line, r.total_lines, r.total_bytes);
            if r.capped {
                // 字节上限先到（而**不是**扫描上限）：范围里还有行，只是本次不给了。
                // 不说清这一点，模型会把「最后一行就是结尾」当成事实。
                body.push_str(&format!(
                    "\n[已达本次字节上限 {}KB，范围内还有未读出的行；继续读请下次传 start_line={}]",
                    MAX_READ_BYTES / 1024,
                    r.lines.last().map(|(n, _)| n + 1).unwrap_or(start_line)
                ));
            }
            if r.scan_limited && !r.reached_end {
                // 已给出部分行但撞上了扫描上限：说清「后面还可能有的原因」，
                // 不能只留「字节上限」那句（那是另一种成因）。
                body.push_str(&format!(
                    "\n[已达单次扫描上限 {} MiB，后续行本次未读到]",
                    encoding::LINE_SCAN_LIMIT_BYTES / (1024 * 1024)
                ));
            }
            let mut resp = ExecuteResponse::ok(body);
            resp.encoding = Some(r.encoding);
            if !r.bom.is_empty() {
                resp.bom = Some(r.bom);
            }
            resp
        }
        Err(e) => ExecuteResponse::err(format!("读取失败: {e}")),
    }
}

/// `write_file` 单次写入的**内容上限**（字节）。
///
/// 为何必须有：写入内容会经工具结果回填并落库（`messages`），再进入后续每轮 LLM 请求。
/// 这是唯一无上限的写入入口——一次写入几十 MB 会同时把 DB 与上下文顶穿（与只读侧的
/// `MAX_READ_BYTES` / 命令输出的 50KB 同属一类防护）。真正需要写入大文件时，
/// 用小段 `write_file` + `edit_file` 续写，或交给 `run_command` 脚本生成。
/// 取 2MB：足够容纳绝大多数源码文件与中等配置，却远低于会危害 DB/上下文的量级。
const MAX_WRITE_BYTES: usize = 2 * 1024 * 1024;

pub async fn write_file(
    cwd: &Path,
    sandbox: WriteSandbox,
    args: &serde_json::Value,
) -> ExecuteResponse {
    let (Some(path), Some(content)) = (
        args.get("path").and_then(|v| v.as_str()),
        args.get("content").and_then(|v| v.as_str()),
    ) else {
        return ExecuteResponse::err("缺少 path 或 content 参数");
    };
    // 上限校验在写盘前：拒绝时磁盘零改动，模型能直接看到原因并改用分段写入。
    if content.len() > MAX_WRITE_BYTES {
        return ExecuteResponse::err(format!(
            "内容过长（{} 字节，上限 {} 字节即 {}MB），已拒绝写入: {}\n\
             请改用分段写入：先 write_file 写入首段，再用 edit_file 追加后续内容；\
             或交给 run_command 用脚本生成大文件。",
            content.len(),
            MAX_WRITE_BYTES,
            MAX_WRITE_BYTES / (1024 * 1024),
            path
        ));
    }
    // 写入目标的判定只在这里过一道（唯一实现在 `super::sandbox`）：off 档下它就是
    // `resolve_path` 的原样结果，行为与历史逐字一致；workspace 档越界即拒，磁盘零改动。
    let full = match sandbox::check_write_target(sandbox, cwd, path) {
        Ok(p) => p,
        Err(e) => return ExecuteResponse::err(e),
    };
    if let Some(parent) = full.parent() {
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            return ExecuteResponse::err(format!("创建目录失败: {e}"));
        }
    }
    match crate::text::write_atomic_async(&full, content.as_bytes()).await {
        Ok(_) => ExecuteResponse::ok(format!(
            "已写入 {}（{} 字节）",
            full.display(),
            content.len()
        )),
        Err(e) => ExecuteResponse::err(format!("写入失败: {e}")),
    }
}

/// 把一个目录项渲染成 `{name,type,size}` 的 JSON 对象（每行一个）。
///
/// 用 `symlink_metadata`（不跟随链接）先识别符号链接/目录联接（junction）：Windows 上两者
/// 的 `file_type().is_symlink()` 均为 true。若不识别，链接会被 `metadata`（跟随）解析成目标类型，
/// 目录联接被报成 `file`、悬空链接被报成 `file` 0 字节——与实际不符。链接统一标 `type:"link"`，
/// 并在能解析目标时额外给出 `target`（目标类型）与 `size`；悬空链接 `target:"?"`。
async fn entry_line(entry: &tokio::fs::DirEntry) -> serde_json::Value {
    let name = entry.file_name().to_string_lossy().to_string();
    // `symlink_metadata` 不跟随链接；`follow_metadata` 跟随（用于解析链接目标）。
    let path = entry.path();
    let is_link = match std::fs::symlink_metadata(&path) {
        Ok(m) => m.file_type().is_symlink(),
        Err(_) => false,
    };
    if is_link {
        let (target, size) = match std::fs::metadata(&path) {
            Ok(m) if m.is_dir() => ("dir", 0),
            Ok(m) => ("file", m.len()),
            Err(_) => ("?", 0), // 悬空链接：目标不存在
        };
        return json!({ "name": name, "type": "link", "target": target, "size": size });
    }
    let (kind, size) = match entry.metadata().await {
        Ok(m) if m.is_dir() => ("dir".to_string(), 0),
        Ok(m) => ("file".to_string(), m.len()),
        Err(_) => ("?".to_string(), 0),
    };
    json!({ "name": name, "type": kind, "size": size })
}

pub async fn list_dir(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let full = resolve_path(cwd, rel);
    let mut rd = match tokio::fs::read_dir(&full).await {
        Ok(rd) => rd,
        Err(e) => return ExecuteResponse::err(format!("列目录失败: {e}")),
    };
    let mut lines = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        lines.push(entry_line(&entry).await);
    }
    lines.sort_by(|a, b| {
        let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        an.cmp(bn)
    });
    let text = lines
        .iter()
        .map(|o| serde_json::to_string(o).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    ExecuteResponse::ok(if text.is_empty() {
        "(空目录)".into()
    } else {
        text
    })
}

#[cfg(test)]
mod tests;
