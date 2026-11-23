//! 命令行参数解析。
//!
//! 手写而不引 clap：参数表不到 20 个、语义只有「开关 / 取值」两类，而 clap 会给
//! 这个只做一件事的小工具带进一棵依赖树。解析规则刻意保守：
//! - `--` 之后一律当文件名（文件名可能以 `-` 开头）；
//! - 长选项只支持 `--name value` 与 `--name=value` 两种写法，不支持缩写；
//! - 未知选项**报错**而不是忽略——手滑写成 `--qiuet` 时静默继续会让人以为生效了。

use std::ffi::OsString;
use std::path::PathBuf;

/// 输出行尾。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Eol {
    Crlf,
    Lf,
}

impl Eol {
    pub fn seq(self) -> &'static str {
        match self {
            Eol::Crlf => "\r\n",
            Eol::Lf => "\n",
        }
    }
}

/// 输入来源。
#[derive(Debug)]
pub enum Input {
    File(PathBuf),
    Stdin { implicit: bool },
}

/// 选哪些表。
#[derive(Clone, Copy, Debug)]
pub enum Selection {
    /// 输出全部表格（文档顺序，表之间空一行）
    All,
    /// 只输出第 N 张（1 起）
    Nth(usize),
}

#[derive(Debug)]
pub struct Config {
    pub input: Input,
    pub selection: Selection,
    pub list: bool,
    pub delimiter: u8,
    pub eol: Eol,
    pub bom: bool,
    pub encoding: Option<String>,
    /// 输出表头行（默认开）。`:set notitle` 式的需求真实存在：只想要数据时它得能关。
    pub header: bool,
    /// 还原反斜杠转义（默认开）
    pub unescape: bool,
    /// 剥掉行内标记，输出渲染文本
    pub plain: bool,
    pub output: Option<PathBuf>,
    /// 抑制 stderr 的提示（不抑制错误）
    pub quiet: bool,
}

#[derive(Debug)]
pub enum Outcome {
    Run(Config),
    Help,
    Version,
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const HELP: &str = "\
mdtable — 把 Markdown（GFM）表格转成 CSV

用法:
  mdtable [选项] [文件]
  cat a.md | mdtable [选项]

不给文件时读标准输入（交互终端下不给输入会直接报错，避免看起来像卡死）。

选择:
  -t, --table N          只输出第 N 张表（1 起）。默认输出全部；多张时表之间空一行
  -l, --list             列出所有表格（序号 / 起始行 / 列数 / 数据行 / 对齐）后退出

输出:
  -d, --delimiter C      字段分隔符，单个字符（默认 ,）
  -o, --output FILE      写到文件（默认标准输出）
      --eol crlf|lf      行尾，默认 crlf（RFC 4180 的规定）；lf 适合喂给 Unix 工具
      --bom              在文件开头加 UTF-8 BOM（Excel 打开中文 CSV 通常需要）
      --no-header        不输出表头行
      --raw              不还原反斜杠转义（\\| 保持原样），原样搬运单元格
      --plain            输出渲染后的文本：去掉强调标记 / 代码段反引号 / 链接 URL / HTML 标签
  -q, --quiet            抑制提示（不影响错误）

输入:
      --encoding NAME    指定非 UTF-8 输入的编码（如 gbk / big5 / shift_jis / utf-16be）。
                         不给时：有 BOM 按 BOM，否则要求整份是合法 UTF-8

其他:
  -h, --help             显示本帮助
  -V, --version          显示版本

退出码:
  0 成功   1 用法或读写错误   2 输入里没有可输出的表格（或是 --table N 越界）

例:
  mdtable README.md
  mdtable -t 2 --bom -o 表2.csv docs/CONFIGURATION.md
  mdtable --delimiter $'\\t' --eol lf --plain report.md > report.tsv
";

/// 解析参数。`args` 不含程序名。
pub fn parse<I>(args: I) -> Result<Outcome, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut input: Option<Input> = None;
    let mut selection = Selection::All;
    let mut list = false;
    let mut delimiter = b',';
    let mut eol = Eol::Crlf;
    let mut bom = false;
    let mut encoding = None;
    let mut header = true;
    let mut unescape = true;
    let mut plain = false;
    let mut output = None;
    let mut quiet = false;
    let mut positional_only = false;

