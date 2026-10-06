//! 任务级文件快照：写类工具动手**之前**把原文件镜像一份，使「撤销本次任务的改动」成为可能。
//!
//! 为什么放在工具执行层而不是 `write_file` / `edit_file` 内部：
//! ① 只有这里同时拿得到 `run_id` / `session_id`（工具签名里没有，也不该有——那是模型可注入的参数面）；
//! ② 撤销要覆盖的是「这个任务改过的一切」，把镜像逻辑塞进每个工具必然漏掉后加的那一个。
//!
//! 边界（必须如实声明，不得声称成万能回滚）：
//! - 只覆盖 `write_file` / `edit_file`。`run_command` / 后台任务 / 外部 MCP 与插件工具改的文件
//!   **不在**快照范围内（宿主无从知道一条 shell 命令会写哪些文件）。
//! - 超过 [`MAX_SNAPSHOT_BYTES`] 的文件不镜像（登记为 `skipped_large`，让界面能说清「撤销对它无效」）。
//! - 镜像落在数据目录下、按 run 分文件夹，随会话删除、总量预算和孤儿目录巡检
//!   ([`prune_orphan_dirs`]，挂在周期维护上) 一起回收。

use std::path::{Path, PathBuf};

use crate::db::{Db, FileSnapshot};

/// 单个文件镜像的字节上限。
///
/// 为什么必须有：快照目录在服务器自己的磁盘上，而 `write_file` 的 content 上限是几十 MB 量级；
/// 不加限制时「改十个大文件」就能把数据目录撑爆。超上限仍然登记一条 `skipped_large`，
/// 这样撤销结果里能如实列出哪些文件没被恢复，而不是静默什么都不做。
pub const MAX_SNAPSHOT_BYTES: u64 = 32 * 1024 * 1024;

/// 全部快照镜像的总预算（字节）。超出时按登记顺序（最旧优先）淘汰。
///
/// 7x24 服务器上这必须是**有界**的：任务不会因为没人点撤销而停止产生快照。
pub const SNAPSHOT_BUDGET_BYTES: i64 = 512 * 1024 * 1024;

/// 逐字节比较「当前文件 vs 镜像」的单文件上限。
///
/// 为什么要有：`GET /runs/:id/changes` 在**每次打开会话**时都会被调用（撤销入口要靠它恢复），
/// 而快照单文件上限是 32 MB —— 不设比较上限就等于让一次列表请求去读几百 MB 磁盘。
/// 超限时报 `None`（不知道），**不报** `false`（不用比也没变化）。
const DRIFT_COMPARE_LIMIT: u64 = 8 * 1024 * 1024;

/// 撤销这一条**会不会真的改动磁盘**（`GET /changes` 里给前端当警示用）。
///
/// 回答的是按下撤销前唯一有用的那个问题：这个文件自任务开始后就没人动过吗？
/// - `Some(false)` 内容与镜像一致（或 `create` 的文件已经不在了）→ 撤销对它是空操作；
/// - `Some(true)`  已经偏离 → 撤销会把它覆盖回任务开始前的样子，**其后的手工编辑会丢**；
/// - `None`        判不了（超过 [`DRIFT_COMPARE_LIMIT`]、读取出错、或本就没镜像）。
///
/// 判据与 [`undo_one`] 实际做的事一一对应，别在这里另造一套语义。
pub fn will_change(s: &FileSnapshot) -> Option<bool> {
    match s.kind.as_str() {
        // 任务新建的文件：还在 → 撤销会删掉它；已不在 → 目标状态已达成，什么都不会发生。
        KIND_CREATE => Some(Path::new(&s.path).exists()),
        KIND_OVERWRITE => {
            let backup = s.backup.as_deref()?;
            let Ok(a) = std::fs::metadata(backup) else {
                // 镜像本身不见了：撤销会报 Errored，这里如实说「判不了」。
                return None;
            };
            let Ok(b) = std::fs::metadata(&s.path) else {
                // 目标文件当前不存在 → 撤销会把镜像写回去，**是**一次真实改动。
                return Some(true);
            };
            // 超过比较上限就放弃比对：宁可报 null，也不让一次列表请求读几十 MB。
            if a.len() > DRIFT_COMPARE_LIMIT || b.len() > DRIFT_COMPARE_LIMIT {
                return None;
            }
            // 长度都不同，无需读内容即可断定不同（多数情况走这条，零额外 IO）。
            if a.len() != b.len() {
                return Some(true);
            }
            Some(!files_equal(backup, &s.path)?)
        }
        // 当初就没镜像成：撤销对它无能为力，谈不上改动。
        _ => None,
    }
}

