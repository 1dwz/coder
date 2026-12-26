//! `search_code`：在工作目录（或指定子树）内逐行搜索**字面子串**（可多个取或）。
//!
//! 为什么要有它：`read_file` 只能读单个文件、`list_dir` 只看一层目录、`run_command` 虽能跑
//! `Select-String` / `rg` 但依赖外部程序与 shell 语法（输出格式还随平台而异）。而「某个符号 /
//! 字符串出现在哪」是模型最高频的动作，值得一个自带实现、跨平台、输出稳定且**有界**的入口。
//!
//! # 五条硬约束（改动前必读）
//!
//! 1. **有界**。结果条数、扫描文件数、单文件大小、单行长度、**输出总字节**各有上限，触到上限
//!    **如实报告**而不是无限展开——工具结果会落库并进入后续每一轮请求（与 `fs::MAX_READ_BYTES`
//!    同一考虑）。
//! 2. **不做正则**，但**做多个字面串的 OR**（`patterns`）：正则要引新依赖（`regex` 不在本仓依赖
//!    里），而模型真正要的是「同时找几个词」，OR 就够。旧版只收单条 `pattern` 时，模型按正则
//!    习惯写 `"a|b"` 会一条也匹不到，于是转去跑 `Select-String`（用户报的现象）。
//!    需要真正则时用 `run_command` + `Select-String -Pattern`。
//! 3. **命中行与上下文行分开计数**（`context`）：`max_results` 与「匹配 N 处」按**命中行**计，
//!    字节上限按**全部输出行**计。拿 `hits.len()` 当命中数会在带 context 时虚报，
//!    并使外层按条数早退时误删后续文件。
//! 4. **阻塞工作放进线程池**（`spawn_blocking`）。7x24 服务上，一次几千文件的遍历不能占着
//!    async 执行器，否则同进程的其它任务（SSE 流、别的 run）全被拖住。
//! 5. **跳过噪声目录**（`target` / `node_modules` / `.git` …）。它们在真实项目里占绝大多数体积，
//!    而用户几乎从不搜它们；跳过与「上限」共同保证单次搜索的开销可预测。
//!    显式把 `path` 指向其中一个目录时仍然搜它（见 [`run`]）。

use std::path::{Path, PathBuf};

use crate::contracts::{ExecuteResponse, ToolDef};
use serde_json::json;

use super::ToolContext;

/// 返回条数的硬上限（`max_results` 参数不得超过它）。
pub(crate) const MAX_RESULTS: usize = 1000;

/// `max_results` 缺省值：够覆盖「定位一处改动涉及的文件」，又不至于把上下文顶穿。
pub(crate) const DEFAULT_MAX_RESULTS: usize = 100;

/// 单文件扫描上限（字节）。超过即跳过并计入统计——一个大日志/大 JSON 不该拖死一轮搜索。
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// 单次搜索扫描的文件数上限：在超大目录树上（例如用户误把 `path` 指向盘根）给出确定的上界。
const MAX_FILES_SCANNED: usize = 4000;

/// 单行输出上限（字符）。压缩过的 js/css 可能一行几十万字符。
const MAX_LINE_CHARS: usize = 300;

/// 单次搜索输出的**字节上限**（与 `run_command` 的 50KB 同量级）。
///
/// 为何需要：`max_results` 只限**条数**，而 `context` 把每条展成最多 41 行。
/// 1000 条 × 41 行 × 300 字符合法上可达 12 MB，一条工具结果就能把上下文顶穿（
/// 并落库）。命中条数与行数字符两者都要有界，后者靠本上限兜。
const MAX_OUTPUT_BYTES: usize = 48 * 1024;

/// 递归时跳过的目录名（**按目录名整名匹配**，不做模糊）。
///
/// 依赖目录、构建产物与版本库元数据都在其中：搜它们只会把真正要看的代码挤出结果窗口。
pub const SKIP_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
    ".cache",
];

