//! AutoHotkey v2 **静态诊断**：内置 LSP 语言服务，把真实诊断报给模型。
//!
//! 两个入口，共用同一份判据与同一条 LSP 会话实现（[`client`]）：
//!
//! - **手动**：工具 `ahk_diagnostics`（[`run`]）——给一个 `.ahk` 文件或目录，返回
//!   `行:列 严重级 消息` 清单。
//! - **自动**：`write_file` / `edit_file` 改到 AHK 脚本之后，宿主自动跑一次并把结果**追加**
//!   到工具结果里（[`after_write`]）。这是「自动报告错误给 AI」的落点：模型不需要记得调
//!   任何工具，改完就看见语法错误。
//!
//! # 为什么住在工具层
//!
//! 它是工具的实现，不是基础设施：没有「别的地方也要用」的消费者。语言服务进程、路径收集、
//! 报告文案都在这一棵子树里，`tools::mod` 只在分发处调一行。
//!
//! # 为什么自动那一路是「追加」而不是「新消息」
//!
//! 诊断属于**那次写入**的结论。作为一条独立的工具结果发出去，会与写入结果分离成两条
//! 时序不定的消息（模型可能先读到诊断、后读到「写入失败」）；追加进同一个结果则天然
//! 有因果顺序，也不花额外的 token（本来就要给模型回一条结果）。
//!
//! # 明确不做
//!
//! - **不做常驻 server**：一个文件一个进程，用完即杀（理由见 `client` 模块文档）。
//! - **不改文件**：只读诊断。LSP 的 code action / 自动修复不在射程内——那会绕过
//!   `edit_file` 的原子写与改动记账，让「谁改了这个文件」失去唯一来源。
//! - **不主动监视文件**：`watch` 型自动检查会带来无界的后台开销与重复报告；判据是
//!   「写入动作」，它天然有界（模型写几次就检查几次）。

pub mod assets;
pub mod client;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::contracts::{ExecuteResponse, ToolDef};
use serde_json::{json, Value};

use super::ToolContext;
use client::{Diag, FileReport, Options, SEV_ERROR, SEV_HINT, SEV_WARNING};

/// 工具名（唯一来源：`tools::mod` 的分发、`BuiltinTools::builtin_defs`、文档都引它）。
pub const TOOL_NAME: &str = "ahk_diagnostics";

/// 认作 AutoHotkey 脚本的扩展名（上游 VS Code 扩展声明的三种）。
pub const AHK_EXTS: [&str; 3] = ["ahk", "ah2", "ahk2"];

/// 目录模式**默认**诊断多少个文件。
///
/// 实测单文件约 1.3 s（含进程启动），20 个约 26 s；再多就接近 `run_command` 的看门狗
/// 上限，而超时后模型只会重试。要更多就显式传 `max_files`。
const MAX_FILES_DEFAULT: usize = 20;
/// `max_files` 的硬上限（防止一次调用把上下文与时间同时撑爆）。
pub const MAX_FILES_HARD: usize = 50;
/// 目录扫描的**目录项**上限（内存有界：一个千万级目录不该先把 `Vec` 撑爆）。
const MAX_SCAN_ENTRIES: usize = 2000;
/// 目录递归深度（`.ahk` 项目一般都在两层以内；`Lib/` 与脚本同级）。
const MAX_DIR_DEPTH: usize = 2;
/// 自动诊断一次最多关心几个文件（一次 `edit_file` 极少同时改多个 `.ahk`）。
const MAX_AUTO_FILES: usize = 5;
/// 扫描时跳过的目录：既不是源码也不该被诊断。
const SKIP_DIRS: [&str; 6] = ["node_modules", "target", ".git", "dist", "build", ".tmp"];

/// 是否是被诊断覆盖的 AHK 脚本（扩展名不区分大小写）。
pub fn is_ahk(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .map(|e| AHK_EXTS.contains(&e.as_str()))
        .unwrap_or(false)
}

