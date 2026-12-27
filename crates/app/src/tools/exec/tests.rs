//! `exec` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

#[test]
fn pipe_decoder_跨块多字节字符完整() {
    // 把「你好」的 UTF-8 字节切成块，模拟任意网络/管道边界，逐块喂入
    let s = "第一段中文内容：你好，世界！mixed english 检查。";
    let bytes = s.as_bytes();
    let mut dec = PipeDecoder::new(true);
    let mut out = String::new();
    let mut i = 0;
    // 用 1..=5 字节不等步长喂入，强制覆盖大量切割点
    let mut step = 1;
    while i < bytes.len() {
        let n = step.min(bytes.len() - i);
        out.push_str(&dec.push(&bytes[i..i + n]));
        i += n;
        step = step % 5 + 1;
    }
    out.push_str(&dec.finish());
    assert_eq!(out, s);
    assert!(!out.contains('\u{FFFD}'), "不得产生 U+FFFD: {out:?}");
}

/// **ANSI 剥除（实测缺陷，2026-10-25）**：`run_command` 的输出必须不带颜色转义。
///
/// 本函数是 `run_command` 结果文本的**唯一生产者**，下游是落库 / SSE 工具卡 /
/// 之后每一轮 LLM 请求——净化放这里，下游不可能漏。
///
/// 生产证据：库内 3245 条 tool 结果里 229 条含 CSI，全来自 PowerShell 7 的
/// `Format-Table` 表头着色。
///
/// 反向对照：把 `compose` 里的 `strip_ansi_str` 那一行删掉（直接用 `raw`），本用例即红。
#[test]
fn compose_剥掉ANSI且不吞正文() {
    let sh = ShellInfo {
        name: "pwsh".into(),
        program: std::path::PathBuf::from("pwsh"),
        flag: "-Command",
        is_powershell: true,
    };
    // 生产实测形态：表头着色 + 正文
    let out = compose(
        &sh,
        b"\x1b[32;1mName\x1b[0m  \x1b[32;1mLength\x1b[0m\r\nfoo  1\r\n",
        b"",
        Some(0),
        false,
        60,
        false,
        None,
    )
    .0;
    assert!(
        !out.contains('\u{1b}'),
        "命令输出不得带 ANSI 控制字符（会落库并进入之后每一轮请求）: {out:?}"
    );
    assert!(
        out.contains("Name") && out.contains("Length") && out.contains("foo"),
        "剥转义不得吞正文: {out:?}"
    );
    // stderr 也要剥（同一个 compose，两条管道同一判据）
    let both = compose(
        &sh,
        b"ok\n",
        b"\x1b[31mboom\x1b[0m\n",
        Some(1),
        false,
        60,
        false,
        None,
    )
    .0;
    assert!(!both.contains('\u{1b}'), "stderr 同样要剥: {both:?}");
    assert!(both.contains("boom"), "stderr 正文不得被吞: {both:?}");
}

/// PowerShell 解码器流结束时：非法字节之后的合法尾部必须保留（不得整体丢弃）。
///
/// 反向对照：把 `finish` 的 Ps 分支改回 `from_utf8(take).unwrap_or_default()` →
/// 返回空串，本用例红。
#[test]
fn pipe_decoder_ps_finish保留非法字节后的合法尾部() {
    let mut d = PipeDecoder::new(true);
    let pushed = d.push(b"ok\xffbad");
    assert_eq!(pushed, "ok", "push 只吐出坏字节之前的合法前缀");
    let tail = d.finish();
    assert!(
        tail.contains("bad"),
        "流结束时非法字节后的合法尾部不得丢: {tail:?}"
    );
    assert_eq!(tail, "bad", "非法字节丢弃、合法尾部原样保留: {tail:?}");
}

/// 超时回执必须把「常驻进程」指向 `background_run`。
///
/// 守的失败模式（操作者 2026-12 报「用执行命令跑后台指令直接卡死」）：同步命令撞
/// 看门狗后只说「命令超时」，模型不知道是工具选错了，往往原地再跑一遍、再白等 60s。
///
/// 反向对照：把 `compose` 超时分支里那句 background_run 提示删掉 → 本用例即红。
#[test]
fn compose_超时回执把常驻进程指向background_run() {
    let sh = ShellInfo {
        name: "pwsh".into(),
        program: std::path::PathBuf::from("pwsh"),
        flag: "-Command",
        is_powershell: true,
    };
    let t = compose(&sh, b"", b"", None, true, 60, false, None).0;
    assert!(t.contains("命令超时"), "超时回执应标出超时: {t}");
    assert!(
        t.contains("常驻") && t.contains("background_run"),
        "超时回执必须提示常驻进程改用 background_run: {t}"
    );
}