pub fn def() -> ToolDef {
    ToolDef {
        name: "search_code".into(),
        description: "按内容搜索工作目录里的文件，返回「文件:行号: 内容」的匹配清单。\n\
                      用途：定位某个函数/变量/字符串/报错文本出现在哪些文件，比逐个 read_file 快得多。\n\
                      **必填一项搜索词**：`pattern`（单个）或 `patterns`（多个，OR）。两个都不给会直接报错。\n\
                      • pattern 是**字面子串**，不是正则（`(` `[` `*` 都按普通字符处理）；大小写默认不敏感（case_sensitive=true 可开启）。\n\
                      • 要「同时搜几个词」（相当于 `a|b|c` 那种或）用 patterns 数组，不用正则，也不必改去 run_command 跑 Select-String。\n\
                      • 想看命中处的**上下文**用 context（前后各 N 行，带行号），不用拿到行号后再去 shell 里切文件。\n\
                      • path 省略时从工作目录递归搜索，也可以指向单个文件或某个子目录。\n\
                      • include 可选：按文件名（含 `/` 时按相对路径）做通配过滤，支持 `*` 与 `?`，多个用逗号分隔，如 `*.rs` 或 `src/*,*.toml`。\n\
                      • 自动跳过噪声目录（.git / node_modules / target / dist / build / .venv / __pycache__ 等）、二进制文件与超过 2MB 的文件；跳过数量会在结果末尾如实说明。\n\
                      • 上限：结果默认 100 条（max_results 最多 1000）、最多扫描 4000 个文件；触到上限会标注「已达上限」。\n\
                      • 要读完整文件再用 read_file（可带 start_line / end_line 只取一段）。"
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "要搜索的字面子串（不是正则）。与 patterns 可只给一个，都给则合并取或"},
                "patterns": {"type": "array", "items": {"type": "string"}, "description": "多个字面子串，命中任一即算匹配（OR，取代正则的 a|b|c），最多 16 个"},
                "context": {"type": "integer", "description": "每个命中附带前后各 N 行（0-20，默认 0），输出用 - 分隔行号"},
                "path": {"type": "string", "description": "搜索范围：相对工作目录的目录或文件（默认 .，即整个工作目录）"},
                "include": {"type": "string", "description": "文件名/相对路径通配过滤，如 *.rs；多个用逗号分隔（可省略）"},
                "case_sensitive": {"type": "boolean", "description": "是否区分大小写，默认 false"},
                "max_results": {"type": "integer", "description": "最多返回多少条匹配，默认 100，最多 1000"}
            },
            "required": []
        }),
    }
}

/// `patterns` 的条目上限：再多就该拆成两次搜索了（一次搜索的输出一条条都要进上下文）。
const MAX_PATTERNS: usize = 16;

/// `context` 的上限（行）：20 行足够看清一个函数，再大就是「用 read_file 读文件」的活。
pub(crate) const MAX_CONTEXT_LINES: usize = 20;

/// 一次搜索的规范化入参（`include` 已拆成模式列表，避免每层递归重复拆分）。
struct Query {
    root: PathBuf,
    /// 一个或多个字面子串，**命中任一即算匹配**（OR）。至少一条（`run` 入口保证）。
    needles: Vec<String>,
    /// 每个命中附带的前后行数（已钳位到 [`MAX_CONTEXT_LINES`]）。
    context: usize,
    /// 非空时逐条匹配「文件名或相对路径」，全部不匹配即跳过该文件。
    include: Vec<String>,
    case_sensitive: bool,
    max_results: usize,
}

impl Query {
    /// 人读的模式串（标题 / 空结果提示用）：多条用 ` | ` 连接。
    fn label(&self) -> String {
        self.needles.join(" | ")
    }
}

