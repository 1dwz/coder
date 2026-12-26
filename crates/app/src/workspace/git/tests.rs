//! `git` 模块的单测：解析器（纯函数）+ 端点（经真实 git 子进程）。
//!
//! 两类用例分工明确：
//! - **解析器**用例喂的是**真实 git 输出原文**（不是手搓的理想字符串）——格式写错时
//!   只有真原文能证伪；
//! - **端点**用例在临时目录里 `git init` 出真仓库，验证「不是仓库 / 有改动 / 超时降级」
//!   三种形态。它们依赖本机有 git（开发机与 CI 都有，且 `check.ps1` 的门禁本身就调
//!   `git ls-files`）——缺 git 时**跳过而非失败**，因为那不是代码坏了。

use super::*;

/// 真实 `git status --porcelain=v2 --branch` 的输出（本机 git 2.55 实测形态）。
const REAL_DIRTY: &str = "\
# branch.oid d7fb5e0d17d78a511e84a028481beee05a49783f
# branch.head main
# branch.upstream origin/main
# branch.ab +1 -2
1 .M N... 100644 100644 100644 5626abf0f72e58d7a153368ba57db4c673c0e171 5626abf0f72e58d7a153368ba57db4c673c0e171 a.txt
2 R. N... 100644 100644 100644 d4078eced3d449b14d19f990a80c8a75faa99c01 d4078eced3d449b14d19f990a80c8a75faa99c01 R100 new.txt\told.txt
? new file with space.txt
";

#[test]
fn 解析真实porcelain_v2输出() {
    let p = parse_porcelain_v2(REAL_DIRTY);
    assert_eq!(p.branch.as_deref(), Some("main"));
    assert!(!p.detached);
    assert_eq!(p.upstream.as_deref(), Some("origin/main"));
    assert_eq!((p.ahead, p.behind), (Some(1), Some(2)));
    assert!(p.oid.is_some());
    assert_eq!(p.entries.len(), 3, "{:?}", p.entries);

    // ① 工作区改：x='.' y='M'
    assert_eq!(p.entries[0].path, "a.txt");
    assert_eq!((p.entries[0].x, p.entries[0].y), ('.', 'M'));
    // ② 重命名：路径在 TAB 前，原路径在后（**路径含空格也不能切断**）
    assert_eq!(p.entries[1].path, "new.txt");
    assert_eq!(p.entries[1].orig.as_deref(), Some("old.txt"));
    assert_eq!(p.entries[1].x, 'R');
    // ③ 未跟踪且路径含空格：整段保留
    assert!(p.entries[2].untracked);
    assert_eq!(p.entries[2].path, "new file with space.txt");

    let (staged, unstaged, untracked, conflicted) = p.counts();
    assert_eq!((staged, unstaged, untracked, conflicted), (1, 1, 1, 0));
}

/// 每一条路径都必须**逐字**等于 git 给的那一段（这是「不切断空格」的判据本身）。
///
/// 夹具里 `mH mI mW hH hI` 是**位置固定的 5 个字段**，任何一段缺失都会让路径错位——
/// 第一版夹具漏了它们，于是断言拿到的是 `b`（`hI` 的值）。这不是夹具的小毛病：
/// 真实输出里那 5 段永远在，少写就测不到「路径取的是最后一段」这件事。
#[test]
fn 路径含空格与中文都原样保留() {
    // 真实形态（`-c core.quotepath=false`）：中文原样输出，不转八进制转义。
    let out = "1 .M N... 100644 100644 100644 a1 a2 中文 目录/文件 名.md\n? sp ace/ 目录/\n";
    let p = parse_porcelain_v2(out);
    assert_eq!(p.entries[0].path, "中文 目录/文件 名.md");
    assert_eq!(p.entries[0].x, '.');
    assert_eq!(p.entries[0].y, 'M');
    assert_eq!(p.entries[1].path, "sp ace/ 目录/");
    assert!(p.entries[1].untracked);
}

