//! 文件操作工具：read_file / write_file / edit_file / list_dir。
//! 不做路径沙箱限制：相对路径基于 cwd 解析，绝对路径直接使用。

use std::path::{Path, PathBuf};

use common::{ExecuteResponse, ToolDef};
use serde_json::json;

use super::encoding;
use super::ToolContext;

pub fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "read_file".into(),
            description: "读取文本文件内容。自动检测并转换编码（UTF-8/UTF-16/UTF-32/GBK/Big5/Shift_JIS 等统一转为 UTF-8），并统一换行符为 LF。输出：内容为解码后的文本；encoding 为检测到的原始编码；bom 为 BOM 标记（如有）。超大文件只返回前 256KB 并附截断说明，需要其它片段请用 run_command 定向读取。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "文件路径：相对工作目录的路径或任意绝对路径"}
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
/// 超限时截断并明确告知——需要更多内容时用 `run_command`（grep/sed 定向取片段）
/// 或 `edit_file` 做定点修改，而不是整文件读取。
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
fn truncate_read_text(text: String, total_bytes: usize, truncated: bool) -> String {
    if !truncated {
        return text;
    }
    format!(
        "{text}\n\n…（文件过大，已截断：仅返回前 {MAX_READ_BYTES} 字节，共 {total_bytes} 字节。\
         需要其它片段请用 run_command（如 grep/sed）定向读取，或用 edit_file 定点修改。）"
    )
}

/// 路径解析：相对路径基于 cwd，绝对路径原样使用（无沙箱限制）。
/// Windows 根相对路径（如 \etc\hosts）挂到 cwd 所在盘符。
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

pub async fn read_file(ctx: &ToolContext, args: &serde_json::Value) -> ExecuteResponse {
    let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 path 参数");
    };
    let full = resolve_path(ctx.cwd(), path);
    // 图片文件：走多模态读取路径（魔数优先、扩展名兜底）；vision 由 ToolContext 带外传入
    // （不再从 args 读 `_vision`——那是旧实现把进程级能力伪装成调用参数的遗留，见 ToolContext 文档）。
    //
    // 只看文件头，**不做全量读**：见 `MAGIC_PEEK_BYTES`。扩展名命中时仍需读全量（那是真要把
    // 图片交给模型），但那种情况本来就只有图片，不会把 GB 级文本拖进来。
    if peek_head(&full).is_some_and(|head| image_mime_by_magic(&head).is_some())
        || image_mime_by_ext(&full).is_some()
    {
        return read_image_file(&full, ctx.vision);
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

/// `write_file` 单次写入的**内容上限**（字节）。
///
/// 为何必须有：写入内容会经工具结果回填并落库（`messages`），再进入后续每轮 LLM 请求。
/// 这是唯一无上限的写入入口——一次写入几十 MB 会同时把 DB 与上下文顶穿（与只读侧的
/// `MAX_READ_BYTES` / 命令输出的 50KB 同属一类防护）。真正需要写入大文件时，
/// 用小段 `write_file` + `edit_file` 续写，或交给 `run_command` 脚本生成。
/// 取 2MB：足够容纳绝大多数源码文件与中等配置，却远低于会危害 DB/上下文的量级。
const MAX_WRITE_BYTES: usize = 2 * 1024 * 1024;

pub async fn write_file(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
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
    let full = resolve_path(cwd, path);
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