/// 两个路径的逐字节比较。任何 IO 失败都返回 `None`（判不了 ≠ 相同）。
fn files_equal(a: &str, b: &str) -> Option<bool> {
    Some(std::fs::read(a).ok()? == std::fs::read(b).ok()?)
}

/// 快照根目录（`<数据目录>/snapshots`）。
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("snapshots")
}

/// 某条任务的快照目录。
pub fn run_dir(data_dir: &Path, run_id: &str) -> PathBuf {
    root(data_dir).join(run_id)
}

/// `kind` 取值（与 `db::snapshots` 的注释同一口径）。
pub const KIND_OVERWRITE: &str = "overwrite";
pub const KIND_CREATE: &str = "create";
pub const KIND_SKIPPED_LARGE: &str = "skipped_large";
pub const KIND_FAILED: &str = "failed";

/// 这条登记**撤销时真的能还原出什么**吗？只有这两种能；`skipped_large` / `failed`
/// 只是「我们知道它动过手，但没镜像成」的占位。
///
/// 判据必须只有一份：它同时决定 `undoable` 标志、撤销按钮显示与否，以及任务列表里
/// 「改过 N 个文件」的可撤销角标。前端 `runChanges.js` 里的 `RECOVERABLE` 是同一份规则的
/// 镜像，改这里时记得同步改那里。
pub fn is_recoverable(kind: &str) -> bool {
    matches!(kind, KIND_OVERWRITE | KIND_CREATE)
}

/// 本次调用将要写入的文件路径（原始参数值，未拼 cwd）。
///
/// 两个写类工具的**路径键名不同**且 `edit_file` 支持别名与 `files[]` 批量形式，
/// 因此这里复用各自的解析器，而不是自己猜键名：快照若镜像到别的文件，撤销就是把
/// 无关文件恢复、把真正被改的文件留着。
fn raw_targets(tool: &str, args: &serde_json::Value) -> Vec<String> {
    match tool {
        crate::tools::edit::TOOL_NAME => crate::tools::edit::target_paths(args),
        "write_file" => args
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| vec![s.to_string()])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// 写类工具执行**前**调用：把即将被覆盖/新建的文件镜像一份并登记。
///
/// 失败一律吞掉并记日志——快照是「额外保障」，不能因为镜像失败就不让任务干活；
/// 但登记必须留下（`failed` / `skipped_large`），否则界面会谎报「本次任务可完整撤销」。
pub fn before_write(
    db: &Db,
    data_dir: &Path,
    run_id: &str,
    session_id: &str,
    cwd: &Path,
    tool: &str,
    args: &serde_json::Value,
) {
    let targets = raw_targets(tool, args);
    if targets.is_empty() {
        return;
    }
    for raw in targets {
        let full = crate::tools::fs::resolve_path(cwd, raw.trim_start_matches('@'));
        let key = full.to_string_lossy().to_string();
        // 先问再复制：同一任务反复改同一个文件时，只保留**任务开始前**那份。
        match db.has_file_snapshot(run_id, &key) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(run = %run_id, "查询既有快照失败（跳过镜像）: {e:#}");
                continue;
            }
        }
        let (kind, backup, bytes) = match mirror(&full, data_dir, run_id) {
            Mirror::Created => (KIND_CREATE, None, None),
            Mirror::TooLarge(size) => (KIND_SKIPPED_LARGE, None, Some(size as i64)),
            Mirror::Copied { path, size } => (
                KIND_OVERWRITE,
                Some(path.to_string_lossy().into_owned()),
                Some(size as i64),
            ),
            Mirror::Failed(reason) => {
                tracing::warn!(file = %key, "文件快照失败（撤销对该文件无效）: {reason}");
                (KIND_FAILED, None, None)
            }
        };
        if let Err(e) =
            db.record_file_snapshot(run_id, session_id, &key, kind, backup.as_deref(), bytes)
        {
            tracing::warn!(run = %run_id, "快照登记失败: {e:#}");
        }
    }
    enforce_budget(db, SNAPSHOT_BUDGET_BYTES);
}