/// 扫描过程的统计量：结果末尾要**如实**把这些数报给模型（跳过 ≠ 没有匹配）。
#[derive(Default)]
struct Stats {
    /// 实际读过内容的文件数（不含跳过的）。
    files: usize,
    /// 因命中噪声目录名而跳过的目录数。
    dirs_skipped: usize,
    /// 跳过的文件数（二进制或超过大小上限）。
    files_skipped: usize,
    /// **看过的文件总数**（含被跳过的）：早退判据用它。
    ///
    /// 为何不能只看 `files`（2026-12 对抗审查第十七轮 P2）：`files` 只在「真的按文本
    /// 读进去了」之后才自增，于是 `MAX_FILES_SCANNED` 对「超大文件 / 二进制 / 读不出来」
    /// 这三类**根本不计名额**——一棵全是二进制的目录树可以一直扫下去，墙钟无界，
    /// 而结果里还会显示「扫描了 0 个文件」，与 description 说的「最多 4000 个文件」相反。
    visited: usize,
    /// 读不出来的条目数（权限、链接失效等）。
    unreadable: usize,
    /// 触到上限（结果条数或扫描文件数）→ 结果可能不完整。
    capped: bool,
    /// 被取消（用户中止 run）。
    cancelled: bool,
    /// 超出 [`MAX_PATTERNS`] 而被丢弃的模式数（必须报出，否则「少了一个词」不可发现）。
    patterns_dropped: usize,
    /// 输出触到 [`MAX_OUTPUT_BYTES`]（与「触到条数上限」是两回事，分开报）。
    output_capped: bool,
    /// **命中行数**（不含 context 带出的上下文行）：`max_results` 与「匹配 N 处」都以它为准。
    /// 用 `hits.len()` 当命中数会在带 context 时虚报（一条命中能排 41 行）。
    matched: usize,
    /// 被 [`MAX_LINE_CHARS`] 截过长度的输出行数。
    ///
    /// 逐行截断是**静默**的：不报出来，模型会拿半行源码去 `edit_file`，
    /// 或者以为「匹配就在 `…` 那个位置」。pi 的 grep 同样统计这个数量并给出
    /// 「Some lines truncated to 500 chars. Use read tool to see full lines」。
    lines_clamped: usize,
}

pub async fn run(ctx: &ToolContext, args: &serde_json::Value) -> ExecuteResponse {
    // pattern 与 patterns 可只给一个，都给则合并（去重）取或。
    // 为何要接受两者：模型反复写 `"a|b|c"` 到 pattern 里（正则习惯），旧实现会当成
    // 一个整串去匹，结果是「未找到」——而它接下去就转去跑 Select-String 了。
    let mut needles: Vec<String> = Vec::new();
    let mut dropped = 0usize;
    if let Some(p) = args.get("pattern").and_then(|v| v.as_str()) {
        let t = p.trim();
        if !t.is_empty() {
            needles.push(t.to_string());
        }
    }
    if let Some(arr) = args.get("patterns").and_then(|v| v.as_array()) {
        for v in arr {
            let Some(t) = v.as_str().map(str::trim) else {
                continue;
            };
            if t.is_empty() {
                continue;
            }
            if needles.len() >= MAX_PATTERNS {
                dropped += 1;
                continue;
            }
            needles.push(t.to_string());
        }
    }
    // 去重（不区分大小写时重复模式只会让命中行重复输出，不增加信息；
    // case_sensitive=true 时 `Error` 与 `error` 是不同模式，不得被去重吞掉）
    let case_sensitive = args
        .get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut seen: Vec<String> = Vec::new();
    needles.retain(|n| {
        let k = if case_sensitive {
            n.clone()
        } else {
            n.to_lowercase()
        };
        if seen.contains(&k) {
            false
        } else {
            seen.push(k);
            true
        }
    });
    if needles.is_empty() {
        return ExecuteResponse::err(
            "缺少 pattern：要搜的是一段字面文本（多个词用 patterns 数组）",
        );
    }
    // `context`：缺省 0（不带上文）；负数**报错**而不是静默当 0（2026-11-17）。
    //
    // 旧写法 `.filter(|n| *n > 0).unwrap_or(0)` 把 `context: -1` 变成「不带上文」，
    // 而命中行照常返回——用户以为自己要了前后各 1 行，拿到的是没有上下文的行，
    // 回执里没有任何线索。与 `edit_file` 的 `occurrence: 0` 同一族：一个参数被另一层
    // 改写成**另一种含义**。超上限仍钳到 `MAX_CONTEXT_LINES`——钳制保留方向，
    // 改写会反转语义，两者不是一回事。
    let context = match args.get("context").and_then(|v| v.as_i64()) {
        None => 0,
        Some(n) if n < 0 => {
            return ExecuteResponse::err(format!(
                "context 不能为负数（收到 {n}）：它表示每个命中前后各带几行，0 或省略 = 不带上文。"
            ))
        }
        Some(n) => (n as usize).min(MAX_CONTEXT_LINES),
    };
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let include: Vec<String> = args
        .get("include")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_MAX_RESULTS as u64)
        .clamp(1, MAX_RESULTS as u64) as usize;

    let cwd = ctx.cwd().to_path_buf();
    let root = super::fs::resolve_path(&cwd, rel);
    if !root.exists() {
        return ExecuteResponse::err(format!("路径不存在: {}", root.display()));
    }
    let query = Query {
        root,
        needles,
        context,
        include,
        case_sensitive,
        max_results,
    };
    // 遍历与逐行匹配都是阻塞 IO：搬到阻塞线程池，别占着 async 执行器（见模块文档第 4 条）。
    let ctx = ctx.clone();
    match tokio::task::spawn_blocking(move || run_blocking(&cwd, &query, dropped, &ctx)).await {
        Ok(resp) => resp,
        Err(e) => ExecuteResponse::err(format!("搜索任务异常终止: {e}")),
    }
}

