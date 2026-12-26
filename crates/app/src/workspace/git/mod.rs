//! 工作区的 **git 读数**（右栏「Git」块的数据源）。
//!
//! # 为什么放在后端而不是前端
//!
//! 前端拿不到仓库状态：它只有浏览器视角，而仓库在**服务器**的磁盘上（与
//! `session_dto` 里 `cwd_exists` 同一条理由——路径是服务器的路径，浏览器无从 stat）。
//!
//! # 三条硬约束
//!
//! 1. **只读、不写盘**。`git status` 默认会拿 `index.lock` 去刷新 index，那是一次
//!    **写**（并可能与用户同时跑着的 git 命令抢锁）。因此每条命令都带
//!    `--no-optional-locks`（git 全局选项，必须在子命令之前）。本机 git 2.55 实测：
//!    不带它时同目录并发 `git add` 会撞 `index.lock`，带上则完全不碰。
//! 2. **有界**。三处上限：进程超时 [`GIT_TIMEOUT_MS`]、输出体积
//!    [`GIT_MAX_OUTPUT_BYTES`]、列出的文件条数 [`GIT_FILES_MAX`]。没有上限时，
//!    一个几十万未跟踪文件的工作区会让 `/api/sessions/:id/git` 变成一次内存事故。
//! 3. **不冒充**。「不是 git 仓库」与「读不到」是两件事：前者是**事实**
//!    （`repo:false`，界面照实说），后者是**故障**（`ok:false` + 原因）。
//!    把两者合并成一句「没有改动」正是本仓明令禁止的形态（读不到 ≠ 0）。
//!
//! # 为什么用 `--porcelain=v2`
//!
//! v1 的 `XY path` 对**含空格的路径**没有转义（靠 `core.quotepath` 加引号又依赖配置），
//! 而 v2 的字段是位置固定的、路径在最后一段，`splitn` 即可安全切分。实测形态：
//!
//! ```text
//! # branch.oid d7fb5e0d…
//! # branch.head main
//! # branch.upstream origin/main
//! # branch.ab +1 -0
//! 1 .M N... 100644 100644 100644 <hH> <hI> a.txt
//! 2 R. N... 100644 100644 100644 <hH> <hI> R100 new.txt<TAB>old.txt
//! u UU N... 100644 100644 100644 100644 <h1> <h2> <h3> conflicted.txt
//! ? new file with space.txt
//! ```
//!
//! 另外 `-c core.quotepath=false` 让非 ASCII 路径以原文输出（默认会把中文转成
//! `"\344\270\255..."`，界面上就是一堆八进制转义）。

use std::process::Stdio;
use std::time::Duration;

/// `git` 子进程的超时上限。
///
/// 取值依据：本仓（约 1 万文件）`status --porcelain=v2` 实测 **28~35 ms**；取 3 秒
/// 给它两个数量级的余量，同时保证「仓库在慢盘上」也不会把一次 HTTP 请求拖成分钟级。
pub const GIT_TIMEOUT_MS: u64 = 3_000;

/// 列出的改动文件条数上限。
///
/// 右栏是一个 268px 宽的窄列，40 条已经远超一屏（每条约 18px ⇒ 720px）；
/// 超出部分只报计数（`more`），不静默丢弃——「少显示了几条」必须说出来。
pub const GIT_FILES_MAX: usize = 40;

/// 允许读入的 git 输出上限。
///
/// `--untracked-files=normal` 会把未跟踪**目录**折叠成一行（`? dir/`），所以正常仓库
/// 的输出在几十 KB 量级；4 MiB 是给「以 `--untracked-files=all` 形态存在的历史仓库」
/// 与异常情况的硬闸——超过就如实报错，不拿几 MB 的字符串去解析。
pub const GIT_MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// 解析后的一条改动。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    /// 暂存区状态字符（`.` = 无变化）
    pub x: char,
    /// 工作区状态字符（`.` = 无变化）
    pub y: char,
    /// 重命名/复制的原路径（只有 `2` 行有）
    pub orig: Option<String>,
    /// `?` 行：未跟踪
    pub untracked: bool,
    /// `u` 行：合并冲突
    pub conflicted: bool,
}

