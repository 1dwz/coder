//! mdtable — 把 Markdown（GFM）表格转成 CSV。
//!
//! 模块分工：
//! - [`table`]   GFM 表格解析（行切分 / 分隔行判定 / 块级结构边界 / 多表收集）
//! - [`csv`]     RFC 4180 记录写出
//! - [`markup`]  单元格文本：反斜杠还原（默认开）、行内标记剥离（`--plain`）
//! - [`encode`]  输入解码（BOM / 严格 UTF-8 / 显式 `--encoding`）
//! - [`cli`]     参数解析
//!
//! 语法口径与已知限制见 `docs/USAGE-mdtable.md`。

mod cli;
mod csv;
mod encode;
mod markup;
mod table;

use std::io::{IsTerminal, Read, Write};
use std::path::Path;

use cli::{Config, Input, Outcome, Selection};
use table::Table;

fn main() {
    let code = run();
    // `process::exit` 不跑析构，缓冲里的内容不会自己落盘——必须显式 flush。
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(code);
}

fn run() -> i32 {
    let cfg = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Outcome::Run(cfg)) => cfg,
        Ok(Outcome::Help) => return emit(cli::HELP.as_bytes(), None),
        Ok(Outcome::Version) => {
            return emit(format!("mdtable {}\n", cli::VERSION).as_bytes(), None)
        }
        Err(msg) => {
            eprintln!("mdtable: {msg}");
            eprintln!("试试 mdtable --help");
            return 1;
        }
    };

    // 没给文件又没人管道：直接给用法，而不是静默等标准输入（交互终端上看起来像卡死）。
    if let Input::Stdin { implicit: true } = cfg.input {
        if std::io::stdin().is_terminal() {
            eprintln!(
                "mdtable: 没有输入。把文件作为参数传进来，或把 Markdown 管道进来（如 cat a.md | mdtable）。"
            );
            eprintln!("用法见 mdtable --help");
            return 1;
        }
    }

    let bytes = match read_input(&cfg.input) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("mdtable: {e}");
            return 1;
        }
    };

    let decoded = match encode::decode(&bytes, cfg.encoding.as_deref()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("mdtable: {e}");
            return 1;
        }
    };
    if decoded.lossy && !cfg.quiet {
        eprintln!(
            "mdtable: 警告: 按 {} 解码时有字节无法映射，已替换为 U+FFFD（多半是编码标签不对）",
            decoded.label
        );
    }

    let tables = table::parse_tables(&decoded.text);
    if tables.is_empty() {
        eprintln!(
            "mdtable: 输入里没有找到 Markdown 表格（表头行后面紧跟一行只由 `-` 与 `:` 组成的分隔行，且两者单元格数相等）"
        );
        return 2;
    }

    // `--list` 一律列出**全部**表格：它的用途就是「先看有几张、再挑一张」，
    // 若跟着 `--table` 只列一张，第二步就没得挑了。
    if cfg.list {
        return emit(listing(&tables).as_bytes(), cfg.output.as_deref());
    }

    let selected: Vec<&Table> = match cfg.selection {
        Selection::All => tables.iter().collect(),
        Selection::Nth(n) => match tables.get(n - 1) {
            Some(t) => vec![t],
            None => {
                eprintln!(
                    "mdtable: --table {n} 越界：输入里只有 {} 张表",
                    tables.len()
                );
                return 2;
            }
        },
    };

    if selected.len() > 1 && !cfg.quiet {
        eprintln!(
            "mdtable: 注意: 输入里有 {} 张表，已按文档顺序输出（表之间空一行）；只要一张用 --table N",
            selected.len()
        );
    }

    let body = render_csv(&selected, &cfg);
    emit(body.as_bytes(), cfg.output.as_deref())
}

/// 把结果写到目标（标准输出或 `-o` 指定的文件）。返回进程退出码。
fn emit(bytes: &[u8], output: Option<&Path>) -> i32 {
    match output {
        Some(path) => match std::fs::write(path, bytes) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("mdtable: 写不进 {}: {e}", path.display());
                1
            }
        },
        None => {
            let mut out = std::io::stdout().lock();
            match out.write_all(bytes).and_then(|()| out.flush()) {
                Ok(()) => 0,
                // 下游提前关管道（`| head`）在 Unix 上是常态，不算错误
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
                Err(e) => {
                    eprintln!("mdtable: 写标准输出失败: {e}");
                    1
                }
            }
        }
    }
}

fn read_input(input: &Input) -> Result<Vec<u8>, String> {
    match input {
        Input::File(path) => {
            std::fs::read(path).map_err(|e| format!("读不到 {}: {e}", path.display()))
        }
        Input::Stdin { .. } => {
            let mut buf = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| format!("读标准输入失败: {e}"))?;
            Ok(buf)
        }
    }
}

/// `--list` 的输出：一张表一行，字段固定、顺序固定，方便 grep / awk。
fn listing(tables: &[Table]) -> String {
    let mut out = String::new();
    for (i, t) in tables.iter().enumerate() {
        let aligns: Vec<&str> = t.align.iter().map(|a| a.as_str()).collect();
        out.push_str(&format!(
            "#{}\t起始行 {}\t列数 {}\t数据行 {}\t对齐 [{}]\n",
            i + 1,
            t.start_line,
            t.align.len(),
            t.rows.len(),
            aligns.join(", ")
        ));
    }
    out
}

fn render_csv(tables: &[&Table], cfg: &Config) -> String {
    let eol = cfg.eol.seq();
    let mut out = String::new();
    if cfg.bom {
        out.push('\u{feff}');
    }
    for (idx, t) in tables.iter().enumerate() {
        // 多张表之间空一行：CSV 没有注释语法，空行是各解析器都忽略的唯一分界。
        if idx > 0 {
            out.push_str(eol);
        }
        if cfg.header {
            let record: Vec<String> = t.header.iter().map(|c| cell(c, cfg)).collect();
            out.push_str(&csv::record(&record, cfg.delimiter, eol));
        }
        for row in &t.rows {
            let record: Vec<String> = row.iter().map(|c| cell(c, cfg)).collect();
            out.push_str(&csv::record(&record, cfg.delimiter, eol));
        }
    }
    out
}

/// 单元格文本的处理链。
///
/// `--raw` 与 `--plain` 在解析阶段就是互斥的（见 [`cli`]）：`--plain` 输出的是**渲染后**的
/// 文本，反斜杠转义必须还原，否则 `\*` 会以原文出现在结果里、与「渲染后文本」矛盾。
fn cell(raw: &str, cfg: &Config) -> String {
    if cfg.plain {
        markup::strip(raw)
    } else if cfg.unescape {
        markup::unescape(raw)
    } else {
        raw.to_string()
    }
}
