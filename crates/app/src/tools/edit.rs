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

/// 检测原文的行尾风格：返回 (主导行尾, 是否混合, 逐行行尾序列)。
///
/// 逐行序列用于混合行尾文件的原样还原；空行不计入主导统计（避免把
/// 「CRLF 文件末尾的孤立 LF」之类误判为混合）。混合判定：同时存在 CRLF 与其他风格。
fn detect_line_endings(raw: &[u8]) -> (&'static str, bool, Vec<&'static str>) {
    let mut endings: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'\r' if raw.get(i + 1) == Some(&b'\n') => {
                endings.push("\r\n");
                i += 2;
            }
            b'\r' => {
                endings.push("\r");
                i += 1;
            }
            b'\n' => {
                endings.push("\n");
                i += 1;
            }
            _ => i += 1,
        }
    }
    let crlf = endings.iter().filter(|e| **e == "\r\n").count();
    let lf = endings.iter().filter(|e| **e == "\n").count();
    let cr = endings.iter().filter(|e| **e == "\r").count();
    let mixed = (crlf > 0 && (lf > 0 || cr > 0)) || (lf > 0 && cr > 0);
    let ending = if crlf >= lf && crlf >= cr && crlf > 0 {
        "\r\n"
    } else if cr > lf && cr > 0 {
        "\r"
    } else {
        "\n"
    };
    (ending, mixed, endings)
}

