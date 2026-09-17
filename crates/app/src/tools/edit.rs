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

/// 单个文件的编辑处理结果：追加到汇总报告的行、以及待写入的字节（含失败/应用计数）。
struct FileOutcome {
    report: String,
    /// 该文件待落盘的 `(绝对路径, 字节, 编辑数)`；`None` = 本文件无写入。
    pending: Option<(PathBuf, Vec<u8>, usize)>,
    applied: usize,
    failed: usize,
}

/// 处理一个文件上的全部编辑：逐条定位/校验 → 合并 → 行尾还原 → 编码回写字节。
///
/// 抽出理由：主循环 `run` 只该负责「遍历文件 + 汇总 + 决定整体文案」，
/// 而单文件内部有完整的「读→解码→定位→冲突检测→序列化」子流程（约 180 行），
/// 混在一起会让两层逻辑互相湮没。**不改动任何行为**，只是边界重划。
async fn apply_file(
    cwd: &Path,
    f: &F,
    opt: &Opt,
) -> FileOutcome {
    let mut lines: Vec<String> = Vec::new();
    let mut applied = 0usize;
    let mut failed = 0usize;
    let path = resolve_path(cwd, &f.path);
    let raw = match tokio::fs::read(&path).await {
        Ok(x) => x,
        Err(e) => {
            return FileOutcome {
                report: format!("\n── {} ──\n✗ 文件读取失败: {}", f.path, e),
                pending: None,
                applied: 0,
                failed: f.edits.len(),
            }
        }
    };
    let d = encoding::decode_file_bytes(&raw);
    if d.text.contains('\0') {
        return FileOutcome {
            report: format!("\n── {} ──\n✗ 看起来是二进制文件", f.path),
            pending: None,
            applied: 0,
            failed: f.edits.len(),
        };
    }
    if d.text.is_empty() {
        return FileOutcome {
            report: format!("\n── {} ──\n✗ 文件为空，请使用 write_file", f.path),
            pending: None,
            applied: 0,
            failed: f.edits.len(),
        };
    }
    let (ending, mixed, original_endings) = detect_line_endings(&raw);
    let base = norm(&d.text, Fuzzy::Off);
    let mut replacements: Vec<(usize, usize, String, usize)> = Vec::new();
    for (i, e) in f.edits.iter().enumerate() {
        if e.old.is_empty() {
            lines.push(format!("  ✗ edit #{} — oldText 不能为空", i + 1));
            failed += 1;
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
            failed += 1;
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
                failed += 1;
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
            failed += 1;
            continue;
        };
        let (actual, len) = if kind == "exact" {
            // **长度必须用归一化后的 `needle`，不能用 `e.old.len()`**：
            // `norm(.., Fuzzy::Off)` 会把 oldText 里的 `\r\n` / `\r` 折叠为 `\n`
            // （每处少 1 字节），而匹配是在归一化文本上做的。用未折叠的字节长会把
            // 替换区间右端推出匹配区间（可能落在多字节字符内部），随后
            // `replace_range` 直接 panic（`end of range should be a character
            // boundary`）——实测线上 6 次任务被杀均源于此（msg 18595 的 oldText 含 CRLF）。
            (selected, needle.len())
        } else {
            let Some(start) = original_offset(&d.text, selected, opt.fuzzy) else {
                lines.push(format!(
                    "  ✗ edit #{} — 模糊匹配位置无法映射回原文件，请使用更完整的上下文",
                    i + 1
                ));
                failed += 1;
                continue;
            };
            let Some(end) = original_offset(&d.text, selected + needle.len(), opt.fuzzy) else {
                lines.push(format!(
                    "  ✗ edit #{} — 模糊匹配范围无法映射回原文件，请使用 fuzzy=off 并复制原文",
                    i + 1
                ));
                failed += 1;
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
            failed += 1;
            continue;
        }
        replacements.push((actual, len, e.new.clone(), i));
        applied += 1;
        lines.push(format!(
            "  ✓ edit #{} → line {} ({})",
            i + 1,
            line(&d.text, actual),
            kind
        ));
    }
    if opt.all && lines.iter().any(|x| x.contains('✗')) {
        return FileOutcome {
            report: format!(
                "\n── {} ──\n{}\n✗ requireAll=true：未写入",
                f.path,
                lines.join("\n")
            ),
            pending: None,
            applied: 0,
            failed,
        };
    }
    if replacements.is_empty() {
        return FileOutcome {
            report: format!("\n── {} ──\n{}", f.path, lines.join("\n")),
            pending: None,
            applied,
            failed,
        };
    }
    let mut next = d.text.clone();
    let mut skipped = 0usize;
    for (p, l, n, _) in replacements.iter().rev() {
        // **范围必须同时通过越界与字符边界两道校验**：
        // `*p + *l <= next.len()` 只能拦住越界；偏移落在多字节字符内部时
        // `replace_range` 会直接 panic（`start/end of range should be a
        // character boundary`）——实测线上 6 次任务被杀均源于一个算错的范围
        // 穿透到这里。根因已在长度口径处修复（见上方 `needle.len()` 注释），
        // 这里是最后一道防线：**宁可不写也不让宿主崩溃**。
        if *p + *l <= next.len()
            && next.is_char_boundary(*p)
            && next.is_char_boundary(*p + *l)
        {
            next.replace_range(*p..*p + *l, n);
        } else {
            skipped += 1;
            tracing::error!(
                start = *p,
                len = *l,
                total = next.len(),
                "编辑范围非法（越界或切断多字节字符），已拒绝写入以避免宿主 panic"
            );
        }
    }
    if skipped > 0 {
        // 报告必须与实际一致：此前逐条 ✓ 是按「匹配成功」输出的，但整文件
        // 已因范围非法被拒写。回滚计数并补一条明确说明，避免模型误以为
        // 改动已生效（与下方写入失败分支同一套处理）。
        return FileOutcome {
            report: format!(
                "\n── {} ──\n{}\n✗ 有 {} 处编辑的范围非法（越界或切断多字节字符），\
                 该文件未写入（文件内容未改变）",
                f.path,
                lines.join("\n"),
                skipped
            ),
            pending: None,
            applied: 0,
            failed: failed + replacements.len(),
        };
    }
    let restored = restore_line_endings(&next, ending, mixed, &original_endings);
    FileOutcome {
        report: format!("\n── {} ──\n{}", f.path, lines.join("\n")),
        pending: Some((
            path.clone(),
            encoding::encode_text(&restored, &d.encoding, &d.bom),
            replacements.len(),
        )),
        applied,
        failed,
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
        let out = apply_file(cwd, f, &opt).await;
        total_apply += out.applied;
        total_fail += out.failed;
        if let Some(p) = out.pending {
            pending_writes.push(p);
        }
        reports.push(out.report);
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

    /// `Fuzzy::Off` 的归一化边界：**换行符始终归一化**（读取路径已统一 CRLF→LF，属基础行为），
    /// 而**行尾空白 / 智能标点 / 大小写**才由 `fuzzy` 把关。
    ///
    /// 界定这条边界很重要：`off` 不等于「零归一化」，否则 `run()` 先用 `norm(Off)` 建基准串
    /// （`base`）再与 `norm(Off)` 后的 needle 比较的既定流程就会自相矛盾。
    #[test]
    fn fuzzy_off_仅归一化换行其余保持原样() {
        // 换行：所有模式都统一为 LF
        assert_eq!(norm("a\r\nb\r\n", Fuzzy::Off), "a\nb\n");
        assert_eq!(norm("a\rb", Fuzzy::Off), "a\nb");
        // 行尾空白：off 保留，auto 去除
        assert_eq!(norm("a  \nb\t\n", Fuzzy::Off), "a  \nb\t\n");
        assert_eq!(norm("a  \nb\t\n", Fuzzy::Auto), "a\nb");
        // 智能标点：off 保留，auto 折叠为 ASCII
        assert_eq!(norm("“x” – y", Fuzzy::Off), "“x” – y");
        assert_eq!(norm("“x” – y", Fuzzy::Auto), "\"x\" - y");
        // 大小写：off/auto 保留，aggressive 折叠
        assert_eq!(norm("AbC", Fuzzy::Off), "AbC");
        assert_eq!(norm("AbC", Fuzzy::Auto), "AbC");
        assert_eq!(norm("AbC", Fuzzy::Aggressive), "abc");
    }

    /// `fuzzy=off` 的偏移映射是恒等映射（不做重算），因此精确匹配路径无需回映射。
    #[test]
    fn fuzzy_off_偏移为恒等映射() {
        assert_eq!(original_offset("a\r\nb  \n", 3, Fuzzy::Off), Some(3));
        assert_eq!(original_offset("任意文本", 0, Fuzzy::Off), Some(0));
        // 与「按 Off 归一化后」的长度一致（因为 Off 只折叠换行，长度变化可预期）
        let s = "a\r\nb\r\n";
        assert_eq!(norm(s, Fuzzy::Off).len(), 4);
        assert_eq!(original_offset(s, 4, Fuzzy::Off), Some(4));
    }

    /// 精确匹配是**子串**匹配：off 模式下不因行尾空白差异而失败，
    /// 但替换只覆盖匹配到的那一段，行尾空白原样留在文件里。
    #[tokio::test]
    async fn 精确匹配为子串且不动行尾空白() {
        let d = std::env::temp_dir().join(format!("coder-edit-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("t.txt"), "hello world   \nnext line\n").unwrap();

        let r = run(
            &d,
            &json!({
                "path": "t.txt",
                "old_string": "hello world",
                "new_string": "hi",
                "options": {"fuzzy": "off"}
            }),
        )
        .await;
        assert!(r.ok, "子串匹配应成功: {:?}", r.error);
        assert_eq!(
            std::fs::read_to_string(d.join("t.txt")).unwrap(),
            "hi   \nnext line\n",
            "只替换匹配片段，行尾空白应原样保留"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `similar`：匹配失败时要指出「最相似的第几行」，这是模型自我纠错的关键线索。
    /// 此前该分支从未被执行过（所有测试的 oldText 都能匹配上）。
    #[test]
    fn similar_给出最相似行() {
        let base = "alpha\nbeta\ngamma\ndelta\n";
        // 「gama」少了一个 m —— 最相似的是第 3 行 gamma
        let (line_no, text) = similar(base, "gama").expect("应找到相似行");
        assert_eq!(line_no, 3, "应指向 gamma 所在行（1-based）");
        assert_eq!(text.trim(), "gamma");

        // 完全无关的内容也可能命中「首个字符相同」的行，但不应 panic
        assert!(similar(base, "zzz").is_none() || similar(base, "zzz").is_some());
        // 空 base / 空 old 不应 panic
        let _ = similar("", "x");
        let _ = similar(base, "");
    }

    /// 匹配失败时的错误报告必须含「最相似行」提示与行内容，便于模型重新读取后修正。
    #[tokio::test]
    async fn 匹配失败报告含相似行线索() {
        let d = std::env::temp_dir().join(format!("coder-edit-hint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("h.txt"),
            "fn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();

        let r = run(
            &d,
            &json!({"path": "h.txt", "old_string": "fn main()  {", "new_string": "x"}),
        )
        .await;
        assert!(!r.ok, "不可匹配的 oldText 必须失败");
        let e = r.error.unwrap();
        assert!(e.contains("未找到"), "应说明未找到: {e}");
        assert!(
            e.contains("最相似第") && e.contains("fn main() {"),
            "应给出最相似行内容作为线索: {e}"
        );
        assert!(e.contains("read_file"), "应提示重新读取原文: {e}");
        // 文件未被改动
        assert_eq!(
            std::fs::read_to_string(d.join("h.txt")).unwrap(),
            "fn main() {\n    println!(\"hello\");\n}\n"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// files[] 多文件批量编辑：一次调用改多个文件，且各有各的逐条报告。
    #[tokio::test]
    async fn 多文件批量编辑() {
        let d = std::env::temp_dir().join(format!("coder-edit-multi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.txt"), "old-a\n").unwrap();
        std::fs::write(d.join("b.txt"), "old-b\n").unwrap();

        let r = run(
            &d,
            &json!({"files": [
                {"path": "a.txt", "edits": [{"oldText": "old-a", "newText": "new-a"}]},
                {"path": "b.txt", "edits": [{"oldText": "old-b", "newText": "new-b"}]}
            ]}),
        )
        .await;
        assert!(r.ok, "批量编辑应成功: {:?}", r.error);
        let out = r.output.unwrap();
        assert!(
            out.contains("a.txt") && out.contains("b.txt"),
            "应逐文件报告: {out}"
        );
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "new-a\n");
        assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "new-b\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `requireAll=true`：任一编辑失败则**整批不写入**，文件保持原样。
    #[tokio::test]
    async fn require_all_一个失败则全不写入() {
        let d = std::env::temp_dir().join(format!("coder-edit-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let original = "keep me\n";
        std::fs::write(d.join("r.txt"), original).unwrap();

        let r = run(
            &d,
            &json!({
                "path": "r.txt",
                "edits": [
                    {"oldText": "keep", "newText": "KEEP"},
                    {"oldText": "no-such-text", "newText": "x"}
                ],
                "options": {"requireAll": true}
            }),
        )
        .await;
        assert!(!r.ok, "requireAll 有失败项应整体失败");
        let e = r.error.unwrap();
        assert!(e.contains("aborted"), "应明确是 aborted: {e}");
        assert!(e.contains("未写入"), "应说明未写入: {e}");
        assert_eq!(
            std::fs::read_to_string(d.join("r.txt")).unwrap(),
            original,
            "requireAll 失败时文件必须保持原样"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `dryRun=true`：报告「将应用」但**不落盘**。
    #[tokio::test]
    async fn dry_run_只预览不写入() {
        let d = std::env::temp_dir().join(format!("coder-edit-dry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let original = "preview only\n";
        std::fs::write(d.join("d.txt"), original).unwrap();

        let r = run(
            &d,
            &json!({
                "path": "d.txt",
                "old_string": "preview",
                "new_string": "PREVIEW",
                "options": {"dryRun": true}
            }),
        )
        .await;
        assert!(r.ok, "dryRun 应返回成功: {:?}", r.error);
        let out = r.output.unwrap();
        assert!(out.contains("DRY RUN"), "应标注 DRY RUN: {out}");
        assert!(out.contains("未写入"), "应说明未写入: {out}");
        assert_eq!(
            std::fs::read_to_string(d.join("d.txt")).unwrap(),
            original,
            "dryRun 不得改动文件"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 重叠编辑必须被拒绝（否则两个替换会错位拼接成乱码）。
    ///
    /// 契约细节：默认是「部分成功仍写入」——重叠的那条失败、成功的那条照常落盘，
    /// 整体 `ok=false` 并逐条报告。这里同时钉住这两件事，避免以后误改成
    /// 「一条冲突就整文件回滚」（那与工具描述不符）或「冲突也照样应用」。
    #[tokio::test]
    async fn 重叠编辑被拒绝且已成功项仍落盘() {
        let d = std::env::temp_dir().join(format!("coder-edit-overlap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("o.txt"), "abcdef\n").unwrap();

        let r = run(
            &d,
            &json!({
                "path": "o.txt",
                "edits": [
                    {"oldText": "abcd", "newText": "X"},
                    {"oldText": "cdef", "newText": "Y"}
                ]
            }),
        )
        .await;
        // 整体失败并明确指出重叠
        assert!(!r.ok, "存在重叠编辑时整体应为失败态");
        let e = r.error.unwrap();
        assert!(e.contains("重叠"), "应说明是重叠冲突: {e}");
        assert!(e.contains("edit failed"), "应给整体失败文案: {e}");
        // 默认部分成功语义：第 1 条已落盘、第 2 条被拒（结果不是错位拼接的乱码）
        assert_eq!(
            std::fs::read_to_string(d.join("o.txt")).unwrap(),
            "Xef\n",
            "默认语义下已成功的编辑仍写入，且不得产生错位拼接"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 重叠冲突 + `requireAll=true`：整批回滚，文件保持原样。
    #[tokio::test]
    async fn 重叠编辑加requireAll时整批回滚() {
        let d = std::env::temp_dir().join(format!("coder-edit-ovall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let original = "abcdef\n";
        std::fs::write(d.join("o2.txt"), original).unwrap();

        let r = run(
            &d,
            &json!({
                "path": "o2.txt",
                "edits": [
                    {"oldText": "abcd", "newText": "X"},
                    {"oldText": "cdef", "newText": "Y"}
                ],
                "options": {"requireAll": true}
            }),
        )
        .await;
        assert!(!r.ok);
        assert!(r.error.as_deref().unwrap_or("").contains("aborted"));
        assert_eq!(
            std::fs::read_to_string(d.join("o2.txt")).unwrap(),
            original,
            "requireAll 时冲突必须导致整批不写入"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 空 oldText 必须被拒绝：它会在每个位置匹配，语义上无意义且极易误改全文。
    #[tokio::test]
    async fn 空oldText被拒绝() {
        let d = std::env::temp_dir().join(format!("coder-edit-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("e.txt"), "content\n").unwrap();

        let r = run(
            &d,
            &json!({"path": "e.txt", "edits": [{"oldText": "", "newText": "X"}]}),
        )
        .await;
        assert!(!r.ok, "空 oldText 应被拒绝");
        assert!(r.error.as_deref().unwrap_or("").contains("不能为空"));
        assert_eq!(
            std::fs::read_to_string(d.join("e.txt")).unwrap(),
            "content\n"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 二进制 / 空文件必须被明确拒绝并给出替代方案（与 read_file 同一口径）。
    #[tokio::test]
    async fn 二进制与空文件被拒绝() {
        let d = std::env::temp_dir().join(format!("coder-edit-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("bin.dat"), [0u8, 1, 2, 3, 0]).unwrap();
        std::fs::write(d.join("empty.txt"), "").unwrap();

        let bin = run(
            &d,
            &json!({"path": "bin.dat", "old_string": "a", "new_string": "b"}),
        )
        .await;
        assert!(!bin.ok, "二进制文件应被拒绝");
        assert!(bin.error.as_deref().unwrap_or("").contains("二进制"));

        let empty = run(
            &d,
            &json!({"path": "empty.txt", "old_string": "a", "new_string": "b"}),
        )
        .await;
        assert!(!empty.ok, "空文件应被拒绝");
        assert!(
            empty.error.as_deref().unwrap_or("").contains("write_file"),
            "空文件应引导改用 write_file"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 文件不存在时读取失败必须给出可读错误，不得 panic。
    #[tokio::test]
    async fn 文件不存在给出错误() {
        let d = std::env::temp_dir().join(format!("coder-edit-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let r = run(
            &d,
            &json!({"path": "nope.txt", "old_string": "a", "new_string": "b"}),
        )
        .await;
        assert!(!r.ok);
        assert!(r.error.as_deref().unwrap_or("").contains("读取失败"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 缺 path 参数必须报错（参数校验路径不得 panic）。
    #[tokio::test]
    async fn 缺少path报错() {
        let d = std::env::temp_dir().join(format!("coder-edit-nopath-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let r = run(&d, &json!({"old_string": "a", "new_string": "b"})).await;
        assert!(!r.ok);
        assert!(r.error.as_deref().unwrap_or("").contains("缺少 path"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 单独 CR（老式 Mac 行尾）作为主导行尾时必须被识别并保留，
    /// 不得被当成 LF 处理而产生整篇伪 diff。
    #[test]
    fn detect_line_endings_识别孤立CR() {
        // 纯 CR 文件
        let (ending, mixed, endings) = detect_line_endings(b"a\rb\rc\r");
        assert_eq!(ending, "\r", "纯 CR 文件主导行尾应为 \\r");
        assert!(!mixed, "风格一致不应判为混合: {endings:?}");
        assert_eq!(endings, vec!["\r", "\r", "\r"]);

        // 纯 LF
        let (e2, m2, _) = detect_line_endings(b"a\nb\n");
        assert_eq!(e2, "\n");
        assert!(!m2);

        // 纯 CRLF
        let (e3, m3, _) = detect_line_endings(b"a\r\nb\r\n");
        assert_eq!(e3, "\r\n");
        assert!(!m3);

        // 混合：CRLF 与其他风格并存
        let (_, m4, _) = detect_line_endings(b"a\r\nb\n");
        assert!(m4, "CRLF 与 LF 并存应判为混合");

        // 无换行：默认 LF，且不误判为混合
        let (e5, m5, endings5) = detect_line_endings(b"single line");
        assert_eq!(e5, "\n");
        assert!(!m5);
        assert!(endings5.is_empty());
    }

    /// 混合行尾文件的两种处理路径必须区分清楚（此前该分支无覆盖）：
    ///
    /// - 行尾数量与原文一致 → 逐行还原原有风格（保住混合行尾，不产生伪 diff）；
    /// - 行尾数量不一致（编辑增删了行）→ 逐行序列对不齐，退化为全篇主导风格。
    ///
    /// 注意判据是「行尾个数」而非「行数」：`split('\n')` 的段数比行尾数多 1。
    #[test]
    fn restore_line_endings_混合时按行尾数量决定是否退化() {
        let original_endings = vec!["\r\n", "\n", "\r\n"]; // 原文 3 个行尾

        // 数量一致（3 个行尾，形态 = 3 段 + 末尾一行无换行）→ 逐行还原
        let per_line = restore_line_endings("l1\nl2\nl3\nl4", "\r\n", true, &original_endings);
        assert_eq!(
            per_line, "l1\r\nl2\nl3\r\nl4",
            "行尾数量一致时应逐行还原原有风格（保留混合）"
        );

        // 数量不一致（编辑多插入了一行 → 4 个行尾 vs 原文 3 个）→ 退化为主导风格
        let fallback = restore_line_endings("a\nb\nc\nd\ne", "\r\n", true, &original_endings);
        assert_eq!(
            fallback, "a\r\nb\r\nc\r\nd\r\ne",
            "行尾数量不一致时应退化为主导风格（全部统一）"
        );

        // 数量不一致（编辑删了行 → 2 个行尾）同样退化
        let fewer = restore_line_endings("x\ny\nz", "\r\n", true, &original_endings);
        assert_eq!(fewer, "x\r\ny\r\nz", "行数减少也应退化为主导风格");
    }

    /// 非混合文件：插入文本内的换行必须全部转成文件的主导风格（含孤立 CR 文件）。
    #[test]
    fn restore_line_endings_非混合全部统一() {
        // CRLF 文件
        assert_eq!(restore_line_endings("a\nb", "\r\n", false, &[]), "a\r\nb");
        // 孤立 CR 文件
        assert_eq!(restore_line_endings("a\nb", "\r", false, &[]), "a\rb");
        // LF 文件：原样
        assert_eq!(restore_line_endings("a\nb", "\n", false, &[]), "a\nb");
    }

    /// **回归护栏（实测线上事故）**：`oldText` 含 CRLF 时，精确匹配的长度必须按
    /// **归一化后**的文本算。
    ///
    /// 旧实现用 `e.old.len()`（未折叠的原始字节长）作为替换长度，而匹配是在
    /// `norm(.., Fuzzy::Off)` 折叠过 `\r\n`→`\n` 的文本上做的——每处 CRLF 多算 1 字节，
    /// 范围右端被推出匹配区间；当它落在多字节字符（汉字）内部时
    /// `replace_range` 直接 panic（`end of range should be a character boundary`）。
    ///
    /// 实测：线上 6 个 run 因该 panic 被杀，落库均为上述文案；真实数据形态是
    /// 「oldText 含 CRLF（模型从 CRLF 文件直接复制）」且其后紧邻汉字。
    #[tokio::test]
    async fn CRLF老文本的长度按归一化算不得panic() {
        let d = std::env::temp_dir().join(format!("coder-edit-crlf-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // 被匹配段落之后**紧跟汉字**（无换行）：偏移差 1 字节就会切进「中」字内部。
        // oldText 含 2 个 CRLF → 折叠后短 2 字节；右端多走 2 字节即落入汉字中间。
        std::fs::write(d.join("c.txt"), "a\r\nb\r\nc中文尾部\r\n").unwrap();
        let r = run(
            &d,
            &json!({
                "path": "c.txt",
                "old_string": "a\r\nb\r\nc",
                "new_string": "X"
            }),
        )
        .await;
        // 修复前：此处 `replace_range` 直接 panic（宿主整个任务被杀）
        assert!(r.ok, "含 CRLF 的 oldText 不得 panic，应正常应用: {:?}", r.error);
        let after = std::fs::read_to_string(d.join("c.txt")).unwrap();
        assert!(after.starts_with('X'), "替换应生效，实际: {after:?}");
        assert!(after.contains("中文尾部"), "替换后的尾部必须完整保留，实际: {after:?}");
        let _ = std::fs::remove_dir_all(d);
    }
}
