//! 文件操作工具：read_file / write_file / edit_file / list_dir。
//! 不做路径沙箱限制：相对路径基于 cwd 解析，绝对路径直接使用。

use std::path::{Path, PathBuf};

use common::{ExecuteResponse, ToolDef};
use serde_json::json;

use super::encoding;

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
        ToolDef {
            name: "edit_file".into(),
            description: "字符串精确替换方式修改文件内容（old_string → new_string），适合对已读文件做定点修改。\n\
             • old_string 必须与文件现有内容逐字节一致（含缩进/引号/换行），先 read_file 查看原文再复制粘贴；\n\
             • 默认仅替换第 1 处匹配；当 old_string 在文件中出现多次时，将拒绝执行并提示歧义（此时请在 old_string 中补足上下文使其唯一，或设 replace_all=true 全部替换）；\n\
             • new_string 可为空字符串表示删除匹配段；\n\
             • 匹配不到的 old_string 会报错（不写入任何内容）；\n\
             • 修改前请先 read_file 确认目标内容，避免凭空猜测。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "文件路径：相对工作目录的路径或任意绝对路径"},
                    "old_string": {"type": "string", "description": "要查找并替换的原文（必须与文件内容逐字节一致）"},
                    "new_string": {"type": "string", "description": "替换后的新文本（可为空字符串表示删除匹配段）"},
                    "replace_all": {"type": "boolean", "description": "是否替换全部匹配。默认 false：仅替换第一处；old_string 出现多次且 replace_all=false 时拒绝执行以避歧义。true 时替换所有出现。"}
                },
                "required": ["path", "old_string", "new_string"]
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

pub async fn read_file(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
    let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 path 参数");
    };
    let full = resolve_path(cwd, path);
    match encoding::read_text_file(&full) {
        Ok((text, enc, bom)) => {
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
        Ok(_) => ExecuteResponse::ok(format!("已写入 {}（{} 字节）", full.display(), content.len())),
        Err(e) => ExecuteResponse::err(format!("写入失败: {e}")),
    }
}