/// 工具定义。
///
/// 描述里必须点明四件事（`tools/desc_tests.rs` 那条教训：schema 允许但必然失败的组合
/// 要写在描述里）：`path` **必填**、可以给文件或目录、`min_severity` 默认隐藏 hint、
/// 需要 Node。别处不再抄一遍这些约束。
pub fn def() -> ToolDef {
    ToolDef {
        name: TOOL_NAME.into(),
        description:
            "对 AutoHotkey v2 脚本跑**静态诊断**（内置的语言服务/LSP），返回 `行:列 严重级 消息`：\
语法错误、未赋值变量、缺失的 `#Include`、参数个数不符等，一次给全，不需要真的执行脚本。\n\
**必填 `path`**：给一个 `.ahk` / `.ah2` / `.ahk2` 文件，或给一个目录（扫描两层找脚本，\
默认诊断 20 个、最多 50 个）。\n\
参数：`path`（必填）、`max_files`（目录模式诊断几个，缺省 20，上限 50）、\
`min_severity`（缺省 2 = 只报错误与警告；3 连 info、4 连 hint 一起报——hint 多是\
「这个符号只在这里用到」这类噪音）。\n\
返回里会写明隐藏了多少条低于阈值的诊断；「无诊断」与「超时未判定」是两种不同结论，\
后者会明确标出。\n\
**写完 `.ahk` 之后宿主已经自动跑过一次并把结果接在写入结果后面**，所以通常不必手动调；\
要查没有改动过的文件，或要看 hint，才用它。\n\
需要 Node ≥ 18（语言服务是 Node 程序；缺失时工具会如实报「无法启动」而不是返回空诊断）。"
                .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "AHK 脚本文件或包含脚本的目录（相对路径基于会话 cwd）"
                },
                "max_files": {
                    "type": "integer",
                    "description": format!(
                        "目录模式最多诊断几个文件（缺省 {MAX_FILES_DEFAULT}，上限 {MAX_FILES_HARD}）"
                    )
                },
                "min_severity": {
                    "type": "integer",
                    "description": "只报不高于该级别的诊断：1 仅错误 / 2 错误+警告（缺省）/ 3 再加 info / 4 再加 hint"
                }
            },
            "required": ["path"]
        }),
    }
}

/// 手动入口：`ahk_diagnostics`。
pub async fn run(ctx: &ToolContext, args: &Value) -> ExecuteResponse {
    let Some(raw) = args.get("path").and_then(Value::as_str) else {
        return ExecuteResponse::err(
            "缺少 path 参数（**必填**）：给一个 .ahk 文件，或给一个包含 .ahk 的目录",
        );
    };
    let max_files = args
        .get("max_files")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_FILES_HARD))
        .unwrap_or(MAX_FILES_DEFAULT);
    let min_severity = args
        .get("min_severity")
        .and_then(Value::as_u64)
        .map(|n| (n as u8).clamp(SEV_ERROR, SEV_HINT))
        .unwrap_or(SEV_WARNING);
    let target = resolve(ctx.cwd(), raw);
    // **目录遍历要进线程池**（2026-12 审查 P2）：`collect` 内的 `walk` 是同步 `std::fs::read_dir`
    // 递归（上限 2000 项、深 2），在网络盘上可达数秒；它原本直接占着 Tokio worker 线程。
    // `read_file` 的行范围、`list_dir` 的逐项元数据同一个问题，三处一并修正。
    let target2 = target.clone();
    let (files, skipped) =
        match tokio::task::spawn_blocking(move || collect(&target2, max_files)).await {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => return ExecuteResponse::err(e),
            // `JoinError` 单独报：压成「路径不存在」会让模型去查一个根本没问题的目录。
            Err(e) => {
                return ExecuteResponse::err(format!(
                    "收集脚本时后台任务失败: {e}（路径: {}）",
                    target.display()
                ))
            }
        };
    if files.is_empty() {
        return ExecuteResponse::err(format!(
            "没有找到 AHK 脚本：{}（认的扩展名：{}）",
            target.display(),
            AHK_EXTS.join(" / ")
        ));
    }
    let opts = Options {
        max_files,
        min_severity,
        ..Options::default()
    };
    let reports = match diagnose(&files, &opts, ctx).await {
        Ok(r) => r,
        Err(e) => return ExecuteResponse::err(e),
    };
    ExecuteResponse::ok(render(&reports, min_severity, skipped))
}

/// 自动入口：写类工具成功后追加诊断。
///
/// 返回 `true` 表示向 `resp.output` 追加了内容（测试据此断言「真的接上了」）。
///
/// 判据全部是**可查事实**，不猜意图：
/// - 工具名是 `write_file` / `edit_file`；
/// - 结果为成功（`ok:true`）——失败的写入没有落盘，诊断的是旧内容，报出来只会误导；
/// - 被改的路径是 AHK 脚本（[`is_ahk`]）；
/// - `dryRun` 不诊断（什么都没写）。
pub async fn after_write(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
    resp: &mut ExecuteResponse,
) -> bool {
    if !resp.ok {
        return false;
    }
    let paths = touched_ahk_paths(ctx.cwd(), tool, args);
    if paths.is_empty() {
        return false;
    }
    let opts = Options {
        max_files: paths.len(),
        ..Options::default()
    };
    let text = match diagnose(&paths, &opts, ctx).await {
        Ok(reports) => render_auto(&reports),
        Err(e) => format!("\n── AHK 诊断未能执行 ──\n  {e}"),
    };
    let merged = match resp.output.take() {
        Some(prev) => format!("{prev}\n{text}"),
        None => text,
    };
    resp.output = Some(merged);
    true
}

