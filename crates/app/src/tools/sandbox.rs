//! 写路径限制（workspace-write 语义，**可选**）：`write_file` / `edit_file` 的**写入目标**
//! 必须落在工作区根（会话 cwd）内。
//!
//! 三条边界（改动前先读，细则见 `docs/DESIGN-codex-parity.md` 的 ② 行与 §2.1）：
//!
//! 1. **只管写，且只管这两个工具**：`read_file` / `list_dir` 保持开放（与 codex 的
//!    workspace-write 一致：可写根只约束写）；`run_command` **不受它约束**——它的 cwd 来自
//!    带外 `ToolContext`，命令内部可以 `cd` 出去、用绝对路径、或让脚本写任意位置，对它做
//!    路径校验只是假保证，所以刻意不收进来。
//! 2. **缺省关闭**（`write_sandbox=off`）：此时 [`check_write_target`] **原样返回**
//!    [`super::fs::resolve_path`] 的结果，不做任何归一——既有行为（含结果文案）逐字不变。
//! 3. **唯一判据**：消费点只调 [`check_write_target`]，不得在 `fs` / `edit` 里另写一份。
//!
//! 逃逸防护的四步（每一坑都对应一条用例，见文件末）：
//! ① 相对 / 根相对路径按 cwd 解析（复用 [`super::fs::resolve_path`]，与读侧同一口径）；
//! ② 词法归一 `.` / `..`——**不能只靠字符串前缀比较**：`<ws>\..\外面` 的前缀就是 `<ws>`；
//! ③ 对**已存在的最深祖先** `canonicalize` 后把不存在的剩余段拼回——目标文件通常尚未创建，
//!    直接 canonicalize 目标必然失败，而对父目录 canonicalize 才解析得出中间的符号链接 / 目录联接；
//! ④ 与工作区根按 Windows 口径比较：大小写不敏感 **且末层分隔符参与**——否则 `D:\w\ab`
//!    会被当成在 `D:\w\a` 内。
//!
//! ② 先于 ③ 是刻意的：**最终写的就是这里返回的路径**，所以判定与实际落盘不可能分叉。
//! （若改成「按符号链接语义解析 `..`」，`link\..\x` 这类写法在我们判定时和在 OS 眼里会是两个
//! 位置；先归一成一份再用它写，才是「校验谁就写谁」。）

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::db::Db;

/// settings 键名；取值 `off` / `workspace`，**缺省 `off`**（保持既有行为）。
pub const SETTING_KEY: &str = "write_sandbox";

/// 写路径限制的档位。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WriteSandbox {
    /// 不限制（缺省）：写入目标按 `resolve_path` 原样使用。
    #[default]
    Off,
    /// 写入目标必须在工作区根内，越界即拒。
    Workspace,
}

impl WriteSandbox {
    /// 解析设置取值。未知 / 空 / 大小写混合一律回落 [`Self::Off`]。
    ///
    /// 宽容而不是报错：与其它设置项同一口径（写错一个字符串不该让整份设置存不进去），
    /// 且回落方向是**保持现状**而不是静默收紧。
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "workspace" | "workspace-write" => Self::Workspace,
            _ => Self::Off,
        }
    }

    /// 规范取值（写库与 `GET /api/settings` 都用它，界面不必自己映射）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Workspace => "workspace",
        }
    }
}

/// 读设置（**唯一解析入口**：工具执行期与 `GET /api/settings` 共用）。
///
/// 读库失败时记 warn 并回落缺省值：与 `settings` 模块的「解析不抛错」同口径。注意这是
/// **fail-open**（回落 = 不限制）——刻意的：缺省档就是 off，而读库失败时任务本身已经不可用，
/// 此时把写入静默收紧只会让排查更难。
pub fn setting(db: &Db) -> WriteSandbox {
    match db.get_setting(SETTING_KEY) {
        Ok(Some(raw)) => WriteSandbox::parse(&raw),
        Ok(None) => WriteSandbox::Off,
        Err(e) => {
            tracing::warn!(
                key = SETTING_KEY,
                "读取写路径限制设置失败，按 off 处理: {e:#}"
            );
            WriteSandbox::Off
        }
    }
}

