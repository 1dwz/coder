//! fs-tool：文件操作插件（读文件 / 写文件 / 列目录）。
//! 所有路径操作以请求中的 cwd 为根做词法规范化隔离。

use std::path::{Component, Path, PathBuf};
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
                        "path": {"type": "string", "description": "相对工作目录的文件路径"}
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
                        "path": {"type": "string", "description": "相对工作目录的文件路径"},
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
                        "path": {"type": "string", "description": "相对工作目录的目录路径，默认 ."}
                    }
                }),
            },
        ],
    }
}

/// 词法规范化并校验目标路径必须位于 cwd 之内（防 ../ 越界）。
/// 使用词法解析而非 canonicalize，以支持尚不存在的写入目标。
fn resolve_safe(cwd: &Path, rel: &str) -> Result<PathBuf, String> {
    let base = cwd
        .canonicalize()
        .map_err(|e| format!("工作目录无效: {e}"))?;
    let rel_path = Path::new(rel);
    // 绝对路径 / 盘符前缀 / 根路径一律拒绝，只允许相对 cwd 的路径
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err("路径越界：不能离开工作目录".into());
                }
            }
            Component::Normal(name) => parts.push(name.to_owned()),
            Component::Prefix(_) | Component::RootDir => {
                return Err("路径越界：禁止使用绝对路径".into())
            }
        }
    }
    let mut normalized = base.clone();
    for p in parts {
        normalized.push(p);
    }
    if normalized.starts_with(&base) {
        Ok(normalized)
    } else {
        Err("路径越界：不能离开工作目录".into())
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
            let full = match resolve_safe(&cwd, path) {
                Ok(p) => p,
                Err(e) => return ExecuteResponse::err(e),
            };
            match tokio::fs::read_to_string(&full).await {
                Ok(content) => ExecuteResponse::ok(content),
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
            let full = match resolve_safe(&cwd, path) {
                Ok(p) => p,
                Err(e) => return ExecuteResponse::err(e),
            };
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
            let full = match resolve_safe(&cwd, rel) {
                Ok(p) => p,
                Err(e) => return ExecuteResponse::err(e),
            };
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
    fn resolve_safe_rejects_escape() {
        let base = std::env::temp_dir().join("fs-tool-test-base");
        std::fs::create_dir_all(&base).unwrap();
        assert!(resolve_safe(&base, "a/b.txt").is_ok());
        assert!(resolve_safe(&base, "a/../b.txt").is_ok());
        assert!(resolve_safe(&base, "../../etc/passwd").is_err());
        assert!(resolve_safe(&base, "..\\..\\secret").is_err());
        assert!(resolve_safe(&base, "C:\\Windows\\system32").is_err());
    }
}