pub async fn edit_file(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
    let (Some(path), Some(old_string), Some(new_string)) = (
        args.get("path").and_then(|v| v.as_str()),
        args.get("old_string").and_then(|v| v.as_str()),
        args.get("new_string").and_then(|v| v.as_str()),
    ) else {
        return ExecuteResponse::err("缺少 path / old_string / new_string 参数");
    };
    let replace_all = args.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);
    if old_string.is_empty() {
        return ExecuteResponse::err("old_string 不能为空字符串（请提供要查找的原文）");
    }

    let full = resolve_path(cwd, path);
    let content = match tokio::fs::read_to_string(&full).await {
        Ok(c) => c,
        Err(e) => return ExecuteResponse::err(format!("读取文件失败: {e}")),
    };

    let occurrences = content.matches(old_string).count();
    if occurrences == 0 {
        return ExecuteResponse::err(format!(
            "未找到匹配的 old_string（共出现 0 次）。请先 read_file 查看文件实际内容，复制粘贴原文后重试。"
        ));
    }
    if occurrences > 1 && !replace_all {
        return ExecuteResponse::err(format!(
            "old_string 在文件中出现 {occurrences} 次，存在歧义：默认只替换第 1 处可能导致改错位置。\
             请在 old_string 中补足前后文使其唯一，或设 replace_all=true 替换全部 {occurrences} 处。"
        ));
    }

    let (new_content, replaced) = if replace_all {
        (content.replace(old_string, new_string), occurrences)
    } else {
        match content.find(old_string) {
            Some(pos) => {
                let mut nc = content.clone();
                nc.replace_range(pos..pos + old_string.len(), new_string);
                (nc, 1)
            }
            None => unreachable!("occurrences > 0 但 find 失败"),
        }
    };

    if let Err(e) = tokio::fs::write(&full, &new_content).await {
        return ExecuteResponse::err(format!("写入文件失败: {e}"));
    }
    ExecuteResponse::ok(format!(
        "已替换 {replaced} 处：{}（原 {} 字节 → 新 {} 字节）",
        full.display(),
        content.len(),
        new_content.len()
    ))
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
    ExecuteResponse::ok(if text.is_empty() { "(空目录)".into() } else { text })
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

    #[tokio::test]
    async fn write_and_read_roundtrip() {
        let dir = std::env::temp_dir().join(format!("coder-tools-fs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let w = write_file(&dir, &json!({"path": "sub/a.txt", "content": "hello"})).await;
        assert!(w.ok);
        let r = read_file(&dir, &json!({"path": "sub/a.txt"})).await;
        assert!(r.ok);
        assert_eq!(r.output.as_deref(), Some("hello"));
        let l = list_dir(&dir, &json!({})).await;
        assert!(l.ok);
        let text = l.output.unwrap();
        // list_dir 输出为每行一个 JSON 对象（name/type/size），不再是 tab 分隔文本
        let line: serde_json::Value = serde_json::from_str(text.lines().find(|l| l.contains("sub")).unwrap()).unwrap();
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
        let r = read_file(&dir, &json!({"path": "cjk.md"})).await;
        assert!(r.ok);
        let text = r.output.unwrap();
        assert_eq!(text.chars().filter(|&c| c == '\u{FFFD}').count(), 0, "回读出现 U+FFFD: {text:?}");
        assert_eq!(text, content, "写入/读出字节不一致");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------------------------------------------------------------------
    // edit_file：字符串精确替换（唯一匹配 / 多匹配歧义 / replace_all / 未找到 / 删除）
    // ---------------------------------------------------------------------------

    fn tmp_edit_dir(tag: &str) -> PathBuf {
        // 每个测试用独立子目录：cargo test 并行执行时，若共享同一目录，
        // 某个测试收尾 remove_dir_all 会删掉其他测试正在读写的内容（os error 3）。
        let dir = std::env::temp_dir().join(format!("coder-tools-edit-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn edit_file_unique_replacement() {
        let dir = tmp_edit_dir("unique");
        let p = "a.txt";
        write_file(&dir, &json!({"path": p, "content": "let x = 1;\nlet y = 2;\n"})).await;
        // 唯一匹配：直接替换
        let r = edit_file(&dir, &json!({"path": p, "old_string": "let x = 1;", "new_string": "let x = 10;"})).await;
        assert!(r.ok, "唯一匹配应成功: {:?}", r.error);
        assert!(r.output.as_deref().unwrap().contains("已替换 1 处"), "输出应含替换次数: {:?}", r.output);
        let text = read_file(&dir, &json!({"path": p})).await.output.unwrap();
        assert_eq!(text, "let x = 10;\nlet y = 2;\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edit_file_multi_occurrence_ambiguous_refuses() {
        let dir = tmp_edit_dir("ambiguous");
        let p = "a.txt";
        write_file(&dir, &json!({"path": p, "content": "foo bar\nfoo baz\n"})).await;
        // 多匹配 + replace_all 默认 false → 拒绝执行，文件不得被改动
        let r = edit_file(&dir, &json!({"path": p, "old_string": "foo", "new_string": "qux"})).await;
        assert!(!r.ok);
        assert!(r.error.as_deref().unwrap().contains("2 次"), "应指出出现次数: {:?}", r.error);
        assert!(r.error.as_deref().unwrap().contains("歧义"), "应提示歧义: {:?}", r.error);
        let text = read_file(&dir, &json!({"path": p})).await.output.unwrap();
        assert_eq!(text, "foo bar\nfoo baz\n", "歧义拒绝时不得改动文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edit_file_replace_all() {
        let dir = tmp_edit_dir("replace_all");
        let p = "a.txt";
        write_file(&dir, &json!({"path": p, "content": "foo bar\nfoo baz\nfoo qux\n"})).await;
        let r = edit_file(&dir, &json!({"path": p, "old_string": "foo", "new_string": "qux", "replace_all": true})).await;
        assert!(r.ok, "replace_all 应成功: {:?}", r.error);
        assert!(r.output.as_deref().unwrap().contains("已替换 3 处"));
        let text = read_file(&dir, &json!({"path": p})).await.output.unwrap();
        assert_eq!(text, "qux bar\nqux baz\nqux qux\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edit_file_old_string_missing_errors() {
        let dir = tmp_edit_dir("missing");
        let p = "a.txt";
        write_file(&dir, &json!({"path": p, "content": "hello world\n"})).await;
        let r = edit_file(&dir, &json!({"path": p, "old_string": "nope", "new_string": "x"})).await;
        assert!(!r.ok);
        assert!(r.error.as_deref().unwrap().contains("未找到匹配"), "应提示未找到: {:?}", r.error);
        let text = read_file(&dir, &json!({"path": p})).await.output.unwrap();
        assert_eq!(text, "hello world\n", "未找到时不得改动文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edit_file_empty_new_string_deletes() {
        let dir = tmp_edit_dir("delete");
        let p = "a.txt";
        write_file(&dir, &json!({"path": p, "content": "keep\ndelete-me\nend\n"})).await;
        // new_string 为空 → 删除匹配段
        let r = edit_file(&dir, &json!({"path": p, "old_string": "delete-me\n", "new_string": ""})).await;
        assert!(r.ok, "删除应成功: {:?}", r.error);
        let text = read_file(&dir, &json!({"path": p})).await.output.unwrap();
        assert_eq!(text, "keep\nend\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edit_file_empty_old_string_rejected() {
        let dir = tmp_edit_dir("empty_old");
        let p = "a.txt";
        write_file(&dir, &json!({"path": p, "content": "abc\n"})).await;
        let r = edit_file(&dir, &json!({"path": p, "old_string": "", "new_string": "x"})).await;
        assert!(!r.ok);
        assert!(r.error.as_deref().unwrap().contains("old_string 不能为空"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缺参 / 文件不存在等参数类错误路径
    #[tokio::test]
    async fn edit_file_missing_params_and_missing_file() {
        let dir = tmp_edit_dir("params");
        // 缺参数
        let r = edit_file(&dir, &json!({"path": "a.txt"})).await;
        assert!(!r.ok);
        assert!(r.error.as_deref().unwrap().contains("缺少"));
        // 文件不存在
        let r2 = edit_file(&dir, &json!({"path": "ghost.txt", "old_string": "x", "new_string": "y"})).await;
        assert!(!r2.ok);
        assert!(r2.error.as_deref().unwrap().contains("读取文件失败"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