enum Mirror {
    /// 原文件不存在：撤销时删除它。
    Created,
    /// 存在但超过上限，附带实际字节数。
    TooLarge(u64),
    Copied {
        path: PathBuf,
        size: u64,
    },
    Failed(String),
}

fn mirror(src: &Path, data_dir: &Path, run_id: &str) -> Mirror {
    let meta = match std::fs::symlink_metadata(src) {
        Ok(m) if m.is_file() => m,
        // 目录/符号链接等一律按「不镜像」处理：撤销一个目录树的风险比不撤销更大。
        Ok(_) => return Mirror::Failed("不是普通文件".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Mirror::Created,
        Err(e) => return Mirror::Failed(format!("无法读取元数据: {e}")),
    };
    let size = meta.len();
    if size > MAX_SNAPSHOT_BYTES {
        return Mirror::TooLarge(size);
    }
    let dir = run_dir(data_dir, run_id);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return Mirror::Failed(format!("创建快照目录失败: {e}"));
    }
    let dst = dir.join(unique_name(src));
    match std::fs::copy(src, &dst) {
        Ok(_) => Mirror::Copied { path: dst, size },
        Err(e) => {
            let _ = std::fs::remove_file(&dst);
            Mirror::Failed(format!("复制失败: {e}"))
        }
    }
}

/// 镜像文件名：`<毫秒>-<序号>_<原名>`。
///
/// 保留原文件名后缀是为了「拿着镜像文件能一眼看出是哪份」；前缀保证同一任务里
/// 同一个路径不会被并发调用覆盖掉镜像（`edit_file` 的批量形式可能一次改多个文件）。
fn unique_name(src: &Path) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 10_000;
    let stem = src
        .file_name()
        .map(|s| {
            s.to_string_lossy()
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '.' || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
        })
        .unwrap_or_else(|| "file".into());
    format!("{ms}-{n:04}_{stem}")
}

/// 总量预算兜底：超预算就按登记顺序淘汰最旧的镜像（连带删文件）。
///
/// 为什么必须存在：快照的产生条件是「有人让 AI 改文件」，与有没有人点撤销无关；
/// 没有预算就是一个只会增长的目录（违反 7x24 的磁盘有界要求）。
fn enforce_budget(db: &Db, budget: i64) {
    let total = match db.snapshot_total_bytes() {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("快照预算读数失败（本轮不淘汰）: {e:#}");
            return;
        }
    };
    if total <= budget {
        return;
    }
    let mut freed: i64 = 0;
    let victims = match db.oldest_snapshots(500) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("快照淘汰查询失败: {e:#}");
            return;
        }
    };
    for s in victims {
        if total - freed <= budget {
            break;
        }
        remove_mirror(&s);
        if let Err(e) = db.delete_file_snapshot(s.id) {
            tracing::warn!(id = s.id, "快照登记删除失败: {e:#}");
        }
        freed += s.bytes.unwrap_or(0);
    }
    if freed > 0 {
        tracing::info!(freed, "快照超出预算，已淘汰最旧的镜像");
    }
}

/// 删除文件，必要时先清掉 Windows **只读位**再重试一次。
///
/// 为何必须有（实测）：`std::fs::copy` 会把源文件的只读属性带到镜像上，
/// 而 Windows 下删除只读文件返回 `拒绝访问 (os error 5)`——
/// 于是「镜像一份只读源码文件」之后，三条回收路径（预算淘汰 / 会话级联 / 孤儿目录巡检）
/// 全部删不掉它，快照目录只增不减（违反 7x24 标准的「磁盘有界」）。
/// 首次失败就只是权限问题，重试前把属性改回可写即可；其它错误（不存在、被占用）原样返回。
fn remove_file_force(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(e),
        Err(_) => {
            clear_readonly(path);
            std::fs::remove_file(path)
        }
    }
}

