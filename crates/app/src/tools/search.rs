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

use common::{ExecuteResponse, ToolDef};
use serde_json::json;

use super::ToolContext;

/// 返回条数的硬上限（`max_results` 参数不得超过它）。
const MAX_RESULTS: usize = 1000;

/// `max_results` 缺省值：够覆盖「定位一处改动涉及的文件」，又不至于把上下文顶穿。
const DEFAULT_MAX_RESULTS: usize = 100;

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
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".gradle",
];

pub fn def() -> ToolDef {
    ToolDef {
        name: "search_code".into(),
        description: "按内容搜索工作目录里的文件，返回「文件:行号: 内容」的匹配清单。\n\
                      用途：定位某个函数/变量/字符串/报错文本出现在哪些文件，比逐个 read_file 快得多。\n\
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
const MAX_CONTEXT_LINES: usize = 20;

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
    // 去重（大小写不敏感的重复模式只会让命中行重复输出，不增加信息）
    let mut seen: Vec<String> = Vec::new();
    needles.retain(|n| {
        let k = n.to_lowercase();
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
    let context = args
        .get("context")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0)
        .unwrap_or(0)
        .min(MAX_CONTEXT_LINES as i64) as usize;
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let include: Vec<String> = args
        .get("include")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let case_sensitive = args
        .get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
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
                if !include_matches(q, &name, cwd, &path) {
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
                if stats.matched >= q.max_results || stats.files >= MAX_FILES_SCANNED {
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
        format!("未找到 {:?}。", q.label())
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
        notes.push(format!(
            "已达上限（结果上限 {} 条 / 扫描上限 {} 个文件），可能还有更多匹配——\
             请缩小 path 或 include 后重试",
            q.max_results, MAX_FILES_SCANNED
        ));
    }
    if stats.output_capped {
        notes.push(format!(
            "输出已达字节上限 {}KB（条数未满，是 context 把每条展长了），后续匹配本次未列出——\
             降低 context 或 max_results，或缩小 path 分批搜",
            MAX_OUTPUT_BYTES / 1024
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
        return;
    };
    if !meta.is_file() {
        return;
    }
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
        Err(e) => super::encoding::decode_file_bytes(e.as_bytes()).text,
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
            hits.push(format!("{}:{}: {}", shown, idx + 1, summarize_line(line)));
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
            hits.push(format!(
                "{}:{}{} {}",
                shown,
                i + 1,
                sep,
                summarize_line(content)
            ));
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
fn summarize_line(line: &str) -> String {
    let trimmed = line.trim_end();
    if trimmed.chars().count() <= MAX_LINE_CHARS {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(MAX_LINE_CHARS).collect();
    format!("{head}…")
}

/// `include` 过滤：含 `/` 的模式匹配「相对路径」，否则匹配文件名；多个模式取「或」。
fn include_matches(q: &Query, file_name: &str, cwd: &Path, path: &Path) -> bool {
    if q.include.is_empty() {
        return true;
    }
    let rel = display_path(cwd, path);
    q.include.iter().any(|pat| {
        let target = if pat.contains('/') {
            rel.as_str()
        } else {
            file_name
        };
        glob_match(pat, target)
    })
}

/// 文件名通配：只支持 `*`（任意长度）与 `?`（单字符），大小写不敏感（Windows 文件系统的口径）。
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    glob_here(&p, &t)
}

fn glob_here(p: &[char], t: &[char]) -> bool {
    let Some((head, rest)) = p.split_first() else {
        return t.is_empty();
    };
    match head {
        '*' => (0..=t.len()).any(|i| glob_here(rest, &t[i..])),
        '?' => !t.is_empty() && glob_here(rest, &t[1..]),
        c => t.first() == Some(c) && glob_here(rest, &t[1..]),
    }
}

/// 展示用路径：落在工作目录内则给相对路径，否则给原路径；分隔符统一成 `/`（跨平台可读）。
fn display_path(cwd: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(cwd).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_in(dir: &Path) -> ToolContext {
        ToolContext::new(dir, false)
    }

    fn fixture(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coder-search-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn text_of(resp: &ExecuteResponse) -> String {
        resp.output.clone().unwrap_or_default()
    }

    #[tokio::test]
    async fn 命中的行号与相对路径都要正确() {
        let dir = fixture("hit");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src").join("a.rs"),
            "fn one() {}\nlet needle = 42;\n",
        )
        .unwrap();
        std::fs::write(dir.join("b.txt"), "NEEDLE 大写也要命中\n").unwrap();

        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "needle", "path": "src"})).await);
        assert!(out.contains("src/a.rs:2: let needle = 42;"), "{out}");
        assert!(out.contains("匹配 1 处"), "{out}");
        // path 限定在 src 时，b.txt 不该被搜到
        assert!(!out.contains("b.txt"), "{out}");

        // 默认大小写不敏感：b.txt 的 NEEDLE 也要命中
        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "needle"})).await);
        assert!(out.contains("b.txt:1: NEEDLE 大写也要命中"), "{out}");
        assert!(out.contains("src/a.rs:2:"), "{out}");
        assert!(
            out.contains("匹配 2 处（输出 2 行），涉及 2 个文件"),
            "{out}"
        );

        // 区分大小写 → 只剩小写那处
        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"pattern": "needle", "case_sensitive": true}),
            )
            .await,
        );
        assert!(out.contains("src/a.rs:2:"), "{out}");
        assert!(!out.contains("b.txt"), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 新增参数回归：`patterns` 就是模型想要的 `a|b|c`（OR），不需要正则。
    ///
    /// 旧行为：只收单条 `pattern`，模型写 `"needle|other"` 会被当成一个整串去匹 → 0 命中 →
    /// 转去跑 `Select-String`（用户报的现象）。本用例钉住「多个词一次调用就能拿到」。
    #[tokio::test]
    async fn patterns多个词取或并如实报模式数() {
        let dir = fixture("patterns");
        std::fs::write(dir.join("a.rs"), "alpha_line\nbeta_line\ngamma_line\n").unwrap();

        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"patterns": ["alpha", "gamma"], "path": "a.rs"}),
            )
            .await,
        );
        assert!(out.contains("a.rs:1: alpha_line"), "{out}");
        assert!(out.contains("a.rs:3: gamma_line"), "{out}");
        assert!(!out.contains("beta_line"), "未命中的行不得出现: {out}");
        assert!(out.contains("匹配 2 处"), "{out}");
        assert!(out.contains("共 2 个模式（OR）"), "应报出模式数: {out}");

        // pattern 与 patterns 同时给出 → 合并取或
        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"pattern": "beta", "patterns": ["alpha"], "path": "a.rs"}),
            )
            .await,
        );
        assert!(out.contains("a.rs:1: alpha_line"), "{out}");
        assert!(out.contains("a.rs:2: beta_line"), "{out}");

        // 去重：同一个词写两遍不产出重复行
        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"patterns": ["alpha", "ALPHA"], "path": "a.rs"}),
            )
            .await,
        );
        assert_eq!(out.matches("a.rs:1:").count(), 1, "重复模式应去重: {out}");

        // 超出上限必须如实报出丢弃数（不能默默少搜一个词）
        let many: Vec<String> = (0..20).map(|i| format!("p{i}")).collect();
        let out = text_of(&run(&ctx_in(&dir), &json!({"patterns": many})).await);
        assert!(
            out.contains(&format!(
                "超出 {MAX_PATTERNS} 个上限，丢弃了 {}",
                many.len() - MAX_PATTERNS
            )),
            "{out}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 新增参数回归：`context` 把命中行连上下文一起给出（模型不必再去 shell 切文件）。
    ///
    /// 必须钉三件事：① 上下文行用 `-` 而命中行用 `:`（两者得能区分）；
    /// ② 相邻命中的上下文**不得重复印两遍**；③ 「匹配 N 处」只数命中行，
    /// 不得把上下文行计成命中（那会虚报并使外层早退误删后续文件）。
    #[tokio::test]
    async fn context附带上下文行且相邻命中不重复() {
        let dir = fixture("context");
        let body: String = (1..=10).map(|i| format!("line{i}\n")).collect();
        // 第 3 与第 4 行都含 needle（相邻命中，上下文区间重叠）
        std::fs::write(
            dir.join("c.txt"),
            body.replace("line3", "needle3").replace("line4", "needle4"),
        )
        .unwrap();

        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"pattern": "needle", "path": "c.txt", "context": 2}),
            )
            .await,
        );
        // 命中行用冒号
        assert!(out.contains("c.txt:3: needle3"), "{out}");
        assert!(out.contains("c.txt:4: needle4"), "{out}");
        // 上下文行用短横线
        assert!(out.contains("c.txt:1- line1"), "上下文行应为 - 分隔: {out}");
        assert!(out.contains("c.txt:6- line6"), "{out}");
        // 相邻命中的重叠上下文只出现一次
        assert_eq!(
            out.matches("line1").count(),
            1,
            "重叠上下文不得印两遍: {out}"
        );
        assert_eq!(
            out.matches("line6").count(),
            1,
            "重叠上下文不得印两遍: {out}"
        );
        // 命中计数只算命中行
        assert!(out.contains("匹配 2 处"), "上下文行不得计入命中数: {out}");
        assert!(out.contains("输出 6 行"), "应报出真实输出行数: {out}");
        assert!(out.contains("每个命中附带前后各 2 行"), "{out}");

        // context 超出上限必须钳位而不是报错（参数微调不值得一整轮失败）
        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"pattern": "needle3", "path": "c.txt", "context": 999}),
            )
            .await,
        );
        assert!(out.contains("匹配 1 处"), "{out}");
        assert!(
            out.contains(&format!("前后各 {MAX_CONTEXT_LINES} 行")),
            "{out}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上下文模式下 `max_results` 仍按**命中行**计，不得被上下文行提前顶满。
    ///
    /// 反例（极易写错）：用 `hits.len() >= max_results` 当上限判据时，
    /// context=20 下只需 3 条命中就把 61 行当成「61 条结果」而提前截断。
    #[tokio::test]
    async fn context不挤占结果条数名额() {
        let dir = fixture("ctx-cap");
        let body: String = (1..=12).map(|i| format!("x{i}\n")).collect();
        std::fs::write(
            dir.join("d.txt"),
            body.replace("x1", "hit1")
                .replace("x5", "hit5")
                .replace("x9", "hit9"),
        )
        .unwrap();

        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"pattern": "hit", "path": "d.txt", "context": 1, "max_results": 2}),
            )
            .await,
        );
        assert!(out.contains("匹配 2 处"), "名额按命中行计: {out}");
        assert!(out.contains("已达上限"), "条数截断必须如实报: {out}");
        assert!(out.contains("d.txt:1: hit1"), "{out}");
        assert!(out.contains("d.txt:5: hit5"), "{out}");
        // hit9 在 max_results=2 之后，不得出现
        assert!(!out.contains("hit9"), "超出条数的命中不得出现: {out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn include通配过滤文件名与相对路径() {
        let dir = fixture("include");
        std::fs::write(dir.join("a.rs"), "hit\n").unwrap();
        std::fs::write(dir.join("b.toml"), "hit\n").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("c.rs"), "hit\n").unwrap();

        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit", "include": "*.rs"})).await);
        assert!(out.contains("a.rs:1:"), "{out}");
        assert!(out.contains("sub/c.rs:1:"), "{out}");
        assert!(!out.contains("b.toml"), "{out}");

        // 含 `/` 的模式匹配相对路径
        let out = text_of(
            &run(
                &ctx_in(&dir),
                &json!({"pattern": "hit", "include": "sub/*,*.toml"}),
            )
            .await,
        );
        assert!(out.contains("sub/c.rs:1:"), "{out}");
        assert!(out.contains("b.toml:1:"), "{out}");
        assert!(!out.contains("a.rs"), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 噪声目录被跳过且如实说明() {
        let dir = fixture("skip");
        std::fs::write(dir.join("keep.txt"), "hit\n").unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join("target").join("x.txt"), "hit\n").unwrap();

        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit"})).await);
        assert!(out.contains("keep.txt:1:"), "{out}");
        assert!(!out.contains("target/x.txt"), "{out}");
        assert!(out.contains("跳过 1 个噪声目录"), "跳过必须如实报告: {out}");

        // 显式指到 target 时仍然搜它（根目录不套用跳过名单）
        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit", "path": "target"})).await);
        assert!(out.contains("target/x.txt:1:"), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 二进制与大文件被跳过() {
        let dir = fixture("binary");
        std::fs::write(dir.join("bin.dat"), b"hit\0hit").unwrap();
        std::fs::write(dir.join("ok.txt"), "hit\n").unwrap();

        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit"})).await);
        assert!(out.contains("ok.txt:1:"), "{out}");
        assert!(out.contains("跳过 1 个二进制或超过 2MB 的文件"), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 超过结果上限时截断并说明() {
        let dir = fixture("cap");
        let body: String = (0..50).map(|i| format!("hit {i}\n")).collect();
        std::fs::write(dir.join("many.txt"), body).unwrap();

        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit", "max_results": 5})).await);
        assert_eq!(out.matches("many.txt:").count(), 5, "{out}");
        assert!(out.contains("已达上限"), "{out}");
        assert!(out.contains("匹配 5 处"), "{out}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 无匹配时不假装有结果() {
        let dir = fixture("none");
        std::fs::write(dir.join("a.txt"), "内容\n").unwrap();
        let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "zzz"})).await);
        assert!(out.contains("未找到 \"zzz\""), "{out}");
        assert!(out.contains("匹配 0 处"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 参数缺失或路径不存在时明确报错() {
        let dir = fixture("errs");
        let r = run(&ctx_in(&dir), &json!({})).await;
        assert!(r.output.is_none() && r.error.unwrap().contains("缺少 pattern"));

        let r = run(&ctx_in(&dir), &json!({"pattern": ""})).await;
        assert!(
            r.error.unwrap().contains("缺少 pattern"),
            "空串同样算缺 pattern"
        );

        let r = run(&ctx_in(&dir), &json!({"pattern": "x", "path": "冇此目录"})).await;
        assert!(r.error.unwrap().contains("路径不存在"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 通配匹配的边界() {
        assert!(glob_match("*.rs", "a.rs"));
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "a.toml"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
        assert!(glob_match("*.RS", "x.rs"), "通配匹配大小写不敏感");
        assert!(glob_match("src/*", "src/main.rs"));
        assert!(!glob_match("src/*", "tests/main.rs"));
        assert!(glob_match("*", "任何名字"));
        assert!(glob_match("exact.txt", "exact.txt"));
        assert!(!glob_match("exact.txt", "exact.txt.bak"));
    }

    #[test]
    fn 行内容按字符截断而不是按字节() {
        let long: String = "中".repeat(MAX_LINE_CHARS + 10);
        let out = summarize_line(&long);
        assert_eq!(out.chars().count(), MAX_LINE_CHARS + 1);
        assert!(out.ends_with('…'));
        assert_eq!(summarize_line("  缩进保留  "), "  缩进保留");
    }

    #[test]
    fn 工具定义与分发注册一致() {
        assert_eq!(def().name, "search_code");
        assert!(def().description.contains("字面子串"));
    }

    /// 新增参数必须写进工具描述：工具描述就是模型的行动手册，
    /// 没写它就会继续拿 `run_command` 跑 Select-String / Get-Content 切片。
    #[test]
    fn 工具描述含patterns与context与不转shell的引导() {
        let d = def().description;
        for needle in ["patterns", "context", "read_file"] {
            assert!(d.contains(needle), "描述缺少 {needle}");
        }
        // 不得再把模型推向 shell（旧描述只说「本工具只做定位，要看上下文再用 read_file 读该文件」，
        // 而模型真正缺的是「不重新读全文就能拿到那一段」）
        assert!(
            !d.contains("本工具只做定位"),
            "旧的「只做定位」推词应已改掉: {d}"
        );
    }

    /// pattern 与 required：改成 `required: []` 后仍必须拒绝「两个都未给」的调用，
    /// 否则空搜索会退化成「列出前 N 个文件的第一行」这种无意义输出。
    #[tokio::test]
    async fn 两个模式参数都不给时报错() {
        let dir = fixture("no-needle");
        std::fs::write(dir.join("a.txt"), "hit\n").unwrap();
        let r = run(&ctx_in(&dir), &json!({"path": "a.txt"})).await;
        assert!(!r.ok);
        assert!(r.error.unwrap().contains("缺少 pattern"));
        // patterns 全为空白同样报错
        let r = run(&ctx_in(&dir), &json!({"patterns": ["", "  "]})).await;
        assert!(!r.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 输出字节上限：`context` 把每条命中展成41 行时，条数未满而体积已失控必须停下并如实报。
    ///
    /// 反向对照：把 `MAX_OUTPUT_BYTES` 改大到不会命中 → 本用例的
    /// 「输出已达字节上限」断言变红（证明它真的在卡这条路）。
    #[tokio::test]
    async fn 输出字节上限命中时如实说明() {
        let dir = fixture("out-cap");
        // 单文件 1.6MB（仍在 2MB 扫描上限内）：行长 80 字、每 5 行一个命中
        let mut s = String::new();
        for i in 0..20_000 {
            let pad = "y".repeat(72);
            if i % 5 == 0 {
                s.push_str(&format!("HIT{i} {pad}\n"));
            } else {
                s.push_str(&format!("    {pad} \n"));
            }
        }
        std::fs::write(dir.join("big.txt"), &s).unwrap();
        let out = text_of(
            &run(
                &ctx_in(&dir),
                // 条数给到硬上限、context 给到上限 → 体积一定先满
                &json!({"pattern": "HIT", "path": "big.txt", "context": 20, "max_results": 1000}),
            )
            .await,
        );
        assert!(out.contains("输出已达字节上限"), "必须报出字节上限: {out}");
        // 确实把输出控住了（留出统计尾巴的余量）
        assert!(
            out.len() < MAX_OUTPUT_BYTES + 4096,
            "输出应被字节上限约束，实际 {} 字节",
            out.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
