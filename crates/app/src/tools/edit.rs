//! Enhanced file editing engine inspired by the pi edit-tool extension.
//! Supports legacy old_string/new_string and batched, multi-file edits.

use super::{encoding, fs::resolve_path};
use common::{ExecuteResponse, ToolDef};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub fn def() -> ToolDef {
    ToolDef {
        name: "edit_file".into(),
        description: "精确编辑一个或多个文本文件。支持旧式 path/old_string/new_string，以及批量 edits[{oldText,newText,occurrence}] 和 files[]。默认 exact 匹配；options.fuzzy=auto 允许行尾/行末空白/Unicode 标点差异，aggressive 还忽略大小写。批量编辑均对原始内容匹配；默认部分成功仍写入并逐条报告，requireAll=true 时任一失败则全部不写入，dryRun=true 只预览。失败报告包含行号、出现次数、相似文本和修复建议。".into(),
        parameters: json!({
            "type":"object",
            "properties": {
                "path":{"type":"string"},
                "old_string":{"type":"string"}, "new_string":{"type":"string"}, "replace_all":{"type":"boolean"},
                "edits":{"type":"array","items":{"type":"object","properties":{
                    "oldText":{"type":"string"},"newText":{"type":"string"},"occurrence":{"type":"integer","minimum":1}
                },"required":["oldText","newText"]}},
                "files":{"type":"array","items":{"type":"object","properties":{"path":{"type":"string"},"edits":{"type":"array"}},"required":["path","edits"]}},
                "options":{"type":"object","properties":{"fuzzy":{"type":"string","enum":["off","auto","aggressive"]},"dryRun":{"type":"boolean"},"requireAll":{"type":"boolean"}}}
            },
            "required":["path"]
        }),
    }
}

#[derive(Clone)]
struct E {
    old: String,
    new: String,
    occurrence: Option<usize>,
}
struct F {
    path: String,
    edits: Vec<E>,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Fuzzy {
    Off,
    Auto,
    Aggressive,
}
struct Opt {
    fuzzy: Fuzzy,
    dry: bool,
    all: bool,
}

fn text(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str).map(str::to_owned))
}
fn edits(v: &Value) -> Vec<E> {
    let arr = v.as_array().cloned().unwrap_or_default();
    arr.into_iter()
        .map(|x| E {
            old: text(&x, &["oldText", "old_string", "search", "find"]).unwrap_or_default(),
            new: text(&x, &["newText", "new_string", "replacement", "replace"]).unwrap_or_default(),
            occurrence: x
                .get("occurrence")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .filter(|&n| n > 0),
        })
        .collect()
}
fn parse(args: &Value) -> Result<(Vec<F>, Opt), String> {
    let o = args.get("options").unwrap_or(&Value::Null);
    let fuzzy = match o.get("fuzzy").and_then(Value::as_str).unwrap_or("auto") {
        "off" | "strict" | "exact" => Fuzzy::Off,
        "aggressive" | "loose" => Fuzzy::Aggressive,
        _ => Fuzzy::Auto,
    };
    let opt = Opt {
        fuzzy,
        dry: o.get("dryRun").and_then(Value::as_bool).unwrap_or(false),
        all: o
            .get("requireAll")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
    if let Some(fs) = args.get("files").and_then(Value::as_array) {
        let mut out = Vec::new();
        for f in fs {
            let p = text(f, &["path", "file", "fileName", "file_path", "target"])
                .ok_or("files[] 缺少 path")?;
            let es = edits(f.get("edits").unwrap_or(&Value::Null));
            if es.is_empty() {
                return Err(format!("文件 {p} 的 edits 为空"));
            }
            out.push(F {
                path: p.trim_start_matches('@').to_owned(),
                edits: es,
            });
        }
        if out.is_empty() {
            return Err("files[] 不能为空".into());
        }
        return Ok((out, opt));
    }
    let p =
        text(args, &["path", "file", "fileName", "file_path", "target"]).ok_or("缺少 path 参数")?;
    let mut es = edits(args.get("edits").unwrap_or(&Value::Null));
    if es.is_empty() {
        let old = text(args, &["oldText", "old_string", "search", "find"])
            .ok_or("缺少 edits 或 old_string")?;
        let new =
            text(args, &["newText", "new_string", "replacement", "replace"]).unwrap_or_default();
        let occ = if args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            Some(0)
        } else {
            Some(1)
        };
        es.push(E {
            old,
            new,
            occurrence: occ,
        });
    }
    Ok((
        vec![F {
            path: p.trim_start_matches('@').to_owned(),
            edits: es,
        }],
        opt,
    ))
}

