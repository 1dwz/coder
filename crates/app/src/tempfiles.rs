//! 临时落盘的**按时间窗回收**：唯一实现。
//!
//! # 为什么需要它（同一段逻辑曾被逐行复制成两份）
//!
//! 本仓有三类「写进磁盘但只在短期内有用」的文件：
//!
//! | 目录 | 文件名模式 | 生产者 |
//! |---|---|---|
//! | `%TEMP%\coder-shell-tool\` | `out-*.txt` | `run_command` / `run_background` 的全量输出落盘 |
//! | `%TEMP%\coder-tool-output\` | `tool-*.txt` | 装不下的**工具结果**全文落盘（`tools::spill`） |
//! | `<会话cwd>/.coder/tmp/` | `paste*.txt` | 大剪贴板文本落盘（`POST /api/paste`） |
//!
//! 两者的回收逻辑**除了文件名前缀外逐行相同**：`read_dir` → 过滤名字 → 取 mtime →
//! 早于 cutoff 就删 → 计数。此前它们各写一份（`tools::exec::purge_spill_in` 与
//! `routes::files::purge_paste_in`），于是任何一侧的修正（比如「取不到 mtime 要保守跳过」）
//! 都得靠人记得同步另一侧——而**没有任何编译期或测试会提示漏改**。这类重复的常见后果不是
//! 编译失败，而是「一类文件被正确回收、另一类永不回收，磁盘单调增长」，且症状要几天后才可见。
//!
//! 所以判据收在这里一份：**调用方只提供「哪个目录」与「哪些文件名算数」**。
//!
//! # 两条口径（不要收紧也不要放宽）
//!
//! - **取不到 mtime 就跳过**，不猜删除：文件系统不支持 mtime 时删掉是**不可逆**的错，
//!   而留着的代价只是一份过期文件多待一轮。
//! - **单个文件删失败只跳过**，不影响同目录其余文件：一次权限错误不该让整轮回收空转
//!   （这与 `7x24服务器标准` 的「维护循环里不得用 `?` 中止整轮」同源）。
//!
//! 目录不存在返回 0 而**不是**错误：那是「这一类文件从未产生过」的正常状态，
//! 每次启动/每轮维护都读一次 `read_dir`，把它当错误会刷屏。

use std::path::Path;
use std::time::SystemTime;

/// 删除 `dir` 中「文件名匹配 `matches` 且 mtime 早于 `cutoff`」的普通文件，返回删除个数。
///
/// 抽成纯函数（调用方传 `cutoff`）便于测试用可控时间点覆盖「过期 / 未过期」两侧边界——
/// 用「真等 N 小时」来测这条逻辑不现实，而只测一侧则等于没有边界判据。
pub(crate) fn purge_matching_in(
    dir: &Path,
    cutoff: SystemTime,
    matches: impl Fn(&str) -> bool,
) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0; // 目录不存在 = 无落盘，正常情况
    };
    let mut removed = 0;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !matches(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        // 取不到 mtime（文件系统不支持）时保守跳过，不猜删除。
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if mtime < cutoff && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 剥掉原子写留下的临时后缀，返回到「目标文件名」。
///
/// `text::write_atomic` 先写 `<名>.<pid>.<4位hex>.tmp` 再 rename；写失败（磁盘满 / 权限）
/// 或进程在 write 与 rename 之间被杀（每次 `build.ps1` 部署都会发生）就留下一份残留。
///
/// 为何必须剥（2026-12 审查 P2）：三条回收判据都要求 `ends_with(".txt")`，于是这类
/// 残留**永不认领**——粘贴那条单份最多 5 MiB，而且落在**用户工作区**的 `.coder/tmp` 里。
///
/// 只剥离**完整形态**（`.pid.4hex.tmp`）：`a.txt.tmp` 这种手写临时名不是本仓产物，
/// 不在认领范围内（既有用例 `tempfiles` 就钉着这一条）。
fn strip_atomic_suffix(name: &str) -> &str {
    let Some(rest) = name.strip_suffix(".tmp") else {
        return name;
    };
    let Some((stem, hex)) = rest.rsplit_once('.') else {
        return name;
    };
    if hex.len() != 4 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return name;
    }
    match stem.rsplit_once('.') {
        Some((base, pid)) if !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()) => base,
        _ => name,
    }
}

/// 命令输出落盘文件的文件名判据（`out-<ms>-<seq>.txt`，含其原子写临时兄弟）。
pub(crate) fn is_spill_file(name: &str) -> bool {
    let n = strip_atomic_suffix(name);
    n.starts_with("out-") && n.ends_with(".txt")
}

/// 大文本粘贴落盘文件的文件名判据（`paste<nanos>.txt`，含其原子写临时兄弟）。
pub(crate) fn is_paste_file(name: &str) -> bool {
    let n = strip_atomic_suffix(name);
    n.starts_with("paste") && n.ends_with(".txt")
}

