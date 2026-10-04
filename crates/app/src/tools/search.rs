//! `search_code`：在工作目录（或指定子树）内逐行搜索**字面子串**。
//!
//! 为什么要有它：`read_file` 只能读单个文件、`list_dir` 只看一层目录、`run_command` 虽能跑
//! `Select-String` / `rg` 但依赖外部程序与 shell 语法（输出格式还随平台而异）。而「某个符号 /
//! 字符串出现在哪」是模型最高频的动作，值得一个自带实现、跨平台、输出稳定且**有界**的入口。
//!
//! # 四条硬约束（改动前必读）
//!
//! 1. **有界**。结果条数、扫描文件数、单文件大小、单行长度各有上限，触到上限**如实报告**而不是
//!    无限展开——工具结果会落库并进入后续每一轮请求（与 `fs::MAX_READ_BYTES` 同一考虑）。
//! 2. **不做正则**。只有字面子串匹配：正则要引新依赖（`regex` 不在本仓依赖里），而且日常搜索里
//!    随手输入的 `(` / `[` / `*` 会变成语法错误而不是要搜的字符。需要正则时用
//!    `run_command` + `Select-String -Pattern`。
//! 3. **阻塞工作放进线程池**（`spawn_blocking`）。7x24 服务上，一次几千文件的遍历不能占着
//!    async 执行器，否则同进程的其它任务（SSE 流、别的 run）全被拖住。
//! 4. **跳过噪声目录**（`target` / `node_modules` / `.git` …）。它们在真实项目里占绝大多数体积，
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
                      • path 省略时从工作目录递归搜索，也可以指向单个文件或某个子目录。\n\
                      • include 可选：按文件名（含 `/` 时按相对路径）做通配过滤，支持 `*` 与 `?`，多个用逗号分隔，如 `*.rs` 或 `src/*,*.toml`。\n\
                      • 自动跳过噪声目录（.git / node_modules / target / dist / build / .venv / __pycache__ 等）、二进制文件与超过 2MB 的文件；跳过数量会在结果末尾如实说明。\n\
                      • 上限：结果默认 100 条（max_results 最多 1000）、最多扫描 4000 个文件；触到上限会标注「已达上限」。\n\
                      • 本工具只做定位；要看上下文再用 read_file 读该文件，或 edit_file 定点修改。"
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "要搜索的字面子串（不是正则）"},
                "path": {"type": "string", "description": "搜索范围：相对工作目录的目录或文件（默认 .，即整个工作目录）"},
                "include": {"type": "string", "description": "文件名/相对路径通配过滤，如 *.rs；多个用逗号分隔（可省略）"},
                "case_sensitive": {"type": "boolean", "description": "是否区分大小写，默认 false"},
                "max_results": {"type": "integer", "description": "最多返回多少条匹配，默认 100，最多 1000"}
            },
            "required": ["pattern"]
        }),
    }
}

/// 一次搜索的规范化入参（`include` 已拆成模式列表，避免每层递归重复拆分）。
struct Query {
    root: PathBuf,
    pattern: String,
    /// 非空时逐条匹配「文件名或相对路径」，全部不匹配即跳过该文件。
    include: Vec<String>,
    case_sensitive: bool,
    max_results: usize,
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
}

pub async fn run(ctx: &ToolContext, args: &serde_json::Value) -> ExecuteResponse {
    let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 pattern 参数");
    };
    if pattern.is_empty() {
        return ExecuteResponse::err("pattern 不能为空（要搜的是一段字面文本）");
    }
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
        pattern: pattern.to_string(),
        include,
        case_sensitive,
        max_results,
    };
    // 遍历与逐行匹配都是阻塞 IO：搬到阻塞线程池，别占着 async 执行器（见模块文档第 3 条）。
    let ctx = ctx.clone();
    match tokio::task::spawn_blocking(move || run_blocking(&cwd, &query, &ctx)).await {
        Ok(resp) => resp,
        Err(e) => ExecuteResponse::err(format!("搜索任务异常终止: {e}")),
    }
}

fn run_blocking(cwd: &Path, q: &Query, ctx: &ToolContext) -> ExecuteResponse {
    let needle = if q.case_sensitive {
        q.pattern.clone()
    } else {
        q.pattern.to_lowercase()
    };
    let mut hits: Vec<String> = Vec::new();
    let mut files_matched: Vec<String> = Vec::new();
    let mut stats = Stats::default();

    if q.root.is_file() {
        scan_file(
            cwd,
            &q.root,
            q,
            &needle,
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
                    &needle,
                    &mut hits,
                    &mut files_matched,
                    &mut stats,
                );
                if hits.len() >= q.max_results || stats.files >= MAX_FILES_SCANNED {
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
        format!("未找到 \"{}\"。", q.pattern)
    } else {
        hits.join("\n")
    };
    let mut notes = vec![format!(
        "匹配 {} 处，涉及 {} 个文件；实际扫描 {} 个文件",
        hits.len(),
        files_matched.len(),
        stats.files
    )];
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
    if stats.cancelled {
        notes.push("搜索被中止（任务已取消），结果不完整".to_string());
    }
    format!("{body}\n—— {}.", notes.join("；"))
}

/// 收集一次文件扫描：逐行匹配，命中即追加 `相对路径:行号: 内容`。
///
/// 上限判定写在这里（`hits.len() >= max_results` 立即返回）：否则一个大文件里的几万条命中
/// 会先把内存吃满，再被外层事后截断。
fn scan_file(
    cwd: &Path,
    path: &Path,
    q: &Query,
    needle: &str,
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
    let mut noted = false;
    for (idx, line) in text.lines().enumerate() {
        let hit = if q.case_sensitive {
            line.contains(needle)
        } else {
            line.to_lowercase().contains(needle)
        };
        if !hit {
            continue;
        }
        if !noted {
            noted = true;
            files_matched.push(shown.clone());
        }
        hits.push(format!("{}:{}: {}", shown, idx + 1, summarize_line(line)));
        if hits.len() >= q.max_results {
            // 触到结果上限：标记「可能还有更多」，否则模型会把「只搜到 100 条」
            // 当成「世界上只有 100 条」。
            stats.capped = true;
            return;
        }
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
        assert!(out.contains("匹配 2 处，涉及 2 个文件"), "{out}");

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
        assert!(r.error.unwrap().contains("不能为空"));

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
}