fn norm(s: &str, fuzzy: Fuzzy) -> String {
    let mut x = s.replace("\r\n", "\n").replace('\r', "\n");
    if fuzzy != Fuzzy::Off {
        x = x
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
            .replace(['“', '”'], "\"")
            .replace(['‘', '’'], "'")
            .replace(['–', '—', '−'], "-");
    }
    if fuzzy == Fuzzy::Aggressive {
        x = x.to_lowercase();
    }
    x
}
fn count(h: &str, n: &str) -> Vec<usize> {
    if n.is_empty() {
        return vec![];
    }
    let mut r = Vec::new();
    let mut p = 0;
    while let Some(i) = h[p..].find(n) {
        r.push(p + i);
        p += i + n.len();
    }
    r
}
fn line(s: &str, p: usize) -> usize {
    s[..p.min(s.len())].bytes().filter(|&b| b == b'\n').count() + 1
}
fn shown(s: &str) -> String {
    s.replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}
fn similar(base: &str, old: &str) -> Option<(usize, String)> {
    let o = old.trim();
    base.lines()
        .enumerate()
        .map(|(i, l)| {
            let common = l.chars().zip(o.chars()).take_while(|(a, b)| a == b).count();
            (common, i + 1, l.to_owned())
        })
        .max_by_key(|x| x.0)
        .and_then(|(n, l, s)| if n > 0 { Some((l, s)) } else { None })
}

/// Convert an offset in normalized text back to a byte offset in the original.
/// This is essential for CRLF and Unicode-tolerant matches: normalized strings
/// are only used to locate the edit, never written back directly.
///
/// Kept as the prefix-normalization scan (rather than a byte-level forward
/// accumulator) because [`norm`] is not a per-character map: `lines()+join("\n")`
/// drops the trailing newline and `trim_end` removes trailing whitespace, so
/// normalized prefix lengths can stay flat or go backwards and some offsets are
/// simply unreachable. Scanning prefixes reproduces that exactly. Runs only on
/// the fuzzy path; the exact path returns early.
fn original_offset(original: &str, normalized_offset: usize, fuzzy: Fuzzy) -> Option<usize> {
    if fuzzy == Fuzzy::Off {
        return Some(normalized_offset);
    }
    if normalized_offset == 0 {
        return Some(0);
    }
    // 前缀归一化长度单调不减？不成立（见文档），但可用「已越过目标即短路」避免全程扫描：
    // 目标偏移一旦被超过就再无匹配可能，提前返回 None。
    let mut last = 0usize;
    for (i, _) in original.char_indices() {
        let n = norm(&original[..i], fuzzy).len();
        if n == normalized_offset {
            return Some(i);
        }
        if n > normalized_offset && last <= normalized_offset {
            return None;
        }
        last = n;
    }
    if norm(original, fuzzy).len() == normalized_offset {
        Some(original.len())
    } else {
        None
    }
}