/// 判定一次写入是否允许，并给出**实际要写的绝对路径**。
///
/// `Off` 时返回 `resolve_path` 的原样结果（行为与历史逐字一致）；`Workspace` 时返回归一 +
/// 解析符号链接后的路径——调用方必须用返回值落盘，不要再用原始的 `target` 自行拼接。
pub fn check_write_target(mode: WriteSandbox, cwd: &Path, target: &str) -> Result<PathBuf, String> {
    let full = super::fs::resolve_path(cwd, target);
    if mode == WriteSandbox::Off {
        return Ok(full);
    }
    let root = comparable(cwd);
    let want = comparable(&full);
    if within(&root, &want) {
        Ok(want)
    } else {
        Err(reject_text(&root, &want))
    }
}

/// 拒绝文案：必须同时给出「原因 + 解析后的绝对路径 + 允许的根 + 该怎么做」。
///
/// 只说 forbidden 会让模型原地重试或改用 `run_command` 绕过（后者本就不受约束，但它不该
/// 靠猜发现这一点）。
fn reject_text(root: &Path, target: &Path) -> String {
    format!(
        "拒绝写入：解析后的绝对路径 {} 不在工作区（允许的根：{}）内。\n\
         设置 write_sandbox={} 时只允许写工作区内的路径。请改为写工作区内的路径\
         （相对路径按工作区解析），或请用户在设置页「常规 → 写路径限制」里把它设为 off。",
        target.display(),
        root.display(),
        WriteSandbox::Workspace.as_str()
    )
}

/// 归一后的绝对路径：词法归一 → 对已存在的最深祖先 canonicalize 并拼回剩余段 → 去长路径前缀。
fn comparable(p: &Path) -> PathBuf {
    strip_verbatim(&canonicalize_existing_prefix(&normalize_lexically(p)))
}

/// 工作区内判定：大小写不敏感，且**末层分隔符**参与比较。
fn within(root: &Path, target: &Path) -> bool {
    // 统一按 `\` 与大小写比较：Windows 文件系统的大小写不敏感是真实语义，而 `D:\w\ab` 与
    // `D:\w\a` 只差一个分隔符——不带尾分隔符的 `starts_with` 会把前者误判成在后者内部。
    let key = |p: &Path| -> String {
        let s = p.to_string_lossy().replace('/', "\\");
        format!("{}\\", s.trim_end_matches('\\')).to_lowercase()
    };
    key(target).starts_with(&key(root))
}

/// 词法归一 `.` / `..`：退到根（盘符 / UNC 根）即停，`..` 不会把根退掉。
fn normalize_lexically(p: &Path) -> PathBuf {
    let mut prefix: Option<OsString> = None;
    let mut rooted = false;
    let mut segs: Vec<OsString> = Vec::new();
    for c in p.components() {
        match c {
            Component::Prefix(_) => prefix = Some(c.as_os_str().to_os_string()),
            Component::RootDir => rooted = true,
            Component::CurDir => {}
            Component::ParentDir => match segs.last() {
                Some(last) if last != ".." => {
                    segs.pop();
                }
                // 退到根就停（`D:\..` 仍是 `D:\`）；相对路径前导的 `..` 原样保留
                Some(_) => {
                    if !rooted && prefix.is_none() {
                        segs.push(OsString::from(".."));
                    }
                }
                None => {
                    if !rooted && prefix.is_none() {
                        segs.push(OsString::from(".."));
                    }
                }
            },
            Component::Normal(s) => segs.push(s.to_os_string()),
        }
    }
    // 用 `OsString::push` 逐段拼接（它只做字符串追加，没有 `PathBuf::push` 的
    // 「绝对路径会替换整串」语义——拿后者拼根分隔符会把盘符冲掉）。
    let mut s = prefix.unwrap_or_default();
    if rooted {
        s.push(std::path::MAIN_SEPARATOR_STR);
    }
    for (i, seg) in segs.iter().enumerate() {
        if i > 0 || (!rooted && !s.is_empty()) {
            s.push(std::path::MAIN_SEPARATOR_STR);
        }
        s.push(seg);
    }
    PathBuf::from(s)
}

