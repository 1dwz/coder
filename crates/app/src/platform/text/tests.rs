use super::*;

#[test]
fn 字符截断_超长补省略号且计数正确() {
    assert_eq!(truncate_chars("abc", 5), "abc");
    assert_eq!(truncate_chars("abcdef", 4), "abc…");
    // 多字节字符按字符计，不按字节
    assert_eq!(truncate_chars("你好世界再见", 3), "你好…");
    // max = 0 不得 panic（saturating_sub 保证）
    assert_eq!(truncate_chars("abc", 0), "…");
}

#[test]
fn 字节截断_不切断多字节字符() {
    // "汉" 占 3 字节：10 字节上限落在第 4 个字的中间 → 回退到 9 字节
    let s = "汉".repeat(10);
    assert_eq!(truncate_bytes(&s, 10), "汉汉汉");
    assert_eq!(truncate_bytes("abcdef", 3), "abc");
    assert_eq!(truncate_bytes("abc", 10), "abc");
    assert_eq!(truncate_bytes("汉字", 0), "");
}

#[test]
fn 字节截断结果恒为合法_utf8() {
    for text in ["你好世界", "a汉b字c", "emoji🙂tail"] {
        for limit in 0..=text.len() + 2 {
            let out = truncate_bytes(text, limit);
            assert!(std::str::from_utf8(out.as_bytes()).is_ok());
            assert!(out.len() <= limit || text.len() <= limit);
        }
    }
}

#[test]
fn 去ANSI只吞完整CSI序列不吞正文() {
    // 纯文本零改动
    assert_eq!(strip_ansi_bytes(b"plain"), b"plain");
    assert_eq!(strip_ansi_bytes(b""), b"");
    // 典型形态：颜色开/关、带参数的复合序列、无参数 `[m` 复位
    assert_eq!(strip_ansi_bytes(b"\x1b[32mOK\x1b[0m"), b"OK");
    assert_eq!(strip_ansi_bytes(b"a\x1b[1;2mb\x1b[mc"), b"abc");
    // 生产实测形态：PowerShell Format-Table 表头
    assert_eq!(
        strip_ansi_bytes(b"\x1b[32;1mName\x1b[0m  \x1b[32;1mLength\x1b[0m"),
        b"Name  Length"
    );
    // 不完整的序列：原样保留尾部，绝不吞内容
    assert_eq!(strip_ansi_bytes(b"tail\x1b[32"), b"tail\x1b[32");
    // 单独的 ESC 不是 CSI：也原样保留（不猜作者意图）
    assert_eq!(strip_ansi_bytes(b"e\x1bx"), b"e\x1bx");
    // ESC 在末尾（无后继字节）：不得越界，原样保留
    assert_eq!(strip_ansi_bytes(b"end\x1b"), b"end\x1b");
}

/// `strip_ansi_str` 是工具结果净化的入口，两条不变量：
/// ① **无 ESC 时零分配借回原串**（热路径：绝大多数工具结果没有控制序列）；
/// ② 有 ESC 时剥干净且**结果仍是合法 UTF-8**——CSI 整段是 ASCII，不可能切在多字节字符中间。
#[test]
fn 去ANSI字符串版_无转义时借用_有转义时剥净() {
    use std::borrow::Cow;

    let clean = "普通输出，没有控制序列";
    match strip_ansi_str(clean) {
        Cow::Borrowed(s) => assert_eq!(s, clean),
        Cow::Owned(s) => panic!("无 ESC 时必须零分配借用，实际复制成 {s:?}"),
    }

    // 多字节正文夹着转义：剥完正文必须逐字不变（这是「不切半个字符」的直接证据）
    let noisy = "前缀\x1b[32;1m中间\x1b[0m后缀🙂";
    assert_eq!(strip_ansi_str(noisy), "前缀中间后缀🙂");
    assert!(std::str::from_utf8(strip_ansi_str(noisy).as_bytes()).is_ok());

    // 不完整序列原样保留（与 bytes 版同一判据，避免两版漂移）
    assert_eq!(strip_ansi_str("tail\x1b[32"), "tail\x1b[32");
}