pub async fn run(cwd: &Path, args: &Value) -> ExecuteResponse {
    let (files, opt) = match parse(args) {
        Ok(x) => x,
        Err(e) => return ExecuteResponse::err(e),
    };
    let mut reports = Vec::new();
    let mut total_fail = 0;
    let mut total_apply = 0;
    let mut pending_writes: Vec<(PathBuf, Vec<u8>, usize)> = Vec::new();
    for f in &files {
        let path = resolve_path(cwd, &f.path);
        let raw = match tokio::fs::read(&path).await {
            Ok(x) => x,
            Err(e) => {
                reports.push(format!("\n── {} ──\n✗ 文件读取失败: {}", f.path, e));
                total_fail += f.edits.len();
                continue;
            }
        };
        let d = encoding::decode_file_bytes(&raw);
        if d.text.contains('\0') {
            reports.push(format!("\n── {} ──\n✗ 看起来是二进制文件", f.path));
            total_fail += f.edits.len();
            continue;
        }
        if d.text.is_empty() {
            reports.push(format!("\n── {} ──\n✗ 文件为空，请使用 write_file", f.path));
            total_fail += f.edits.len();
            continue;
        }
        let ending = if raw.windows(2).any(|w| w == b"\r\n") {
            "\r\n"
        } else if raw.contains(&b'\r') {
            "\r"
        } else {
            "\n"
        };
        let base = norm(&d.text, Fuzzy::Off);
        let mut replacements: Vec<(usize, usize, String, usize)> = Vec::new();
        let mut lines = Vec::new();
        for (i, e) in f.edits.iter().enumerate() {
            if e.old.is_empty() {
                lines.push(format!("  ✗ edit #{} — oldText 不能为空", i + 1));
                total_fail += 1;
                continue;
            }
            let mut hay = base.clone();
            let mut needle = norm(&e.old, Fuzzy::Off);
            let mut kind = "exact";
            let mut pos = count(&hay, &needle);
            if pos.is_empty() && opt.fuzzy != Fuzzy::Off {
                hay = norm(&d.text, opt.fuzzy);
                needle = norm(&e.old, opt.fuzzy);
                pos = count(&hay, &needle);
                kind = "fuzzy";
            }
            if pos.is_empty() {
                let hint = similar(&d.text, &e.old)
                    .map(|(l, s)| format!("；最相似第 {l} 行: `{}`", shown(&s)))
                    .unwrap_or_default();
                lines.push(format!(
                    "  ✗ edit #{} — 未找到 `{}`{}；请复制 read_file 原文或重新读取",
                    i + 1,
                    shown(&e.old),
                    hint
                ));
                total_fail += 1;
                continue;
            }
            let selected = if let Some(n) = e.occurrence {
                if n == 0 {
                    pos[0]
                } else if n > pos.len() {
                    lines.push(format!(
                        "  ✗ edit #{} — occurrence {} 超出范围（共 {} 处）",
                        i + 1,
                        n,
                        pos.len()
                    ));
                    total_fail += 1;
                    continue;
                } else {
                    pos[n - 1]
                }
            } else if pos.len() == 1 {
                pos[0]
            } else {
                lines.push(format!(
                    "  ✗ edit #{} — 出现 {} 次，oldText 必须唯一；请增加 occurrence 或上下文",
                    i + 1,
                    pos.len()
                ));
                total_fail += 1;
                continue;
            };
            let (actual, len) = if kind == "exact" {
                (selected, e.old.len())
            } else {
                let Some(start) = original_offset(&d.text, selected, opt.fuzzy) else {
                    lines.push(format!(
                        "  ✗ edit #{} — 模糊匹配位置无法映射回原文件，请使用更完整的上下文",
                        i + 1
                    ));
                    total_fail += 1;
                    continue;
                };
                let Some(end) = original_offset(&d.text, selected + needle.len(), opt.fuzzy) else {
                    lines.push(format!(
                        "  ✗ edit #{} — 模糊匹配范围无法映射回原文件，请使用 fuzzy=off 并复制原文",
                        i + 1
                    ));
                    total_fail += 1;
                    continue;
                };
                (start, end - start)
            };
            if replacements
                .iter()
                .any(|(p, l, _, _)| actual < *p + *l && *p < actual + len)
            {
                lines.push(format!(
                    "  ✗ edit #{} — 与其他编辑重叠，请合并 oldText",
                    i + 1
                ));
                total_fail += 1;
                continue;
            }
            replacements.push((actual, len, e.new.clone(), i));
            total_apply += 1;
            lines.push(format!(
                "  ✓ edit #{} → line {} ({})",
                i + 1,
                line(&d.text, actual),
                kind
            ));
        }
        if opt.all && lines.iter().any(|x| x.contains("✗")) {
            reports.push(format!(
                "\n── {} ──\n{}\n✗ requireAll=true：未写入",
                f.path,
                lines.join("\n")
            ));
            total_apply -= replacements.len();
            continue;
        }
        if !replacements.is_empty() {
            let mut next = d.text.clone();
            for (p, l, n, _) in replacements.iter().rev() {
                if *p + *l <= next.len() {
                    next.replace_range(*p..*p + *l, n);
                }
            }
            let restored = if ending == "\r\n" {
                next.replace('\n', "\r\n")
            } else if ending == "\r" {
                next.replace('\n', "\r")
            } else {
                next
            };
            pending_writes.push((
                path.clone(),
                encoding::encode_text(&restored, &d.encoding, &d.bom),
                replacements.len(),
            ));
        }
        reports.push(format!("\n── {} ──\n{}", f.path, lines.join("\n")));
    }
    if !opt.dry && !(opt.all && total_fail > 0) {
        for (path, bytes, count) in pending_writes {
            if let Err(e) = tokio::fs::write(&path, bytes).await {
                // 写入失败：文件保持原样，但此前逐条 ✓ 行已按「匹配成功」输出，
                // 这里补一条明确的整体失败说明并回滚计数，避免报告自相矛盾
                // （显示 ✓ 却实际未落盘，会让模型误以为改动已生效）。
                reports.push(format!(
                    "\n✗ 写入失败 {}: {}（该文件的 {} 处编辑未落盘，文件内容未改变）",
                    path.display(),
                    e,
                    count
                ));
                total_fail += count;
                total_apply -= count;
            }
        }
    }
    // 写入失败会让 total_fail>0；head 据此选择「failed / aborted」文案，与逐条报告一致。
    let head = if opt.dry {
        format!(
            "DRY RUN：{} 个编辑将应用，{} 个失败（未写入）",
            total_apply, total_fail
        )
    } else if opt.all && total_fail > 0 {
        format!(
            "✗ edit aborted：requireAll=true，{} 个失败，未写入任何文件",
            total_fail
        )
    } else if total_fail > 0 {
        format!(
            "✗ edit failed：{} 个应用，{} 个失败；已应用的编辑已写入",
            total_apply, total_fail
        )
    } else {
        format!("✓ 已应用 {} 个编辑", total_apply)
    };
    let out = format!("{}{}", head, reports.join(""));
    if total_fail > 0 {
        ExecuteResponse::err(out)
    } else {
        ExecuteResponse::ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matching_modes() {
        assert_eq!(count("a\nb", "a"), vec![0]);
        assert_eq!(norm("a\r\nb ", Fuzzy::Auto), "a\nb");
    }
    #[tokio::test]
    async fn batch_and_occurrence() {
        let d = std::env::temp_dir().join(format!("coder-edit-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.txt"), "x\nx\ny\n").unwrap();
        let r=run(&d,&json!({"path":"a.txt","edits":[{"oldText":"x","newText":"a","occurrence":2},{"oldText":"y","newText":"b"}]})).await;
        assert!(r.ok);
        assert_eq!(
            std::fs::read_to_string(d.join("a.txt")).unwrap(),
            "x\na\nb\n"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    /// 旧实现：对每个字符位置重新 norm 整个前缀（O(n²)），作为行为基准。
    fn original_offset_reference(
        original: &str,
        normalized_offset: usize,
        fuzzy: Fuzzy,
    ) -> Option<usize> {
        if fuzzy == Fuzzy::Off {
            return Some(normalized_offset);
        }
        for (i, _) in original.char_indices() {
            if norm(&original[..i], fuzzy).len() == normalized_offset {
                return Some(i);
            }
        }
        if norm(original, fuzzy).len() == normalized_offset {
            Some(original.len())
        } else {
            None
        }
    }

    /// 写入失败时报告必须自洽：整体为失败态，并指明该文件未落盘（不能只留逐条 ✓ 行）。
    /// 用只读文件制造确定性写入失败。
    #[cfg(windows)]
    #[tokio::test]
    async fn 写入失败时报告整体失败() {
        let d = std::env::temp_dir().join(format!("coder-edit-ro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("ro.txt");
        std::fs::write(&f, "hello world\n").unwrap();
        // 置只读属性 → tokio::fs::write 打开失败
        let mut perms = std::fs::metadata(&f).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&f, perms).unwrap();

        let r = run(
            &d,
            &json!({"path": "ro.txt", "old_string": "hello", "new_string": "HELLO"}),
        )
        .await;
        assert!(!r.ok, "只读文件写入应失败");
        let text = r.error.as_deref().unwrap_or("");
        assert!(
            text.starts_with("✗ edit failed") || text.starts_with("✗ edit aborted"),
            "整体文案应为失败态: {text}"
        );
        // 必须明确「未落盘」，避免只报路径与 IO 错误、让模型以为改动已生效
        assert!(text.contains("未落盘"), "应明确说明该文件未落盘: {text}");
        // 文件内容未改变
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "hello world\n");

        // 清理（先解除只读才能删除）
        // Windows 测试清理：解除本测试自己设置的只读属性才能删目录。
        // 本项目仅面向 Windows（`set_readonly(false)` 在 Unix 上等价于 world-writable，
        // 但该分支在 Unix 上不会执行到——只读文件语义不同，测试前提不成立）。
        let mut perms = std::fs::metadata(&f).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(&f, perms);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 优化后的单遍映射必须与旧实现逐点一致（含 CRLF / 行尾空白 / Unicode 标点 / 大小写）。
    #[test]
    fn original_offset_matches_reference() {
        let samples = [
            "hello world\nsecond line\n",
            "let x = 1;\r\nlet y = 2;\r\n",
            "行尾空白   \n下一行\t\n",
            "中文内容：你好，世界！\n第二段  mixed English.\n",
            " “智能引号” and – dash — em\n",
            "MixedCase Content\nALLCAPS LINE\n",
            "no trailing newline",
            "tabs\t\tand   spaces   \n",
        ];
        for fuzzy in [Fuzzy::Auto, Fuzzy::Aggressive] {
            for s in samples {
                let norm_len = norm(s, fuzzy).len();
                for off in 0..=norm_len {
                    assert_eq!(
                        original_offset(s, off, fuzzy),
                        original_offset_reference(s, off, fuzzy),
                        "fuzzy={fuzzy:?} offset={off} text={s:?}"
                    );
                }
            }
        }
    }
}