/// 采集层截断必须显式告知：captured_overflow=true 时输出含「采集上限」提示，
/// 否则超量输出被静默丢弃、统计低报真实数据量。
#[test]
fn compose_采集截断提示() {
    let sh = ShellInfo {
        name: "pwsh".into(),
        program: std::path::PathBuf::from("pwsh"),
        flag: "-Command",
        is_powershell: true,
    };
    // 正常：无提示
    let normal = compose(&sh, b"hello\n", b"", Some(0), false, 60, false, None).0;
    assert!(
        !normal.contains("采集上限"),
        "未溢出不应出现采集上限提示: {normal}"
    );

    // 溢出：必须有明确提示，且不影响既有内容
    let over = compose(&sh, b"hello\n", b"", Some(0), false, 60, true, None).0;
    assert!(over.contains("采集上限"), "溢出必须提示: {over}");
    assert!(over.contains("8MB"), "应写明上限大小: {over}");
    assert!(over.starts_with("hello"), "原有输出应保留: {over}");

    // 溢出 + 超时：两条提示共存
    let both = compose(&sh, b"partial\n", b"", None, true, 5, true, None).0;
    assert!(
        both.contains("采集上限") && both.contains("命令超时"),
        "两种提示应共存: {both}"
    );
}

#[test]
fn pipe_decoder_非法字节不散布UFFFD() {
    // 完整合法 UTF-8 里混入一个坏字节：该字节被丢弃，输出其余内容且无 U+FFFD
    let mut good = "正常文本AB".as_bytes().to_vec();
    good.extend_from_slice(&[0xFF, 0xFE]); // 非法字节
    good.extend_from_slice("尾部OK".as_bytes());
    let mut dec = PipeDecoder::new(true);
    let out = dec.push(&good[..good.len() / 2]);
    let out2 = dec.push(&good[good.len() / 2..]);
    let out3 = dec.finish();
    let all = format!("{out}{out2}{out3}");
    assert!(
        !all.contains('\u{FFFD}'),
        "非法字节不应转成 U+FFFD: {all:?}"
    );
}