    let mut it = args.into_iter();
    while let Some(raw) = it.next() {
        let arg = raw.to_string_lossy().into_owned();
        if positional_only {
            take_positional(&mut input, raw)?;
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        if !arg.starts_with('-') || arg == "-" {
            // `-` 是「标准输入」的约定写法，与「没给文件」等价，但它是**显式**的
            if arg == "-" {
                if input.is_some() {
                    return Err("只能指定一个输入（文件 或 -）".into());
                }
                input = Some(Input::Stdin { implicit: false });
            } else {
                take_positional(&mut input, raw)?;
            }
            continue;
        }

        // 拆 `--name=value`
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (arg.clone(), None),
        };

        // 取值型选项：先拿到值再做分派，省得每个分支各写一遍取参逻辑
        let mut value = |what: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it
                    .next()
                    .map(|s| s.to_string_lossy().into_owned())
                    .ok_or_else(|| format!("{what} 缺少取值")),
            }
        };

        match name.as_str() {
            "-h" | "--help" => return Ok(Outcome::Help),
            "-V" | "--version" => return Ok(Outcome::Version),
            "-t" | "--table" => {
                let v = value(name.as_str())?;
                let n: usize = v
                    .parse()
                    .map_err(|_| format!("--table 需要正整数，收到 `{v}`"))?;
                if n == 0 {
                    return Err("--table 从 1 开始计数（0 不是合法值）".into());
                }
                selection = Selection::Nth(n);
            }
            "-l" | "--list" => list = true,
            "-d" | "--delimiter" => {
                let v = value(name.as_str())?;
                delimiter = parse_delimiter(&v)?;
            }
            "-o" | "--output" => output = Some(PathBuf::from(value(name.as_str())?)),
            "--eol" => {
                let v = value(name.as_str())?;
                eol = match v.to_ascii_lowercase().as_str() {
                    "crlf" => Eol::Crlf,
                    "lf" => Eol::Lf,
                    other => return Err(format!("--eol 只接受 crlf 或 lf，收到 `{other}`")),
                };
            }
            "--bom" => bom = true,
            "--no-header" => header = false,
            "--raw" => unescape = false,
            "--plain" => plain = true,
            "--encoding" => encoding = Some(value(name.as_str())?),
            "-q" | "--quiet" => quiet = true,
            other => return Err(format!("未知选项 `{other}`")),
        }
    }

    // 互斥检查放在最后：这样 `--plain --raw` 与 `--raw --plain` 报的是同一句话。
    if plain && !unescape {
        return Err(
            "--raw 与 --plain 冲突：--plain 输出的是渲染后的文本，反斜杠转义必须还原；\
             想要原样单元格就不要加 --plain"
                .into(),
        );
    }

    let input = input.unwrap_or(Input::Stdin { implicit: true });
    Ok(Outcome::Run(Config {
        input,
        selection,
        list,
        delimiter,
        eol,
        bom,
        encoding,
        header,
        unescape,
        plain,
        output,
        quiet,
    }))
}

fn take_positional(input: &mut Option<Input>, raw: OsString) -> Result<(), String> {
    if input.is_some() {
        return Err("只能指定一个输入文件".into());
    }
    *input = Some(Input::File(PathBuf::from(raw)));
    Ok(())
}