fn run_blocking(
    cwd: &Path,
    q: &Query,
    patterns_dropped: usize,
    ctx: &ToolContext,
) -> ExecuteResponse {
    let needles: Vec<String> = if q.case_sensitive {
        q.needles.clone()
    } else {
        q.needles.iter().map(|s| s.to_lowercase()).collect()
    };
    let mut hits: Vec<String> = Vec::new();
    let mut files_matched: Vec<String> = Vec::new();
    let mut stats = Stats {
        patterns_dropped,
        ..Stats::default()
    };

    if q.root.is_file() {
        scan_file(
            cwd,
            &q.root,
            q,
            &needles,
            &mut hits,
            &mut files_matched,
            &mut stats,
        );
    } else {
        // 显式给出的根目录**不套用**跳过名单（用户指到 target/ 就是要搜它），逐层下降时才套用。
        let mut stack: Vec<PathBuf> = vec![q.root.clone()];
        'walk: while let Some(dir) = stack.pop() {
            if ctx.is_cancelled() {
                stats.cancelled = true;
                break;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                stats.unreadable += 1;
                continue;
            };
            let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
            entries.sort();
            let mut subdirs: Vec<PathBuf> = Vec::new();
            for path in entries {
                // `symlink_metadata`：不跟随链接。指向目录的链接一律**不下钻**，避免自指循环。
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    stats.unreadable += 1;
                    continue;
                };
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if meta.is_dir() {
                    if SKIP_DIRS.contains(&name.as_str()) {
                        stats.dirs_skipped += 1;
                    } else {
                        subdirs.push(path);
                    }
                    continue;
                }
                if !include_matches(&q.include, cwd, &path) {
                    continue;
                }
                scan_file(
                    cwd,
                    &path,
                    q,
                    &needles,
                    &mut hits,
                    &mut files_matched,
                    &mut stats,
                );
                if stats.matched >= q.max_results || stats.visited >= MAX_FILES_SCANNED {
                    // 外层只按**命中数**与**扫描文件数**早退；不能用 hits.len()（带 context 时
                    // 一个文件就能把输出行数顶过 max_results，使后续文件全部被误删）。
                    // 两个上限都表示「结果不完整」，都要标 capped。
                    stats.capped = true;
                    break 'walk;
                }
            }
            // 逆序入栈：`pop` 出来的顺序才是字典序（栈是后进先出）。
            for d in subdirs.into_iter().rev() {
                stack.push(d);
            }
        }
    }

    ExecuteResponse::ok(render(q, &hits, &files_matched, &stats))
}

