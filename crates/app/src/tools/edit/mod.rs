//! Enhanced file editing engine inspired by the pi edit-tool extension.
//! Supports legacy old_string/new_string and batched, multi-file edits.

use crate::platform::encoding;

use super::fs::resolve_path;
use crate::contracts::{ExecuteResponse, ToolDef};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 内置工具名（与 `finish::TOOL_NAME` / `plan::TOOL_NAME` 同一口径）。
///
/// 快照等外围逻辑必须引用这个常量而不是再写一遍字面量：改名时编译器会跟着走，
/// 而散落的 `"edit_file"` 只会在运行时静默失配（那意味着不再镜像，撤销悄悄失效）。
pub const TOOL_NAME: &str = "edit_file";

/// 可被 `edit_file` 处理的单文件**字节**上限（2026-12 对抗审查第十七轮 P1）。
///
/// 为何要有这条：编辑引擎要把整份正文归一化成一份 `base`（匹配用），fuzzy 档再来一份，
/// 加上原始字节与解码后的 `String`，一个 200MB 文件至少 4 份全量副本——而宿主是
/// 7×24 不重启的常驻进程，一次分配失败就是 abort，**所有会话一起停**。
///
/// 取 5 MiB：远超正常源码文件，又能在「先读进来才发现太大」之前就拒掉。
/// 超限时明确指向 `write_file`（整份覆盖）或分段编辑，而不是静默截断——
/// 截断后的编辑会改到别的地方，那比拒绝糟糕得多。
pub const MAX_EDIT_FILE_BYTES: u64 = 5 * 1024 * 1024;

pub fn def() -> ToolDef {
    ToolDef {
        name: TOOL_NAME.into(),
        description: "精确编辑一个或多个文本文件。支持旧式 path/old_string/new_string，以及批量 edits[{oldText,newText,occurrence}] 和 files[]。默认 options.fuzzy=auto（容忍行尾与行末空白、Unicode 标点差异）；要严格逐字匹配传 options.fuzzy=off，忽略大小写传 options.fuzzy=aggressive。批量编辑均对原始内容匹配；默认部分成功仍写入并逐条报告，requireAll=true 时任一失败则全部不写入，dryRun=true 只预览。失败报告包含行号、出现次数、相似文本和修复建议。\n## 必填（最容易漏）：两种形态二选一——① 单文件：`path` + `old_string`（或 `edits[]`）至少给一个；② 多文件：`files[]`（每项自带 `path` 与 `edits`，顶层 `path` 可省）。\n\
            只传 path 会被拒（「缺少 edits 或 old_string」）——没有任何内容要改时不该调用本工具。\n\
            ## `oldText` 必须在文件里**唯一**：出现 0 次报「未找到」，出现多次报「出现 N 次」。\n\
            三条出路：① 带上前后几行让片段唯一；② `edits[].occurrence: <第几处>`（1 起）；③ 确要全改就传 `replace_all: true`。\n\
            报错原文会带上行号、出现次数、相似文本与修复建议——**照着改**，不要原样重发同一条编辑。".into(),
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
            "anyOf":[{"required":["path"]},{"required":["files"]}]
        }),
    }
}

