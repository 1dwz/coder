//! `fs` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

/// 历史用例的运行入口：一律按**缺省档**（`WriteSandbox::Off`）跑。
///
/// 同名的本地定义会遮蔽 `use super::*` 带进来的那个 `write_file`，因此既有调用点一字不改、
/// 语义也不变（缺省档必须与改动前逐字一致，这条正是靠它们守住的）；写路径策略的用例单独
/// 显式传档位。
async fn write_file(cwd: &Path, args: &serde_json::Value) -> ExecuteResponse {
    super::write_file(cwd, WriteSandbox::Off, args).await
}

#[test]
fn resolve_path_rules() {
    let base = Path::new("D:/tmp/base");
    // 相对路径 → 基于 cwd
    assert_eq!(
        resolve_path(base, "a/b.txt"),
        PathBuf::from("D:/tmp/base").join("a/b.txt")
    );
    assert_eq!(
        resolve_path(base, "../out.txt"),
        PathBuf::from("D:/tmp/base").join("../out.txt")
    );
    // 绝对路径 → 原样（不再限制）
    assert_eq!(
        resolve_path(base, "C:/Windows/system32"),
        PathBuf::from("C:/Windows/system32")
    );
    // 根相对路径 → 挂到 cwd 所在盘符
    assert_eq!(
        resolve_path(base, "/etc/hosts"),
        PathBuf::from("D:/etc/hosts")
    );
}

/// 回归：目录联接（junction）/符号链接必须标为 `type:"link"` 并给出目标类型，
/// 不得被 `metadata`（跟随）解析成 file/dir 而误报（Windows 上 junction 曾被报成 file 0 字节）。
#[cfg(windows)]
#[tokio::test]
async fn list_dir_识别链接与联接() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("real")).unwrap();
    std::fs::write(dir.join("real/t.txt"), "abc").unwrap();
    // 建链接需要权限（开发者模式/管理员）；失败则跳过本测试，避免环境相关假失败。
    let j = dir.join("jdir");
    if std::os::windows::fs::symlink_dir(dir.join("real"), &j).is_err() {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let f = dir.join("flink.txt");
    std::os::windows::fs::symlink_file(dir.join("real/t.txt"), &f).unwrap();
    let broken = dir.join("broken.txt");
    std::os::windows::fs::symlink_file(dir.join("nope.txt"), &broken).unwrap();

    let r = list_dir(&dir, &json!({})).await;
    assert!(r.ok);
    let text = r.output.unwrap();
    let find = |n: &str| -> serde_json::Value {
        serde_json::from_str(
            text.lines()
                .find(|l| l.contains(&format!("\"{n}\"")))
                .unwrap(),
        )
        .unwrap()
    };
    assert_eq!(find("jdir")["type"], json!("link"), "目录联接应标为 link");
    assert_eq!(find("jdir")["target"], json!("dir"), "联接目标应为目录");
    assert_eq!(find("flink.txt")["type"], json!("link"));
    assert_eq!(find("flink.txt")["target"], json!("file"));
    assert_eq!(find("flink.txt")["size"], json!(3), "应给出目标文件大小");
    assert_eq!(find("broken.txt")["type"], json!("link"));
    assert_eq!(find("broken.txt")["target"], json!("?"), "悬空链接目标为 ?");
    // 普通目录/文件不受影响
    assert_eq!(find("real")["type"], json!("dir"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn write_and_read_roundtrip() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let w = write_file(&dir, &json!({"path": "sub/a.txt", "content": "hello"})).await;
    assert!(w.ok);
    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "sub/a.txt"})).await;
    assert!(r.ok);
    assert_eq!(r.output.as_deref(), Some("hello"));
    let l = list_dir(&dir, &json!({})).await;
    assert!(l.ok);
    let text = l.output.unwrap();
    // list_dir 输出为每行一个 JSON 对象（name/type/size），不再是 tab 分隔文本
    let line: serde_json::Value =
        serde_json::from_str(text.lines().find(|l| l.contains("sub")).unwrap()).unwrap();
    assert_eq!(line["name"], json!("sub"));
    assert_eq!(line["type"], json!("dir"));
    assert_eq!(line["size"], json!(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// P1 回归：长中文内容写入→读出必须字节一致，不得出现 U+FFFD（根因在 SSE 解码层，
/// 这里守护文件写入/读取自身路径不引入替换字符）。
#[tokio::test]
async fn long_chinese_roundtrip_no_replacement_char() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-cjk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 模拟评估报告中的长中文文档（含中英文/表格/代码块/emoji）
    let mut lines = Vec::new();
    for i in 0..40 {
        lines.push(format!("第 {i} 行：这次写入包含大量中文内容与英文 mixed text、表格 | 列A | 列B |、```code``` 与 emoji 🎉🎊，用于验证长中文写入无乱码损坏。"));
    }
    let content = lines.join("\n");
    assert!(!content.contains('\u{FFFD}'), "测试数据本身不应含替换字符");
    let w = write_file(&dir, &json!({"path": "cjk.md", "content": content})).await;
    assert!(w.ok, "写入失败: {:?}", w.error);
    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "cjk.md"})).await;
    assert!(r.ok);
    let text = r.output.unwrap();
    assert_eq!(
        text.chars().filter(|&c| c == '\u{FFFD}').count(),
        0,
        "回读出现 U+FFFD: {text:?}"
    );
    assert_eq!(text, content, "写入/读出字节不一致");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 最小合法 PNG 字节（1x1 透明/白像素），用于图片识别回归。
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG 魔数
    0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, // IHDR 长度 + 类型
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, // 宽 1 高 1
    0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, // 位深/色型/CRC
    0x89, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, // IEND 等占位（仅需魔数命中）
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// 回归：图片魔数识别（魔数优先），以及扩展名兜底判定。
#[test]
fn image_mime_detection() {
    assert_eq!(image_mime_by_magic(PNG_1X1), Some("image/png"));
    assert_eq!(
        image_mime_by_magic(&[0xFF, 0xD8, 0xFF, 0xE0]),
        Some("image/jpeg")
    );
    assert_eq!(image_mime_by_magic(b"GIF89a...."), Some("image/gif"));
    assert_eq!(image_mime_by_magic(b"RIFF\0\0\0\0WEBP"), Some("image/webp"));
    assert_eq!(image_mime_by_magic(b"BM\0\0"), Some("image/bmp"));
    assert_eq!(image_mime_by_magic(b"hello world"), None);
    // 扩展名兜底（大小写无关）
    assert_eq!(image_mime_by_ext(Path::new("a/b.PNG")), Some("image/png"));
    assert_eq!(image_mime_by_ext(Path::new("x.jpeg")), Some("image/jpeg"));
    assert_eq!(image_mime_by_ext(Path::new("x.txt")), None);
}