/// 递归删除目录树，逐个清掉只读位后再删。
///
/// `std::fs::remove_dir_all` 碰到含只读文件的目录同样报 `os error 5`（实测），
/// 而孤儿快照目录里恰好可能全是从只读源文件复制来的镜像。
fn remove_dir_all_force(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(e),
        Err(_) => {
            clear_readonly_recursive(path);
            std::fs::remove_dir_all(path)
        }
    }
}

/// 递归把目录树里所有条目的只读位清掉（失败只忽略，由后续删除如实报错）。
fn clear_readonly_recursive(path: &Path) {
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            clear_readonly_recursive(&p);
        }
        clear_readonly(&p);
    }
}

/// 清掉单个路径的只读位（不存在、无权限、平台不支持都静默忽略）。
///
/// 为何需要它：Windows 下只读属性会同时掣住**写**（`fs::copy` → `os error 5`）与
/// **删**（`remove_file` / `remove_dir_all` → `os error 5`），而 `fs::copy` 又会把
/// 只读位从源文件带到镜像——于是只要库里有只读文件，回收与撤销两条链都会断。
fn clear_readonly(path: &Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perm = meta.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(path, perm);
        }
    }
}

/// 删除一条快照对应的镜像文件（登记行由调用方删）。
fn remove_mirror(s: &FileSnapshot) {
    if let Some(p) = s.backup.as_ref() {
        if let Err(e) = remove_file_force(Path::new(p)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(file = %p, "镜像文件删除失败: {e}");
            }
        }
    }
    // 镜像所在目录可能因此变空——空目录一并收掉，否则快照目录下会留下一堆空壳。
    if let Some(parent) = s.backup.as_ref().and_then(|p| Path::new(p).parent()) {
        let _ = std::fs::remove_dir(parent);
    }
}

/// 事务提交后清理镜像文件（连带收掉因此变空的 run 目录）。
///
/// 与登记的删除分两步的原因见 `db::snapshots::take_snapshot_backups_in_tx`：
/// 文件系统操作不该把长事务撑在库锁里。
pub fn remove_mirrors(paths: &[String]) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for p in paths {
        let path = Path::new(p);
        match remove_file_force(path) {
            Ok(()) => {
                if let Some(parent) = path.parent() {
                    if !dirs.iter().any(|d| d == parent) {
                        dirs.push(parent.to_path_buf());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(file = %p, "镜像文件删除失败: {e}"),
        }
    }
    // 空目录留着无害但会越积越多（每个 run 一个），顺手清掉；非空时 remove_dir 自然失败。
    for d in dirs {
        let _ = std::fs::remove_dir(d);
    }
}

/// 回收磁盘上没人认领的快照目录（登记行已消失、镜像还留着）。
///
/// 为什么 [`enforce_budget`] 兜不住它：预算按**登记行的字节数**求和，行没了的镜像文件
/// 根本不在这笔账里——于是「复制成功、登记前被杀」或「库被回滚/替换」留下的目录
/// 属于**只增不减**的泄漏，与 7x24 的磁盘有界要求直接冲突。
///
/// 为什么按「任务是否还没结束」来保护：正在执行写类工具的任务，镜像落盘与登记之间
/// 有一个空窗，此刻目录还没有任何登记行。用运行状态判定而不是文件时间，是因为
/// 状态是库里的权威事实，而 mtime 会被复制、同步、时钟回跳改动——误删在跑任务的镜像
/// 表现为撤销时「恢复失败」，比留一个目录严重得多。崩溃遗留的 `running` 行在开机时
/// 会被翻成终态，因此这类目录最晚在下一下轮维护被收掉。
pub fn prune_orphan_dirs(db: &Db, data_dir: &Path) -> anyhow::Result<usize> {
    let root = root(data_dir);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Ok(0); // 目录还不存在 = 从没写过文件，无需回收
    };
    // 两次查询都要 `?` 上抛：读不到就当没有任何保护对象，宁可不删。
    let registered: std::collections::HashSet<String> =
        db.snapshot_run_ids()?.into_iter().collect();
    let unfinished: std::collections::HashSet<String> =
        db.unfinished_run_ids()?.into_iter().collect();
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(run_id) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        if registered.contains(&run_id) || unfinished.contains(&run_id) {
            continue;
        }
        match remove_dir_all_force(&path) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(dir = %path.display(), "孤儿快照目录删除失败: {e}"),
        }
    }
    Ok(removed)
}