/// 从写类工具的参数里取出「被写的 AHK 脚本」（去重、按参数顺序）。
fn touched_ahk_paths(cwd: &Path, tool: &str, args: &Value) -> Vec<PathBuf> {
    let mut raw: Vec<&str> = Vec::new();
    match tool {
        "write_file" => {
            if let Some(p) = args.get("path").and_then(Value::as_str) {
                raw.push(p);
            }
        }
        "edit_file" => {
            // dryRun：磁盘零改动，诊断旧的没意义。
            let dry = args
                .get("options")
                .and_then(|o| o.get("dryRun"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if dry {
                return Vec::new();
            }
            if let Some(fs) = args.get("files").and_then(Value::as_array) {
                for f in fs {
                    if let Some(p) = f.get("path").and_then(Value::as_str) {
                        raw.push(p);
                    }
                }
            } else if let Some(p) = args.get("path").and_then(Value::as_str) {
                raw.push(p);
            }
        }
        _ => return Vec::new(),
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for p in raw {
        let path = resolve(cwd, p.trim_start_matches('@'));
        if !is_ahk(&path) {
            continue;
        }
        if seen.insert(path.clone()) {
            out.push(path);
        }
        if out.len() >= MAX_AUTO_FILES {
            break;
        }
    }
    out
}

/// 相对路径按会话 cwd 解析（与 `read_file` / `write_file` 同口径）。
fn resolve(cwd: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        cwd.join(p)
    }
}

/// 收集要诊断的文件。返回 `(文件清单, 因上限没纳入的脚本数)`。
///
/// 单个文件直接返回它（**不检查扩展名**：模型明确点名了一个文件，按它说的做，
/// 报「不是 .ahk」比不做更有用——真正读不出来时 LSP 会给出诊断）。
fn collect(target: &Path, max_files: usize) -> Result<(Vec<PathBuf>, usize), String> {
    let meta = std::fs::metadata(target)
        .map_err(|e| format!("路径不存在或不可访问: {}（{e}）", target.display()))?;
    if meta.is_file() {
        return Ok((vec![target.to_path_buf()], 0));
    }
    if !meta.is_dir() {
        return Err(format!("不是文件也不是目录: {}", target.display()));
    }
    let mut files = Vec::new();
    let mut scanned = 0usize;
    walk(target, 0, &mut files, &mut scanned);
    files.sort();
    let total = files.len();
    files.truncate(max_files);
    Ok((files, total.saturating_sub(max_files)))
}

/// 有界目录遍历：深度、目录项数、结果数三重上限。
fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, scanned: &mut usize) {
    if depth > MAX_DIR_DEPTH || *scanned >= MAX_SCAN_ENTRIES || out.len() >= MAX_FILES_HARD {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in rd.flatten() {
        *scanned += 1;
        if *scanned >= MAX_SCAN_ENTRIES || out.len() >= MAX_FILES_HARD {
            return;
        }
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    subdirs.push(path);
                }
            }
            Ok(t) if t.is_file() && is_ahk(&path) => out.push(path),
            _ => {}
        }
    }
    for d in subdirs {
        walk(&d, depth + 1, out, scanned);
    }
}

/// 跑一次诊断，带取消响应（用户点「停止」时立刻返回，不空等进程）。
async fn diagnose(
    paths: &[PathBuf],
    opts: &Options,
    ctx: &ToolContext,
) -> Result<Vec<FileReport>, String> {
    let server = assets::ensure_bundle().await?;
    tokio::select! {
        r = client::diagnose(&server, paths, opts) => r,
        _ = ctx.cancelled() => Err("已取消：AHK 诊断被用户中断".to_string()),
    }
}

/// 手动调用的报告正文。
fn render(reports: &[FileReport], min_severity: u8, skipped: usize) -> String {
    let mut out = String::new();
    let errors: usize = reports
        .iter()
        .flat_map(|r| r.diags.iter())
        .filter(|d| d.severity <= SEV_ERROR)
        .count();
    let warns: usize = reports
        .iter()
        .flat_map(|r| r.diags.iter())
        .filter(|d| d.severity == SEV_WARNING)
        .count();
    let timed_out = reports.iter().filter(|r| r.timed_out).count();
    // 「已跳过」与「未判定」与「无诊断」是**三档**，不得合并（见 `FileReport::skipped`）。
    let skipped_big = reports.iter().filter(|r| r.skipped.is_some()).count();
    out.push_str(&format!(
        "AHK 诊断（AutoHotkey v2 语言服务 {}）：{} 个文件，{} 个错误、{} 个警告",
        assets::server_version(),
        reports.len(),
        errors,
        warns
    ));
    if timed_out > 0 {
        out.push_str(&format!("；{timed_out} 个文件**未判定**（超时）"));
    }
    if skipped_big > 0 {
        out.push_str(&format!("；{skipped_big} 个文件**已跳过**（超过大小上限）"));
    }
    if skipped > 0 {
        out.push_str(&format!("；另有 {skipped} 个脚本因 max_files 上限未纳入"));
    }
    out.push('\n');
    for r in reports {
        out.push_str(&format!("── {} ──\n", display_name(&r.path)));
        push_body(&mut out, r, min_severity, "  ");
    }
    out.trim_end().to_string()
}