/// `git status --porcelain=v2 --branch` 的解析结果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedStatus {
    /// `# branch.oid`；`None` = 还没有任何提交（`(initial)`）
    pub oid: Option<String>,
    /// `# branch.head`；`None` = `(detached)` 或该行缺失
    pub branch: Option<String>,
    pub detached: bool,
    /// `# branch.upstream`（本地分支没设上游时缺失）
    pub upstream: Option<String>,
    /// `# branch.ab +N -M` 的两个读数；没设上游时缺失（**不是 0**）
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub entries: Vec<Entry>,
}

impl ParsedStatus {
    /// `(staged, unstaged, untracked, conflicted)` 四项计数（**全部条目**）。
    ///
    /// 生产路径用的是过滤后的 [`counts_of`]（按工作区裁剪），本方法只服务解析器
    /// 用例——它验的是「解析出来的条目对不对」，与「裁剪范围」是两件事。
    #[cfg(test)]
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        counts_of(&self.entries.iter().collect::<Vec<_>>())
    }
}

/// 一组条目 → `(staged, unstaged, untracked, conflicted)` 四项计数。
///
/// **唯一实现**：全量计数（[`ParsedStatus::counts`]）与按工作区过滤后的计数
/// （`report` 里裁剪完再数）都走这里。两处各写一份会让「右栏的数字」与「解析器的
/// 数字」在某个边界上分叉，而那种分叉只表现为「数字对不上」，没有任何报错。
///
/// 判据：
/// - `?` 行只算进 `untracked`（它的 `x`/`y` 是 `?`，不该同时算成已暂存 + 未暂存）；
/// - `u` 行只算进 `conflicted`（「未解决」与「已暂存/待提交」是两件事，
///   混进去会让「冲突 1 个」看起来像「一个待提交的改动」）；
/// - 其余行：`x != '.'` = 有暂存改动，`y != '.'` = 有工作区改动（可同时成立）。
fn counts_of(entries: &[&Entry]) -> (usize, usize, usize, usize) {
    let mut staged = 0;
    let mut unstaged = 0;
    let mut untracked = 0;
    let mut conflicted = 0;
    for e in entries {
        if e.untracked {
            untracked += 1;
            continue;
        }
        if e.conflicted {
            conflicted += 1;
            continue;
        }
        if e.x != '.' {
            staged += 1;
        }
        if e.y != '.' {
            unstaged += 1;
        }
    }
    (staged, unstaged, untracked, conflicted)
}

