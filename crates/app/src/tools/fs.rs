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

/// `read_file` 单次返回的**正文上限**（字节，UTF-8 边界安全截断）。
///
/// 原本无上限：一次 `read_file` 可把数百 MB 的文件整段塞进工具结果 → 落库（DB 暴涨）
/// 并进入后续每轮 LLM 请求（上下文被一条结果挤爆）。项目对其它注入路径都有同类上限
/// （`@引用` 单文件 100KB / 规则单条 64KB / 技能正文 30KB），只读工具本身不该是例外。
/// 超限时截断并明确告知——需要更多内容时用 `run_command`（grep/sed 定向取片段）
/// 或 `edit_file` 做定点修改，而不是整文件读取。
const MAX_READ_BYTES: usize = 256 * 1024;

/// 按 UTF-8 字符边界截断，并给出「已截断」说明（含原始大小与后续取用建议）。
fn truncate_read_text(text: String, full_len: usize) -> String {
    if full_len <= MAX_READ_BYTES {
        return text;
    }
    let mut end = MAX_READ_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n\n…（文件过大，已截断：仅返回前 {MAX_READ_BYTES} 字节，共 {full_len} 字节。\
         需要其它片段请用 run_command（如 grep/sed）定向读取，或用 edit_file 定点修改。）",
        &text[..end]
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

pub async fn read_file(ctx: &ToolContext, args: &serde_json::Value) -> ExecuteResponse {
    let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 path 参数");
    };
    let full = resolve_path(ctx.cwd(), path);
    // 图片文件：走多模态读取路径（魔数优先、扩展名兜底）；vision 由 ToolContext 带外传入
    // （不再从 args 读 `_vision`——那是旧实现把进程级能力伪装成调用参数的遗留，见 ToolContext 文档）。
    if let Ok(peek) = std::fs::read(&full) {
        if image_mime_by_magic(&peek).is_some() || image_mime_by_ext(&full).is_some() {
            return read_image_file(&full, ctx.vision);
        }
    }
    match encoding::read_text_file(&full) {
        Ok((text, enc, bom)) => {
            // 二进制文件（含 NUL）拒绝按文本读取——与 edit.rs / rules.rs / identity.rs 同一口径，
            // 否则模型拿到的是一堆乱码文本，误以为解码成功（文件实际是二进制）。
            if text.contains('\0') {
                return ExecuteResponse::err(format!(
                    "看起来是二进制文件（内容含 NUL 字节），无法按文本读取: {}",
                    full.display()
                ));
            }
            let full_len = text.len();
            let mut resp = ExecuteResponse::ok(truncate_read_text(text, full_len));
            resp.encoding = Some(enc);
            if !bom.is_empty() {
                resp.bom = Some(bom);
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
mod tests {
    use super::*;

    #[test]
    fn resolve_path_rules() {
        let base = Path::new("D:/tmp/base");
        // 相对路径 → 基于 cwd
        assert_eq!(
            resolve_path(base, "a/b.txt"),
            PathBuf::from("D:/tmp/base").join("a/b.txt")
        );
        assert_eq!(
            resolve_path(base, "../out.txt"),
            PathBuf::from("D:/tmp/base").join("../out.txt")
        );
        // 绝对路径 → 原样（不再限制）
        assert_eq!(
            resolve_path(base, "C:/Windows/system32"),
            PathBuf::from("C:/Windows/system32")
        );
        // 根相对路径 → 挂到 cwd 所在盘符
        assert_eq!(
            resolve_path(base, "/etc/hosts"),
            PathBuf::from("D:/etc/hosts")
        );
    }

    /// 回归：目录联接（junction）/符号链接必须标为 `type:"link"` 并给出目标类型，
    /// 不得被 `metadata`（跟随）解析成 file/dir 而误报（Windows 上 junction 曾被报成 file 0 字节）。
    #[cfg(windows)]
    #[tokio::test]
    async fn list_dir_识别链接与联接() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::fs::write(dir.join("real/t.txt"), "abc").unwrap();
        // 建链接需要权限（开发者模式/管理员）；失败则跳过本测试，避免环境相关假失败。
        let j = dir.join("jdir");
        if std::os::windows::fs::symlink_dir(dir.join("real"), &j).is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let f = dir.join("flink.txt");
        std::os::windows::fs::symlink_file(dir.join("real/t.txt"), &f).unwrap();
        let broken = dir.join("broken.txt");
        std::os::windows::fs::symlink_file(dir.join("nope.txt"), &broken).unwrap();

        let r = list_dir(&dir, &json!({})).await;
        assert!(r.ok);
        let text = r.output.unwrap();
        let find = |n: &str| -> serde_json::Value {
            serde_json::from_str(
                text.lines()
                    .find(|l| l.contains(&format!("\"{n}\"")))
                    .unwrap(),
            )
            .unwrap()
        };
        assert_eq!(find("jdir")["type"], json!("link"), "目录联接应标为 link");
        assert_eq!(find("jdir")["target"], json!("dir"), "联接目标应为目录");
        assert_eq!(find("flink.txt")["type"], json!("link"));
        assert_eq!(find("flink.txt")["target"], json!("file"));
        assert_eq!(find("flink.txt")["size"], json!(3), "应给出目标文件大小");
        assert_eq!(find("broken.txt")["type"], json!("link"));
        assert_eq!(find("broken.txt")["target"], json!("?"), "悬空链接目标为 ?");
        // 普通目录/文件不受影响
        assert_eq!(find("real")["type"], json!("dir"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_and_read_roundtrip() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let w = write_file(&dir, &json!({"path": "sub/a.txt", "content": "hello"})).await;
        assert!(w.ok);
        let ctx = ToolContext::new(&dir, false);
        let r = read_file(&ctx, &json!({"path": "sub/a.txt"})).await;
        assert!(r.ok);
        assert_eq!(r.output.as_deref(), Some("hello"));
        let l = list_dir(&dir, &json!({})).await;
        assert!(l.ok);
        let text = l.output.unwrap();
        // list_dir 输出为每行一个 JSON 对象（name/type/size），不再是 tab 分隔文本
        let line: serde_json::Value =
            serde_json::from_str(text.lines().find(|l| l.contains("sub")).unwrap()).unwrap();
        assert_eq!(line["name"], json!("sub"));
        assert_eq!(line["type"], json!("dir"));
        assert_eq!(line["size"], json!(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1 回归：长中文内容写入→读出必须字节一致，不得出现 U+FFFD（根因在 SSE 解码层，
    /// 这里守护文件写入/读取自身路径不引入替换字符）。
    #[tokio::test]
    async fn long_chinese_roundtrip_no_replacement_char() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-cjk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 模拟评估报告中的长中文文档（含中英文/表格/代码块/emoji）
        let mut lines = Vec::new();
        for i in 0..40 {
            lines.push(format!("第 {i} 行：这次写入包含大量中文内容与英文 mixed text、表格 | 列A | 列B |、```code``` 与 emoji 🎉🎊，用于验证长中文写入无乱码损坏。"));
        }
        let content = lines.join("\n");
        assert!(!content.contains('\u{FFFD}'), "测试数据本身不应含替换字符");
        let w = write_file(&dir, &json!({"path": "cjk.md", "content": content})).await;
        assert!(w.ok, "写入失败: {:?}", w.error);
        let ctx = ToolContext::new(&dir, false);
        let r = read_file(&ctx, &json!({"path": "cjk.md"})).await;
        assert!(r.ok);
        let text = r.output.unwrap();
        assert_eq!(
            text.chars().filter(|&c| c == '\u{FFFD}').count(),
            0,
            "回读出现 U+FFFD: {text:?}"
        );
        assert_eq!(text, content, "写入/读出字节不一致");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 最小合法 PNG 字节（1x1 透明/白像素），用于图片识别回归。
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG 魔数
        0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, // IHDR 长度 + 类型
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, // 宽 1 高 1
        0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, // 位深/色型/CRC
        0x89, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
        0x4E, // IEND 等占位（仅需魔数命中）
        0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    /// 回归：图片魔数识别（魔数优先），以及扩展名兜底判定。
    #[test]
    fn image_mime_detection() {
        assert_eq!(image_mime_by_magic(PNG_1X1), Some("image/png"));
        assert_eq!(
            image_mime_by_magic(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(image_mime_by_magic(b"GIF89a...."), Some("image/gif"));
        assert_eq!(image_mime_by_magic(b"RIFF\0\0\0\0WEBP"), Some("image/webp"));
        assert_eq!(image_mime_by_magic(b"BM\0\0"), Some("image/bmp"));
        assert_eq!(image_mime_by_magic(b"hello world"), None);
        // 扩展名兜底（大小写无关）
        assert_eq!(image_mime_by_ext(Path::new("a/b.PNG")), Some("image/png"));
        assert_eq!(image_mime_by_ext(Path::new("x.jpeg")), Some("image/jpeg"));
        assert_eq!(image_mime_by_ext(Path::new("x.txt")), None);
    }

    /// 回归护栏：vision=false 时读取图片必须报错且明确「当前模型不支持图片输入」，
    /// 不得按文本返回乱码（此前会走文本解码 → 乱码）。
    #[tokio::test]
    async fn read_image_no_vision_rejected() {
        let dir =
            std::env::temp_dir().join(format!("coder-tools-fs-img-nv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pic.png"), PNG_1X1).unwrap();
        let ctx = ToolContext::new(&dir, false);
        let r = read_file(&ctx, &json!({"path": "pic.png"})).await;
        assert!(!r.ok, "vision=false 读图必须报错: {:?}", r);
        assert!(
            r.error.as_deref().unwrap_or("").contains("不支持图片"),
            "错误信息应提示当前模型不支持图片输入: {:?}",
            r.error
        );
        assert!(r.images.is_empty(), "报错时不应携带图片数据");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：vision=true 时读取图片返回 ok + base64 图片数据（mime 正确）。
    #[tokio::test]
    async fn read_image_with_vision_returns_data() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-img-v-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pic.png"), PNG_1X1).unwrap();
        let ctx = ToolContext::new(&dir, true);
        let r = read_file(&ctx, &json!({"path": "pic.png"})).await;
        assert!(r.ok, "vision=true 读图应成功: {:?}", r.error);
        assert_eq!(r.images.len(), 1, "应携带 1 个图片 part");
        assert_eq!(r.images[0].mime, "image/png");
        // base64 解码后应与原始字节一致
        use base64::Engine as _;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&r.images[0].data)
            .unwrap();
        assert_eq!(decoded, PNG_1X1, "base64 解码应还原原始图片字节");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：超大文件读取必须截断并明确说明——无上限时一次 read_file 会把整个
    /// 大文件塞进工具结果（落库 + 进入每轮 LLM 请求），挤爆 DB 与上下文。
    /// 同时守护：截断发生在 **UTF-8 字符边界**（不得切出 U+FFFD）。
    #[tokio::test]
    async fn read_large_file_truncated() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-big-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 中文每字 3 字节；构造远超上限的内容，且总字节数大概率不是 3 的整数倍
        let content = "测".repeat(MAX_READ_BYTES / 3 + 5000);
        std::fs::write(dir.join("big.md"), &content).unwrap();
        let total = std::fs::metadata(dir.join("big.md")).unwrap().len() as usize;
        assert!(total > MAX_READ_BYTES);

        let ctx = ToolContext::new(&dir, false);
        let r = read_file(&ctx, &json!({"path": "big.md"})).await;
        assert!(r.ok, "大文件应返回 ok（带截断说明）: {:?}", r.error);
        let text = r.output.unwrap();
        assert!(
            text.contains("已截断") && text.contains(&total.to_string()),
            "应说明已截断并给出原始大小: {}",
            &text[text.len().saturating_sub(200)..]
        );
        assert!(
            !text.contains('\u{FFFD}'),
            "截断不得切出替换字符（必须在 UTF-8 边界处）"
        );
        // 正文部分不超过上限（说明文字另计）
        let body = text.split("\n\n…（文件过大").next().unwrap();
        assert!(body.len() <= MAX_READ_BYTES, "正文不应超过上限");
        assert!(content.starts_with(body), "截断应是原文前缀");

        // 未超限的文件必须完整返回（确认非误伤）
        std::fs::write(dir.join("small.md"), "小文件").unwrap();
        let r2 = read_file(&ctx, &json!({"path": "small.md"})).await;
        assert_eq!(r2.output.as_deref(), Some("小文件"));
        assert!(!r2.output.unwrap().contains("已截断"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：二进制文件（含 NUL 字节）不得按文本返回乱码——与 edit.rs / rules.rs /
    /// identity.rs 同一口径（二进制识别），否则模型会把乱码当解码结果。
    #[tokio::test]
    async fn read_binary_file_rejected() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-bin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bin.dat"), [0u8, 1, 2, 3, 0, 0xEF, 0xBB, 0xBF]).unwrap();
        let ctx = ToolContext::new(&dir, false);
        let r = read_file(&ctx, &json!({"path": "bin.dat"})).await;
        assert!(!r.ok, "二进制文件必须报错，不得返回 ok: {:?}", r);
        assert!(
            r.error.as_deref().unwrap_or("").contains("二进制"),
            "错误信息应说明是二进制文件: {:?}",
            r.error
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归护栏：`write_file` 内容超上限必须**拒绝且不落盘**——
    /// 这是唯一无上限的写入入口，内容会经工具结果落库并进入后续每轮请求。
    /// 旧实现无上限：一次写入几十 MB 会同时顶穿 DB 与上下文。
    #[tokio::test]
    async fn write_file_超上限被拒绝且不落盘() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-wcap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 超限：构造 MAX_WRITE_BYTES + 1 的内容
        let huge = "x".repeat(MAX_WRITE_BYTES + 1);
        let r = write_file(&dir, &json!({"path": "huge.txt", "content": huge})).await;
        assert!(!r.ok, "超上限写入必须失败");
        let e = r.error.unwrap();
        assert!(e.contains("内容过长"), "应说明原因: {e}");
        assert!(e.contains("分段"), "应给出分段写入的替代方案: {e}");
        assert!(
            !dir.join("huge.txt").exists(),
            "被拒绝时不得在磁盘上留下任何文件"
        );

        // 恰好等于上限：应允许（边界不误伤）
        let edge = "y".repeat(MAX_WRITE_BYTES);
        let ok = write_file(&dir, &json!({"path": "edge.txt", "content": edge})).await;
        assert!(ok.ok, "恰好等于上限应允许写入: {:?}", ok.error);
        assert_eq!(
            std::fs::metadata(dir.join("edge.txt")).unwrap().len() as usize,
            MAX_WRITE_BYTES
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `resolve_path` 的兜底分支：`has_root()` 为真但 cwd 首分量不是盘符前缀时，
    /// 应原样返回该路径而不是拼接到 cwd（否则 Unix 风格根路径会被错误拼成 `<cwd>/<path>`）。
    #[test]
    fn resolve_path_无盘符前缀时原样返回() {
        // 相对形式的 cwd（不含 Windows 盘符前缀）→ 走 `_ =>` 兜底
        let base = Path::new("relative/base");
        let got = resolve_path(base, "/etc/hosts");
        assert_eq!(
            got,
            PathBuf::from("/etc/hosts"),
            "cwd 无盘符前缀时，根相路径应原样返回"
        );
        // 对比：有盘符的 cwd 会挂到该盘符（已有 resolve_path_rules 覆盖）
        assert_eq!(
            resolve_path(Path::new("D:/tmp/base"), "/etc/hosts"),
            PathBuf::from("D:/etc/hosts")
        );
    }

    /// `write_file` 缺少 path/content 参数时必须报错，不得 panic。
    #[tokio::test]
    async fn write_file_缺参数报错() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-wmiss-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!write_file(&dir, &json!({"path": "a.txt"})).await.ok);
        assert!(!write_file(&dir, &json!({"content": "x"})).await.ok);
        assert!(!write_file(&dir, &json!({})).await.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `list_dir` 对不存在的目录必须给出可读错误，不得 panic。
    #[tokio::test]
    async fn list_dir_不存在目录给出错误() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-ls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let r = list_dir(&dir, &json!({"path": "no-such-subdir"})).await;
        assert!(!r.ok, "不存在的目录应报错");
        assert!(r.error.as_deref().unwrap_or("").contains("列目录失败"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `read_file` 缺少 path 参数、以及读取不存在的文件，都必须返回可读错误。
    #[tokio::test]
    async fn read_file_缺参数与不存在() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-rmiss-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ToolContext::new(&dir, false);

        let noarg = read_file(&ctx, &json!({})).await;
        assert!(!noarg.ok);
        assert!(noarg.error.as_deref().unwrap_or("").contains("缺少 path"));

        let missing = read_file(&ctx, &json!({"path": "nope.txt"})).await;
        assert!(!missing.ok);
        assert!(missing.error.as_deref().unwrap_or("").contains("读取失败"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `list_dir` 输出按名称升序排列（顺序稳定，便于模型定位与 diff）。
    #[tokio::test]
    async fn list_dir_按名称排序() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["zeta.txt", "alpha.txt", "mid.txt"] {
            std::fs::write(dir.join(n), "x").unwrap();
        }
        let r = list_dir(&dir, &json!({})).await;
        assert!(r.ok);
        let names: Vec<String> = r
            .output
            .unwrap()
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["name"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            names,
            vec!["alpha.txt", "mid.txt", "zeta.txt"],
            "应按名称升序"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
