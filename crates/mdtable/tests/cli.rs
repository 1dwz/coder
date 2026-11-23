//! 端到端：**真跑二进制**（`CARGO_BIN_EXE_mdtable`），断言的是进程的
//! stdout / stderr / 退出码，以及 `-o` 落盘的真实字节。
//!
//! 为什么必须另有一层：单元测试只覆盖「函数返回什么」，而下面这些全会**只在进程边界上**
//! 出问题——缓冲没 flush（`process::exit` 跳过析构）、管道被拒、文件被写成 UTF-16、
//! `-o` 静默覆盖、退出码语义漂移。它们在库测试里永远绿。

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mdtable")
}

/// 一次进程调用的结果。
struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str], stdin: Option<&[u8]>) -> Out {
    let mut cmd = Command::new(bin());
    cmd.args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("启动 mdtable 失败");
    if let Some(data) = stdin {
        child
            .stdin
            .as_mut()
            .expect("stdin 未接管")
            .write_all(data)
            .expect("写入 stdin 失败");
    }
    let out = child.wait_with_output().expect("等待 mdtable 失败");
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

const TABLE: &str = "| 名称 | 数量 |\n| --- | ---: |\n| 苹果 | 3 |\n| 梨 | 12 |\n";

// ---------------------------------------------------------------------------
// 基本路径
// ---------------------------------------------------------------------------

#[test]
fn 文件输入转_csv_默认_crlf_带表头() {
    let dir = TempDir::new().unwrap();
    let p = dir.path().join("t.md");
    std::fs::write(&p, TABLE).unwrap();
    let o = run(&[p.to_str().unwrap()], None);
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    assert_eq!(o.stdout, "名称,数量\r\n苹果,3\r\n梨,12\r\n");
    assert!(o.stderr.is_empty(), "成功时不该有提示: {}", o.stderr);
}

#[test]
fn 标准输入可用() {
    let o = run(&[], Some(TABLE.as_bytes()));
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    assert_eq!(o.stdout, "名称,数量\r\n苹果,3\r\n梨,12\r\n");
}

#[test]
fn 显式短横线也读标准输入() {
    let o = run(&["-"], Some(TABLE.as_bytes()));
    assert_eq!(o.code, 0);
    assert!(o.stdout.starts_with("名称,"));
}

#[test]
fn eol_lf_去掉回车() {
    let o = run(&["--eol", "lf"], Some(TABLE.as_bytes()));
    assert_eq!(o.stdout, "名称,数量\n苹果,3\n梨,12\n");
}

#[test]
fn 制表符分隔输出_tsv() {
    let o = run(&["-d", "\\t", "--eol", "lf"], Some(TABLE.as_bytes()));
    assert_eq!(o.stdout, "名称\t数量\n苹果\t3\n梨\t12\n");
}

#[test]
fn bom_是文件头三个字节() {
    let dir = TempDir::new().unwrap();
    let p = dir.path().join("out.csv");
    let o = run(
        &["--bom", "-o", p.to_str().unwrap()],
        Some(TABLE.as_bytes()),
    );
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    let bytes = std::fs::read(&p).unwrap();
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF], "BOM 必须在最前面");
    assert_eq!(
        String::from_utf8_lossy(&bytes[3..]),
        "名称,数量\r\n苹果,3\r\n梨,12\r\n"
    );
}

#[test]
fn no_header_只输出数据行() {
    let o = run(&["--no-header"], Some(TABLE.as_bytes()));
    assert_eq!(o.stdout, "苹果,3\r\n梨,12\r\n");
}

#[test]
fn 输出到文件时标准输出为空() {
    let dir = TempDir::new().unwrap();
    let p = dir.path().join("o.csv");
    let o = run(&["-o", p.to_str().unwrap()], Some(TABLE.as_bytes()));
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    assert!(o.stdout.is_empty(), "stdout 不该再有内容: {}", o.stdout);
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        "名称,数量\r\n苹果,3\r\n梨,12\r\n"
    );
}

// ---------------------------------------------------------------------------
// 选择表格
// ---------------------------------------------------------------------------