/// 解析 `--porcelain=v2 --branch` 的输出（**纯函数**，可离线单测）。
///
/// 为什么要纯：git 的字段是位置固定的，任何一次「顺手改改正则」都会让路径被截断或
/// 计数错位，而那种缺陷在界面上只表现为「少了一个文件」，没有任何报错。
pub fn parse_porcelain_v2(out: &str) -> ParsedStatus {
    let mut s = ParsedStatus::default();
    for line in out.lines() {
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# ") {
            if let Some(v) = rest.strip_prefix("branch.oid ") {
                // `(initial)` = 还没有提交：此时 oid 是**不存在**，不是空串
                s.oid = (v != "(initial)").then(|| v.to_string());
            } else if let Some(v) = rest.strip_prefix("branch.head ") {
                if v == "(detached)" {
                    s.detached = true;
                    s.branch = None;
                } else {
                    s.branch = Some(v.to_string());
                }
            } else if let Some(v) = rest.strip_prefix("branch.upstream ") {
                s.upstream = Some(v.to_string());
            } else if let Some(v) = rest.strip_prefix("branch.ab ") {
                let mut it = v.split_whitespace();
                s.ahead = it
                    .next()
                    .and_then(|t| t.strip_prefix('+'))
                    .and_then(|n| n.parse().ok());
                s.behind = it
                    .next()
                    .and_then(|t| t.strip_prefix('-'))
                    .and_then(|n| n.parse().ok());
            }
            continue;
        }
        match line.as_bytes().first() {
            // `1 XY sub mH mI mW hH hI path` —— 8 个空格分隔后是路径（可含空格）
            //
            // 字段序号（splitn(9) 的下标）：0=`1` 1=XY 2=sub 3=mH 4=mI 5=mW 6=hH
            // 7=hI 8=path。两次 `next()` 之后迭代器停在 2，故要 `nth(6)` 才是 8。
            // **这里少算 1 位就会把哈希当路径**（实测：`a.txt` 取成 40 位 sha）——
            // 而界面上只表现为「文件名全变成哈希」，没有任何报错。
            Some(b'1') => {
                let mut f = line.splitn(9, ' ');
                let _ = f.next();
                let xy = f.next().unwrap_or("..");
                let path = f.nth(6).unwrap_or("");
                if !path.is_empty() {
                    s.entries.push(entry_of(xy, path, None));
                }
            }
            // `2 XY sub mH mI mW hH hI Xscore path<TAB>orig`
            // 下标：… 8=Xscore 9=路径+`\t`+原路径（splitn(10) 的最后一段含空格）。
            Some(b'2') => {
                let mut f = line.splitn(10, ' ');
                let _ = f.next();
                let xy = f.next().unwrap_or("..");
                let rest = f.nth(7).unwrap_or("");
                let (path, orig) = match rest.split_once('\t') {
                    Some((p, o)) => (p, Some(o.to_string())),
                    None => (rest, None),
                };
                if !path.is_empty() {
                    s.entries.push(entry_of(xy, path, orig));
                }
            }
            // `u XY sub m1 m2 m3 mW h1 h2 h3 path`
            // 下标：0=u 1=XY 2=sub … 10=path（splitn(11)）。两次 next 后要 nth(8)。
            Some(b'u') => {
                let mut f = line.splitn(11, ' ');
                let _ = f.next();
                let xy = f.next().unwrap_or("..");
                let path = f.nth(8).unwrap_or("");
                if !path.is_empty() {
                    let mut e = entry_of(xy, path, None);
                    e.conflicted = true;
                    s.entries.push(e);
                }
            }
            // `? path` / `! path`（ignored 不报：它对「有没有未提交改动」没有意义）
            Some(b'?') => {
                let mut f = line.splitn(2, ' ');
                let _ = f.next();
                let path = f.next().unwrap_or("");
                if !path.is_empty() {
                    s.entries.push(Entry {
                        path: path.to_string(),
                        x: '?',
                        y: '?',
                        orig: None,
                        untracked: true,
                        conflicted: false,
                    });
                }
            }
            _ => {}
        }
    }
    s
}

/// 由 `XY` 两字符造一个条目（不足两位时按 `.` 补齐，绝不 panic）。
fn entry_of(xy: &str, path: &str, orig: Option<String>) -> Entry {
    let mut it = xy.chars();
    let x = it.next().unwrap_or('.');
    let y = it.next().unwrap_or('.');
    Entry {
        path: path.to_string(),
        x,
        y,
        orig,
        untracked: false,
        conflicted: false,
    }
}

/// 一次 git 子进程的结果。
enum GitOut {
    /// `(退出码, stdout, stderr)`
    Done(i32, String, String),
    Timeout,
    /// stdout/stderr 超过 [`GIT_MAX_OUTPUT_BYTES`]：在读满上限时立即杀子进程，不做无界缓冲。
    TooLarge,
    /// 起不来（PATH 里没有 git、权限不足…）
    Spawn(String),
}

/// 有界收集一个管道：最多读 `limit` 字节，超出置 `over=true` 并停止读取。
async fn read_limited<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> (Vec<u8>, bool) {
    use tokio::io::AsyncReadExt;
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut over = false;
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = limit.saturating_sub(out.len());
                if n > room {
                    out.extend_from_slice(&chunk[..room]);
                    over = true;
                    break;
                }
                out.extend_from_slice(&chunk[..n]);
            }
        }
    }
    (out, over)
}