/// 重命名行的 `Xscore` 与两段路径：`path<TAB>orig` 必须切开，且**路径里的空格
/// 不得被当成字段分隔**（切开后两段都要原样）。
#[test]
fn 重命名行按tab切开两段路径() {
    let out = "2 R. N... 100644 100644 100644 a1 a2 R100 新 名.txt\t旧 名.txt\n";
    let p = parse_porcelain_v2(out);
    assert_eq!(p.entries[0].path, "新 名.txt");
    assert_eq!(p.entries[0].orig.as_deref(), Some("旧 名.txt"));
    assert_eq!((p.entries[0].x, p.entries[0].y), ('R', '.'));
}

/// 冲突（`u` 行）单独计数，且**不**混进 staged/unstaged —— 它表达的是「未解决」，
/// 与「已暂存/待提交」是两件事。
#[test]
fn 冲突行单独计数且不混入暂存与工作区() {
    // 真实形态：`u XY sub m1 m2 m3 mW h1 h2 h3 path`（4 个 mode + 3 个哈希）
    let out = "u UU N... 100644 100644 100644 100644 aaaa bbbb cccc conflicted.txt\n";
    let p = parse_porcelain_v2(out);
    assert_eq!(p.entries.len(), 1);
    assert!(p.entries[0].conflicted);
    assert_eq!(p.entries[0].path, "conflicted.txt");
    let (staged, unstaged, untracked, conflicted) = p.counts();
    assert_eq!((staged, unstaged, untracked, conflicted), (0, 0, 0, 1));
}

/// 未提交的空仓库：`(initial)` 必须解析成「没有 oid」而不是字符串 `(initial)`，
/// 且 `ab` 行缺失时 ahead/behind 是 `None`（**不是 0**：0 会被读成「与远端齐平」）。
#[test]
fn 空仓库与无上游时读数缺失而不是零() {
    let p = parse_porcelain_v2("# branch.oid (initial)\n# branch.head master\n");
    assert_eq!(p.oid, None, "(initial) 不是 oid");
    assert_eq!(p.branch.as_deref(), Some("master"));
    assert_eq!(p.ahead, None);
    assert_eq!(p.behind, None);
    assert_eq!(p.entries.len(), 0);

    // detached HEAD：branch.head 是字面量 (detached)
    let d = parse_porcelain_v2("# branch.oid abc\n# branch.head (detached)\n");
    assert!(d.detached);
    assert_eq!(d.branch, None);
}

/// `!`（ignored）行不产生条目：它对「有没有未提交改动」没有意义，收进来会让
/// 「改动 0 个」与「改动 N 个（全是 ignored）」在界面上一模一样。
#[test]
fn ignored行不计入改动() {
    let p = parse_porcelain_v2("! node_modules/\n? a.txt\n");
    assert_eq!(p.entries.len(), 1);
    assert_eq!(p.entries[0].path, "a.txt");
}

/// 截断/畸形行不得 panic、也不得产出空路径条目（界面会渲染一行空白）。
#[test]
fn 畸形行被忽略而不是panic() {
    for bad in [
        "1",
        "1 .M",
        "2 R.",
        "u UU",
        "?",
        "# branch.ab",
        "garbage line",
    ] {
        let p = parse_porcelain_v2(bad);
        assert!(
            p.entries.iter().all(|e| !e.path.is_empty()),
            "畸形行 {bad:?} 产出了空路径条目"
        );
    }
}

// ---------------------------------------------------------------------------
// 端点：经真实 git 子进程
// ---------------------------------------------------------------------------