const TWO: &str = "| a |\n| - |\n| 1 |\n\n文字\n\n| b | c |\n| - | - |\n| 2 | 3 |\n";

#[test]
fn 多表默认全出并提示() {
    let o = run(&["--eol", "lf"], Some(TWO.as_bytes()));
    assert_eq!(o.code, 0);
    assert_eq!(o.stdout, "a\n1\n\nb,c\n2,3\n");
    assert!(o.stderr.contains("2 张表"), "应有提示: {}", o.stderr);
}

#[test]
fn quiet_抑制提示() {
    let o = run(&["-q", "--eol", "lf"], Some(TWO.as_bytes()));
    assert_eq!(o.code, 0);
    assert!(o.stderr.is_empty(), "stderr={}", o.stderr);
    assert_eq!(o.stdout, "a\n1\n\nb,c\n2,3\n");
}

#[test]
fn table_n_只出一张() {
    let o = run(&["-t", "2", "--eol", "lf"], Some(TWO.as_bytes()));
    assert_eq!(o.code, 0);
    assert_eq!(o.stdout, "b,c\n2,3\n");
    assert!(o.stderr.is_empty(), "--table 指定后不该有提示");
}

#[test]
fn table_n_越界退出码_2_且不输出半截() {
    let o = run(&["-t", "9"], Some(TWO.as_bytes()));
    assert_eq!(o.code, 2, "stderr={}", o.stderr);
    assert!(o.stdout.is_empty());
    assert!(o.stderr.contains("越界"), "{}", o.stderr);
}

#[test]
fn list_列出全部表格_且不受_table_影响() {
    let o = run(&["--list", "-t", "1"], Some(TWO.as_bytes()));
    assert_eq!(o.code, 0);
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "两张表都要列出来: {}", o.stdout);
    assert!(lines[0].starts_with("#1"), "{}", lines[0]);
    assert!(lines[1].starts_with("#2"), "{}", lines[1]);
    assert!(lines[0].contains("列数 1"), "{}", lines[0]);
    assert!(lines[1].contains("列数 2"), "{}", lines[1]);
}

#[test]
fn 没有表格时退出码_2() {
    let o = run(&[], Some("只有文字，没有表格\n".as_bytes()));
    assert_eq!(o.code, 2, "stderr={}", o.stderr);
    assert!(o.stdout.is_empty());
    assert!(o.stderr.contains("没有找到"), "{}", o.stderr);
}

// ---------------------------------------------------------------------------
// 编码
// ---------------------------------------------------------------------------

#[test]
fn gbk_输入需要显式标签_并成功解码() {
    // 「| 中 |」的 GBK 字节
    let gbk: Vec<u8> = vec![
        b'|', b' ', 0xD6, 0xD0, b' ', b'|', b'\n', b'|', b'-', b'|', b'\n',
    ];
    let bad = run(&[], Some(&gbk));
    assert_eq!(bad.code, 1, "无标签时应当拒绝");
    assert!(
        bad.stderr.contains("--encoding"),
        "要给具体出路: {}",
        bad.stderr
    );

    let good = run(&["--encoding", "gbk", "--eol", "lf"], Some(&gbk));
    assert_eq!(good.code, 0, "stderr={}", good.stderr);
    assert_eq!(good.stdout, "中\n");
}

#[test]
fn utf16le_带_bom_自动识别() {
    let mut bytes = vec![0xFF, 0xFE];
    for u in TABLE.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let o = run(&["--eol", "lf"], Some(&bytes));
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    assert_eq!(o.stdout, "名称,数量\n苹果,3\n梨,12\n");
}

#[test]
fn 不存在的输入文件退出码_1() {
    let o = run(&["definitely-no-such-file-zz.md"], None);
    assert_eq!(o.code, 1);
    assert!(o.stderr.contains("读不到"), "{}", o.stderr);
}

// ---------------------------------------------------------------------------
// 参数错误
// ---------------------------------------------------------------------------