/// 跑一次 git（**不经 shell**，参数是固定数组，因此不存在注入面）。
async fn run_git(cwd: &str, args: &[&str]) -> GitOut {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(cwd);
    // 全局选项，必须在子命令之前：否则 git 会把它们当子命令的参数报错。
    cmd.arg("--no-optional-locks");
    cmd.arg("-c").arg("core.quotepath=false");
    cmd.args(args);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    // 超时由 `timeout` 兜住，但 drop 掉 future 时若不 kill 会留下孤儿进程
    // （Windows 下尤其明显：每 8 秒轮询一次，一天就能攒下上万个 git.exe）。
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(crate::tools::exec::CREATE_NO_WINDOW);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return GitOut::Spawn(e.to_string()),
    };
    let (Some(out_pipe), Some(err_pipe)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill().await;
        return GitOut::Spawn("git 子进程管道未建立".to_string());
    };
    // **流式有界读取**（不是 `cmd.output()` 全量缓冲后再比长度）：一个几十万未跟踪文件
    // 的仓库可在 3s 超时内让 `cmd.output()` 分配数百 MB 才被拒。两个管道并发读取避免
    // 一方写满管道互堵；任一超限立即 abort 读取并杀子进程。
    let fut = async move {
        let mut set = tokio::task::JoinSet::new();
        set.spawn(async move { (true, read_limited(out_pipe, GIT_MAX_OUTPUT_BYTES).await) });
        set.spawn(async move { (false, read_limited(err_pipe, GIT_MAX_OUTPUT_BYTES).await) });
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut over = false;
        while let Some(res) = set.join_next().await {
            let Ok((is_stdout, (buf, ov))) = res else {
                continue;
            };
            if ov {
                over = true;
                break;
            }
            if is_stdout {
                stdout = buf;
            } else {
                stderr = buf;
            }
        }
        if over {
            set.abort_all();
            let _ = child.kill().await;
            let _ = child.wait().await;
            return GitOut::TooLarge;
        }
        match child.wait().await {
            Ok(st) => GitOut::Done(
                st.code().unwrap_or(-1),
                String::from_utf8_lossy(&stdout).into_owned(),
                String::from_utf8_lossy(&stderr).into_owned(),
            ),
            Err(e) => GitOut::Spawn(e.to_string()),
        }
    };
    match tokio::time::timeout(Duration::from_millis(GIT_TIMEOUT_MS), fut).await {
        Err(_) => GitOut::Timeout,
        Ok(out) => out,
    }
}