/// 结果正文 + 尾部统计。**跳过与截断必须写出来**：否则模型会把「没搜到」当成「不存在」。
fn render(q: &Query, hits: &[String], files_matched: &[String], stats: &Stats) -> String {
    let body = if hits.is_empty() {
        // **「没搜到」不等于「没有」**：确有文件被跳过（二进制 / 超 2MB）或有目录
        // 被跳过时，结论必须留余地——匹配可能就在那些**根本没读过**的文件里。
        //
        // 旧实现无条件写「未找到」，跳过信息埋在尾部的统计里；模型读到的第一句就是
        // 一句可能为假的断言，容易据此断定「代码里没有这个符号」并换方向重做。
        // 与 `7x24服务器标准` 的「读不到 ≠ 0」是同一条纪律。
        let incomplete = stats.files_skipped > 0 || stats.dirs_skipped > 0 || stats.unreadable > 0;
        if incomplete {
            format!(
                "未搜完：已搜过的文件里没有 {:?}，但有文件/目录被跳过（详见下方统计）——\
                 这不代表它不存在，可能就在没读过的那部分里。",
                q.label()
            )
        } else {
            format!("未找到 {:?}。", q.label())
        }
    } else {
        hits.join("\n")
    };
    let mut notes = vec![format!(
        "匹配 {} 处（输出 {} 行），涉及 {} 个文件；实际扫描 {} 个文件",
        stats.matched,
        hits.len(),
        files_matched.len(),
        stats.files
    )];
    if q.needles.len() > 1 {
        notes.push(format!(
            "共 {} 个模式（OR）：{}",
            q.needles.len(),
            q.label()
        ));
    }
    if stats.patterns_dropped > 0 {
        notes.push(format!(
            "patterns 超出 {} 个上限，丢弃了 {} 个（请拆成两次搜索）",
            MAX_PATTERNS, stats.patterns_dropped
        ));
    }
    if q.context > 0 {
        notes.push(format!("每个命中附带前后各 {} 行", q.context));
    }
    if stats.dirs_skipped > 0 {
        notes.push(format!(
            "跳过 {} 个噪声目录（{} 等）",
            stats.dirs_skipped,
            SKIP_DIRS[..4].join(" / ")
        ));
    }
    if stats.files_skipped > 0 {
        notes.push(format!(
            "跳过 {} 个二进制或超过 {}MB 的文件",
            stats.files_skipped,
            MAX_FILE_BYTES / (1024 * 1024)
        ));
    }
    if stats.unreadable > 0 {
        notes.push(format!(
            "{} 个条目读取失败（权限或链接失效）",
            stats.unreadable
        ));
    }
    if stats.capped {
        // **恰好等于上限也算触到上限**：`matched == max_results` 时「就这么多」与
        // 「后面还有」必须可区分（与 `list_dir` / `tools::limit` 同一口径）。
        notes.push(format!(
            "已达上限（结果上限 {} 条 / 扫描上限 {} 个文件），可能还有更多匹配——\
             请缩小 path 或 include 后重试，或把 max_results 调到 {}",
            q.max_results,
            MAX_FILES_SCANNED,
            (q.max_results * 2).min(MAX_RESULTS)
        ));
    }
    if stats.lines_clamped > 0 {
        // 逐行截断必须报出来：模型拿到的是半行源码，不能让它以为那就是整行。
        notes.push(format!(
            "有 {} 行超过 {} 字符已截断（末尾的 `…` 不是原文）；要看完整行用 read_file 定位该行区间",
            stats.lines_clamped, MAX_LINE_CHARS
        ));
    }
    if stats.output_capped {
        notes.push(format!(
            "输出已达字节上限 {}（条数未满，是 context 把每条展长了），后续匹配本次未列出——\
             降低 context 或 max_results，或缩小 path 分批搜",
            crate::tools::limit::fmt_size(MAX_OUTPUT_BYTES)
        ));
    }
    if stats.cancelled {
        notes.push("搜索被中止（任务已取消），结果不完整".to_string());
    }
    format!("{body}\n—— {}.", notes.join("；"))
}