/// 自动追加上去的报告正文（更紧凑：没有单个文件名时也给出来源）。
///
/// 标题里直接点名「有错误的文件数」：这段文字接在写入结果后面，模型往往只扫一眼开头——
/// 有错误这个事实必须出现在第一行，而不是埋在下面的清单里。
fn render_auto(reports: &[FileReport]) -> String {
    let with_errors = reports.iter().filter(|r| r.has_error()).count();
    let mut out = if with_errors > 0 {
        format!("── AHK 诊断（自动，LSP）：{with_errors} 个文件有错误 ──\n")
    } else {
        "── AHK 诊断（自动，LSP）：无错误 ──\n".to_string()
    };
    for r in reports {
        if reports.len() > 1 {
            out.push_str(&format!("── {} ──\n", display_name(&r.path)));
        }
        push_body(&mut out, r, SEV_WARNING, "  ");
    }
    out.trim_end().to_string()
}

/// 一个文件最多逐条列出多少条诊断。
///
/// 上限的理由是**上下文有界**：一个炸掉的 5000 行脚本能一口气报出几百条（同一处语法错
/// 会连出一串），全列出来会把一条工具结果撑成几十 KB，而模型只需要知道「哪里错、错多少」。
/// 超过就截断并写明还有多少条——**计数仍算全部**，不是只算列出的那些。
const MAX_LISTED: usize = 30;

/// 一个文件的诊断明细（两种入口共用，避免「同一个文件两处文案」）。
fn push_body(out: &mut String, r: &FileReport, min_severity: u8, indent: &str) {
    if let Some(reason) = &r.skipped {
        out.push_str(&format!(
            "{indent}⚠ 已跳过：{reason}（**这不等于「没有错误」**，只是没有分析）\n"
        ));
        return;
    }
    if r.timed_out {
        out.push_str(&format!(
            "{indent}⚠ 超时未判定：语言服务没有在时限内给出该文件的诊断结果（**这不等于「没有错误」**）\n"
        ));
        return;
    }
    if r.diags.is_empty() {
        out.push_str(&format!("{indent}无诊断"));
        push_hidden(out, r.hidden, min_severity);
        out.push('\n');
        return;
    }
    let errors = r.diags.iter().filter(|d| d.severity <= SEV_ERROR).count();
    let warns = r.diags.iter().filter(|d| d.severity == SEV_WARNING).count();
    let others = r.diags.len() - errors - warns;
    let mut head = format!("{indent}{errors} 个错误、{warns} 个警告");
    if others > 0 {
        head.push_str(&format!("、{others} 条低级别提示"));
    }
    out.push_str(&head);
    push_hidden(out, r.hidden, min_severity);
    out.push('\n');
    for d in r.diags.iter().take(MAX_LISTED) {
        out.push_str(&format!("{indent}{}", line(d)));
        out.push('\n');
    }
    if r.diags.len() > MAX_LISTED {
        out.push_str(&format!(
            "{indent}…另有 {} 条未逐条列出（上面的计数仍算全部）\n",
            r.diags.len() - MAX_LISTED
        ));
    }
}

fn push_hidden(out: &mut String, hidden: usize, min_severity: u8) {
    if hidden == 0 {
        return;
    }
    let hint = if min_severity < SEV_HINT {
        format!("（另有 {hidden} 条 hint 已隐藏，min_severity=4 可查看）")
    } else {
        format!("（另有 {hidden} 条被 min_severity 隐藏）")
    };
    out.push_str(&hint);
}

/// 一条诊断的呈现：`行:列  严重级  消息[  (code)]`。
fn line(d: &Diag) -> String {
    let code = d
        .code
        .as_ref()
        .map(|c| format!("  ({c})"))
        .unwrap_or_default();
    format!(
        "{:>6}:{:<4} {:<8} {}{}",
        d.line,
        d.col,
        d.severity_label(),
        d.message,
        code
    )
}

/// 报告里显示的文件名：能取到就拿文件名，取不到就整条路径。
fn display_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| p.display().to_string())
}

#[cfg(test)]
mod tests;