#[derive(Clone)]
struct E {
    old: String,
    new: String,
    // `Some(0)` = 替换全部出现位置；`Some(n)` = 第 n 处；`None` = 必须唯一（否则报错）。
    occurrence: Option<usize>,
    // 这一条是不是来自旧式单条形式（`old_string` / `replace_all`）。
    // 只影响歧义时的建议文案：旧式形式没有 `occurrence`，让它去「增加 occurrence」等于指一条死路。
    legacy: bool,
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

/// 词法归一（消解 `.` / `..`、忽略多余分隔）后的路径键：用于 `files[]` 去重，
/// 不做磁盘 IO（不存在/网络盘路径也能稳定比较）。
fn lexical_key(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn text(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str).map(str::to_owned))
}
/// 解析批量条目。**`occurrence: 0` 在这里直接报错**（2026-11-17）。
///
/// 旧写法是 `.filter(|&n| n > 0)`：它把 `Some(0)` 悄悄变成 `None`，而 `None` 的语义是
/// 「必须唯一」——于是「我想全改」被读成「必须唯一」，文件里有多处命中时**拒绝修改**，
/// 而两层都报不出错（应用层的 `Some(0)` 本来表达 replace_all，永远走不到那里）。
///
/// 不把 0 当成 replace_all 的别名：schema 已声明 `minimum: 1`，一个取值两个含义比
/// 报错更难排查。报错里点名两条正确写法。
fn edits(v: &Value) -> Result<Vec<E>, String> {
    let arr = v.as_array().cloned().unwrap_or_default();
    let mut out = Vec::with_capacity(arr.len());
    for (i, x) in arr.into_iter().enumerate() {
        let raw = x.get("occurrence").and_then(|v| v.as_i64());
        let occurrence = match raw {
            None => None,
            Some(0) => {
                return Err(format!(
                    "edits[{}].occurrence 必须 ≥ 1（收到 0）。要改全部命中请用 \
                     `replace_all: true`（旧式形式）或给该条单独传 `occurrence` 指明第几处；\
                     想按出现次数全部替换不能靠 occurrence: 0 表达。",
                    i + 1
                ))
            }
            Some(n) if n < 0 => {
                return Err(format!(
                    "edits[{}].occurrence 不能为负数（收到 {n}）；它表示「第几处」，从 1 起。",
                    i + 1
                ))
            }
            Some(n) => Some(n as usize),
        };
        let new =
            text(&x, &["newText", "new_string", "replacement", "replace"]).ok_or_else(|| {
                format!(
                    "edits[{}] 缺少 newText（要删除这段内容请显式传空串 \"\"）",
                    i + 1
                )
            })?;
        out.push(E {
            old: text(&x, &["oldText", "old_string", "search", "find"]).unwrap_or_default(),
            new,
            occurrence,
            legacy: false,
        });
    }
    Ok(out)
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
            let es = edits(f.get("edits").unwrap_or(&Value::Null))?;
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
    let mut es = edits(args.get("edits").unwrap_or(&Value::Null))?;
    if es.is_empty() {
        let old = text(args, &["oldText", "old_string", "search", "find"])
            .ok_or("缺少 edits 或 old_string")?;
        let new = text(args, &["newText", "new_string", "replacement", "replace"])
            .ok_or("缺少 new_string（要删除这段内容请显式传空串 \"\"）")?;
        let occ = if args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            Some(0)
        } else {
            // 旧式单条形式**不**默认「取第一处」：那会让「文件里有 3 处 alpha」
            // 静默只改第一处并回 ✓（实测 2026-10-28，见 round-01 的 P08-①）。
            // `None` = 要求唯一，歧义时报错并给出 `replace_all` / `edits[]+occurrence` 两条出路。
            None
        };
        es.push(E {
            old,
            new,
            occurrence: occ,
            legacy: true,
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
/// 「这段没找到，是不是把 `read_file` 的行号分隔制表符也抄进来了？」
///
/// 判据（**只看不改**）：片段的每一行非空行都以 `\t` 开头，且**去掉每行开头那一个
/// 制表符之后**在原文里能找到。两个条件都成立才提示——一条件都不成立时提示只会误导。
///
/// 为什么不据此自动改（试过、**实测推翻**，见 `.coder/memory/验证方法与工作区卫生.md`）：
/// 剥一层后可能命中文件**另一处的中间部分**，那是「改错位置」，会静默损坏代码。
/// 作为诊断文案没有这个风险：它只影响模型下一步怎么改。
fn tab_prefix_explains(hay: &str, old: &str) -> bool {
    let lines: Vec<&str> = old.split('\n').collect();
    let non_blank: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if non_blank.is_empty() || !non_blank.iter().all(|l| l.starts_with('\t')) {
        return false;
    }
    let stripped = lines
        .iter()
        .map(|l| l.strip_prefix('\t').unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n");
    !count(hay, &norm(&stripped, Fuzzy::Off)).is_empty()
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
/// 工具结果里**预览**一段文本：转义 + 截断。
///
/// 为什么要截断（2026-12 审查 P1）：`edit_file` 的失败报告会把模型给的整段 `old_string`
/// 原样回显（「未找到 `…`」），而它可能就是从文件里拄来的 200 KB 片段；`similar()` 回显的
/// 「最相似那一行」同样可能是一条 min.js / 单行 JSON 的全部。预览的用途只是让模型认出
/// 「我拄的是哪一段」，前 160 字符够用；被截掉的长度如实报出来，不让它以为原文就这么短。
fn shown(s: &str) -> String {
    const PREVIEW_CHARS: usize = 160;
    let total = s.chars().count();
    let head: String = s.chars().take(PREVIEW_CHARS).collect();
    let escaped = head
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    if total > PREVIEW_CHARS {
        format!("{escaped}…（共 {total} 字符，已截断）")
    } else {
        escaped
    }
}

/// 行尾风格还原、偏移回映与最相似行：只回答「同一段文字在两种表示里怎么对齐」，
/// 不碰编辑语义，故单独成文件（`textmap.rs`）。
mod textmap;
use textmap::{detect_line_endings, original_offset, restore_line_endings, similar};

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
async fn apply_file(cwd: &Path, f: &F, opt: &Opt) -> FileOutcome {
    let mut lines: Vec<String> = Vec::new();
    let mut applied = 0usize;
    let mut failed = 0usize;
    let path = resolve_path(cwd, &f.path);
    // 类型错配必须点名「这是目录」：Windows 上 `fs::read` 打开目录返回
    // `拒绝访问。 (os error 5)`，读起来是权限问题（与 `read_file` 同一根因，
    // 实测 2026-10-28：`edit_file .tmp/.../empty` 只回 os error 5）。
    if path.is_dir() {
        return FileOutcome {
            report: format!(
                "\n── {} ──\n✗ {} 是目录，不是文本文件：edit_file 只编辑单个文件（用 list_dir 看它下面有什么，read_file 读具体文件）",
                f.path, f.path
            ),
            pending: None,
            applied: 0,
            failed: f.edits.len(),
        };
    }
    // **先看大小再读**（不变量：不得先全量读再检查）。`metadata` 在绝大多数平台上
    // 不读内容，代价接近零；而「读进来才发现太大」那一步已经把内存花出去了。
    match tokio::fs::metadata(&path).await {
        Ok(m) if m.len() > MAX_EDIT_FILE_BYTES => {
            return FileOutcome {
                report: format!(
                    "\n── {} ──\n✗ 文件 {} MiB，超过 edit_file 的上限 {} MiB（编辑要整份读入并做归一化，再大的文件会让常驻进程有内存风险）。请用 write_file 整份覆盖，或把它拆分后再改。",
                    f.path,
                    m.len() / 1024 / 1024,
                    MAX_EDIT_FILE_BYTES / 1024 / 1024
                ),
                pending: None,
                applied: 0,
                failed: f.edits.len(),
            };
        }
        _ => {}
    }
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
    // 行尾风格必须从**按编码解码后、未归一化换行**的文本里识别：`d.text` 已统一成 LF，
    // 直接扫原始字节又会在 UTF-16/32 的 `0D 00 0A 00` 上误判成混合行尾。
    let raw_newlines = encoding::decode_text_preserving_newlines(&raw);
    let (ending, mixed, original_endings) = detect_line_endings(&raw_newlines);
    let base = norm(&d.text, Fuzzy::Off);
    // fuzzy 归一化文本：**全循环共用一份**，只在真需要时构造（见下面的用法）。
    let mut fuzzy_base: Option<String> = None;
    let mut replacements: Vec<(usize, usize, String, usize)> = Vec::new();
    for (i, e) in f.edits.iter().enumerate() {
        if e.old.is_empty() {
            lines.push(format!("  ✗ edit #{} — oldText 不能为空", i + 1));
            failed += 1;
            continue;
        }
        // **不得再克隆一次全文**（2026-12 对抗审查第十七轮 P1）：旧实现每条 edit 都
        // `base.clone()`，一个 200MB 文件配 3 条 edit ≈ 3 份全文常驻，分配失败就是 abort。
        // 现在默认只**借** `base`，fuzzy 文本全循环共享一份（懒构造，只在真的需要时才建）。
        let mut needle = norm(&e.old, Fuzzy::Off);
        let mut kind = "exact";
        let mut pos = count(&base, &needle);
        if pos.is_empty() && opt.fuzzy != Fuzzy::Off {
            if fuzzy_base.is_none() {
                fuzzy_base = Some(norm(&d.text, opt.fuzzy));
            }
            let hay = fuzzy_base.as_deref().unwrap_or(&base);
            needle = norm(&e.old, opt.fuzzy);
            pos = count(hay, &needle);
            kind = "fuzzy";
        }
        let hay = if kind == "fuzzy" {
            fuzzy_base.as_deref().unwrap_or(&base)
        } else {
            &base
        };
        if pos.is_empty() {
            let hint = similar(&d.text, &e.old)
                .map(|(l, s)| format!("；最相似第 {l} 行: `{}`", shown(&s)))
                .unwrap_or_default();
            // **只诊断、不自动改**：若「去掉行首那一个制表符」就能找到，说明模型很可能
            // 把 `read_file` 输出的 `行号\t正文` 分隔符当成了缩进（2026-11-05 生产库实测：
            // 某会话里 edit_file 失败 18 次，失败样本的 oldText 全部以 `\t` 开头）。
            //
            // 为什么不直接按剥完的片段去改（试过、**实测推翻**）：那样会命中文件里
            // 另一处的中间部分——「找不到」只是烦，「改错位置」会静默损坏代码。
            // 反过来，把它作为一句提示零风险：命中的是**诊断**，不是落盘位置。
            let sep_tip = if tab_prefix_explains(hay, &e.old) {
                "；注意：这段片段的**每一行**都以制表符开头。\
                 read_file 的输出格式是「行号<TAB>正文」，复制时容易把行号后那个制表符一起带上——\
                 请删掉每行开头多出来的那一个制表符再试"
            } else {
                ""
            };
            lines.push(format!(
                "  ✗ edit #{} — 未找到 `{}`{}；请复制 read_file 原文或重新读取{}",
                i + 1,
                shown(&e.old),
                hint,
                sep_tip
            ));
            failed += 1;
            continue;
        }
        // 先选出本次要替换的**归一化文本位置**（一个或多个：`replace_all`）。
        let targets: Vec<usize> = if let Some(n) = e.occurrence {
            if n == 0 {
                // `replace_all`：**全部**位置。
                // 旧实现把 `Some(0)` 当成「取第 0 处」直接落成 `pos[0]`，于是
                // `replace_all:true` 只改第一处（实测 2026-10-28）——一个声明了却不
                // 生效的开关比没有它更糟。
                pos.clone()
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
                vec![pos[n - 1]]
            }
        } else if pos.len() == 1 {
            pos.clone()
        } else {
            // 歧义：拒改，并给出**真实存在**的出路。
            // 旧式单条形式（只有 `old_string`）不能听到「增加 occurrence」——它没有这个字段。
            // 实测 P08-①：`old_string="alpha"` 命中 3 处时旧实现静默改第一处并回 ✓。
            let how = if e.legacy {
                "old_string 不是唯一片段：要么带上更长上下文让它唯一，要么改用 edits[].occurrence 指定第几处，要么传 replace_all=true 替换全部"
            } else {
                "oldText 不是唯一片段：请用 occurrence 指定第几处，或带上更长上下文让它唯一"
            };
            lines.push(format!(
                "  ✗ edit #{} — 出现 {} 次，{how}",
                i + 1,
                pos.len()
            ));
            failed += 1;
            continue;
        };
        // 映射回原文件偏移：exact 直接用归一化偏移；fuzzy 逐位置映射（映射不出来就整条拒改）。
        let mut mapped: Vec<(usize, usize)> = Vec::with_capacity(targets.len());
        let mut map_err: Option<&str> = None;
        for p in &targets {
            if kind == "exact" {
                // **长度必须用归一化后的 `needle`，不能用 `e.old.len()`**：
                // `norm(.., Fuzzy::Off)` 会把 oldText 里的 `\r\n` / `\r` 折叠为 `\n`
                // （每处少 1 字节），而匹配是在归一化文本上做的。用未折叠的字节长会把
                // 替换区间右端推出匹配区间（可能落在多字节字符内部），随后
                // `replace_range` 直接 panic（`end of range should be a character
                // boundary`）——实测线上 6 次任务被杀均源于此（msg 18595 的 oldText 含 CRLF）。
                mapped.push((*p, needle.len()));
                continue;
            }
            match (
                original_offset(&d.text, *p, opt.fuzzy),
                original_offset(&d.text, *p + needle.len(), opt.fuzzy),
            ) {
                (Some(start), Some(end)) => mapped.push((start, end - start)),
                _ => {
                    map_err = Some("模糊匹配位置无法映射回原文件，请使用更完整的上下文");
                    break;
                }
            }
        }
        if let Some(msg) = map_err {
            lines.push(format!("  ✗ edit #{} — {msg}", i + 1));
            failed += 1;
            continue;
        }
        // 与已接受的替换重叠：**整条**拒改（不做部分替换，否则报告说不清哪几处生效）。
        if mapped.iter().any(|(a, l)| {
            replacements
                .iter()
                .any(|(p, rl, _, _)| *a < *p + *rl && *p < *a + *l)
        }) {
            lines.push(format!(
                "  ✗ edit #{} — 与其他编辑重叠，请合并 oldText",
                i + 1
            ));
            failed += 1;
            continue;
        }
        for (actual, len) in &mapped {
            replacements.push((*actual, *len, e.new.clone(), i));
        }
        applied += mapped.len();
        {
            let multi = if mapped.len() > 1 {
                format!("，replace_all 共 {} 处", mapped.len())
            } else {
                String::new()
            };
            lines.push(format!(
                "  ✓ edit #{} → line {} ({kind}{multi})",
                i + 1,
                line(&d.text, mapped[0].0)
            ));
        }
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
    // **必须按位置升序再用**：应用循环是 `.iter().rev()`（从后往前写，于是前面那处替换
    // 不会移动后面那处已经用过的偏移），这条不变量要求列表按**行号升序**——而
    // `replacements` 的生成顺序是 `edits[]` 的**书写顺序**。模型自上而下写多条编辑时两者
    // 恰好一致；一旦它从下往上写（或先改靠后的段落），先应用的那条就改掉了后面那条的
    // 偏移基准：轻则撞上字符边界被整份拒写（生产日志实测 5 次 `编辑范围非法`），重则
    // **改错位置且不报错**（`aaaa-bbbb` 的两条编辑实测得到 `A-bb---b`）。
    // 重叠判据在生成时已按位置做过，排序不改变「改哪几处」，只决定应用次序。
    replacements.sort_by_key(|(p, _, _, _)| *p);
    for (p, l, n, _) in replacements.iter().rev() {
        // **范围必须同时通过越界与字符边界两道校验**：
        // `*p + *l <= next.len()` 只能拦住越界；偏移落在多字节字符内部时
        // `replace_range` 会直接 panic（`start/end of range should be a
        // character boundary`）——实测线上 6 次任务被杀均源于一个算错的范围
        // 穿透到这里。根因已在长度口径处修复（见上方 `needle.len()` 注释），
        // 这里是最后一道防线：**宁可不写也不让宿主崩溃**。
        if *p + *l <= next.len() && next.is_char_boundary(*p) && next.is_char_boundary(*p + *l) {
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
    // `files[]` 里同一路径出现多次时，后一条会基于原始内容重新生成 pending 并覆盖前一条，
    // 报告却仍逐条 ✓——第一条编辑静默丢失。解析期按词法归一路径查重，一次性拒绝。
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for f in &files {
        let key = lexical_key(&resolve_path(cwd, &f.path));
        if !seen.insert(key) {
            return ExecuteResponse::err(format!(
                "files[] 里同一路径出现多次：{}。请把同一文件的多个 edits 合并到同一个条目，\
                 否则后一条会静默覆盖前一条。",
                f.path
            ));
        }
    }
    let mut reports = Vec::new();
    let mut total_fail = 0;
    let mut total_apply = 0;
    let mut pending_writes: Vec<(PathBuf, Vec<u8>, usize)> = Vec::new();
    // 写盘阶段失败的文件数。必须与「匹配阶段失败」分开计：`requireAll` 在**匹配阶段**
    // 失败时磁盘真的一个字节都没动（可以这么说），但**写盘阶段**失败意味着前面的文件
    // 已经落盘且无回滚（2026-12 对抗审查第十七轮 P1：旧文案在这时也说「未写入任何文件」，
    // 与磁盘相反，用户/模型会据此重试或不再核对）。
    let mut write_failed_files = 0usize;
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
            // **必须走原子写**（同目录临时文件 → rename 覆盖），不得直接 `tokio::fs::write`。
            //
            // 裸写在断电 / 看门狗强杀 / 磁盘满时会留下**半截文件**：一组批量编辑写到第 k 个
            // 文件时进程被杀，那个文件就成了 0 字节或半截源码，且无从回滚——`edit_file` 是
            // 改源码的主入口，这条路径损坏的代价是用户的工程本身。`write_file` 一直用原子写
            // （`crate::platform::text::write_atomic_async`），两个写工具在这一点上必须同口径；此前这里
            // 是唯一的例外，改一处漏一处的典型形态。
            //
            // 语义不变：rename 覆盖对「目标不存在」同样成立（会创建它），失败时临时文件被清理，
            // 目标保持原样——下面的失败报告与计数回滚照旧生效。
            if let Err(e) = crate::platform::text::write_atomic_async(&path, &bytes).await {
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
                write_failed_files += 1;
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
        if write_failed_files > 0 {
            // 磁盘处于**部分修改**状态：前面那些文件已经落盘、没有回滚。
            // 必须如实说，否则「未写入任何文件」会让人放弃核对已改的内容。
            format!(
                "✗ edit partially applied：requireAll=true，但写入阶段失败（{} 个文件已落盘，{} 个未落盘）。\
                 磁盘处于部分修改状态，请逐个核对已落盘的文件后再继续",
                files.len().saturating_sub(write_failed_files),
                write_failed_files
            )
        } else {
            format!(
                "✗ edit aborted：requireAll=true，{} 个失败，未写入任何文件",
                total_fail
            )
        }
    } else if total_fail > 0 {
        // 分两种：**有**成功的（要提醒它们已落盘，别整批重试）与**一处都没有**的
        // （要说清磁盘零改动）。
        //
        // 为什么必须分开（2026-11-05 生产库实测，同一会话里这条出现 33 次）：
        // `0 个应用，1 个失败；已应用的编辑已写入` 前半句说零处成功、后半句说
        // 「应用了的已写入」——0 个应用时后半句是空话，却让整句读起来自相矛盾。
        // 模型看到「已写入」会怀疑文件被改，去重新读文件或不敢重试；而真相是
        // 那段原文没找到、磁盘分毫未动。
        if total_apply == 0 {
            format!(
                "✗ edit failed：{} 个失败，**磁盘未改动**（一处都没应用成功）",
                total_fail
            )
        } else {
            format!(
                "✗ edit failed：{} 个应用，{} 个失败；已应用的编辑已写入",
                total_apply, total_fail
            )
        }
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
mod tests;