/// 把（换行已统一为 `\n` 的）编辑结果按原文行尾风格还原。
///
/// - 统一行尾文件（绝大多数）：全部转为该风格（与既有行为一致）。
/// - 混合行尾文件：按行还原为原文对应行的风格，避免「改一行却整篇被改写」产生伪 diff。
///   若编辑改变了行数（插入/删除换行），逐行序列对不齐，退化为主导风格。
fn restore_line_endings(
    next: &str,
    ending: &str,
    mixed: bool,
    original_endings: &[&'static str],
) -> String {
    let convert_all = |s: &str| match ending {
        "\r\n" => s.replace('\n', "\r\n"),
        "\r" => s.replace('\n', "\r"),
        _ => s.to_string(),
    };
    if !mixed {
        return convert_all(next);
    }
    // 混合：按行套用原文行尾；行数不一致（编辑增删了行）则退化为主导风格。
    let lines: Vec<&str> = next.split('\n').collect();
    // split('\n') 产生的段数比换行数多 1（末段无换行）；原文行尾数 = original_endings.len()
    if lines.len().saturating_sub(1) != original_endings.len() {
        return convert_all(next);
    }
    let mut out = String::with_capacity(next.len() + original_endings.len());
    for (idx, line) in lines.iter().enumerate() {
        out.push_str(line);
        if idx < original_endings.len() {
            out.push_str(original_endings[idx]);
        }
    }
    out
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
/// [`norm`] is deliberately *not* a per-character map: `lines()+join("\n")` drops
/// the trailing newline and `trim_end` removes trailing whitespace, so normalized
/// prefix lengths can stay flat or go backwards and some offsets are unreachable.
/// The reference implementation therefore re-normalizes every prefix (O(n²)).
///
/// For the [`Fuzzy::Auto`] path (no case folding) that prefix length *is* derivable
/// in one forward pass, because the normalized prefix can be decomposed line by line:
/// each complete line contributes `|trim_end(line)| + 1` (its separator `\n`), while
/// the still-open last line contributes only `|trim_end(line)|` and — like `lines()`
/// — is dropped entirely when the prefix ends right after a `\n`. `original_offset_auto`
/// tracks exactly that in O(n); [`Fuzzy::Aggressive`] keeps the reference scan because
/// `to_lowercase` is not length-preserving per character (e.g. `İ`, `ß`), and the
/// exact path returns early. `original_offset_matches_reference` guards equivalence.
fn original_offset(original: &str, normalized_offset: usize, fuzzy: Fuzzy) -> Option<usize> {
    if fuzzy == Fuzzy::Off {
        return Some(normalized_offset);
    }
    if normalized_offset == 0 {
        return Some(0);
    }
    match fuzzy {
        Fuzzy::Auto => original_offset_auto(original, normalized_offset),
        _ => original_offset_scan(original, normalized_offset, fuzzy),
    }
}

/// O(n) mapping for [`Fuzzy::Auto`]: one forward pass accumulating the normalized
/// prefix length line by line (see [`original_offset`] for the derivation).
///
/// Per line `trim_end` drops the trailing whitespace run, so we keep `open` (length
/// of the line's non-trailing part) plus `trail` (length of the current trailing
/// whitespace run). A non-whitespace character first folds the previous run into
/// `open`, then counts itself.
fn original_offset_auto(original: &str, normalized_offset: usize) -> Option<usize> {
    let mut closed = 0usize; // 已闭合行的累计归一化长度（含每行分隔的 `\n`）
    let mut open = 0usize; // 当前行 trim_end 后的长度
    let mut trail = 0usize; // 当前行尾随空白长度（trim_end 会丢弃）
    let bytes = original.as_bytes();
    let mut matched: Option<usize> = None;
    for (i, ch) in original.char_indices() {
        // 前缀 `original[..i]` 的归一化长度：以换行结尾时最后一段是空行，被 lines() 丢弃，
        // 分隔符也不计；否则为已闭合部分 + 当前行 trim_end 后的长度。
        let prefix_ends_nl = i > 0 && matches!(bytes[i - 1], b'\n' | b'\r');
        // 前缀以换行结尾时最后一段是空行，被 lines() 丢弃，且该行的分隔符也不计入
        // （join 只在「行之间」插 `\n`，末尾空行没有后继行）→ 从 closed 中减掉 1。
        let probe = if prefix_ends_nl {
            closed.saturating_sub(1)
        } else {
            closed + open
        };
        if probe == normalized_offset {
            matched = Some(i);
            break;
        }
        match ch {
            '\n' => {
                closed += open + 1;
                open = 0;
                trail = 0;
            }
            '\r' if original[i + 1..].starts_with('\n') => {
                // `\r\n` 的 `\r` 不计：分隔符由随后的 `\n` 统一处理。
            }
            '\r' => {
                closed += open + 1;
                open = 0;
                trail = 0;
            }
            c if c.is_whitespace() => trail += c.len_utf8(),
            // 智能标点在 Auto 归一化中折叠为 ASCII（长度随之变为 1 字节）。
            '“' | '”' | '‘' | '’' | '–' | '—' | '−' => {
                open += trail + 1;
                trail = 0;
            }
            _ => {
                open += trail + ch.len_utf8();
                trail = 0;
            }
        }
    }
    if matched.is_some() {
        return matched;
    }
    // 末尾：无尾随换行 → closed + open（尾随空白被 trim_end 丢弃、不计入 open）；
    // 以换行结尾 → lines() 丢弃末尾空行与最后一个分隔符，故 closed - 1。
    let ends_nl = original.ends_with('\n') || original.ends_with('\r');
    let tail = if ends_nl {
        closed.saturating_sub(1)
    } else {
        closed + open
    };
    (tail == normalized_offset).then_some(original.len())
}

/// Reference scan: re-normalize each prefix (O(n²)). Used for [`Fuzzy::Aggressive`]
/// where `to_lowercase` is not length-preserving, so no incremental accumulator applies.
fn original_offset_scan(original: &str, normalized_offset: usize, fuzzy: Fuzzy) -> Option<usize> {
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
        let (ending, mixed, original_endings) = detect_line_endings(&raw);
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
            let restored = restore_line_endings(&next, ending, mixed, &original_endings);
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

    /// 混合行尾必须逐行保留：对存在 CRLF 的文件做一次与行尾无关的编辑，
    /// 不得把其中纯 LF 的行也改成 CRLF（旧实现全局 replace 会静默整篇改写）。
    #[tokio::test]
    async fn 混合行尾编辑不整篇改写() {
        let d = std::env::temp_dir().join(format!("coder-edit-eol-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // 第 1、3 行 CRLF，第 2 行纯 LF
        std::fs::write(d.join("m.txt"), "a\r\nb\nc\r\n").unwrap();
        let r = run(
            &d,
            &json!({"path":"m.txt","old_string":"b","new_string":"B"}),
        )
        .await;
        assert!(r.ok, "编辑应成功: {:?}", r.error);
        assert_eq!(
            std::fs::read_to_string(d.join("m.txt")).unwrap(),
            "a\r\nB\nc\r\n",
            "只应改 B，纯 LF 行不得被改成 CRLF"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    /// 插入文本内部的多行换行应被转换为文件的行尾风格（保持一致性）。
    #[tokio::test]
    async fn 多行插入换行转为文件行尾() {
        let d = std::env::temp_dir().join(format!("coder-edit-eol2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("w.txt"), "x\r\ny\r\n").unwrap();
        let r = run(
            &d,
            &json!({"path":"w.txt","old_string":"y","new_string":"p\nq"}),
        )
        .await;
        assert!(r.ok, "编辑应成功: {:?}", r.error);
        assert_eq!(
            std::fs::read_to_string(d.join("w.txt")).unwrap(),
            "x\r\np\r\nq\r\n",
            "插入文本内的 \\n 应转为 CRLF，且不产生 \\r\\r\\n"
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
            // 追加的对抗样本：孤立 CR / 混合行尾 / 行内空白后再接内容 / 空行 / 仅标点
            "a\rb\r\nc\nd\r",
            "\n\n\n",
            "line1  \nline2\t\t\nline3 \n",
            "  leading and trailing spaces   \n",
            "“quoted” ‘single’ – en — em − minus\n",
            "中文  mixed\t content\r\n第二行   \n第三\r",
            "a \t \n \t \r\n b",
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