/// 对「已存在的最深祖先」做 canonicalize，再把不存在的剩余段拼回。
///
/// 目标文件通常尚未创建，直接 canonicalize 目标会失败；对父目录 canonicalize 才能把中间的
/// 符号链接 / 目录联接解析成真实位置——这才是拦得住「链接指向工作区外」的那一步。
/// 连根都不可访问（盘符不存在等）时退回原路径：此时前缀比较仍能拦住换盘符 / 换目录。
fn canonicalize_existing_prefix(p: &Path) -> PathBuf {
    let mut rest: Vec<OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            let mut out = real;
            for seg in rest.iter().rev() {
                out.push(seg);
            }
            return out;
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) if parent != cur => {
                rest.push(name.to_os_string());
                cur = parent.to_path_buf();
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// 去掉 `canonicalize` 在 Windows 上返回的 `\\?\` 前缀。
///
/// 为什么必须去掉：那个前缀会关掉 Win32 的路径归一（`/` 与 `.` 都按字面处理还有 260 字符限制
/// 的另一套规则），而我们返回的路径要给 `create_dir_all` / 写盘 / 展示共用。只剥
/// `\\?\C:\…`（`VerbatimDisk`）形态；`\\?\UNC\…` 剥了会变成另一个位置，原样保留。
fn strip_verbatim(p: &Path) -> PathBuf {
    let comps: Vec<Component> = p.components().collect();
    let Some(Component::Prefix(pre)) = comps.first() else {
        return p.to_path_buf();
    };
    let Prefix::VerbatimDisk(drive) = pre.kind() else {
        return p.to_path_buf();
    };
    let mut out = PathBuf::from(format!("{}:", drive as char));
    for c in &comps[1..] {
        // 首段是 RootDir：`PathBuf::push("\\")` 对已有盘符前缀的路径是「只设根、保留前缀」，
        // 正好拼出 `C:\`。
        out.push(c.as_os_str());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fresh_temp_dir;

    /// 建一个空的工作区目录。
    fn workspace(tag: &str) -> PathBuf {
        fresh_temp_dir(&format!("sandbox-{tag}"))
    }

    /// 判定用的工作区根本（与 [`comparable`] 同口径，便于断言路径相等）。
    fn root_of(p: &Path) -> PathBuf {
        comparable(p)
    }

    // ---------------------------------------------------------------------
    // a. 关闭时不做任何限制（缺省语义：不改变既有行为）
    // ---------------------------------------------------------------------
    #[test]
    fn 关闭时原样返回不做归一() {
        let dir = workspace("off");
        let outside = std::env::temp_dir().join("coder-sandbox-off-outside.txt");
        assert_eq!(
            check_write_target(WriteSandbox::Off, &dir, &outside.to_string_lossy()).unwrap(),
            outside,
            "off 必须原样返回 resolve_path 的结果（含结果文案在内的行为逐字不变）"
        );
        // `..` 也原样保留：归一属于「开启后」的判定链，不得漏到关闭档
        assert_eq!(
            check_write_target(WriteSandbox::Off, &dir, "a/../b.txt").unwrap(),
            dir.join("a/../b.txt")
        );
    }

    // ---------------------------------------------------------------------
    // b. 开启后：区内可写、区外被拒且文案可操作
    // ---------------------------------------------------------------------
    #[test]
    fn 开启后区内可写区外被拒且文案含根与解析路径() {
        let dir = workspace("scope");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let inside = check_write_target(WriteSandbox::Workspace, &dir, "sub/a.txt")
            .expect("工作区内的目标必须放行");
        assert_eq!(inside, root_of(&dir).join("sub").join("a.txt"));

        let outside = workspace("scope-outside");
        let target = outside.join("x.txt");
        let err = check_write_target(WriteSandbox::Workspace, &dir, &target.to_string_lossy())
            .expect_err("工作区外的目标必须被拒");
        // 文案必须可操作：给出允许的根与解析后的绝对路径，并指出该怎么办
        assert!(err.contains("允许的根"), "拒绝文案要给出允许的根: {err}");
        assert!(
            err.contains(&root_of(&outside).display().to_string()),
            "拒绝文案要给出解析后的绝对路径: {err}"
        );
        assert!(
            err.contains(&root_of(&dir).display().to_string()),
            "拒绝文案要给出工作区根: {err}"
        );
        assert!(
            err.contains("off") && err.contains("写路径限制"),
            "拒绝文案要说明怎么关闭它: {err}"
        );
    }

    // ---------------------------------------------------------------------
    // c. 相对路径按分量归一（`./a/../b.txt`）
    // ---------------------------------------------------------------------
    #[test]
    fn 相对路径按分量归一() {
        let dir = workspace("dot");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        let got = check_write_target(WriteSandbox::Workspace, &dir, "./a/../b.txt")
            .expect("./a/../b.txt 归一后在区内");
        assert_eq!(got, root_of(&dir).join("b.txt"), "`..` 必须真的退一级");
        assert!(
            !got.to_string_lossy().contains(".."),
            "返回的路径不得还带 `..`：实际写的就是它"
        );
    }

    // ---------------------------------------------------------------------
    // d. `..` 逃逸被拒
    // ---------------------------------------------------------------------
    #[test]
    fn 点导弹出被拒() {
        let dir = workspace("escape");
        for rel in [
            "../x.txt",
            "../../etc/x.txt",
            "..",
            "./../..",
            "a/../../b.txt",
        ] {
            if let Ok(p) = check_write_target(WriteSandbox::Workspace, &dir, rel) {
                panic!("{rel} 必须被拒，竟然放行到 {}", p.display());
            }
        }
    }

    // ---------------------------------------------------------------------
    // e. 符号链接 / 目录联接逃逸被拒（本机无法建链接时**显式声明未执行**）
    // ---------------------------------------------------------------------
    #[cfg(windows)]
    #[test]
    fn 符号链接指向工作区外时写入被拒() {
        let dir = workspace("link");
        let outside = workspace("link-outside");
        let link = dir.join("out");
        if !create_dir_link(&outside, &link) {
            // 不静默跳过：把「这条没跑」喊出来（本机若开不了链接，逃逸防护只剩代码审读）
            eprintln!(
                "[未执行] 本机无法创建目录符号链接/目录联接（需管理员或开发者模式）：\
                 符号链接逃逸用例未验证"
            );
            return;
        }
        let err = check_write_target(WriteSandbox::Workspace, &dir, "out/x.txt")
            .expect_err("经链接指向工作区外的目标必须被拒");
        assert!(err.contains("允许的根"), "{err}");
        // 反向对照：同一路径在 off 下放行（证明拒绝来自链接解析，而不是路径本身写错）
        assert!(check_write_target(WriteSandbox::Off, &dir, "out/x.txt").is_ok());
    }

    /// 建一个指向 `target` 的目录链接：先试 `symlink_dir`（需开发者模式 / 管理员），
    /// 失败退回目录联接（`mklink /J`，普通账户即可）。两条都失败返回 false。
    #[cfg(windows)]
    fn create_dir_link(target: &Path, link: &Path) -> bool {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .map(|o| o.status.success() && link.exists())
            .unwrap_or(false)
    }

    // ---------------------------------------------------------------------
    // f. 前缀相似但不在内部（尾层分隔符坑）
    // ---------------------------------------------------------------------
    #[test]
    fn 前缀相似但不在内部必须拒() {
        let base = workspace("prefix");
        let a = base.join("a");
        let ab = base.join("ab");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&ab).unwrap();
        let target = ab.join("x.txt");
        let err = check_write_target(WriteSandbox::Workspace, &a, &target.to_string_lossy())
            .expect_err("`…\\ab\\x` 不在 `…\\a` 内，必须拒");
        assert!(err.contains("允许的根"), "{err}");
        // 对照：`a` 自己的内部可写（拒绝不能来自「目录不存在」之类的偶发原因）
        assert!(check_write_target(WriteSandbox::Workspace, &a, "x.txt").is_ok());
    }

    // ---------------------------------------------------------------------
    // 设置解析（键的语义：缺省 off、未知值回落 off）
    // ---------------------------------------------------------------------
    #[test]
    fn 设置取值解析与缺省() {
        let (db, dir) = crate::test_support::db("sandbox-setting");
        assert_eq!(
            setting(&db),
            WriteSandbox::Off,
            "未配置时必须是 off（缺省不改变既有行为）"
        );
        for raw in ["workspace", " WORKSPACE ", "workspace-write"] {
            assert_eq!(
                WriteSandbox::parse(raw),
                WriteSandbox::Workspace,
                "{raw:?} 应解析为 workspace"
            );
        }
        for raw in ["", "off", "乱写", "danger-full-access"] {
            assert_eq!(
                WriteSandbox::parse(raw),
                WriteSandbox::Off,
                "{raw:?} 应回落 off"
            );
        }
        db.set_setting(SETTING_KEY, "workspace").unwrap();
        assert_eq!(setting(&db), WriteSandbox::Workspace);
        assert_eq!(WriteSandbox::Workspace.as_str(), "workspace");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