/// 用**生产库真实数据**当输入：这是最接近线上的一次对照。
///
/// 下面这串逐字取自生产库 `messages.tool_result`（`run_command`，修复前的行），
/// 形态是 PowerShell 7 `Format-Table` 的表头着色。修复前它会被原样落库、
/// 原样进 SSE 工具卡、原样进入之后每一轮 LLM 请求。
#[test]
fn 实测_生产库真实ANSI样本可被剥净() {
    let real = "\r\n\u{1b}[32;1mName                           \u{1b}[0m\u{1b}[32;1m   Length\u{1b}[0m\r\n\
                ----                           ------   \r\n\
                baseline-commit.txt                   42\r\n";
    let clean = strip_ansi_str(real);
    assert!(
        !clean.contains('\u{1b}'),
        "生产实测形态必须被剥干净: {clean:?}"
    );
    // 正文一个字都不能少：这是「剥转义不吞内容」在真实数据上的验证
    assert!(clean.contains("baseline-commit.txt"));
    assert!(clean.contains("Name"));
    assert!(clean.contains("Length"));
    assert!(clean.contains("----"), "分隔行不得被吃掉");
    assert_eq!(
        clean.lines().count(),
        real.lines().count(),
        "剥除不得改变行数"
    );
    // 表头与数据的相对位置不变（表格仍可读）
    let lines: Vec<&str> = clean.lines().collect();
    assert!(
        lines[1].trim_start().starts_with("Name"),
        "表头行应仍是第 2 行: {lines:?}"
    );
}

#[test]
fn 二进制嗅探_前缀含nul才判二进制() {
    assert!(!looks_binary(b""));
    assert!(!looks_binary("普通文本，含汉字与 emoji 🙂".as_bytes()));
    assert!(looks_binary(b"abc\x00def"));
    // 只看前缀：NUL 在 8 KiB 之后不算（与四个读入点的旧前缀嗅探同口径）

    let mut tail = vec![b'a'; BINARY_SNIFF_BYTES + 10];
    tail[BINARY_SNIFF_BYTES + 2] = 0;
    assert!(!looks_binary(&tail));
    // 恰在嗅探窗口内（最后一个字节）算
    let mut edge = vec![b'a'; BINARY_SNIFF_BYTES];
    edge[BINARY_SNIFF_BYTES - 1] = 0;
    assert!(looks_binary(&edge));
}