/// 本机是否有 git（没有就跳过端点用例：那不是代码坏了，而是环境没准备好）。
fn has_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// 在临时目录里跑一串 git 命令（用 `-c user.*` 避免依赖全局配置）。
fn git(dir: &std::path::Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `read_limited` 必须在超过上限时截断并报 `over=true`，不能把整段输出读进内存。
///
/// 反向对照：把 `room` 改成 `usize::MAX` → `over` 为 false 且读入 10 字节，本用例红。
#[tokio::test]
async fn 有界读取超限即截断并标记() {
    let (buf, over) = read_limited(&b"0123456789"[..], 4).await;
    assert!(over, "超过上限必须标记 over");
    assert_eq!(buf, b"0123", "最多保留 limit 字节");
    let (buf2, over2) = read_limited(&b"ab"[..], 4).await;
    assert!(!over2, "未超限不得标记 over");
    assert_eq!(buf2, b"ab");
}

/// **不是仓库**必须是 `ok:true, repo:false`（事实），不是 `ok:false`（故障）。
///
/// 反向对照：把 `not_repo` 分支改成 `ok:false` ⇒ 本用例红。
#[tokio::test]
async fn 非仓库目录返回repo_false而不是错误() {
    if !has_git() {
        eprintln!("跳过：本机没有 git");
        return;
    }
    let dir = crate::test_support::fresh_temp_dir("git-not-repo");
    let v = report(&dir.to_string_lossy()).await;
    assert_eq!(v["ok"], true, "非仓库不是故障：{v}");
    assert_eq!(v["repo"], false, "{v}");
    assert!(
        v["reason"].as_str().unwrap_or("").contains("git 仓库"),
        "{v}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **其它 git 故障不得被冒充成「不是仓库」**：`.git/config` 损坏时 git 退出码 128、
/// rev-parse 无 root，但 stderr 是 `bad config` 而不是 `not a git repository`——
/// 必须回 `ok:false` 带原因，不能说成「这个工作区不在 git 仓库里」。
///
/// 反向对照：把 `if not_repo` 改回 `if not_repo || (code != 0 && root.is_none())` → 本用例红。
#[tokio::test]
async fn 仓库配置损坏返回错误而不是repo_false() {
    if !has_git() {
        eprintln!("跳过：本机没有 git");
        return;
    }
    let dir = crate::test_support::fresh_temp_dir("git-broken-config");
    assert!(git(&dir, &["init", "-q"]), "git init 失败");
    std::fs::write(dir.join(".git/config"), "[broken\n").unwrap();
    let v = report(&dir.to_string_lossy()).await;
    assert_eq!(v["ok"], false, "仓库损坏是故障不是事实：{v}");
    assert!(v.get("repo").is_none(), "不得同时声明 repo:false: {v}");
    assert!(
        v["error"]
            .as_str()
            .unwrap_or("")
            .contains("git status 失败"),
        "错误文案要来自 git stderr: {v}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 真仓库里的三种改动都要如实出现：已暂存 / 工作区修改 / 未跟踪。
#[tokio::test]
async fn 真仓库的改动计数与文件清单() {
    if !has_git() {
        eprintln!("跳过：本机没有 git");
        return;
    }
    let dir = crate::test_support::fresh_temp_dir("git-dirty");
    assert!(git(&dir, &["init", "-q"]), "git init 失败");
    std::fs::write(dir.join("tracked.txt"), "one").unwrap();
    assert!(git(&dir, &["add", "-A"]));
    assert!(
        git(
            &dir,
            &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"]
        ),
        "首次提交失败"
    );

    // 工作区修改 + 一个已暂存的新文件 + 一个未跟踪文件
    std::fs::write(dir.join("tracked.txt"), "two").unwrap();
    std::fs::write(dir.join("staged.txt"), "x").unwrap();
    assert!(git(&dir, &["add", "staged.txt"]));
    std::fs::write(dir.join("untracked file.txt"), "y").unwrap();

    let v = report(&dir.to_string_lossy()).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["repo"], true, "{v}");
    // git init 的默认分支名因配置而异，不钉具体值，只要求「有名字且不是 detached」
    assert_eq!(v["detached"], false, "{v}");
    assert!(v["branch"].is_string(), "应有分支名：{v}");
    assert_eq!(v["counts"]["unstaged"], 1, "{v}");
    assert_eq!(v["counts"]["staged"], 1, "{v}");
    assert_eq!(v["counts"]["untracked"], 1, "{v}");
    assert_eq!(v["counts"]["conflicted"], 0, "{v}");
    // 路径含空格也必须原样出现在清单里（v2 的 last field 语义）
    let files = v["files"].as_array().expect("files 必须是数组");
    assert!(
        files.iter().any(|f| f["path"] == "untracked file.txt"),
        "带空格的未跟踪路径丢了：{v}"
    );
    assert_eq!(v["more"], 0, "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 干净仓库：`changed == 0` 且 `files` 为空数组（**不是** `files` 缺失）。
#[tokio::test]
async fn 干净仓库的计数是零而不是读不到() {
    if !has_git() {
        eprintln!("跳过：本机没有 git");
        return;
    }
    let dir = crate::test_support::fresh_temp_dir("git-clean");
    assert!(git(&dir, &["init", "-q"]));
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    assert!(git(&dir, &["add", "-A"]));
    assert!(git(
        &dir,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"]
    ));

    let v = report(&dir.to_string_lossy()).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["repo"], true, "{v}");
    assert_eq!(v["counts"]["changed"], 0, "{v}");
    assert_eq!(v["files"].as_array().unwrap().len(), 0, "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 目录不存在：`ok:false` + 原因。**不得**退化成「仓库干净」。
#[tokio::test]
async fn 目录不存在返回失败而不是干净() {
    let missing = std::env::temp_dir().join("coder-git-missing-does-not-exist");
    let v = report(&missing.to_string_lossy()).await;
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().unwrap_or("").contains("不存在"), "{v}");
}

// ---------------------------------------------------------------------------
// 工作区裁剪（2026-11 操作者报「有问题啊 不是工作路径 的git！」）
// ---------------------------------------------------------------------------
//
// 真实缺陷：工作区是大仓库的一个子目录，右栏却报出**整个仓库**的改动
// （实测截图 `已暂存 3 / 未暂存 2301 / 未跟踪 19`，前十几行全是 `.agents/skills/...`）。
// 那不是读数不准，是答错了问题——右栏要答的是「你这个工作区有什么没提交」。

/// 前缀匹配必须是**按段的**：`work/mine/` 不得命中 `work/mine2/x.txt`（两个不同工作区）。
#[test]
fn 前缀匹配按段而不是字面量开头() {
    assert!(in_prefix("work/mine/a.txt", "work/mine/"));
    assert!(in_prefix("work/mine/deep/b.txt", "work/mine/"));
    assert!(
        !in_prefix("work/mine2/x.txt", "work/mine/"),
        "mine2 不是 mine 的子目录（字面量 starts_with 会误判为命中）"
    );
    // 空前缀 = 工作区就是仓库根：恒真
    assert!(in_prefix("anything.txt", ""));
}

/// 被 `--untracked-files=normal` **折叠**的未跟踪目录必须算进本工作区。
///
/// git 报的是 `? work/mine/`（带尾斜杠、不含内部文件），而工作区前缀可能是
/// `work/mine/newdir/` —— 此时「`work/mine/` 是前缀的祖先」意味着这一行描述的
/// 正是本工作区里的内容。反向也成立（工作区是 `work/`、折叠行是 `work/mine/`）。
#[test]
fn 折叠的未跟踪目录仍算本工作区() {
    // 折叠行是工作区的祖先（工作区更深）
    assert!(
        in_prefix("work/mine/", "work/mine/newdir/"),
        "被折叠的目录包含本工作区：里面就是本工作区的未跟踪内容"
    );
    // 折叠行在工作区之内
    assert!(in_prefix("work/mine/newdir/", "work/"));
    // 无关目录不得命中
    assert!(!in_prefix("work/other/", "work/mine/"));
}

/// 展示路径必须转成**工作区相对**（与用户在编辑器里看到的一致）。
#[test]
fn 展示路径相对工作区() {
    assert_eq!(strip_prefix("work/mine/a.txt", "work/mine/"), "a.txt");
    assert_eq!(strip_prefix("a.txt", ""), "a.txt", "根就是工作区时原样");
    // 相等（折叠行正好是前缀本身）：保留原值，否则会显示成空串
    assert_eq!(strip_prefix("work/mine/", "work/mine/"), "work/mine/");
    // 不在前缀之下（被折叠目录是工作区的祖先）：保留仓库相对路径才说得清它在哪
    assert_eq!(strip_prefix("work/", "work/mine/"), "work/");
}

/// **端到端**：工作区是仓库子目录时，读数只含本工作区的改动。
///
/// 反向对照：把 `report` 里的 `in_scope` 过滤去掉（直接用 `parsed.entries`）
/// → 本用例红（`changed` 会从 2 变成 4）。
#[tokio::test]
async fn 工作区在仓库子目录时只报本工作区的改动() {
    if !has_git() {
        eprintln!("跳过：本机没有 git");
        return;
    }
    let root = crate::test_support::fresh_temp_dir("git-scope");
    let work = root.join("work/mine");
    std::fs::create_dir_all(&work).unwrap();
    assert!(git(&root, &["init", "-q"]));
    // 工作区内一个、工作区外两个
    std::fs::write(work.join("inside.txt"), "a").unwrap();
    std::fs::write(root.join("work/other.txt"), "b").unwrap();
    std::fs::write(root.join("outside.txt"), "c").unwrap();
    assert!(git(&root, &["add", "-A"]));
    assert!(git(
        &root,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"]
    ));

    // 三处都改，再加一个工作区内的新未跟踪文件
    std::fs::write(work.join("inside.txt"), "a2").unwrap();
    std::fs::write(root.join("work/other.txt"), "b2").unwrap();
    std::fs::write(root.join("outside.txt"), "c2").unwrap();
    std::fs::write(work.join("brand-new.txt"), "n").unwrap();

    let v = report(&work.to_string_lossy()).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["repo"], true, "{v}");
    // 工作区内：1 个已跟踪改动 + 1 个未跟踪 = 2
    assert_eq!(v["counts"]["changed"], 2, "只该报本工作区的改动：{v}");
    assert_eq!(v["counts"]["unstaged"], 1, "{v}");
    assert_eq!(v["counts"]["untracked"], 1, "{v}");
    // 被藏起来的条数必须如实报出（藏而不说 = 让用户以为仓库是干净的）
    assert_eq!(v["out_of_scope"], 2, "仓库范围内另有 2 个改动被藏起来：{v}");
    // 展示路径相对工作区，不带 `work/mine/` 前缀
    let files = v["files"].as_array().unwrap();
    let paths: Vec<&str> = files.iter().filter_map(|f| f["path"].as_str()).collect();
    assert!(paths.contains(&"inside.txt"), "路径应相对工作区：{v}");
    assert!(paths.contains(&"brand-new.txt"), "{v}");
    // scope 说明裁剪范围（界面据此写「只统计这个工作区」）
    assert_eq!(v["scope"], "work/mine/", "{v}");

    let _ = std::fs::remove_dir_all(&root);
}

/// 工作区就是仓库根时：`scope` 为空串、`out_of_scope` 为 0、路径原样。
#[tokio::test]
async fn 工作区是仓库根时不裁剪() {
    if !has_git() {
        eprintln!("跳过：本机没有 git");
        return;
    }
    let root = crate::test_support::fresh_temp_dir("git-scope-root");
    assert!(git(&root, &["init", "-q"]));
    std::fs::write(root.join("a.txt"), "a").unwrap();
    assert!(git(&root, &["add", "-A"]));
    assert!(git(
        &root,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"]
    ));
    std::fs::write(root.join("a.txt"), "a2").unwrap();

    let v = report(&root.to_string_lossy()).await;
    assert_eq!(v["counts"]["changed"], 1, "{v}");
    assert_eq!(
        v["scope"], "",
        "工作区就是根：scope 为空串（不是 null） {v}"
    );
    assert_eq!(v["out_of_scope"], 0, "{v}");
    assert_eq!(v["files"][0]["path"], "a.txt", "{v}");

    let _ = std::fs::remove_dir_all(&root);
}