/// 回归护栏：vision=false 时读取图片必须报错且明确「当前模型不支持图片输入」，
/// 不得按文本返回乱码（此前会走文本解码 → 乱码）。
#[tokio::test]
async fn read_image_no_vision_rejected() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-img-nv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("pic.png"), PNG_1X1).unwrap();
    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "pic.png"})).await;
    assert!(!r.ok, "vision=false 读图必须报错: {:?}", r);
    assert!(
        r.error.as_deref().unwrap_or("").contains("不支持图片"),
        "错误信息应提示当前模型不支持图片输入: {:?}",
        r.error
    );
    assert!(r.images.is_empty(), "报错时不应携带图片数据");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：vision=true 时读取图片返回 ok + base64 图片数据（mime 正确）。
#[tokio::test]
async fn read_image_with_vision_returns_data() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-img-v-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("pic.png"), PNG_1X1).unwrap();
    let ctx = ToolContext::new(&dir, true);
    let r = read_file(&ctx, &json!({"path": "pic.png"})).await;
    assert!(r.ok, "vision=true 读图应成功: {:?}", r.error);
    assert_eq!(r.images.len(), 1, "应携带 1 个图片 part");
    assert_eq!(r.images[0].mime, "image/png");
    // base64 解码后应与原始字节一致
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&r.images[0].data)
        .unwrap();
    assert_eq!(decoded, PNG_1X1, "base64 解码应还原原始图片字节");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：超大文件读取必须截断并明确说明——无上限时一次 read_file 会把整个
