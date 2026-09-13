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
            description: "读取文本文件内容。自动检测并转换编码（UTF-8/UTF-16/UTF-32/GBK/Big5/Shift_JIS 等统一转为 UTF-8），并统一换行符为 LF。输出：内容为解码后的文本；encoding 为检测到的原始编码；bom 为 BOM 标记（如有）。".into(),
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
            description: "写入文本文件（自动创建父目录，覆盖已有内容）".into(),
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
            description: "列出目录内容。输出：每行一个 JSON 对象，为 {\"name\":文件名,\"type\":\"dir\"|\"file\",\"size\":字节数}——目录 size 为 0，空文件 size 也为 0 但 type=file 可区分；\n\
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
            let mut resp = ExecuteResponse::ok(text);
            resp.encoding = Some(enc);
            if !bom.is_empty() {
                resp.bom = Some(bom);
            }
            resp
        }
        Err(e) => ExecuteResponse::err(format!("读取失败: {e}")),
    }
}

pub async fn write_file(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
    let (Some(path), Some(content)) = (
        args.get("path").and_then(|v| v.as_str()),
        args.get("content").and_then(|v| v.as_str()),
    ) else {
        return ExecuteResponse::err("缺少 path 或 content 参数");
    };
    let full = resolve_path(cwd, path);
    if let Some(parent) = full.parent() {
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            return ExecuteResponse::err(format!("创建目录失败: {e}"));
        }
    }
    match tokio::fs::write(&full, content).await {
        Ok(_) => ExecuteResponse::ok(format!(
            "已写入 {}（{} 字节）",
            full.display(),
            content.len()
        )),
        Err(e) => ExecuteResponse::err(format!("写入失败: {e}")),
    }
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
        let meta = entry.metadata().await;
        let (kind, size) = match meta {
            Ok(m) if m.is_dir() => ("dir".to_string(), 0),
            Ok(m) => ("file".to_string(), m.len()),
            Err(_) => ("?".to_string(), 0),
        };
        // 每行一个 JSON 对象：name/type/size 结构化输出，特殊字符（tab/换行）不再破坏列对齐
        lines.push(serde_json::json!({
            "name": entry.file_name().to_string_lossy(),
            "type": kind,
            "size": size,
        }));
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
}
