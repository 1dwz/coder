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

/// `case_sensitive=true` 时 `Error` 与 `error` 是不同模式，去重不得把它们合并掉。
///
/// 反向对照：把去重键改回无条件 `to_lowercase()` → 第二个 `error` 被丢、文件里小写命中报 0，本用例红。
#[tokio::test]
async fn 区分大小写时模式去重不得忽略大小写() {
    let dir = fixture("case-dedupe");
    std::fs::write(dir.join("a.txt"), "only lowercase error here\n").unwrap();
    let resp = run(
        &ctx_in(&dir),
        &json!({"patterns": ["Error", "error"], "case_sensitive": true}),
    )
    .await;
    assert!(resp.ok, "{:?}", resp.error);
    let out = text_of(&resp);
    assert!(out.contains("a.txt:1:"), "小写模式不得被去重吞掉: {out}");
    assert!(out.contains("匹配 1 处"), "{out}");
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

/// **恰好等于 `max_results`** 也要报「已达上限」：早退条件就是 `>=`，
/// 而「就这么多」与「后面还有」必须可区分（与 `list_dir` / `tools::limit` 同一口径）。
///
/// 反向对照：把 `stats.capped = true` 改成只在 `stats.matched > q.max_results` 时置位，
/// 本用例即红——它会一行提示都没有。
#[tokio::test]
async fn 恰好命中max_results也报已达上限() {
    let dir = fixture("cap-exact");
    // 正好 5 条命中，max_results 也是 5。
    let body: String = (0..5).map(|i| format!("hit {i}\n")).collect();
    std::fs::write(dir.join("five.txt"), body).unwrap();

    let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit", "max_results": 5})).await);
    assert_eq!(out.matches("five.txt:").count(), 5, "{out}");
    assert!(
        out.contains("已达上限"),
        "命中数恰好等于上限时必须提醒可能还有更多: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 超长行被按字符截断后必须**报出条数**：不报的话模型会拿半行源码去 `edit_file`。
///
/// 反向对照：把 `lines_clamped` 的计数删掉（或把相应 note 删掉），本用例即红。
#[tokio::test]
async fn 超长行被截断时如实报出() {
    let dir = fixture("long-line");
    let long = format!("hit {}\n", "y".repeat(super::MAX_LINE_CHARS + 500));
    std::fs::write(dir.join("min.js"), long).unwrap();

    let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit"})).await);
    assert!(out.contains("…"), "超长行应被截断: {out}");
    assert!(
        out.contains("1 行超过") && out.contains(&format!("{} 字符已截断", super::MAX_LINE_CHARS)),
        "必须报出有多少行被截到多少字符: {out}"
    );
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
    // 走真实的过滤入口（`include_matches`，内含 `glob::matches`）验证
    // 「文件名或相对路径任一匹配」这一层语义。
    // 注意 cwd 必须与 path 同形（都是绝对或都是相对），否则 `strip_prefix` 取不到相对路径
    // ——那一步失败时函数回落成「只用文件名」，`src/*` 这类带目录的模式就永远匹配不上。
    let cwd = Path::new("D:/ws");
    let one =
        |pat: &str, rel: &str| super::include_matches(&[pat.to_string()], cwd, &cwd.join(rel));
    assert!(one("*.rs", "a.rs"));
    assert!(one("*.rs", "main.rs"));
    assert!(!one("*.rs", "a.toml"));
    assert!(one("a?c", "abc"));
    assert!(!one("a?c", "ac"));
    assert!(one("*", "任何名字"));
    assert!(one("exact.txt", "exact.txt"));
    assert!(!one("exact.txt", "exact.txt.bak"));
    // `*` 不跨 `/`（`glob::matches` 的口径）：`src/*` 命中 `src/main.rs`，不命中 `tests/main.rs`
    assert!(one("src/*", "src/main.rs"));
    assert!(!one("src/*", "tests/main.rs"));
    // 空 include = 不过滤
    assert!(super::include_matches(&[], cwd, &cwd.join("x")));
    // 只给文件名时按文件名匹配：`*.rs` 对相对路径 `src/main.rs` 也成立（文件名命中）
    assert!(one("*.rs", "src/main.rs"));
}

#[test]
fn 行内容按字符截断而不是按字节() {
    let long: String = "中".repeat(MAX_LINE_CHARS + 10);
    let (out, cut) = summarize_line(&long);
    assert!(cut, "超长必须报出被截过");
    assert_eq!(out.chars().count(), MAX_LINE_CHARS + 1);
    assert!(out.ends_with('…'));
    let (keep, cut2) = summarize_line("  缩进保留  ");
    assert_eq!(keep, "  缩进保留");
    assert!(!cut2, "恰好不超限不应标记截断");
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

/// **零命中且确有文件被跳过时，「未找到」不能说成最终结论。**
///
/// 反向对照：把 `render` 里「未找到」那句改回无条件版本（不加「但没搜完」的限定），
/// 本用例红。
///
/// 为什么：`files_skipped > 0` 意味着**有一部分文件根本没被搜过**（二进制或超过 2MB）。
/// 此时 `未找到` 是一句可能为假的结论——匹配可能就在那个被跳过的大文件里。
/// 旧实现把它写在正文首行，跳过信息埋在尾部的统计里；模型读到的第一句就是「未找到」，
/// 很容易据此断定「代码里没有这个符号」并换个方向重做。这与 `读不到 ≠ 0` 是同一条纪律：
/// **没搜 ≠ 没有**。
#[tokio::test]
async fn 零命中但有文件被跳过时未找到要留余地() {
    let dir = fixture("none-skipped");
    // 只放一个二进制文件：它会被跳过，于是「零命中 + files_skipped=1」。
    std::fs::write(dir.join("big.dat"), b"hit\0hit\0").unwrap();

    let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "hit"})).await);
    assert!(out.contains("跳过 1 个二进制或超过 2MB 的文件"), "{out}");
    // 首行那句不能是无保留的「未找到」。
    let first = out.lines().next().unwrap_or_default();
    assert!(
        first.contains("未搜完") || first.contains("部分文件") || first.contains("不代表"),
        "首行必须留余地（有文件没被搜过），实际上: {first:?}\n完整输出:\n{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 零命中且**没有**跳过任何东西时，「未找到」就是确定结论，不加多余限定。
#[tokio::test]
async fn 零命中且全都搜过时结论是确定的() {
    let dir = fixture("none-clean");
    std::fs::write(dir.join("a.txt"), "内容\n").unwrap();
    let out = text_of(&run(&ctx_in(&dir), &json!({"pattern": "zzz"})).await);
    let first = out.lines().next().unwrap_or_default();
    assert!(first.contains("未找到"), "{out}");
    assert!(
        !first.contains("未搜完"),
        "全部搜过时不该留余地（否则模型会白白再搜一次）: {first:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（2026-11-17）**：`context` 传负数/非整数时要报错，不能静默当 0。
///
/// 旧写法：`.and_then(|v| v.as_i64()).filter(|n| *n > 0).unwrap_or(0)`。
/// `context: -1` 于是变成「不带上文」，而命中行**照常返回**——用户以为自己要了
/// 前后各 1 行，拿到的是没有上下文的行，且回执里没有任何线索。
/// 与 `edit_file` 的 `occurrence: 0` 同一族：一个参数被另一层改写成**另一种含义**。
///
/// 缺省（不传）仍是 0，那是既有契约；超上限仍按 `MAX_CONTEXT_LINES` 钳（钳到边界
/// 与「负数变 0」不同：钳制保留方向，改写会反转语义）。
#[tokio::test]
async fn search_code的context负数要报错而不是静默当成零() {
    let dir = std::env::temp_dir().join(format!("coder-search-ctxneg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hit line\nx\ny\n").unwrap();

    let ctx = ToolContext::new(&dir, false);
    for bad in [-1i64, -100] {
        let r = super::run(&ctx, &serde_json::json!({"pattern": "hit", "context": bad})).await;
        assert!(
            !r.ok,
            "context={bad} 必须报错，不能静默当 0（那会反转「要上下文」的意图）"
        );
        let e = format!(
            "{}{}",
            r.output.unwrap_or_default(),
            r.error.unwrap_or_default()
        );
        assert!(
            e.contains("context"),
            "报错要点名参数（否则用户不知道是哪一项错了）: {e}"
        );
    }

    // 缺省仍是 0（不带上文）——既有契约
    let d = super::run(&ctx, &serde_json::json!({"pattern": "hit"})).await;
    assert!(d.ok, "缺省 context 必须可用");
    // 正数照常
    let ok = super::run(&ctx, &serde_json::json!({"pattern": "hit", "context": 1})).await;
    assert!(ok.ok, "context=1 必须可用");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 扫描上限必须**把被跳过的文件也算进去**（2026-12 对抗审查第十七轮 P2）。
///
/// 守的失败模式：`stats.files` 只在「真的按文本读进去了」之后自增，于是
/// `MAX_FILES_SCANNED` 对「超大文件 / 二进制 / 读不出来」三类根本不计名额——
/// 一棵全是二进制的目录树可以一直扫下去，墙钟无界，而结果里还显示「扫描了 0 个文件」，
/// 与 description 说的「最多 4000 个文件」正相反。
///
/// 静态判据（真造 4000 个二进制文件太慢）：早退判据必须读 `stats.visited`，
/// 且 `visited` 必须在 `metadata` 之后、大小/二进制判断**之前**自增。
///
/// 反向对照：把早退判据改回 `stats.files >= MAX_FILES_SCANNED` → 第一条断言红。
#[test]
fn 扫描上限必须统计被跳过的文件() {
    let src = include_str!("../search.rs");
    let early = src
        .find("MAX_FILES_SCANNED {")
        .expect("找不到早退判据（判据已失联）");
    let line_start = src[..early].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let guard = &src[line_start..early];
    assert!(
        guard.contains("stats.visited"),
        "早退判据必须用 `stats.visited`（含被跳过的文件），实际这一行是: {guard}"
    );
    assert!(
        !guard.contains("stats.files"),
        "不得用 `stats.files`：它不含被跳过的文件，二进制树能无限扫下去: {guard}"
    );

    // `visited` 的自增点必须在 `metadata` 之后、两个 `files_skipped` 分支之前。
    let meta = src
        .find("let Ok(meta) = std::fs::metadata(path)")
        .expect("找不到 metadata");
    let visited = src[meta..]
        .find("stats.visited += 1")
        .map(|i| meta + i)
        .expect("metadata 之后必须给 visited 记数（否则跳过的文件照样不占名额）");
    let first_skip = src[meta..]
        .find("stats.files_skipped += 1")
        .map(|i| meta + i)
        .expect("找不到跳过分支");
    assert!(
        visited < first_skip,
        "visited 必须在**跳过判断之前**自增，否则被跳过的那些文件仍然不占名额"
    );
}