/// 大文件塞进工具结果（落库 + 进入每轮 LLM 请求），挤爆 DB 与上下文。
/// 同时守护：截断发生在 **UTF-8 字符边界**（不得切出 U+FFFD）。
#[tokio::test]
async fn read_large_file_truncated() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-big-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 中文每字 3 字节；构造远超上限的内容，且总字节数大概率不是 3 的整数倍
    let content = "测".repeat(MAX_READ_BYTES / 3 + 5000);
    std::fs::write(dir.join("big.md"), &content).unwrap();
    let total = std::fs::metadata(dir.join("big.md")).unwrap().len() as usize;
    assert!(total > MAX_READ_BYTES);

    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "big.md"})).await;
    assert!(r.ok, "大文件应返回 ok（带截断说明）: {:?}", r.error);
    let text = r.output.unwrap();
    assert!(
        text.contains("已截断") && text.contains(&total.to_string()),
        "应说明已截断并给出原始大小: {}",
        &text[text.len().saturating_sub(200)..]
    );
    assert!(
        !text.contains('\u{FFFD}'),
        "截断不得切出替换字符（必须在 UTF-8 边界处）"
    );
    // 正文部分不超过上限（说明文字另计）
    let body = text.split("\n\n……（已截断").next().unwrap();
    assert!(body.len() <= MAX_READ_BYTES, "正文不应超过上限");
    assert!(content.starts_with(body), "截断应是原文前缀");

    // 未超限的文件必须完整返回（确认非误伤）
    std::fs::write(dir.join("small.md"), "小文件").unwrap();
    let r2 = read_file(&ctx, &json!({"path": "small.md"})).await;
    assert_eq!(r2.output.as_deref(), Some("小文件"));
    assert!(!r2.output.unwrap().contains("已截断"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：二进制文件（含 NUL 字节）不得按文本返回乱码——与 edit.rs / rules.rs /
/// identity.rs 同一口径（二进制识别），否则模型会把乱码当解码结果。
#[tokio::test]
async fn read_binary_file_rejected() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-bin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bin.dat"), [0u8, 1, 2, 3, 0, 0xEF, 0xBB, 0xBF]).unwrap();
    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "bin.dat"})).await;
    assert!(!r.ok, "二进制文件必须报错，不得返回 ok: {:?}", r);
    assert!(
        r.error.as_deref().unwrap_or("").contains("二进制"),
        "错误信息应说明是二进制文件: {:?}",
        r.error
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：`write_file` 内容超上限必须**拒绝且不落盘**——
/// 这是唯一无上限的写入入口，内容会经工具结果落库并进入后续每轮请求。
/// 旧实现无上限：一次写入几十 MB 会同时顶穿 DB 与上下文。
#[tokio::test]
async fn write_file_超上限被拒绝且不落盘() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-wcap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 超限：构造 MAX_WRITE_BYTES + 1 的内容
    let huge = "x".repeat(MAX_WRITE_BYTES + 1);
    let r = write_file(&dir, &json!({"path": "huge.txt", "content": huge})).await;
    assert!(!r.ok, "超上限写入必须失败");
    let e = r.error.unwrap();
    assert!(e.contains("内容过长"), "应说明原因: {e}");
    assert!(e.contains("分段"), "应给出分段写入的替代方案: {e}");
    assert!(
        !dir.join("huge.txt").exists(),
        "被拒绝时不得在磁盘上留下任何文件"
    );

    // 恰好等于上限：应允许（边界不误伤）
    let edge = "y".repeat(MAX_WRITE_BYTES);
    let ok = write_file(&dir, &json!({"path": "edge.txt", "content": edge})).await;
    assert!(ok.ok, "恰好等于上限应允许写入: {:?}", ok.error);
    assert_eq!(
        std::fs::metadata(dir.join("edge.txt")).unwrap().len() as usize,
        MAX_WRITE_BYTES
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `resolve_path` 的兜底分支：`has_root()` 为真但 cwd 首分量不是盘符前缀时，
/// 应原样返回该路径而不是拼接到 cwd（否则 Unix 风格根路径会被错误拼成 `<cwd>/<path>`）。
#[test]
fn resolve_path_无盘符前缀时原样返回() {
    // 相对形式的 cwd（不含 Windows 盘符前缀）→ 走 `_ =>` 兜底
    let base = Path::new("relative/base");
    let got = resolve_path(base, "/etc/hosts");
    assert_eq!(
        got,
        PathBuf::from("/etc/hosts"),
        "cwd 无盘符前缀时，根相路径应原样返回"
    );
    // 对比：有盘符的 cwd 会挂到该盘符（已有 resolve_path_rules 覆盖）
    assert_eq!(
        resolve_path(Path::new("D:/tmp/base"), "/etc/hosts"),
        PathBuf::from("D:/etc/hosts")
    );
}

/// `write_file` 缺少 path/content 参数时必须报错，不得 panic。
#[tokio::test]
async fn write_file_缺参数报错() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-wmiss-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!write_file(&dir, &json!({"path": "a.txt"})).await.ok);
    assert!(!write_file(&dir, &json!({"content": "x"})).await.ok);
    assert!(!write_file(&dir, &json!({})).await.ok);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `list_dir` 对不存在的目录必须给出可读错误，不得 panic。
#[tokio::test]
async fn list_dir_不存在目录给出错误() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-ls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let r = list_dir(&dir, &json!({"path": "no-such-subdir"})).await;
    assert!(!r.ok, "不存在的目录应报错");
    assert!(r.error.as_deref().unwrap_or("").contains("列目录失败"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 接线：`write_file` 必须把传入的档位真的用上——off 写区外成功、workspace 写区外被拒。
///
/// 两条断言必须同时在场：只断言「workspace 拒绝」时，一个**恒拒**的实现也能过（那是把功能
/// 做没了）；只断言「off 放行」时，一个**恒放行**的实现也能过（那是开关没接上）。
/// 反向对照：把 `write_file` 里的 `sandbox::check_write_target` 换成恒 `Ok` → 第二条即红。
#[tokio::test]
async fn write_file_按档位决定区外写入() {
    let ws = crate::test_support::fresh_temp_dir("fs-sandbox-ws");
    let out = crate::test_support::fresh_temp_dir("fs-sandbox-out");
    let target = out.join("x.txt");

    // off：区外照写（缺省不改变既有工作流）
    let r = super::write_file(
        &ws,
        WriteSandbox::Off,
        &json!({"path": target, "content": "a"}),
    )
    .await;
    assert!(r.ok, "off 档必须允许写区外: {:?}", r.error);
    assert!(target.exists());
    std::fs::remove_file(&target).unwrap();

    // workspace：区外拒、磁盘零改动，文案要给出允许的根
    let r = super::write_file(
        &ws,
        WriteSandbox::Workspace,
        &json!({"path": target, "content": "a"}),
    )
    .await;
    assert!(!r.ok, "workspace 档必须拒绝写区外");
    let e = r.error.unwrap_or_default();
    assert!(e.contains("允许的根"), "拒绝文案要可操作: {e}");
    assert!(!target.exists(), "被拒后磁盘必须零改动");

    // 对照：同档下区内可写（拒绝不能来自「凡是 write_file 都失败」）
    let inside = super::write_file(
        &ws,
        WriteSandbox::Workspace,
        &json!({"path": "sub/a.txt", "content": "b"}),
    )
    .await;
    assert!(inside.ok, "区内必须可写: {:?}", inside.error);
    assert_eq!(std::fs::read_to_string(ws.join("sub/a.txt")).unwrap(), "b");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&out);
}

/// 读侧不受档位约束（与 codex workspace-write 一致：可写根只约束写）。
///
/// 没有这条，「开了 workspace 之后连读都要在工作区内」这种收紧会有测试变绿——
/// 它把「读开放」这条设计决定悄悄推翻。
#[tokio::test]
async fn 读侧不受写路径档位约束() {
    let ws = crate::test_support::fresh_temp_dir("fs-sandbox-read");
    let out = crate::test_support::fresh_temp_dir("fs-sandbox-read-out");
    std::fs::write(out.join("r.txt"), "outside").unwrap();
    std::fs::write(ws.join("r.txt"), "inside").unwrap();
    let ctx = ToolContext::new(&ws, false);

    let outside = read_file(&ctx, &json!({"path": out.join("r.txt")})).await;
    assert!(outside.ok, "读区外必须放行: {:?}", outside.error);
    assert_eq!(outside.output.as_deref(), Some("outside"));

    let listing = list_dir(&ws, &json!({"path": out})).await;
    assert!(listing.ok, "列区外目录必须放行: {:?}", listing.error);

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&out);
}

/// `read_file` 缺少 path 参数、以及读取不存在的文件，都必须返回可读错误。
#[tokio::test]
async fn read_file_缺参数与不存在() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-rmiss-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = ToolContext::new(&dir, false);

    let noarg = read_file(&ctx, &json!({})).await;
    assert!(!noarg.ok);
    assert!(noarg.error.as_deref().unwrap_or("").contains("缺少 path"));

    let missing = read_file(&ctx, &json!({"path": "nope.txt"})).await;
    assert!(!missing.ok);
    assert!(missing.error.as_deref().unwrap_or("").contains("读取失败"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 行范围读取（`start_line` / `end_line`）：本次改动要消除「用 shell 切片」的核心能力。
///
/// 必须钉住：行号是**绝对行号**且内容逐字对应（否则模型拿它去 `edit_file` 会错位）；
/// 范围外不得漏行；超出末尾要说清「不是内容为空」。
#[tokio::test]
async fn read_file_行范围_小文件与偏移正确() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-lines");
    let body: String = (1..=50).map(|i| format!("line {i} 内容\n")).collect();
    std::fs::write(dir.join("m.txt"), &body).unwrap();
    let ctx = ToolContext::new(&dir, false);

    let r = read_file(
        &ctx,
        &json!({"path": "m.txt", "start_line": 10, "end_line": 12}),
    )
    .await;
    assert!(r.ok, "{:?}", r.error);
    let text = r.output.unwrap();
    assert!(text.contains("10\tline 10 内容"), "{text}");
    assert!(text.contains("12\tline 12 内容"), "{text}");
    assert!(!text.contains("line 9 "), "范围外不得出现: {text}");
    assert!(!text.contains("line 13 "), "范围外不得出现: {text}");
    // 开头必须说清范围与全文行数（模型据此判断能不能继续往下读）
    assert!(text.contains("全文共 50 行"), "{text}");

    // 只给 start_line → 读到末尾
    let text = read_file(&ctx, &json!({"path": "m.txt", "start_line": 49}))
        .await
        .output
        .unwrap();
    assert!(text.contains("49\tline 49 内容"), "{text}");
    assert!(text.contains("50\tline 50 内容"), "{text}");

    // 以换行结尾的文件不得多算一行空行（与 `str::lines()` 口径一致）
    let text = read_file(
        &ctx,
        &json!({"path": "m.txt", "start_line": 50, "end_line": 51}),
    )
    .await
    .output
    .unwrap();
    assert!(
        text.contains("全文共 50 行"),
        "尾部空行不得计入行数: {text}"
    );

    // 超出末尾：要说清「不是内容为空」，否则模型会报告「该函数不存在」
    let text = read_file(&ctx, &json!({"path": "m.txt", "start_line": 999}))
        .await
        .output
        .unwrap();
    assert!(
        text.contains("全文共 50 行") && text.contains("超出文件末尾"),
        "{text}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 行范围读取的**大文件流式路径**：文件远超 256KB 时仍能读到中段。
///
/// 这是旧实现真正的能力缺口：它只有前 256KB，想读第 7000 行就只能去 shell。
/// 本用例刻意把目标行放在前缀之后，「整份解码再切行」那条路根本够不到。
#[tokio::test]
async fn read_file_行范围_大文件中段走流式路径() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-lines-big");
    // 每行 ~120 字节，共 8000 行 ≈ 0.9MB（远超 256KB 上限）
    let pad = "x".repeat(100);
    let mut body = String::new();
    for i in 1..=8000 {
        body.push_str(&format!("{pad} MARK{i} 中文\n"));
    }
    std::fs::write(dir.join("big.txt"), &body).unwrap();
    assert!(
        std::fs::metadata(dir.join("big.txt")).unwrap().len() as usize > MAX_READ_BYTES,
        "前置条件：必须远超上限"
    );
    let ctx = ToolContext::new(&dir, false);

    let r = read_file(
        &ctx,
        &json!({"path": "big.txt", "start_line": 7000, "end_line": 7002}),
    )
    .await;
    assert!(r.ok, "大文件中段应可读: {:?}", r.error);
    let text = r.output.unwrap();
    assert!(text.contains("7000\t"), "{text}");
    assert!(text.contains("MARK7000"), "必须拿到目标行: {text}");
    assert!(text.contains("MARK7002"), "{text}");
    assert!(!text.contains("MARK7003"), "范围外不得出现: {text}");
    // 提前早退时**不知道**总行数：必须报字节数并明说未读到末尾，
    // 不得臆造一个「全文共 N 行」（那会让模型误判文件到此为止而漏掉后面的同名函数）。
    assert!(text.contains("未读到末尾"), "应如实说总行数未知: {text}");
    assert!(!text.contains("全文共 8000 行"), "不得臆造总行数: {text}");
    // 反过来：请求一直读到末尾时，必须真的报出准确行数
    let to_end = read_file(&ctx, &json!({"path": "big.txt", "start_line": 7999}))
        .await
        .output
        .unwrap();
    assert!(
        to_end.contains("全文共 8000 行"),
        "读到末尾才报行数: {to_end}"
    );
    assert!(!text.contains('\u{FFFD}'), "流式路径不得破坏中文: {text}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 行范围参数校验：非法值必须**报错**，不得静默当成未传而返回全文前缀。
///
/// 静默降级比报错危险：模型以为它按行读了，会把错误结论带到下游的 `edit_file`。
#[tokio::test]
async fn read_file_行范围_参数非法时报错() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-lines-bad");
    let body: String = (1..=30).map(|i| format!("l{i}\n")).collect();
    std::fs::write(dir.join("s.txt"), &body).unwrap();
    let ctx = ToolContext::new(&dir, false);

    // end < start
    let r = read_file(
        &ctx,
        &json!({"path": "s.txt", "start_line": 20, "end_line": 5}),
    )
    .await;
    assert!(!r.ok, "end < start 必须报错");
    assert!(
        r.error.unwrap().contains("不得小于"),
        "报错要给出下一步做法"
    );

    // start_line = 0 / 负数
    for bad in [0, -1] {
        let r = read_file(&ctx, &json!({"path": "s.txt", "start_line": bad})).await;
        assert!(!r.ok, "start_line={bad} 必须报错");
        assert!(r.error.unwrap().contains("必须 ≥ 1"), "{bad}");
    }

    // 非整数：不能当成未传（旧行为会静默返回全文前缀）
    let r = read_file(&ctx, &json!({"path": "s.txt", "start_line": "abc"})).await;
    assert!(!r.ok, "非整数 start_line 必须报错");
    assert!(r.error.unwrap().contains("必须是整数"));

    // 数字字符串要吃得下（模型实际会写 `"820"`）
    let r = read_file(
        &ctx,
        &json!({"path": "s.txt", "start_line": "10", "end_line": "11"}),
    )
    .await;
    assert!(r.ok, "字符串形式的行号应被接受: {:?}", r.error);
    let text = r.output.unwrap();
    assert!(
        text.contains("10\tl10") && text.contains("11\tl11"),
        "{text}"
    );

    // 不存在的文件仍给可读错误
    let r = read_file(&ctx, &json!({"path": "nope.txt", "start_line": 5})).await;
    assert!(!r.ok && r.error.unwrap().contains("读取失败"));

    // 二进制文件按行读同样拒绍，不得返一堆乱码
    std::fs::write(dir.join("b.bin"), [0u8, 1, 2, 3, 0, 0xEF, 0xBB, 0xBF]).unwrap();
    let r = read_file(&ctx, &json!({"path": "b.bin", "start_line": 1})).await;
    assert!(!r.ok, "二进制按行读必须报错: {:?}", r.output);
    assert!(r.error.unwrap().contains("二进制"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 行为回归（**本次修复的根因**）：截断提示与工具描述必须指向 `start_line` / `search_code`，
/// 而**不再**指向 `run_command`。旧提示写「需要其它片段请用 run_command（grep/sed）定向读取」，
/// 于是用户看到的是满屏 `Get-Content` + 索引循环。
#[tokio::test]
async fn read_file_截断提示指向行范围参数而不是shell() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-hint");
    let content = "测".repeat(MAX_READ_BYTES / 3 + 5000);
    std::fs::write(dir.join("big.md"), &content).unwrap();
    let ctx = ToolContext::new(&dir, false);

    let text = read_file(&ctx, &json!({"path": "big.md"}))
        .await
        .output
        .unwrap();
    assert!(text.contains("已截断"), "{text}");
    assert!(text.contains("start_line="), "应给出内置续读参数: {text}");
    assert!(text.contains("search_code"), "应给出定位手段: {text}");
    assert!(
        !text.contains("run_command"),
        "不得再把模型推向 shell 切片: {text}"
    );

    // 工具描述同样要把行范围能力写出来，并把旧的 shell 引导改掉
    let rf = defs()
        .into_iter()
        .find(|d| d.name == "read_file")
        .expect("read_file 定义必须存在");
    assert!(
        rf.description.contains("start_line"),
        "描述要告知行范围能力"
    );
    assert!(rf.description.contains("end_line"), "描述要告知行范围能力");
    assert!(
        !rf.description.contains("定向读取"),
        "旧的「用 run_command 定向读取」引导应已改掉: {}",
        rf.description
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 行范围与全文两条路径的**一致性**：CRLF 归一、尾部无换行、行数口径必须同源。
///
/// 小文件走「整份解码后切行」，大文件走「流式逐行解码」。两套实现很容易在
/// CRLF / 尾部无换行 / GBK 上走出不一致，而模型无法分辨，只会拿到与行号错位的代码。
#[tokio::test]
async fn read_file_行范围两条路径口径一致() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-lines-agree");
    let mut small = String::new();
    for i in 1..=20 {
        small.push_str(&format!("r{i} 中文\r\n"));
    }
    small.push_str("tail 尾部无换行");
    std::fs::write(dir.join("small.txt"), &small).unwrap();

    let pad = "p".repeat(200);
    let mut big = String::new();
    for i in 1..=2000 {
        big.push_str(&format!("{pad} r{i} 中文\r\n"));
    }
    big.push_str(&format!("{pad} tail 尾部无换行"));
    std::fs::write(dir.join("big.txt"), &big).unwrap();
    assert!(
        std::fs::metadata(dir.join("big.txt")).unwrap().len() as usize > MAX_READ_BYTES,
        "前置条件：大文件必须走流式"
    );

    let ctx = ToolContext::new(&dir, false);
    let a = read_file(
        &ctx,
        &json!({"path": "small.txt", "start_line": 3, "end_line": 6}),
    )
    .await
    .output
    .unwrap();
    assert!(a.contains("3\tr3 中文"), "小文件路径: {a:?}");
    assert!(!a.contains('\r'), "CRLF 应已归一: {a:?}");

    let b = read_file(
        &ctx,
        &json!({"path": "big.txt", "start_line": 3, "end_line": 6}),
    )
    .await
    .output
    .unwrap();
    assert!(!b.contains('\r'), "流式路径同样要处理 CRLF: {b:?}");
    assert!(b.contains("3\t"), "{b}");
    // 两边带行号的行数必须相同（都是 4 行）
    assert_eq!(
        a.lines().filter(|l| l.contains('\t')).count(),
        b.lines().filter(|l| l.contains('\t')).count(),
        "两条路径的输出行数结构必须一致"
    );

    // 尾部无换行那行在两条路径上都必须算作一行
    let c = read_file(&ctx, &json!({"path": "small.txt", "start_line": 21}))
        .await
        .output
        .unwrap();
    assert!(c.contains("21\ttail 尾部无换行"), "尾部无换行也算一行: {c}");
    let d = read_file(&ctx, &json!({"path": "big.txt", "start_line": 2001}))
        .await
        .output
        .unwrap();
    assert!(d.contains("2001\t"), "流式路径尾部无换行也算一行: {d}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 行范围读取必须能跟上**宽字符编码**的大文件（UTF-16/32），并按码元对齐切行。
///
/// 为何用 BOM 的 UTF-16 而不是 GBK：编码由 BOM **唯一确定**（不经 chardetng 启发式），
/// 因此本用例断的是我真正保证的东西：流式切行只能在偶/四字节偏移上认 `0x000A`。
/// 按单字节 `0x0A` 切会把多字节字符里的 `0A 00` 当成换行，行号从此全错——
/// 而这比乱码更难发现（内容看上去仍然是中文）。
#[tokio::test]
async fn read_file_行范围_utf16大文件按码元切行() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-lines-u16");
    let mut text = String::new();
    for i in 1..=9000 {
        text.push_str(&format!("第{i}行 内容 mixed 123\n"));
    }
    let mut bytes = vec![0xFF, 0xFE]; // UTF-16LE BOM
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(dir.join("u16.txt"), &bytes).unwrap();
    assert!(bytes.len() > MAX_READ_BYTES, "前置条件：必须走流式路径");

    let ctx = ToolContext::new(&dir, false);
    let r = read_file(
        &ctx,
        &json!({"path": "u16.txt", "start_line": 8999, "end_line": 9000}),
    )
    .await;
    assert!(r.ok, "{:?}", r.error);
    let out = r.output.unwrap();
    assert!(
        out.contains("8999\t第8999行 内容 mixed 123"),
        "必须按码元切行: {out}"
    );
    assert!(out.contains("9000\t第9000行 内容 mixed 123"), "{out}");
    assert!(!out.contains("第8998行"), "范围外不得出现: {out}");
    assert!(!out.contains('\u{FFFD}'), "半个码元不得解出替换字符: {out}");
    assert_eq!(
        r.encoding.as_deref(),
        Some("UTF-16LE"),
        "BOM 决定的编码不得漂移"
    );

    // 全文读与按行读必须同源（同一段正文逐字一致）
    let full = read_file(
        &ctx,
        &json!({"path": "u16.txt", "start_line": 1, "end_line": 1}),
    )
    .await
    .output
    .unwrap();
    assert!(full.contains("1\t第1行 内容 mixed 123"), "{full}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// GBK 大文件按行读：**只保证两条路径同源**，不保证猜对编码。
///
/// 为什么不断言「一定是 GBK / 正文一定是中文」：实测 chardetng 对大 GBK 文件会猜成
/// `windows-1252`（4/16/64/256 KiB 样本全错），那是检测精度局限（见
/// `tools::encoding::guess_encoding` 与 `.coder/memory/文件读取与编码探测.md`）。
/// 而**行号与内容必须同源**：同一个文件走整份解码与走行范围流式解码，
/// 拿到的正文得逐字一致，否则模型会拿着错位的行号去 `edit_file`。
#[tokio::test]
async fn read_file_行范围_非UTF8与整份路径同源() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-lines-gbk");
    let sentence = "这是一段足够长的简体中文文本，用于让编码检测器做出稳定判断。它包含标点、数字 12345 与英文 mixed content。";
    let mut text = String::new();
    for i in 1..=3000 {
        text.push_str(&format!("{sentence} 第{i}行\n"));
    }
    let (gbk, _, had_errors) = encoding_rs::GBK.encode(&text);
    assert!(!had_errors, "测试数据必须能完整编成 GBK");
    std::fs::write(dir.join("g.txt"), &gbk).unwrap();
    assert!(gbk.len() > MAX_READ_BYTES, "前置条件：必须走流式路径");

    let ctx = ToolContext::new(&dir, false);
    let r = read_file(
        &ctx,
        &json!({"path": "g.txt", "start_line": 2999, "end_line": 3000}),
    )
    .await;
    assert!(r.ok, "{:?}", r.error);
    let out = r.output.unwrap();
    // 必须真的给出行（旧实现的大文件缺口：根本读不到中段）
    assert!(
        out.contains("2999\t") && out.contains("3000\t"),
        "应拿到目标两行: {out}"
    );

    // 同源：同一行在两条路径上逐字一致（不管检测结 guess 成什么）
    let whole = super::super::encoding::decode_file_bytes(&gbk);
    let want = whole
        .text
        .lines()
        .nth(2998)
        .expect("整份路径必须数得到第 2999 行")
        .to_string();
    let got = out
        .lines()
        .find(|l| l.trim_start().starts_with("2999"))
        .and_then(|l| l.split('\t').nth(1))
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        got.trim_end(),
        want.trim_end(),
        "同一行在两条路径上的正文必须逐字一致"
    );
    assert_eq!(
        r.encoding.as_deref(),
        Some(whole.encoding.as_str()),
        "两条路径不得给出不同编码标签"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 反向对照：如果流式路径把「扫描上限」当成「文件就这么长」，本用例会绿；
/// 因此它刻意断言 scan_limited 与「超出末尾」两种成因给的是不同文案。
#[tokio::test]
async fn read_file_行范围_扫不到时报扫描上限而不是无内容() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-lines-scanlimit");
    // 把 start_line 推到扫描上限之外（行号×行长 > 16MiB）
    let line = "z".repeat(200) + "\n";
    let n_lines = (encoding::LINE_SCAN_LIMIT_BYTES as usize / line.len()) + 500;
    let body: String = line.repeat(n_lines);
    std::fs::write(dir.join("deep.txt"), &body).unwrap();
    let ctx = ToolContext::new(&dir, false);

    let r = read_file(
        &ctx,
        &json!({"path": "deep.txt", "start_line": n_lines + 10}),
    )
    .await;
    assert!(!r.ok, "扫不到的范围必须报错: {:?}", r.output);
    let e = r.error.unwrap();
    assert!(e.contains("扫描上限"), "要说清是没读到那里: {e}");
    assert!(e.contains("search_code"), "要给出可行下一步: {e}");
    assert!(!e.contains("超出文件末尾"), "不得误报为越界: {e}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `list_dir` 输出按名称升序排列（顺序稳定，便于模型定位与 diff）。
#[tokio::test]
async fn list_dir_按名称排序() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-sort-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["zeta.txt", "alpha.txt", "mid.txt"] {
        std::fs::write(dir.join(n), "x").unwrap();
    }
    let r = list_dir(&dir, &json!({})).await;
    assert!(r.ok);
    let names: Vec<String> = r
        .output
        .unwrap()
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["name"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        names,
        vec!["alpha.txt", "mid.txt", "zeta.txt"],
        "应按名称升序"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归**：读一个远大于返回上限的文件，不得把整份读进内存。
///
/// 为何用「文件大小 → 返回大小」而不直接测内存：进程 RSS 在并行测试里会被其他用例
/// 干扰，不可稳定断言。这里守**可判定的代理判据**：读一个 64MiB 文件（远超 256KB 上限），
/// 返回正文必须仍在上限内、是原文前缀、且报出真实原始大小。
///
/// 它本身拦不住「先全量读再截断」（旧实现也能通过）。真正拦住那件事的是两层：
/// ① `read_file` 现在只经 [`encoding::read_text_file_bounded`] 读盘（不再有为了看魔数的
///    `std::fs::read` 全量读）——那 12 字节现在用 `peek_head` 只读文件头；
/// ② `encoding` 侧有 `有界读只返回前缀且报出真实大小` 守住字节上界。
#[tokio::test]
async fn read_file_超大文件不整份载入() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-huge");
    let huge = dir.join("huge.log");
    // 64MiB：远超上限，但顺序写入很快，不至于拖慢套件
    let line = "2026-10-06 12:00:00 INFO 这是一行足够长的日志内容用于填充体积。\n";
    let mut buf = String::with_capacity(64 * 1024 * 1024 + line.len());
    while buf.len() < 64 * 1024 * 1024 {
        buf.push_str(line);
    }
    std::fs::write(&huge, &buf).unwrap();
    let total = std::fs::metadata(&huge).unwrap().len() as usize;
    assert!(total > 64 * 1024 * 1024, "前置条件：文件应 >64MiB");

    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "huge.log"})).await;
    assert!(r.ok, "超大文件应返回 ok（带截断说明）: {:?}", r.error);
    let text = r.output.unwrap();
    assert!(
        text.contains("已截断") && text.contains(&total.to_string()),
        "必须说明已截断并给出真实原始大小（不能只报读到的字节数）"
    );
    let body = text.split("\n\n……（已截断").next().unwrap();
    assert!(
        body.len() <= MAX_READ_BYTES,
        "正文不得超过上限：{} > {MAX_READ_BYTES}",
        body.len()
    );
    assert!(buf.starts_with(body), "必须是原文前缀");
    assert!(!text.contains('\u{FFFD}'), "不得切出替换字符");
    let _ = std::fs::remove_dir_all(&dir);
}