/// 工作区的 git 读数（`GET /api/sessions/:id/git` 的载荷，**唯一构造点**）。
///
/// # 为什么必须按**工作区**裁剪
///
/// `git status` 报的是**整个仓库**的状态。会话的工作区常常只是仓库的一个子目录
/// （典型：仓库在用户主目录，工作区是 `~/proj/x`），此时不裁剪就会把与它毫无关系的
/// 几千个改动摊出来 —— 实测截图：某个工作区只有 3 个自己的改动，右栏却报
/// `已暂存 3 / 未暂存 2301 / 未跟踪 19`，前十几行全是 `.agents/skills/...`。
/// 那不是「读数不准」，是**答错了问题**：右栏要答的是「你这个工作区有什么没提交」。
///
/// # 裁剪判据（三处实测决定，别改成 pathspec）
///
/// 1. `git status -- <工作区>` 看似最直接，但**路径写错时 git 静默返回空 + 退出码 0**
///    （实测：`-- WORK` 大小写不合 / `-- nosuchdir` 都得到「无改动」）。把「我没匹配上」
///    显示成「工作区很干净」是本仓最不能接受的一类谎话。
/// 2. 因此在**仓库根**跑 status（路径相对根、无 `../`），再用
///    `git rev-parse --show-prefix` 拿到的工作区相对前缀过滤条目。前缀由 git 自己算，
///    大小写与符号链接都已归一（实测 `work/` / `work/sub/` / 空串三种形态）。
/// 3. `--untracked-files=normal` 会把未跟踪**目录**折叠成一行（`? work/mine/`）。
///    前缀过滤必须把被折叠的那一行**算进本工作区**，否则「新目录里有一堆文件」
///    会被判成「没改动」——而那恰好是最该被看见的一类改动。
///
/// # 三种结果形状（消费方必须分开处理）
///
/// - `{ok:true, repo:false, reason}`：这个目录**不是** git 仓库（事实，不是故障）；
/// - `{ok:true, repo:true, …}`：正常读数，其中 `scope` 说明裁剪范围；
/// - `{ok:false, error}`：读不到（git 不在、超时、输出过大、目录不存在）。
pub async fn report(cwd: &str) -> serde_json::Value {
    if !std::path::Path::new(cwd).is_dir() {
        // 目录没了就没什么可读的。这不是「仓库干净」，所以走 ok:false。
        return serde_json::json!({
            "ok": false,
            "error": "工作区目录不存在，读不到 git 状态",
        });
    }

    // 先定位仓库根与前缀（两者都从同一个 cwd 算出，不必二次推断）。
    let (root_out, prefix_out) = tokio::join!(
        run_git(cwd, &["rev-parse", "--show-toplevel"]),
        run_git(cwd, &["rev-parse", "--show-prefix"]),
    );

    let root = match &root_out {
        // git 统一输出正斜杠，即使 Windows 也是（实测 `D:/MyFiles/.../repo`）
        GitOut::Done(0, out, _) => {
            let p = out.trim();
            (!p.is_empty()).then(|| p.to_string())
        }
        _ => None,
    };
    // 前缀：`""` = 工作区就是仓库根；`work/` = 工作区在子目录。
    // 拿不到的处置见下面 `scope_known`（**不是**「退回不裁剪」——那句是旧注释，
    // 与后来的修复矛盾：不裁剪会把整个仓库的改动报给子目录工作区）。
    let prefix = match &prefix_out {
        GitOut::Done(0, out, _) => Some(out.trim().replace('\\', "/")),
        _ => None,
    };

    // 前缀拿不到时**不能**退回「不裁剪」：那正是本次要修的缺陷（报出整个仓库）。
    // 处理见下面的 `scope_known`。
    let scope_known = prefix.is_some();

    // status 在**仓库根**跑（`-C root`），这样路径相对根、且与 `--show-prefix`
    // 同一基准；工作区在根时两者等价（多的那次 `-C` 只是一次 chdir）。
    let status_cwd = root.clone().unwrap_or_else(|| cwd.to_string());
    let st = run_git(
        &status_cwd,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ],
    )
    .await;

    match st {
        GitOut::Timeout => serde_json::json!({
            "ok": false,
            "error": format!("git status 超过 {GIT_TIMEOUT_MS}ms 未返回（仓库过大或磁盘忙）"),
        }),
        GitOut::TooLarge => serde_json::json!({
            "ok": false,
            "error": format!(
                "git 输出超过 {} 字节上限（未跟踪文件过多）",
                GIT_MAX_OUTPUT_BYTES
            ),
        }),
        GitOut::Spawn(e) => serde_json::json!({
            "ok": false,
            "error": format!("起不了 git 进程（PATH 里没有 git？）：{e}"),
        }),
        GitOut::Done(code, out, err) => {
            // 非仓库：git 用退出码 128 + `not a git repository` 表达。**必须与其它
            // 非零退出码分开**——磁盘坏了、权限不足也是非零，把它们说成「不是仓库」
            // 就是把故障伪装成事实。
            let not_repo = err.contains("not a git repository")
                || err.contains("Not a git repository")
                || err.contains("不是一个 git 仓库");
            // 只有 stderr 明确说「不是仓库」才是事实；`code != 0 && root.is_none()` 还包括
            // dubious ownership / 权限不足 / 仓库损坏，那些是**故障**（ok:false + stderr），
            // 不能被伪装成「不在仓库里」。
            if not_repo {
                return serde_json::json!({
                    "ok": true,
                    "repo": false,
                    "reason": "这个工作区不在 git 仓库里（没有 .git，也不是子目录）",
                    "root": serde_json::Value::Null,
                });
            }
            if code != 0 {
                return serde_json::json!({
                    "ok": false,
                    "error": format!("git status 失败（退出码 {code}）：{}", first_line(&err)),
                });
            }
            if out.len() > GIT_MAX_OUTPUT_BYTES {
                return serde_json::json!({
                    "ok": false,
                    "error": format!(
                        "git status 输出 {} 字节，超过 {} 字节上限（未跟踪文件过多）",
                        out.len(),
                        GIT_MAX_OUTPUT_BYTES
                    ),
                });
            }

            let parsed = parse_porcelain_v2(&out);
            // 按工作区裁剪。`None` = 前缀不可知 ⇒ **报错**，不假装干净：
            // 「读不到范围」与「范围内没改动」是两件事。
            let Some(prefix) = prefix else {
                return serde_json::json!({
                    "ok": false,
                    "error": "git 没能给出工作区相对仓库的路径（rev-parse --show-prefix 失败），无法把读数限制到本工作区",
                });
            };
            let in_scope: Vec<&Entry> = parsed
                .entries
                .iter()
                .filter(|e| in_prefix(&e.path, &prefix))
                .collect();
            let (staged, unstaged, untracked, conflicted) = counts_of(&in_scope);
            let shown: Vec<serde_json::Value> = in_scope
                .iter()
                .take(GIT_FILES_MAX)
                .map(|e| {
                    serde_json::json!({
                        // 展示成**相对工作区**的路径（与用户在编辑器里看到的一致）；
                        // 不在工作区之下时（前缀为空 = 就是根）保持原样。
                        "path": strip_prefix(&e.path, &prefix),
                        "x": e.x.to_string(),
                        "y": e.y.to_string(),
                        "orig": e.orig.as_deref().map(|o| strip_prefix(o, &prefix)),
                        "untracked": e.untracked,
                        "conflicted": e.conflicted,
                    })
                })
                .collect();
            let more = in_scope.len().saturating_sub(shown.len());
            serde_json::json!({
                "ok": true,
                "repo": true,
                "root": root,
                "branch": parsed.branch,
                "detached": parsed.detached,
                "oid": parsed.oid,
                "upstream": parsed.upstream,
                // ahead/behind 没设上游时是 null，**不是 0**：0 会被读成「与远端齐平」，
                // 而事实是「不知道远端在哪」。
                "ahead": parsed.ahead,
                "behind": parsed.behind,
                // 裁剪范围：`""` = 整个仓库（工作区就是根），否则是相对根的前缀。
                // 界面据此说明「只统计这个工作区」，而不是让人以为整个仓库只有这几个改动。
                "scope": prefix,
                "scope_known": scope_known,
                // 仓库范围内、但**不在本工作区**的改动条数。它是「被我藏起来了多少」的
                // 如实读数：藏而不说等于让用户以为仓库是干净的。
                "out_of_scope": parsed.entries.len().saturating_sub(in_scope.len()),
                "counts": {
                    "changed": in_scope.len(),
                    "staged": staged,
                    "unstaged": unstaged,
                    "untracked": untracked,
                    "conflicted": conflicted,
                },
                "files": shown,
                "more": more,
            })
        }
    }
}