#[test]
fn 未知选项退出码_1() {
    let o = run(&["--nope"], None);
    assert_eq!(o.code, 1);
    assert!(o.stderr.contains("未知选项"), "{}", o.stderr);
}

#[test]
fn help_与_version_退出码_0() {
    let h = run(&["--help"], None);
    assert_eq!(h.code, 0);
    assert!(h.stdout.contains("用法"), "{}", h.stdout);
    assert!(h.stdout.contains("--table"), "{}", h.stdout);

    let v = run(&["--version"], None);
    assert_eq!(v.code, 0);
    assert!(v.stdout.starts_with("mdtable "), "{}", v.stdout);
}

#[test]
fn raw_与_plain_冲突() {
    let o = run(&["--raw", "--plain"], Some(TABLE.as_bytes()));
    assert_eq!(o.code, 1);
    assert!(o.stderr.contains("冲突"), "{}", o.stderr);
}

// ---------------------------------------------------------------------------
// 单元格处理
// ---------------------------------------------------------------------------

#[test]
fn 默认还原转义_保留标记() {
    let src = "| a | b |\n| - | - |\n| x \\| y | **bold** |\n";
    let o = run(&["--eol", "lf"], Some(src.as_bytes()));
    assert_eq!(o.stdout, "a,b\nx | y,**bold**\n");
}

#[test]
fn raw_原样搬运() {
    let src = "| a | b |\n| - | - |\n| x \\| y | **bold** |\n";
    let o = run(&["--raw", "--eol", "lf"], Some(src.as_bytes()));
    assert_eq!(o.stdout, "a,b\nx \\| y,**bold**\n");
}

#[test]
fn plain_输出渲染文本() {
    let src = "| a | b |\n| - | - |\n| **bold** | `code` |\n";
    let o = run(&["--plain", "--eol", "lf"], Some(src.as_bytes()));
    assert_eq!(o.stdout, "a,b\nbold,code\n");
}

#[test]
fn 含分隔符与引号的单元格被正确转义() {
    let src = "| a | b |\n| - | - |\n| x,y | 说 \"hi\" |\n";
    let o = run(&["--eol", "lf"], Some(src.as_bytes()));
    assert_eq!(o.stdout, "a,b\n\"x,y\",\"说 \"\"hi\"\"\"\n");
}

#[test]
fn 围栏代码块里的示例表格不算表格() {
    let src = "说明：\n\n```\n| 示例 | 列 |\n| --- | --- |\n| 假 | 数据 |\n```\n\n| 真 | 表 |\n| - | - |\n| 1 | 2 |\n";
    let o = run(&["--eol", "lf"], Some(src.as_bytes()));
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    assert_eq!(o.stdout, "真,表\n1,2\n");
}

// ---------------------------------------------------------------------------
// 真实仓库文件（回归：本仓文档里的表格能被转出来）
// ---------------------------------------------------------------------------

/// 仓库根（集成测试的工作目录是 crate 目录，往上两层。
fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

#[test]
fn 仓库_readme_的表格能被转换() {
    let readme = repo_root().join("README.md");
    let o = run(&[readme.to_str().unwrap(), "--eol", "lf"], None);
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    // 端口那张表的第一行必须是表头，且值里有 7610（这条同时锁住「表格真的被解析到」）
    assert!(
        o.stdout.starts_with("项,值\n"),
        "首行应是表头: {:?}",
        o.stdout.lines().next()
    );
    assert!(o.stdout.contains("7610"), "端口值应当在结果里");
}

#[test]
fn 仓库_configuration_文档的表格能被转换_且至少一张() {
    let p = repo_root().join("docs/CONFIGURATION.md");
    if !p.exists() {
        // 文档可能被改名/移动；这条用例只保证「存在时能转」，不把文件名钉成契约
        return;
    }
    let o = run(&[p.to_str().unwrap(), "--eol", "lf", "--list"], None);
    assert_eq!(o.code, 0, "stderr={}", o.stderr);
    assert!(
        o.stdout.lines().count() > 5,
        "该文档里有好几张表，实得：\n{}",
        o.stdout
    );
}