/// 收集一次文件扫描：逐行匹配（命中任一模式即算），按需要附带上下文行。
///
/// 上限判定写在这里（`hits.len() >= max_results` 立即返回）：否则一个大文件里的几万条命中
/// 会先把内存吃满，再被外层事后截断。
///
/// `context > 0` 时按 grep 的做法把相邻命中**合并成一个区间**输出（重叠的上下文不重复列出，
/// 否则两次相邻命中会把中间那段印两遗），命中行用 `:` 分隔行号、上下文行用 `-`。
/// `context == 0` 时输出与旧实现逐字节一致（不拆行、不加重叠计算）。
fn scan_file(
    cwd: &Path,
    path: &Path,
    q: &Query,
    needles: &[String],
    hits: &mut Vec<String>,
    files_matched: &mut Vec<String>,
    stats: &mut Stats,
) {
    let Ok(meta) = std::fs::metadata(path) else {
        stats.unreadable += 1;
        stats.visited += 1;
        return;
    };
    if !meta.is_file() {
        return;
    }
    // 看过就算一个名额（不管后面会不会被跳过）——`MAX_FILES_SCANNED` 保的是**墙钟**，
    // 而「跳过一个」同样要付一次 metadata + 目录遍历的代价。
    stats.visited += 1;
    if meta.len() > MAX_FILE_BYTES {
        stats.files_skipped += 1;
        return;
    }
    let Ok(bytes) = std::fs::read(path) else {
        stats.unreadable += 1;
        return;
    };
    if bytes.contains(&0) {
        // NUL 字节 = 二进制。与 `read_file` / `edit_file` 同一口径：不当文本处理。
        stats.files_skipped += 1;
        return;
    }
    stats.files += 1;
    // UTF-8 走零拷贝快路径；否则交给统一解码入口（GBK / UTF-16 等，与 mcp.json 同一实现）。
    let text = match String::from_utf8(bytes) {
        Ok(t) => t,
        Err(e) => crate::platform::encoding::decode_file_bytes(e.as_bytes()).text,
    };
    let shown = display_path(cwd, path);
    let hit = |line: &str| -> bool {
        if q.case_sensitive {
            needles.iter().any(|n| line.contains(n.as_str()))
        } else {
            let low = line.to_lowercase();
            needles.iter().any(|n| low.contains(n.as_str()))
        }
    };
    // 无上下文：保持旧路径（逐行吐，不先把整文件收进 Vec）。
    if q.context == 0 {
        let mut noted = false;
        for (idx, line) in text.lines().enumerate() {
            if !hit(line) {
                continue;
            }
            if !noted {
                noted = true;
                files_matched.push(shown.clone());
            }
            stats.matched += 1;
            let (body, clamped) = summarize_line(line);
            if clamped {
                stats.lines_clamped += 1;
            }
            hits.push(format!("{}:{}: {}", shown, idx + 1, body));
            if output_full(hits, stats) {
                return;
            }
            if stats.matched >= q.max_results {
                // 触到结果上限：标记「可能还有更多」，否则模型会把「只搜到 100 条」
                // 当成「世界上只有 100 条」。
                stats.capped = true;
                return;
            }
        }
        return;
    }
    // 带上下文：先要随机访问行，因此收一次行数组（单文件已限 2MB，行数组可控）。
    let lines: Vec<&str> = text.lines().collect();
    let mark: Vec<usize> = (0..lines.len()).filter(|&i| hit(lines[i])).collect();
    if mark.is_empty() {
        return;
    }
    files_matched.push(shown.clone());
    // 合并重叠区间（以行下标范围计）：相邻两次命中的上下文不得重复印两遗。
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for &i in &mark {
        let lo = i.saturating_sub(q.context);
        let hi = (i + q.context).min(lines.len() - 1);
        match groups.last_mut() {
            // 前一组已越到本组的上下文起点之后 → 重叠，合并；否则开新组
            Some((_, ghi)) if *ghi + 1 >= lo => {
                *ghi = (*ghi).max(hi);
            }
            _ => groups.push((lo, hi)),
        }
    }
    let hitset: std::collections::HashSet<usize> = mark.iter().copied().collect();
    for (lo, hi) in groups {
        // 窗口内逐行输出：用 iter().enumerate() 而非下标循环（clippy::needless_range_loop），
        // 行号仍取全局 `lo + off`，保持与原语义逐字节一致。
        for (off, content) in lines[lo..=hi].iter().enumerate() {
            let i = lo + off;
            // 命中行用 `:`（与无上下文时逐字节同形），上下文行用 grep 风格的 `-`
            let sep = if hitset.contains(&i) { ':' } else { '-' };
            if sep == ':' {
                stats.matched += 1;
            }
            let (body, clamped) = summarize_line(content);
            if clamped {
                stats.lines_clamped += 1;
            }
            hits.push(format!("{}:{}{} {}", shown, i + 1, sep, body));
            // 上限两个各自独立：条数按**命中行**计（上下文行不占名额），
            // 体积按全部输出行计。两者都要如实标 capped / output_capped。
            if output_full(hits, stats) || stats.matched >= q.max_results {
                if stats.matched >= q.max_results {
                    stats.capped = true;
                }
                return;
            }
        }
    }
}