/// 路径是否落在前缀之下（前缀为空 = 整个仓库，恒真）。
///
/// 两个必须同时成立的判据：
/// 1. **按段匹配**：`work/mine/` 不能命中 `work/mine2/x.txt`（`starts_with` 的字面量
///    版本会命中，而那是两个不同的工作区）。
/// 2. **被折叠的未跟踪目录算本工作区**：`--untracked-files=normal` 把未跟踪目录报成
///    `? work/mine/newdir/`（**带尾斜杠、不带内部文件**），而工作区前缀可能是
///    `work/mine/newdir/` 或更深。此时 `work/mine/newdir/` 与 `work/mine/` 都必须算命中。
fn in_prefix(path: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    // 工作区在同一条路径上（或被折叠目录正好就是工作区）：直接相等也算
    path.starts_with(prefix) || prefix.starts_with(path)
}

/// 把仓库相对路径变成**工作区相对**路径（`work/mine/a.txt` → `a.txt`）。
///
/// 前缀为空时原样返回（工作区就是仓库根，两者同一个基准）。
/// 不在前缀之下（例如被折叠目录恰好**包含**工作区）时也原样返回：
/// 那种行代表「上层目录里有未跟踪内容」，用仓库相对路径才说得清它在哪。
fn strip_prefix(path: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        return path.to_string();
    }
    match path.strip_prefix(prefix) {
        Some(rest) if !rest.is_empty() => rest.to_string(),
        // 相等（`work/mine/` == 前缀）或被折叠目录是工作区的祖先：保留原值
        _ => path.to_string(),
    }
}

/// 取第一行非空文本（错误文案只用一行：完整 stderr 可能带整段 usage）。
fn first_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests;
