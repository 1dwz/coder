//! fs-tool：文件操作插件（读文件 / 写文件 / 列目录）。
//! 不做路径沙箱限制：相对路径基于 cwd 解析，绝对路径直接使用。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{ExecuteResponse, ToolDef, ToolManifest};
use plugin_kit::ExecuteFn;
use serde_json::json;

fn manifest() -> ToolManifest {
    ToolManifest {
        name: "fs-tool".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        tools: vec![
            ToolDef {
                name: "read_file".into(),
                description: "读取文本文件内容".into(),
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
                description: "列出目录内容（名称/类型/大小）".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "目录路径：相对工作目录的路径（默认 .）或任意绝对路径"}
                    }
                }),
            },
        ],
    }
}

/// 路径解析：相对路径基于 cwd，绝对路径原样使用（无沙箱限制）。
/// Windows 根相对路径（如 \etc\hosts）挂到 cwd 所在盘符。
fn resolve_path(cwd: &Path, p: &str) -> PathBuf {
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

async fn handle_execute(tool: String, args: serde_json::Value) -> ExecuteResponse {
    let cwd = match args.get("cwd").and_then(|v| v.as_str()) {
        Some(c) => PathBuf::from(c),
        None => return ExecuteResponse::err("缺少 cwd 参数"),
    };
    match tool.as_str() {
        "read_file" => {
            let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
                return ExecuteResponse::err("缺少 path 参数");
            };
            let full = resolve_path(&cwd, path);
            match tokio::fs::read_to_string(&full).await {
                Ok(content) => {
                    // 二进制/非 UTF-8 兜底提示
                    ExecuteResponse::ok(content)
                }
                Err(e) => ExecuteResponse::err(format!("读取失败: {e}")),
            }
        }
        "write_file" => {
            let (Some(path), Some(content)) = (
                args.get("path").and_then(|v| v.as_str()),
                args.get("content").and_then(|v| v.as_str()),
            ) else {
                return ExecuteResponse::err("缺少 path 或 content 参数");
            };
            let full = resolve_path(&cwd, path);
            if let Some(parent) = full.parent() {
                if let Err(e) = tokio::fs::create_dir_all(parent).await {
                    return ExecuteResponse::err(format!("创建目录失败: {e}"));
                }
            }
            match tokio::fs::write(&full, content).await {
                Ok(_) => ExecuteResponse::ok(format!("已写入 {}（{} 字节）", full.display(), content.len())),
                Err(e) => ExecuteResponse::err(format!("写入失败: {e}")),
            }
        }
        "list_dir" => {
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            let full = resolve_path(&cwd, rel);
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
                lines.push(format!("{}\t{kind}\t{size}", entry.file_name().to_string_lossy()));
            }
            lines.sort();
            ExecuteResponse::ok(if lines.is_empty() {
                "(空目录)".into()
            } else {
                lines.join("\n")
            })
        }
        other => ExecuteResponse::err(format!("未知工具: {other}")),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    let exec: ExecuteFn = Arc::new(|tool, args| Box::pin(handle_execute(tool, args)));
    plugin_kit::run(manifest(), exec).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_path_rules() {
        let base = Path::new("D:/tmp/base");
        // 相对路径 → 基于 cwd
        assert_eq!(resolve_path(base, "a/b.txt"), PathBuf::from("D:/tmp/base").join("a/b.txt"));
        assert_eq!(resolve_path(base, "../out.txt"), PathBuf::from("D:/tmp/base").join("../out.txt"));
        // 绝对路径 → 原样（不再限制）
        assert_eq!(resolve_path(base, "C:/Windows/system32"), PathBuf::from("C:/Windows/system32"));
        // 根相对路径 → 挂到 cwd 所在盘符
        assert_eq!(resolve_path(base, "/etc/hosts"), PathBuf::from("D:/etc/hosts"));
    }
}