/// 分隔符必须是**单个字符**（CSV 没有多字符分隔符的概念）。
/// 支持 `\t` 这种两字符转义写法——在 `pwsh` 里把制表符真身写进命令行很容易被 shell 吃掉。
fn parse_delimiter(v: &str) -> Result<u8, String> {
    let unescaped = match v {
        "\\t" | "tab" => "\t",
        "\\0" => return Err("NUL 不能当分隔符".into()),
        other => other,
    };
    let mut chars = unescaped.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Err(format!(
            "--delimiter 只接受单个字符（制表符写 \\t 或 tab），收到 `{v}`"
        ));
    };
    if !c.is_ascii() {
        return Err(format!(
            "分隔符必须是单字节 ASCII 字符，收到 `{c}`（多字节分隔符在 CSV 里没有定义）"
        ));
    }
    if c == '"' || c == '\r' || c == '\n' {
        return Err(format!("`{c}` 不能当分隔符（会与引号/换行语法冲突）"));
    }
    Ok(c as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Outcome, String> {
        parse(args.iter().map(OsString::from))
    }

    fn cfg(args: &[&str]) -> Config {
        match p(args) {
            Ok(Outcome::Run(c)) => c,
            Ok(_) => panic!("期望 Run"),
            Err(e) => panic!("解析失败: {e}"),
        }
    }

    #[test]
    fn 默认值() {
        let c = cfg(&["a.md"]);
        assert!(matches!(c.input, Input::File(_)));
        assert!(matches!(c.selection, Selection::All));
        assert_eq!(c.delimiter, b',');
        assert_eq!(c.eol, Eol::Crlf);
        assert!(c.header);
        assert!(c.unescape);
        assert!(!c.plain);
        assert!(!c.bom);
        assert!(!c.list);
        assert!(!c.quiet);
    }

    #[test]
    fn 没给文件时读标准输入且标记为隐式() {
        let c = cfg(&[]);
        assert!(matches!(c.input, Input::Stdin { implicit: true }));
        let c = cfg(&["-"]);
        assert!(matches!(c.input, Input::Stdin { implicit: false }));
    }

    #[test]
    fn 等号与空格两种取值写法等价() {
        assert_eq!(cfg(&["--table=3"]).selection_is(), 3);
        assert_eq!(cfg(&["--table", "3"]).selection_is(), 3);
    }

    impl Config {
        fn selection_is(&self) -> usize {
            match self.selection {
                Selection::Nth(n) => n,
                Selection::All => 0,
            }
        }
    }

    #[test]
    fn 制表符分隔符两种写法() {
        assert_eq!(cfg(&["-d", "\\t", "a.md"]).delimiter, b'\t');
        assert_eq!(cfg(&["--delimiter=tab", "a.md"]).delimiter, b'\t');
    }

    #[test]
    fn 非法分隔符被拒() {
        assert!(p(&["-d", "ab", "a.md"]).is_err());
        assert!(p(&["-d", "\"", "a.md"]).is_err());
        assert!(p(&["-d", "中", "a.md"]).is_err());
        assert!(p(&["-d", "\\0", "a.md"]).is_err());
    }

    #[test]
    fn 未知选项报错而不是忽略() {
        let err = p(&["--qiuet", "a.md"]).unwrap_err();
        assert!(err.contains("未知选项"), "{err}");
    }

    #[test]
    fn 双横线之后一律当文件名() {
        let c = cfg(&["--", "--weird-name.md"]);
        match c.input {
            Input::File(p) => assert_eq!(p.to_string_lossy(), "--weird-name.md"),
            _ => panic!("期望文件输入"),
        }
    }

    #[test]
    fn table_从_1_开始() {
        assert!(p(&["-t", "0", "a.md"]).is_err());
        assert!(p(&["-t", "x", "a.md"]).is_err());
    }

    #[test]
    fn 只接受一个输入() {
        assert!(p(&["a.md", "b.md"]).is_err());
        assert!(p(&["-", "b.md"]).is_err());
    }

    #[test]
    fn help_与_version_短路() {
        assert!(matches!(p(&["--help"]), Ok(Outcome::Help)));
        assert!(matches!(p(&["-h"]), Ok(Outcome::Help)));
        assert!(matches!(p(&["--version"]), Ok(Outcome::Version)));
    }

    #[test]
    fn 取值型选项缺值时报错() {
        let err = p(&["--table"]).unwrap_err();
        assert!(err.contains("缺少取值"), "{err}");
    }
}