/// 撤销一条任务的改动：按登记**逆序**把每个文件恢复成任务开始前的样子。
///
/// 每个路径只有一条记录（`UNIQUE(run_id, path)`），因此「同一个文件被改了三遍」
/// 回到的是第一次动手之前的内容，而不是中间某一轮。
pub fn undo(db: &Db, run_id: &str) -> Vec<UndoOutcome> {
    undo_subset(db, run_id, None)
}

/// `only = Some(paths)` 时只撤销点选的那些文件（其余登记**原样留着**，之后仍可撤）。
///
/// 存在的理由：界面上的 `will_change` 说的是「这个文件任务之后又被改过，撤销会吃掉那些改动」，
/// 如果只有「全撤」和「不动」两个选项，用户想让其余几个回到任务开始前就只能手工拷。
/// 点选子集才是这句话的落地。
pub fn undo_subset(db: &Db, run_id: &str, only: Option<&[String]>) -> Vec<UndoOutcome> {
    let rows = match db.list_file_snapshots(run_id) {
        Ok(r) => r,
        Err(e) => {
            return vec![UndoOutcome::Errored {
                path: String::new(),
                error: format!("读取快照登记失败: {e:#}"),
            }]
        }
    };
    let mut out = Vec::new();
    for s in rows.iter().rev() {
        if let Some(paths) = only {
            if !paths.iter().any(|p| p == &s.path) {
                continue;
            }
        }
        out.push(undo_one(db, s));
    }
    out
}

/// 一条撤销结果（前端据此把「恢复了几份、删了几份、哪些没动」说清楚）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UndoOutcome {
    /// 原文件被恢复
    Restored { path: String, bytes: i64 },
    /// 任务新建的文件被删除
    Deleted { path: String },
    /// 当初就没镜像（过大/失败），撤销对它无效
    Untouched { path: String, reason: String },
    /// 恢复动作本身失败（权限、目标被占用等）
    Errored { path: String, error: String },
}

fn undo_one(db: &Db, s: &FileSnapshot) -> UndoOutcome {
    let path = s.path.clone();
    match s.kind.as_str() {
        KIND_CREATE => match remove_file_force(Path::new(&path)) {
            Ok(()) => {
                let _ = db.delete_file_snapshot(s.id);
                UndoOutcome::Deleted { path }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // 已经不在了（人工删了）——目标状态已达成，按已处理收掉登记。
                let _ = db.delete_file_snapshot(s.id);
                UndoOutcome::Deleted { path }
            }
            Err(e) => UndoOutcome::Errored {
                path,
                error: format!("删除失败: {e}"),
            },
        },
        KIND_OVERWRITE => {
            let Some(backup) = s.backup.as_ref() else {
                return UndoOutcome::Untouched {
                    path,
                    reason: "登记里没有镜像路径".into(),
                };
            };
            // 目标文件可能是**只读**的（源文件本来就只读，或任务把它改成了只读）：
            // `fs::copy` 写只读目标会 `os error 5`（实测）。不先清只读位的话，
            // 一个只读文件会同时掣住「写」与「撤销」两侧，而用户点撤销时期望的是恢复到任务前。
            // 镜像侧也预先清一次：有些镜像本身继承了只读位。
            clear_readonly(Path::new(backup));
            clear_readonly(Path::new(&path));
            match std::fs::copy(backup, &path) {
                Ok(n) => {
                    let _ = remove_file_force(Path::new(backup));
                    let _ = db.delete_file_snapshot(s.id);
                    if let Some(parent) = Path::new(backup).parent() {
                        let _ = std::fs::remove_dir(parent);
                    }
                    UndoOutcome::Restored {
                        path,
                        bytes: n as i64,
                    }
                }
                Err(e) => UndoOutcome::Errored {
                    path,
                    error: format!("恢复失败: {e}"),
                },
            }
        }
        other => UndoOutcome::Untouched {
            path,
            reason: match other {
                KIND_SKIPPED_LARGE => "文件超过快照上限，当初未镜像".into(),
                _ => format!("当初未镜像（{other}）"),
            },
        },
    }
}

#[cfg(test)]
mod tests;
