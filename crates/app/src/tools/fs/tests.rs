//! `fs` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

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

/// 超大图片必须在**读盘之前**被拒绝。
///
/// 为何必须有（2026-12 审查 P2）：工具层别的生产者都有上限（文本 256 KiB、写入 2 MiB、
/// 命令 8 MiB），只有图片这一路裸奔——旧实现 `std::fs::read` 全量读盘再 base64 编码
/// （≈ 2.3× 文件大小），且同一份 base64 会落进 `messages.images` 并进下一次请求。
/// 一张 40 MB 的 BMP 就是 ≈93 MB 瞬时内存。
///
/// 如何证明「没读盘」：用**稀疏文件**造一个超限体积、内容全零的文件。若实现仍先读盘，
/// 它会把 8 MiB+ 全读进来（用例仍能跑，但批量跑时会明显变慢）；真正的判据是错误文案
/// 与「带 images 数据为空」，两者一齐红灯就说明它走到了读盘之后。
///
/// 反向对照：把 `MAX_IMAGE_BYTES` 判据删掉 → 本用例红（改成 ok + 携带图片）。
#[tokio::test]
async fn read_image_oversize_rejected_before_read() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-img-big-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("huge.bmp");
    let f = std::fs::File::create(&p).unwrap();
    f.set_len(MAX_IMAGE_BYTES + 1).unwrap();
    drop(f);

    let ctx = ToolContext::new(&dir, true);
    let r = read_file(&ctx, &json!({"path": "huge.bmp"})).await;
    assert!(!r.ok, "超限图片必须拒绝: {:?}", r.output);
    let e = r.error.as_deref().unwrap_or("");
    assert!(e.contains("图片过大"), "应明确说清是体积问题: {e}");
    assert!(
        e.contains(&MAX_IMAGE_BYTES.to_string()),
        "必须给出上限值，模型才知道要缩到多少: {e}"
    );
    assert!(r.images.is_empty(), "拒绝时不得携带图片数据");

    // vision=false 且文件超大：必须先报「不支持图片」——说明能力判定也在读盘前
    let r2 = read_file(&ToolContext::new(&dir, false), &json!({"path": "huge.bmp"})).await;
    assert!(!r2.ok);
    assert!(
        r2.error.as_deref().unwrap_or("").contains("不支持图片"),
        "能力判定必须早于体积/读盘: {:?}",
        r2.error
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：超大文件读取必须截断并明确说明——无上限时一次 read_file 会把整个
/// `read_file` 的上限是统一预算的**有意例外**，幅度必须被钉住。
///
/// 现状：`MAX_READ_BYTES` = 256 KiB，统一预算是 2000 行 / 50 KiB —— 前者是后者字节量的 5 倍。
/// 这个例外成立的前提是「它自带续读」，而代价是这条结果能独占 256 KiB 上下文。
///
/// 为什么要有这条用例：例外本身合理，**幅度漂移**不合理。把 256 改成 2048（手滑多打一个 0）
/// 不会有任何现有断言变红——`read_large_file_truncated` 用的是 `MAX_READ_BYTES` 自身构造样本，
/// 上限调到哪它都绿。这里改成对**统一预算**比，改数字就红，逼人显式确认。
#[test]
fn 读文件上限与统一预算的比例被钉住() {
    let uniform = crate::tools::spill::MAX_BYTES;
    assert_eq!(
        MAX_READ_BYTES / uniform,
        5,
        "read_file 上限应为统一预算的 5 倍（现状 {:?} / {:?}）：要改这个比例，先改 \
         `MAX_READ_BYTES` 的文档说明为什么，并把本断言一起调整",
        MAX_READ_BYTES,
        uniform
    );
}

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

/// **回归（2026-10-28 实测）**：`list_dir` 传的是**文件**时必须点名类型错配。
///
/// 旧行为：落到 Windows 的 `目录名称无效。 (os error 267)` —— 那句话读起来像
/// 「路径拼错了」，而调用方刚确认过路径存在（`list_dir Cargo.toml` 的真实返回）。
/// 正确的下一步是明确的：改用 `read_file`。
///
/// 反向对照：把 `list_dir` 里那段 `full.is_file()` 判断删掉，本用例即红。
#[tokio::test]
async fn list_dir_传文件时指出改用read_file() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-ls-file");
    std::fs::write(dir.join("f.txt"), "x").unwrap();
    let r = list_dir(&dir, &json!({"path": "f.txt"})).await;
    assert!(!r.ok, "传文件应报错");
    let e = r.error.as_deref().unwrap_or("");
    assert!(e.contains("是文件"), "应说明这是文件而不是目录: {e}");
    assert!(e.contains("read_file"), "应给出正确工具: {e}");
    assert!(!e.contains("os error"), "不得只剩一句 IO 错误: {e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（2026-10-28 实测）**：`read_file` 传目录时必须指向 `list_dir`。
///
/// 旧行为：`读取失败: 拒绝访问。 (os error 5)` —— 把「类型错」报成了「权限错」，
/// 于是地址查权限而不是换工具（`read_file crates/app/src/tools` 的真实返回）。
/// 同一根因下 `edit_file` 对目录也回 os error 5。
///
/// 反向对照：把 `read_file` 里那段 `full.is_dir()` 判断删掉，本用例即红。
#[tokio::test]
async fn read_file_传目录时指出改用list_dir() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-rf-dir");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "sub"})).await;
    assert!(!r.ok, "读目录应报错");
    let e = r.error.as_deref().unwrap_or("");
    assert!(e.contains("是目录"), "应说明这是目录: {e}");
    assert!(e.contains("list_dir"), "应给出正确工具: {e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（2026-10-28 实测）**：`list_dir` 必须有自身上限，且截断要带数字。
///
/// 旧行为：无任何条数/字节上限。实测 300 项目录全量返回、无提示；`target/debug/deps`
/// 有 7138 项，按同一行格式算得 620772 字节，超过 agent 级 512KB 屏障后被一句
/// 「让该工具把结果写入文件后分段读取」截断——`list_dir` 没有这个能力。
///
/// 判据用**实际常量**而不是写死的 500：上限怎么调都行，但「必须触到并报出」不行。
/// 反向对照：把 `MAX_ENTRIES` 改成 `usize::MAX`（等于取消条数上限），本用例即红。
#[tokio::test]
async fn list_dir_超上限时如实报出共见与已列出() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-ls-cap");
    let total = super::MAX_ENTRIES + 12;
    for i in 0..total {
        std::fs::write(dir.join(format!("e-{i:05}.txt")), "x").unwrap();
    }
    let r = list_dir(&dir, &json!({})).await;
    assert!(r.ok, "截断不是失败: {:?}", r.error);
    let out = r.output.unwrap();
    let item_lines = out.lines().filter(|l| l.starts_with('{')).count();
    assert_eq!(
        item_lines,
        super::MAX_ENTRIES,
        "列出的条目数应恰好是上限（共 {total} 项）"
    );
    assert!(
        out.contains(&format!("共见 {total} 项"))
            && out.contains(&format!("已列出 {}", super::MAX_ENTRIES)),
        "必须同时报「共见多少」与「已列出多少」: {out}"
    );
    assert!(out.contains("path 指定子目录"), "应给出继续看的办法: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 目录**恰好**有 `MAX_ENTRIES` 项时也必须报「触到上限」：
/// 否则「就这么多」与「后面还有」逐字同形，而 500 是个整数边界，真实目录很容易正好撞上。
///
/// 反向对照：把 `entry_capped` 改回 `shown < scanned`，本用例即红
/// （两个数恰好相等，条件为假 → 一条提示也不输出）。
#[tokio::test]
async fn list_dir_恰好等于条数上限也报触到上限() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-ls-exact");
    for i in 0..super::MAX_ENTRIES {
        std::fs::write(dir.join(format!("x-{i:05}.txt")), "x").unwrap();
    }
    let r = list_dir(&dir, &json!({})).await;
    assert!(r.ok);
    let out = r.output.unwrap();
    assert!(
        out.contains(&format!("达到单次上限 {}", super::MAX_ENTRIES)),
        "恰好 {MAX} 项时必须提示可能还有更多: …{}",
        &out[out.len().saturating_sub(200)..],
        MAX = super::MAX_ENTRIES
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未触上限时**不得**出现任何「已列出/上限」噪音：否则模型会把正常目录当成被截断。
#[tokio::test]
async fn list_dir_未超上限时不加截断提示() {
    let dir = crate::test_support::fresh_temp_dir("coder-fs-ls-nocap");
    for i in 0..3 {
        std::fs::write(dir.join(format!("n{i}.txt")), "x").unwrap();
    }
    let r = list_dir(&dir, &json!({})).await;
    assert!(r.ok);
    let out = r.output.unwrap();
    assert_eq!(out.lines().count(), 3, "三行三目: {out}");
    assert!(!out.contains("上限"), "未截断时不该提上限: {out}");
    assert!(!out.contains("已列出"), "未截断时不该提已列出: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 读侧允许工作区外的绝对路径（`resolve_path` 对绝对路径原样使用）。
///
/// 没有这条，「工作目录是读写边界」这种收紧会有测试变绿——
/// 它把「工作目录只管相对路径的基准」这条设计决定悄悄推翻。
#[tokio::test]
async fn 读侧允许工作区外的绝对路径() {
    let ws = crate::test_support::fresh_temp_dir("fs-read-outside-ws");
    let out = crate::test_support::fresh_temp_dir("fs-read-outside-out");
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
    let msg = missing.error.as_deref().unwrap_or("");
    assert!(msg.contains("读取失败"), "{msg}");
    // **必须带路径**（2026-11-24）：裸 IO 错误在 Windows 上常只有
    // `系统找不到指定的文件 (os error 2)` / `拒绝访问 (os error 5)`，模型不知道是哪个文件，
    // 同一个错误码还可能既指权限又指目录。带上路径它才诊断得了。
    //
    // 反向对照：把该分支改回 `format!("读取失败: {e}")` → 本断言红。
    assert!(msg.contains("nope.txt"), "读失败文案必须带路径: {msg}");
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
/// `crate::platform::encoding::guess_encoding` 与 `.coder/memory/读工具与编码探测.md`）。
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
    let whole = crate::platform::encoding::decode_file_bytes(&gbk);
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

/// **`list_dir` 的遍历不得把 `Err` 当成「读完了」。**
///
/// 这是一条**源码判据**，因为行为判据做不到：`tokio::fs::read_dir` 的 `next_entry()`
/// 在真实文件系统上很难稳定地中途返回 `Err`（需要网络盘断开 / 并发删除 / 权限变更），
/// 用可控 mock 又不符合本仓既有做法。**因此这个修复没有行为用例，只有结构判据**。
///
/// 它守的是什么：旧写法 `while let Ok(Some(entry)) = rd.next_entry().await` 会在
/// `Err` 处静默结束循环，把「读到一半出错」与「目录到此为止」压成同一个形态；一项都
/// 没读到时还会返回 `(空目录)`——把一次读失败说成「这里什么都没有」。
///
/// 反向对照：把实现改回 `while let Ok(Some(..))`，本用例红。
#[test]
fn list_dir_不得把遍历错误当成读完了() {
    let src = include_str!("mod.rs");
    let start = src
        .find("pub async fn list_dir")
        .expect("找不到 list_dir（改名了？）");
    let rest = &src[start..];
    let end = rest.find("\n}\n").map(|i| i + 2).unwrap_or(rest.len());
    let body = &rest[..end];
    // **必须剥掉注释再判**：注释里特意写了旧写法作为反面例子，直接匹配会永远红
    // （本轮实测：判据先命中的是文档，不是代码）。
    let code: String = body
        .lines()
        .map(|l| match l.find("//") {
            Some(i) => &l[..i],
            None => l,
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        !code.contains("while let Ok(Some(entry)) = rd.next_entry().await"),
        "遍历错误必须被显式处理（`while let Ok(..)` 会把 Err 当成「读完了」）"
    );
    assert!(
        // 必须匹配**赋值**形态而不是「标识符存在」：只写 `read_err` 时，一个
        // 「声明了但永远不赋值」的变量同样能骗过判据（本轮实测：反向对照把
        // `read_err = Some(...)` 删掉后判据仍绿）。
        code.contains("read_err = Some("),
        "必须捕获**并记录**遍历错误（声明变量而不赋值等于没处理）"
    );
    // 一项都没读到 + 有错误 → 必须报错，不能说「空目录」。
    // 这一条针对的是字符串字面量（不在注释里），所以仍用原始 body 匹配。
    assert!(
        body.contains("这不代表目录是空的"),
        "0 项且有错误时不得返回「(空目录)」"
    );
}

/// **回归（2026-11-17，本轮实测）**：截断后续读的位置必须**真的接得上**。
///
/// 缺陷形态：`truncate_read_text` 把「末尾那半行」也算作已交付的整行
/// （`text.ends_with('\n')` 为假时 `lines_delivered = newlines + 1`），随后建议
/// `start_line = lines_delivered + 1` —— 于是**那半行的后半截永远读不到**。
/// 极端形态是无换行的大文件（一整行）：全文共 1 行，建议 `start_line=2`，
/// 再读只会得到「已超出文件末尾」，256KB 之后的内容**一条路都没有**。
///
/// 判据不是「文案里有个数字」，而是**照着它读能不能无损续上**：解析建议的
/// `start_line` 回读，截断体的内容必须能被续读结果完整覆盖（行范围输出带
/// `行号\t正文` 前缀与一行表头，所以逐行比对正文列，不比裸字符串）。
#[tokio::test]
async fn 截断后建议的续读位置必须接得上原文() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-resume-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // **每一行内容唯一**（行号嵌在内容里）：这样「续读拿到的是哪一行」可判定。
    // 若各行内容相同，靠 `starts_with` 判会误命中下一行——反向对照实测发现过这个假绿。
    let mut content = String::new();
    let mut n = 0;
    while content.len() <= MAX_READ_BYTES + 8 * 1024 {
        n += 1;
        content.push_str(&format!("LINE{n:06}{}\n", "-".repeat(80)));
    }
    std::fs::write(dir.join("many.txt"), &content).unwrap();
    let all: Vec<&str> = content.lines().collect();

    let ctx = ToolContext::new(&dir, false);
    let r = read_file(&ctx, &json!({"path": "many.txt"})).await;
    let text = r.output.expect("大文件应返回 ok（带截断说明）");
    let body = text.split("\n\n……（已截断").next().unwrap().to_string();
    // 截断点必须落在行中间（否则本用例测不到那个边界）
    assert!(
        !body.ends_with('\n'),
        "前置条件失败：截断点恰在行尾，测不到「半行被算作整行」这条"
    );
    // 被截断的那一行在原文里的**完整内容**（用它当期望值，不靠前缀猜）
    let partial = body.rsplit('\n').next().unwrap();
    // 截断体的末行是原文某一行的前缀：按行号定位它，取完整的那一行
    let partial_no = partial
        .strip_prefix("LINE")
        .and_then(|s| s[..6].parse::<usize>().ok())
        .expect("构造的每行都以 LINE<6位行号> 开头");
    let expected = all[partial_no - 1];
    assert!(
        expected.starts_with(partial) && expected.len() > partial.len(),
        "前置条件失败：截断处的行并不比已给片段长"
    );

    let start = text
        .rsplit("start_line=")
        .next()
        .map(|s| {
            s.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse::<usize>()
                .unwrap_or(0)
        })
        .filter(|&n| n > 0)
        .expect("截断说明里必须给出续读的 start_line");
    let r2 = read_file(&ctx, &json!({"path": "many.txt", "start_line": start})).await;
    let tail = r2.output.expect("按建议续读必须拿到内容");

    // 判据：按建议续读的**第一行正文**必须正好是被截断那一行的完整内容。
    // 行范围输出把正文放在 `\t` 之后（第一行是表头，不含 `\t` 后的正文列）。
    let first = tail
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(_, c)| c))
        .next()
        .expect("续读结果必须带正文行");
    assert_eq!(
        first, expected,
        "照建议续读的第一行必须是**被截断的那一行**（它的后半截只能靠重读补全）。\n\
         旧口径会把 start_line 指向下一行，那一行的后半截就此永久丢失。\n\
         start_line={start}，截断处片段={partial:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 截断的**极端形态**：整个文件只有一行（无换行）。
///
/// 这正是旧口径最坏的地方：全文算 1 行 → 建议 `start_line=2` → 再读得到
/// 「已超出文件末尾」，256 KiB 之后的内容**没有任何一条路**能读到，而且两处文案
/// 都说得像「你已经读完了」。
///
/// **能力边界（本用例守的就是它）**：按**行**读取切不动超长单行——`start_line`/`end_line`
/// 是行号，一行本身超过单次预算时装不下第二段。所以本用例要求的不是「能读到尾部」
/// （那要另加一个按字节偏移的参数，属新能力），而是**如实说明并给出可用的开头**：
///
/// - 旧口径说「第 1-1 行区间内没有任何内容」——把「装不下」说成「没有」，
///   模型会据此认定该文件是空的（2026-11-17 实测的那个缺陷）。
/// - 中间的修法是报错；但既然拿得到前缀，给出来比拒绝更有用。
/// - 现在的行为：**给出该行开头 + 明确「已达本次字节上限、后面还有」**。
///
/// 反向对照：把 `read_text_file_lines` 里「超长单行的早退」分支注掉 → 本用例红
/// （会退回「一行也没有」）。
#[tokio::test]
async fn 单行大文件按行读取必须给出开头并说明后续读不到() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-oneline-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 一行、无任何换行
    let content = format!(
        "{}{}",
        "A".repeat(MAX_READ_BYTES),
        "TAIL-MARKER-ONLY-AT-END"
    );
    std::fs::write(dir.join("one.txt"), &content).unwrap();

    let ctx = ToolContext::new(&dir, false);
    let r = read_file(
        &ctx,
        &json!({"path": "one.txt", "start_line": 1, "end_line": 1}),
    )
    .await;
    let text = r
        .output
        .expect("超长单行必须给出开头，而不是一个像「空内容」的结果");
    assert!(
        !text.contains("区间内没有任何内容"),
        "不得把「装不下」说成「没有内容」（这正是旧缺陷）: {text}"
    );
    assert!(
        text.contains("AAAA"),
        "必须给出该行的开头（模型据此至少能认出这是什么文件）: {text}"
    );
    assert!(
        text.contains("字节上限") && text.contains("范围内还有未读出的行"),
        "必须说明「已达本次字节上限、后面还有」——否则模型会以为该行就到这里: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（2026-11-17 第二轮）**：行范围路径的 `capped` 提示也必须接得上原文。
///
/// 与「整份读取截断」是同一个缺陷形态、**另一条路径**：`read_line_range` 在
/// `r.capped` 时提示「继续读请下次传 `start_line = 最后一行 + 1`」。
/// 而**超长单行**场景下最后一行就是被字节上限截断的那一行——`+1` 正好跳过
/// 它的后半截，那部分内容再也读不到（与整份路径修掉的那个一模一样）。
///
/// 判据：`capped` 且最后一行是**被截断的残行**时，提示必须指向**那一行**（重读整行），
/// 而不是下一行。反向对照：把 `unwrap_or(start_line)` 改回无条件 `n + 1` → 本用例红。
#[tokio::test]
async fn 行范围截断的续读提示在残行上必须指回那一行() {
    let dir = std::env::temp_dir().join(format!("coder-tools-fs-rangecap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 第一行短、第二行超长（超过 MAX_READ_BYTES），第三行短。
    // 请求 1..3 → 第一行装得下，第二行装不下 → capped，最后一行是残行。
    let body = format!(
        "SHORT-LINE\n{}\nAFTER-LONG-LINE\n",
        "B".repeat(MAX_READ_BYTES + 4096)
    );
    std::fs::write(dir.join("mixed.txt"), &body).unwrap();

    let ctx = ToolContext::new(&dir, false);
    let r = read_file(
        &ctx,
        &json!({"path": "mixed.txt", "start_line": 1, "end_line": 3}),
    )
    .await;
    let text = r.output.expect("应返回 ok（带 capped 提示）");
    assert!(text.contains("已达本次字节上限"), "必须报 capped: {text}");
    let resume = text
        .rsplit("start_line=")
        .next()
        .map(|s| {
            s.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse::<usize>()
                .unwrap_or(0)
        })
        .filter(|&n| n > 0)
        .expect("capped 提示必须给出续读的 start_line");

    // 关键判据：被截断的是第 2 行。续读起点必须是 **2**（重读整行），不能是 3
    //（= 最后一行+1，会永久跳过后半截）。
    assert_eq!(
        resume,
        2,
        "超长单行被截断时，续读必须从**那一行**重新开始（否则它的后半截永久丢失）。\n\
         提示原文末尾: {:?}",
        &text[text.len().saturating_sub(160)..]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `read_file` 的行号前缀也占输出预算（2026-12 对抗审查第十七轮 P3）。
///
/// 守的失败模式：`MAX_READ_BYTES` 约束的是**交出去的字节**，而旧实现只在读侧按它截正文。
/// 13 万行、每行一个字符的文件：正文 128KiB 达标，加上「5 位行号 + 制表符」就变成
/// 约 1MB——两层截断都放行。声明 256KiB 却交 1MB，「有界」这句话就被作废了。
///
/// 断言三条：输出不超过预算（留出提示行的余量）、真的一行都没少到不可用
/// （至少有内容）、提示行说清还有多少行没显示且给出续读方式。
///
/// 反向对照：把 `if out.len() + line.len() > MAX_READ_BYTES && shown > 0` 改成
/// `if false` → 第 1 条断言红。
#[test]
fn 行号前缀也计入读取预算() {
    // 直接测渲染：读侧的行为（按字节截断）与它正交，造一个超长行集合更直接。
    let lines: Vec<(usize, String)> = (1..=200_000).map(|i| (i, "x".to_string())).collect();
    let out = render_lines(&lines, 1, None, Some(200_000), 400_000);

    assert!(
        out.len() <= MAX_READ_BYTES + 512,
        "输出必须落在预算内（多出来的是那句提示行），实际 {} 字节 > {}",
        out.len(),
        MAX_READ_BYTES
    );
    assert!(
        out.len() > MAX_READ_BYTES / 2,
        "不能因为预算判据写错而只交出一两行，实际 {} 字节",
        out.len()
    );
    assert!(
        out.contains("未显示") && out.contains("start_line"),
        "截断时必须说清剩余多少行、怎么续读（否则模型会以为文件就到这里）: {}",
        &out[out.len().saturating_sub(200)..]
    );
}