/// 清理落盘目录：只删 `out-*.txt` 且 mtime 早于阈值的文件；新文件与非 out- 文件保留。
/// 用可控 cutoff 覆盖边界（不依赖写 mtime 的系统调用）。
#[test]
fn cleanup_spill_只删过期out文件() {
    use std::time::{Duration, SystemTime};
    let dir = std::env::temp_dir().join("coder-shell-tool-cleanup-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("out-1.txt"), "a").unwrap();
    std::fs::write(dir.join("out-2.txt"), "b").unwrap();
    std::fs::write(dir.join("keep.log"), "c").unwrap(); // 非 out-*.txt
    std::fs::write(dir.join("out-3.bin"), "d").unwrap(); // 非 .txt

    let now = SystemTime::now();
    let purge = |dir: &std::path::Path, cutoff| {
        crate::platform::tempfiles::purge_matching_in(
            dir,
            cutoff,
            crate::platform::tempfiles::is_spill_file,
        )
    };
    // cutoff 在过去 → 所有文件都「未过期」，一个都不删
    assert_eq!(purge(&dir, now - Duration::from_secs(3600)), 0);
    // cutoff 在很远的将来 → 两个 out-*.txt 都「过期」被删，其余保留
    assert_eq!(
        purge(&dir, now + Duration::from_secs(3600)),
        2,
        "应删除 2 个 out-*.txt"
    );
    assert!(!dir.join("out-1.txt").exists());
    assert!(!dir.join("out-2.txt").exists());
    assert!(dir.join("keep.log").exists(), "非 out 文件应保留");
    assert!(dir.join("out-3.bin").exists(), "非 .txt 应保留");

    // 目录不存在 → 0，不 panic
    assert_eq!(
        purge(&dir.join("no-such-dir"), now + Duration::from_secs(3600)),
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn truncate_头部保留与统计信息() {
    let mut content = String::new();
    for i in 0..2500 {
        content.push_str(&format!("line {i}\n"));
    }
    let t = truncate_head_tail(&content).expect("应触发截断");
    assert!(t.by_lines);
    assert_eq!(t.total_lines, 2500);
    assert_eq!(t.head_kept, 1000);
    assert_eq!(t.tail_kept, 1000);
    assert!(t.text.starts_with("line 0"));
    assert!(t.text.contains("line 2499"));
}

/// 未超限（行数与字节数都在界内）必须返回 None——截断判定不得误伤正常输出。
#[test]
fn truncate_未超限不截断() {
    assert!(truncate_head_tail("").is_none());
    assert!(truncate_head_tail("单行短文本").is_none());
    // 恰好等于行数上限：> 才截断，等号放行
    let exact = "x\n".repeat(TRUNC_LINES);
    assert_eq!(exact.lines().count(), TRUNC_LINES);
    assert!(
        truncate_head_tail(&exact).is_none(),
        "恰好 {TRUNC_LINES} 行不应触发截断"
    );
}

/// **字节兜底必须保尾**：25500 行、保留头 1000 + 尾 1000 后仍超 50KB 时，
/// 旧实现从头部切，于是尾部的报错整段消失，而提示却声称「保留头 1000 + 尾 1000」。
///
/// 构造：前 1000 行是进度噪声（每行 20 字节），后 1000 行里最后一行是 `error:`。
/// 中间省略后头尾合计约 40KB，仍未过 50KB——于是把行做大到超限。
///
/// 反向对照：把 `super::limit::tail_bytes` 改回 `crate::platform::text::truncate_bytes`，
/// 下面的 `contains("error:")` 立即变红。
#[test]
fn truncate_字节兜底保留尾部报错() {
    let mut content = String::new();
    for i in 0..1000 {
        content.push_str(&format!("progress noise {i:04} \n"));
    }
    for i in 0..1000 {
        content.push_str(&format!("build step {i:04} {}\n", "x".repeat(60)));
    }
    content.push_str("error: cannot find value `foo` in this scope\n");
    assert!(content.len() > MAX_BYTES, "前置条件：必须超过字节上限");

    let t = truncate_head_tail(&content).expect("应触发截断");
    assert!(
        t.text.contains("error: cannot find value"),
        "尾部的报错行必须保留下来（字节兜底不得只保头）"
    );
    assert!(
        t.text.contains("超出部分已省略"),
        "切掉的部分必须有明确标记: {}…",
        &t.text[..t.text.len().min(200)]
    );
    // 降级为字节路径后不得再声称「保留了头 N 行」——那句话在那条路径上是假的。
    assert!(
        !t.by_lines,
        "字节路径必须把 by_lines 降级，否则提示会自相矛盾"
    );
    assert_eq!(t.head_kept, 0);
}

/// 行数超限但字节未超：头尾各 1000 行，两端的哨兵行都在。
#[test]
fn truncate_行数路径保留头尾两端() {
    let mut content = String::new();
    content.push_str("HEAD_SENTINEL\n");
    for i in 0..2498 {
        content.push_str(&format!("m{i}\n"));
    }
    content.push_str("TAIL_SENTINEL\n");
    let t = truncate_head_tail(&content).expect("2500 行应触发行数截断");
    assert!(t.by_lines);
    assert!(t.text.contains("HEAD_SENTINEL"), "头部哨兵应保留");
    assert!(t.text.contains("TAIL_SENTINEL"), "尾部哨兵应保留");
    assert!(t.text.contains("中间省略"), "中间必须有省略标记");
}

/// decode 的 GBK 回退分支：非 PowerShell shell 下，非 UTF-8 字节必须按 GBK 解码，
/// 不得硬解成乱码。（此前该分支在测试里从未被走到——`compose` 测试只传 is_powershell=true 且输入为纯 ASCII。）
#[test]
fn decode_非powershell_回退GBK() {
    // "中文GBK测试" 的 GBK 字节（在 UTF-8 下是非法序列，必然触发回退）
    let gbk = [
        0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0xB2, 0xE2, 0xCA, 0xD4,
    ];
    assert_eq!(decode(&gbk, false), "中文GBK测试");
    // 合法 UTF-8 走直通，零拷贝借用原缓冲
    let utf8 = "中文OK".as_bytes();
    let d = decode(utf8, false);
    assert!(
        matches!(d, std::borrow::Cow::Borrowed(_)),
        "合法输入应零拷贝"
    );
    assert_eq!(d, "中文OK");
    // PowerShell 分支：强制按 UTF-8 宽容解码（非法字节降级为 U+FFFD，不猜测 GBK）
    let ps = decode(&gbk, true);
    assert!(!ps.contains("中文"), "PowerShell 分支不应做 GBK 猜测: {ps}");
}

/// decode 的**整段**判据：前缀是纯 ASCII、后半段是 GBK 中文时，必须整段按 GBK 解码。
///
/// 这是真实形状：中文 Windows 上 `cmd /c git …` / `java` / 旧工具的报错就是
/// 「英文前缀 + GBK 中文」。旧实现只看前 4KB 是否合法 UTF-8，前缀是 ASCII 就整段按 UTF-8
/// 宽容解码，于是中文全变 `����`，不报错不告警。
///
/// 反向对照：把 `decode` 改成只探前缀（回到 `&bytes[..4096]` 那个判据）→ 本用例红。
#[test]
fn decode_纯ASCII前缀后的GBK中文不静默乱码() {
    let mut bytes = b"error: ".to_vec();
    // 前缀必须**超过 4KB**：这个缺陷的形状是「前 4KB 全 ASCII、GBK 中文在后面」——
    // 前缀短于 4KB 时，探测本身就看得见那串 GBK，旧实现也会落进 GBK 分支，用例就成了假绿
    // （实测：前缀 519 字节时，把实现改回只探前 4KB，本用例依然结结实实通过）。
    bytes.extend(vec![b'.'; 5000]);
    // 「中文GBK测试」的 GBK 字节
    bytes.extend([
        0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0xB2, 0xE2, 0xCA, 0xD4,
    ]);
    let got = decode(&bytes, false);
    assert!(
        got.ends_with("中文GBK测试"),
        "英文前缀之后的 GBK 中文必须按 GBK 解码，实际: {got}"
    );
    assert!(!got.contains('\u{FFFD}'), "不得散布 U+FFFD: {got}");
}

/// 尾部不完整（`error_len() == None`）不得判成 GBK：输出被 `MAX_CAPTURE_BYTES` 截断、
/// 恰好切在多字节字符中间时就是这个形状，判成 GBK 会把前面整段 UTF-8 打乱。
///
/// 反向对照：把 `Err(e) if e.error_len().is_none()` 那条分支删掉 → 本用例红。
#[test]
fn decode_尾部截断在多字节字符中间不误判() {
    let s = "中文字符串";
    let bytes = s.as_bytes();
    // 截在「文」的第 2 个字节上：只有完整字符的部分是合法 UTF-8，尾部是不完整序列
    let cut = &bytes[..4];
    let e = std::str::from_utf8(cut).unwrap_err();
    assert!(
        e.error_len().is_none(),
        "前置条件：必须是尾部不完整而非非法序列"
    );
    let got = decode(cut, false);
    assert!(got.starts_with("中"), "完整字符部分必须保留，实际: {got}");
}

/// clamp_timeout 的三条分支：None 取默认、下界抬到 1、上界压到 max。
/// 该函数决定 run_command / background_run / background_wait 的超时语义，此前无任何单测。
#[test]
fn clamp_timeout_三分支() {
    assert_eq!(clamp_timeout(None, 60, 300), 60, "None 应取默认值");
    assert_eq!(clamp_timeout(Some(120), 60, 300), 120, "区间内原样保留");
    assert_eq!(clamp_timeout(Some(0), 60, 300), 1, "低于下界抬到 1");
    assert_eq!(clamp_timeout(Some(99999), 60, 300), 300, "高于上界压到 max");
}

/// resolved_command 的两条分支：PowerShell 加 UTF-8 前缀，其他 shell 原样。
/// 前缀缺失会让 pwsh 按 ANSI 代码页输出，非 ASCII 内容直接乱码。
#[test]
fn resolved_command_仅powershell加UTF8前缀() {
    let ps = ShellInfo {
        name: "pwsh".into(),
        program: PathBuf::from("pwsh"),
        flag: "-Command",
        is_powershell: true,
    };
    let got = resolved_command(&ps, "Write-Output '中'");
    assert!(got.contains("OutputEncoding"), "应设置输出编码: {got}");
    assert!(
        got.ends_with("Write-Output '中'"),
        "原命令应原样保留在末尾: {got}"
    );

    let sh = ShellInfo {
        name: "cmd".into(),
        program: PathBuf::from("cmd"),
        flag: "/C",
        is_powershell: false,
    };
    assert_eq!(resolved_command(&sh, "echo hi"), "echo hi");
}

/// pump_into 的采集上限：超过 cap 的部分不得进入缓冲，且必须置 overflow 标记。
/// compose 的「采集上限」提示完全依赖这个标记——标记没置位，超量输出就被静默丢弃。
#[tokio::test]
async fn pump_into_超上限停止采集并置标记() {
    use std::sync::atomic::AtomicBool;
    let payload = [b'x'; 100];
    let shared = Arc::new(Mutex::new(Vec::new()));
    let overflow = Arc::new(AtomicBool::new(false));
    // cap = 40：只应收集前 40 字节，其余读出来但丢弃
    pump_into(&payload[..], 40, shared.clone(), overflow.clone()).await;
    assert_eq!(shared.lock().await.len(), 40, "缓冲应停在上限");
    assert!(
        overflow.load(Ordering::Relaxed),
        "超限必须置 overflow 标记，否则模型无法得知输出被截断"
    );

    // 未超限：不置标记，全部收集
    let shared2 = Arc::new(Mutex::new(Vec::new()));
    let ov2 = Arc::new(AtomicBool::new(false));
    pump_into(&payload[..], 100, shared2.clone(), ov2.clone()).await;
    assert_eq!(shared2.lock().await.len(), 100, "刚好等于上限应全部收集");
    assert!(!ov2.load(Ordering::Relaxed), "未超限不应置标记");

    // cap = 0：一个字节都不收，但必须置标记（否则等于静默丢弃）
    let shared3 = Arc::new(Mutex::new(Vec::new()));
    let ov3 = Arc::new(AtomicBool::new(false));
    pump_into(&payload[..], 0, shared3.clone(), ov3.clone()).await;
    assert!(shared3.lock().await.is_empty());
    assert!(ov3.load(Ordering::Relaxed), "cap=0 仍须告知有数据被丢弃");
}

/// PipeDecoder 的 GBK 分支（非 PowerShell shell）：**回归 `后台任务输出全空`**。
///
/// 旧实现用 `decode_to_string(chunk, &mut s, false)` 逐块解码：该 API 把不完整尾字节
/// 留在**解码器内部**而非写进新 `String`，下一轮又是新缓冲，配对永不成字，`finish` 也
/// 吐不出来——实测任何输入（含生产用的 8192 字节块）都产出空串且 `had_errors=false`。
/// 表现为「shell 非 PowerShell 时，background_run 采集到的输出恒为空且无任何提示」。
/// 本测试逐一覆盖 1/2/3/5/7/8192 字节块长，确保跨任意块边界都逐字符还原。
#[test]
fn pipe_decoder_gbk分支不丢输出() {
    let src = "GBK 中文内容：测试跨块边界完整性。ABC123";
    let (gbk, _, had_errors) = encoding_rs::GBK.encode(src);
    assert!(!had_errors, "测试数据应可 GBK 编码");
    let bytes = gbk.to_vec();

    for step in [1usize, 2, 3, 5, 7, 8192] {
        let mut dec = PipeDecoder::new(false);
        let mut out = String::new();
        let mut i = 0;
        while i < bytes.len() {
            let n = step.min(bytes.len() - i);
            out.push_str(&dec.push(&bytes[i..i + n]));
            i += n;
        }
        out.push_str(&dec.finish());
        assert_eq!(out, src, "块长 {step} 应逐字符还原（旧实现恒返回空串）");
        assert!(!out.contains('\u{FFFD}'), "块长 {step} 不得掺入替换字符");
    }
}

/// GBK 分支的块边界：双字节字符被一切为二时，首字节必须留待下一块，不得提前消费或丢弃。
#[test]
fn pipe_decoder_gbk分支跨块保留半字符() {
    let (gbk, _, _) = encoding_rs::GBK.encode("中文字");
    let bytes = gbk.to_vec();
    assert_eq!(bytes.len(), 6, "3 个 GBK 汉字应为 6 字节");
    let mut dec = PipeDecoder::new(false);
    // 首块 1 字节 = 「中」的首字节，不构成完整序列 → 不产出、留在 pending
    assert_eq!(dec.push(&bytes[..1]), "", "单独的 GBK 首字节不应产出文本");
    // 补上第二字节 → 凑成「中」
    assert_eq!(dec.push(&bytes[1..2]), "中");
    // 一次喂剩余的 4 字节（两个完整汉字）
    assert_eq!(dec.push(&bytes[2..]), "文字");
    assert_eq!(dec.finish(), "", "已全部消费，finish 应无残留");
}

/// GBK 分支的 finish：流结束时若仍有孤立首字节（真实损坏），按 GBK 宽容解码，
/// 不 panic、不静默丢弃（丢弃等于「有输出却读不到」）。
#[test]
fn pipe_decoder_gbk分支finish处理孤立字节() {
    let mut dec = PipeDecoder::new(false);
    // 0xD6 是「中」的首字节，单独出现即不完整
    let out = dec.push(&[0xD6]);
    assert_eq!(out, "", "不完整序列不应承诺产出");
    let tail = dec.finish();
    assert!(
        !tail.is_empty(),
        "finish 必须吐出残留（宽容解码），不得静默丢弃"
    );
    assert_eq!(dec.finish(), "", "finish 后状态应清空且幂等");
}

/// PipeDecoder::finish 的 Ps 分支在残留不完整时不得 panic（丢弃而非崩溃），
/// 且已完成部分必须已返回。此前只覆盖了「pending 为空」的早退路径。
#[test]
fn pipe_decoder_finish_残留不完整不panic() {
    let mut dec = PipeDecoder::new(true);
    // 「中」的首字节单独喂入 → 属于不完整序列，push 返回空、留在 pending
    let partial = &"中".as_bytes()[..1];
    assert_eq!(dec.push(partial), "", "不完整字符不应产出文本");
    // finish 丢弃残留（不 panic、不散布 U+FFFD）
    let tail = dec.finish();
    assert!(tail.is_empty() || !tail.contains('\u{FFFD}'), "{tail:?}");

    // 正常完整输入：finish 之后状态清空，再 finish 返回空
    let mut dec2 = PipeDecoder::new(true);
    assert_eq!(dec2.push("完整文本".as_bytes()), "完整文本");
    assert_eq!(dec2.finish(), "");
    assert_eq!(dec2.finish(), "", "finish 应幂等");
}

/// stdout 与 stderr 都为空时，必须**明说「跑了但没输出」**，而不是只陈述「空」。
///
/// 为什么（2026-11-24，对账 SWE-agent 的 ACI 原则「Make silence explicit」）：
/// 一句 `(无输出)` 与「命令根本没执行 / 失败且未捕获输出」在模型眼里同形，
/// 它会因此重跑一次或换命令。带上成功语义，模型才不必怀疑自己那一步是否生效。
///
/// 反向对照：把 `compose` 里的这句话改回 `"(无输出)"` → 本用例红。
#[test]
fn compose_空输出必须明说已成功执行() {
    let sh = ShellInfo {
        name: "pwsh".into(),
        program: std::path::PathBuf::from("pwsh"),
        flag: "-Command",
        is_powershell: true,
    };
    let out = compose(&sh, b"", b"", Some(0), false, 60, false, None).0;
    assert!(
        out.contains("成功") && out.contains("没有产生任何输出"),
        "空输出必须说明命令已成功执行（否则模型无法与「失败且未捕获」区分）: {out:?}"
    );
}

/// 空输出时的结论**必须按实际结局分档**，不得无条件说「成功」。
///
/// 为何必须有（2026-12 审查 P2）：旧实现无条件写「命令已执行成功」，而尾部又追加
/// `Exit code: 1` / 「命令超时」——同一段文本里两句话自相矛盾。触发极常见：
/// `git diff --quiet`（无差异即退出码 1 且零输出）、`Select-String -Quiet`、
/// `x && echo ok` 这类「退出码即答案」的命令全是这种形态。
///
/// 反向对照：把 `compose` 里那句改回无条件「已执行成功」→ 本用例两条断言都红。
#[test]
fn compose_空输出时失败与超时不得说成成功() {
    let sh = ShellInfo {
        name: "pwsh".into(),
        program: std::path::PathBuf::from("pwsh"),
        flag: "-Command",
        is_powershell: true,
    };
    let failed = compose(&sh, b"", b"", Some(1), false, 60, false, None).0;
    assert!(
        !failed.contains("成功"),
        "非零退出码不得说成已成功执行: {failed:?}"
    );
    assert!(
        failed.contains("退出码 1"),
        "必须把真实退出码写进结论: {failed:?}"
    );

    let timed_out = compose(&sh, b"", b"", None, true, 60, false, None).0;
    assert!(
        !timed_out.contains("成功"),
        "超时不得说成已成功执行: {timed_out:?}"
    );
    assert!(timed_out.contains("超时"), "{timed_out:?}");
}