/// 输出字节上限判定：累计所有已排队的输出行，超 [`MAX_OUTPUT_BYTES`] 即停。
///
/// 它必须存在而不能只靠 `max_results`：`context` 会把一条匹配展成最多 41 行，
/// 条数未满而体积已失控。返回 true 表示应当停止扫描（调用方会因此直接返回）。
fn output_full(hits: &[String], stats: &mut Stats) -> bool {
    if stats.output_capped {
        return true;
    }
    let used: usize = hits.iter().map(|h| h.len() + 1).sum();
    if used > MAX_OUTPUT_BYTES {
        stats.output_capped = true;
        true
    } else {
        false
    }
}

/// 输出的行内容：去尾空白 + 按字符截断（超长的一行会把上下文顶穿）。
///
/// 截断**必须上报**，否则「读不到 ≠ 没有」：压缩过的 js / min.css 一行几十万字符，
/// 模型看到末尾一个 `…` 很可能以为匹配就在那里、或者把半行当成完整的源码去 `edit_file`。
/// 返回 `was_truncated` 让调用方能在尾部统一说一句「有 N 行被截到 M 字符」。
fn summarize_line(line: &str) -> (String, bool) {
    let trimmed = line.trim_end();
    let (text, cut) = crate::tools::limit::clamp_line(trimmed, MAX_LINE_CHARS);
    (text, cut)
}

/// `include` 过滤：模式同时与「文件名」和「相对路径」比，任一命中即算（多个模式取「或」）。
fn include_matches(include: &[String], cwd: &Path, path: &Path) -> bool {
    if include.is_empty() {
        return true;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let rel = path
        .strip_prefix(cwd)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| name.clone());
    include.iter().any(|pat| {
        crate::platform::glob::matches(pat, &name) || crate::platform::glob::matches(pat, &rel)
    })
}

/// 展示用路径：落在工作目录内则给相对路径，否则给原路径；分隔符统一成 `/`（跨平台可读）。
fn display_path(cwd: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(cwd).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests;