/// **生产代码里不得再出现裸 `std::fs::write` 写工作区文件。**
///
/// 判据来自 `.coder/memory/数据与回收.md` 的「凡写工作区文件都必须走 `write_atomic`」：
/// 「凡写工作区文件都必须走 `write_atomic`」——裸写在进程被杀 / 磁盘满时留下半截文件，
/// 而下次启动往往静默回退成空配置或空数据。
///
/// 这条是**静态**判据而不是行为用例：半截文件需要进程中断才能复现，单测里造假崩溃
/// 没有意义（`edit_file` 那条用例的注释里有同样的说明）。静态判据能让「新加一个
/// 落盘点时忘了走原子写」立刻变红，而那正是这条纪律过去一次次失守的方式
/// （`edit_file` 结果文件、粘贴落盘，两处各漏一次）。
///
/// **允许的例外**（都在这里，不在源码里写 `#[allow]`）：
/// - `text.rs` 自身（原子写的实现要写临时文件）；
/// - 测试代码（`*tests*`）与 `#[cfg(test)]` 块内的测试夹具。
///
/// 反向对照：在 `routes/files.rs` 里把 `write_atomic_bytes` 改回 `std::fs::write`
/// → 本用例红（实测过，见本轮提交说明）。
#[test]
fn 生产路径不得有裸文件写() {
    use std::path::{Path, PathBuf};

    /// 递归收集 `src` 下的 `.rs`（跳过 tests 目录与测试文件）。
    fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if name != "tests" && name != "test_support" {
                    rs_files(&p, out);
                }
            } else if name.ends_with(".rs") && !name.contains("tests") {
                out.push(p);
            }
        }
    }

    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rs_files(&src, &mut files);
    assert!(
        files.len() > 20,
        "扫描面太小（{} 个文件），判据可能已失联",
        files.len()
    );

    let mut offenders: Vec<String> = Vec::new();
    for f in files {
        // 相对路径只用于**报错时指认文件**，不做分隔符归一（Windows 反斜杠无妨）。
        let rel = f
            .strip_prefix(&src)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 原子写的实现自己当然要写文件（它写的是临时文件）。
        if rel.replace('\\', "/") == "platform/text.rs" {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        // 剥掉注释行：解释为什么禁止裸写的注释里会**逐字**出现这段话。
        let code: String = text
            .lines()
            .map(|l| l.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        // 跳过 `#[cfg(test)]` 块覆盖的行：那是测试夹具（造临时文件、写期望内容），
        // 与「生产落盘」是两件事。判据：从该行往上找最近的 `#[cfg(test)]` 或
        // `mod tests`，中间没有 `}` 把它关上就算在测试块里。
        // 用行扫描而不是真解析 Rust：本判据只需要「别把测试夹具当生产写点」。
        let lines_vec: Vec<&str> = code.lines().collect();
        let in_test_block = |idx: usize| -> bool {
            for j in (0..=idx).rev() {
                let l = lines_vec[j].trim();
                if l.starts_with("#[cfg(test)]") || l.starts_with("mod tests") {
                    return true;
                }
                // 回到模块顶层（缩进为空且是闭括号）就停下
                if l == "}" && !lines_vec[j].starts_with(' ') {
                    return false;
                }
            }
            false
        };
        for (i, line) in code.lines().enumerate() {
            // 只盯 `std::fs::write` / `fs::write`，且排除 `write_atomic*` 与 tokio 版
            let t = line.trim();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            if (t.contains("std::fs::write(") || t.contains("fs::write("))
                && !t.contains("write_atomic")
                && !t.contains("tokio::fs::write")
                && !in_test_block(i)
            {
                offenders.push(format!("{rel}:{} {}", i + 1, t));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "生产代码里出现了裸文件写——崩溃/被杀时留下半截文件，下次启动往往静默回退成空数据。\n\
         改用 `crate::platform::text::write_atomic`（字符串）或 `write_atomic_bytes`（任意字节）。\n  {}",
        offenders.join("\n  ")
    );
}

/// **回归（2026-11-17）**：ANSI 剥除必须覆盖 OSC 与其它 ESC 序列，不能只认 CSI。
///
/// 现实里最常见的「非 CSI」是 **OSC 超链接**（`\e]8;;<url>\e\<text>\e]8;;\e\`）：
/// `ls --color=always`、npm、git、cargo 在现代终端下都会发它。只认 `ESC [`
/// 的实现会把整条 `]8;;https://…` 原样漏进工具结果——用户看到的是乱码 URL，
/// 而模型会把它当成正文的一部分复述出来。
///
/// 判据：剥完之后结果里**不得再含任何 ESC 字节**（这是所有形态的统一判据，
/// 不必逐条枚举），且可见文本必须完整保留。
#[test]
fn ansi剥除覆盖OSC与其它ESC序列() {
    // ① OSC 8 超链接（ST 结尾 = ESC 后跟反斜杠）
    let with_link = concat!(
        "查看 \u{1b}]8;;https://example.com/a\u{1b}",
        "\\",
        "这里\u{1b}]8;;\u{1b}",
        "\\",
        " 完"
    );
    let out = strip_ansi_str(with_link);
    assert!(
        !out.contains('\u{1b}'),
        "OSC 超链接必须被剥掉，不能把 `]8;;https://…` 漏进输出: {out:?}"
    );
    assert!(out.contains("这里"), "可见文本不得丢失: {out:?}");
    assert!(
        out.contains("查看") && out.contains("完"),
        "前后文本都要保留: {out:?}"
    );

    // ② OSC 用 BEL 结尾（另一种常见写法：`\e]0;title\a`）
    let with_bel = "前\u{1b}]0;窗口标题\u{7}后";
    let out2 = strip_ansi_str(with_bel);
    assert!(
        !out2.contains('\u{1b}'),
        "BEL 结尾的 OSC 也必须剥掉: {out2:?}"
    );
    assert_eq!(out2, "前后", "标题不应留在正文里: {out2:?}");

    // ③ 简单 ESC 序列（字符集切换 `ESC ( B`，两字节）
    let with_charset = "a\u{1b}(Bb";
    let out3 = strip_ansi_str(with_charset);
    assert!(
        !out3.contains('\u{1b}'),
        "简单 ESC 序列也必须剥掉: {out3:?}"
    );
    assert_eq!(out3, "ab");

    // ④ CSI 照旧（回归）
    let csi = "\u{1b}[31m红字\u{1b}[0m";
    assert_eq!(strip_ansi_str(csi), "红字");

    // ⑤ 无 ESC 时零分配直通（别为了这个改动引入拷贝）
    assert!(matches!(
        strip_ansi_str("纯文本"),
        std::borrow::Cow::Borrowed(_)
    ));
}