/// 工具结果落盘文件的文件名判据（`tool-<ms>-<seq>-<工具名>.txt`，含其原子写临时兄弟）。
///
/// 前缀 `tool-` 与命令输出的 `out-`、粘贴的 `paste` 互不重叠：文件名的第一段
/// 就是归属判据，**不得**靠「再检查目录」补区分——那会让三份回收逻辑都多一次
/// 判断，而这个判断只在一处需要（见 `tools::spill::dir`）。
pub(crate) fn is_tool_output_file(name: &str) -> bool {
    let n = strip_atomic_suffix(name);
    n.starts_with("tool-") && n.ends_with(".txt")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// 三个工作区的临时目录，测试用（与 `test_support::fresh_temp_dir` 同一口径，
    /// 但这里只需要一个普通临时目录）。
    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("coder-test-purge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("建测试临时目录");
        d
    }

    /// 过期文件被删、未过期与不匹配的文件都不动。
    ///
    /// 两侧边界都要覆盖：只测「过期的被删」时，把判据写成「一律删除」也能通过；
    /// 只测「未过期的不删」时，写成「一律不删」也能通过。
    #[test]
    fn 只删过期且名字匹配的文件() {
        let dir = tmp("window");
        std::fs::write(dir.join("out-1-0001.txt"), "a").unwrap();
        std::fs::write(dir.join("paste1.txt"), "b").unwrap();
        std::fs::write(dir.join("keep.md"), "c").unwrap();

        // ① cutoff = 未来 → 全部文件「过期」，但只有 out-* 匹配
        let future = SystemTime::now() + Duration::from_secs(3600);
        assert_eq!(
            purge_matching_in(&dir, future, is_spill_file),
            1,
            "只应删掉 out-1-0001.txt"
        );
        assert!(dir.join("paste1.txt").exists(), "不匹配的名字不得被删");
        assert!(dir.join("keep.md").exists(), "不匹配的名字不得被删");
        assert!(!dir.join("out-1-0001.txt").exists(), "过期的必须被删");

        // ② cutoff = 过去 → 一个都不过期
        let past = SystemTime::now() - Duration::from_secs(3600);
        std::fs::write(dir.join("out-2-0002.txt"), "d").unwrap();
        assert_eq!(
            purge_matching_in(&dir, past, is_spill_file),
            0,
            "未过期的不得被删（: {:?}）",
            std::fs::read_dir(&dir)
                .map(|rd| rd.map(|e| e.unwrap().file_name()).collect::<Vec<_>>())
                .unwrap_or_default()
        );
        assert!(dir.join("out-2-0002.txt").exists(), "未过期的不得被删");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 两类命名判据互不重叠（否则一处回收会越权删另一类文件）。
    #[test]
    fn 两类文件名判据互不重叠() {
        assert!(is_spill_file("out-1-0001.txt"));
        assert!(!is_spill_file("paste1.txt"));
        assert!(is_paste_file("paste1.txt"));
        assert!(!is_paste_file("out-1-0001.txt"));
        // 边界：`.coder/tmp/` 下其它用途的文件一律不动
        assert!(!is_paste_file("notes.txt"));
        assert!(!is_paste_file("paste.md"));
    }

    /// 三类判据两两不重叠：`tool-*` 是新加的一类（工具结果落盘），
    /// 一条判据放宽就够让一类文件的回收越权删另一类。
    #[test]
    fn 工具结果落盘判据不与另两类重叠() {
        assert!(is_tool_output_file("tool-1-0001-read_file.txt"));
        assert!(!is_tool_output_file("out-1-0001.txt"));
        assert!(!is_tool_output_file("paste1.txt"));
        assert!(!is_spill_file("tool-1-0001-read_file.txt"));
        assert!(!is_paste_file("tool-1-0001-read_file.txt"));
        // 落盘目录里可能出现的其它残留不得被本判据认领
        assert!(!is_tool_output_file("tool-1-0001-read_file.txt.tmp"));
        assert!(!is_tool_output_file("notes.txt"));
    }

    /// 原子写的**临时兄弟**必须被对应判据认领。
    ///
    /// 为何必须有（2026-12 审查 P2）：`text::write_atomic` 的临时名是 `<名>.<pid>.<4位hex>.tmp`；
    /// 写失败（磁盘满 / 权限）或进程在 write 与 rename 之间被杀（每次部署都会发生）就留下
    /// 一份残留。旧三条判据都要求 `ends_with(".txt")`，于是一份**永不认领**的残留会长期
    /// 占盘——粘贴那条单份最多 5 MiB，而且落在用户工作区的 `.coder/tmp` 里。
    ///
    /// 反向对照：把 `strip_atomic_suffix` 改成直接返回 `name` → 本条红。
    #[test]
    fn 原子写临时兄弟必须被认领() {
        assert!(
            is_spill_file("out-123-4.txt.9876.abcd.tmp"),
            "命令输出的临时兄弟必须被认领"
        );
        assert!(
            is_paste_file("paste123456.txt.9876.abcd.tmp"),
            "粘贴的临时兄弟必须被认领（它落在用户工作区）"
        );
        assert!(
            is_tool_output_file("tool-123-4-read_file.txt.9876.abcd.tmp"),
            "工具结果的临时兄弟必须被认领"
        );
        // 不得越权：前缀不对的临时兄弟仍然不认领
        assert!(!is_spill_file("tool-123-4-read_file.txt.9876.abcd.tmp"));
        assert!(!is_paste_file("out-123-4.txt.9876.abcd.tmp"));
    }

    /// 目录不存在时返回 0（正常状态），不得当错误/不得 panic。
    #[test]
    fn 目录不存在返回零() {
        let dir = tmp("absent").join("no-such-sub");
        let future = SystemTime::now() + Duration::from_secs(3600);
        assert_eq!(purge_matching_in(&dir, future, is_spill_file), 0);
    }
}
