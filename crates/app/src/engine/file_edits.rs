//! 交付里「改动」块的**唯一来源**：写类工具（`write_file` / `edit_file`）执行前后的文件对比。
//!
//! # 为什么由宿主算
//!
//! 旧形状里这一块由模型自己填（`finish_task` 的 `files` 块），数字是**估算**：模型看不到
//! 真实的行数变化，只能凭印象写，与实际情况经常差一个量级。改动量是可测量的事实——
//! 调用参数、执行前后的文件内容全在宿主手里，让模型估算等于把一份可测的读数降级成猜测。
//!
//! 现在的形状：**工具执行处记账**（[`record`]）→ 落 `run_file_edits`（`crate::platform::db`）→
//! **交付时装配**（[`attach_files_block`]）。模型给的 `files` 块一律被宿主的权威读数
//! 替换（[`crate::engine::finish::apply_system_files_block`]）：不静默忽略、也不并排展示两份数字。
//!
//! # 口径（必须写清，否则读数是「对不上」而不是「错」）
//!
//! - 一次 `write_file` / `edit_file` 调用**结束之后**重读该文件，与调用前的内容做行级
//!   对比：`add` = 新内容里多出来的行，`del` = 旧内容里被删掉的行（git `--numstat` 的口径）。
//! - 同一文件在一次任务里被改多次 → **累加**。所以「净变化」不等于「累计改动」：
//!   先加 5 行再删 5 行，读数是 `+5 −5` 而不是 `0`。这是有意的——用户要的是「这次任务动了
//!   哪些文件、动了多少」，而不是最终 diff。
//! - **只有这两个工具算数**：`run_command` 里跑脚本写出的文件不在账上（宿主看不到其它进程
//!   的每一次写）。宁可少算，也不猜。
//! - 文件内容没变（`dryRun`、编辑未命中、写入被拒）→ 零行差异 → **不产生记录**。
//!   失败调用因此不会伪造出改动。
//! - 读不出内容（二进制、超过 [`MAX_DIFF_BYTES`]）→ 不记账并记一条 debug 日志：
//!   少算一条，比报一个假数字好。
//! - **临时产物不计入**（[`is_scratch_path`]）：`.tmp/` 下的探针脚本、粘贴缓冲、日志这类
//!   东西是过程的副产品，不是交付内容。它们进「改动」块会让用户在一份「改了 13 个文件」的
//!   报告里看到三个自己从没见过的脚本，还得自己去核对那几个是不是真实交付物。
//!   判据与 `.gitignore` 同源——**版本库不收的东西，交付里也不该出现**。
//!
//! # 跨重启
//!
//! 交付只认**本 run** 的记账行，见 [`crate::platform::db::Db::file_edits_for_delivery`]。
//! 记账落库（而不是内存账本）是为了宿主重启后仍然成立：本仓每次部署都会重启进程，
//! 而任务会续跑。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::platform::db::Db;
use crate::tools::fs::resolve_path;

/// 计入改动的工具（**唯一判据**）。新增写类内置工具时必须同步这一处，
/// 否则新工具的改动永远不出现在交付里，而没有任何报错。
pub const TRACKED_TOOLS: [&str; 2] = ["write_file", "edit_file"];

/// 单个文件参与对比的字节上限。
///
/// `write_file` 本身有 2 MiB 上限（写入侧），但**旧内容**可能更大（模型重写一个大文件）。
/// 超过这个上限就不做对比：行级 LCS 的代价随两边行数增长，一个几十 MiB 的文件会把
/// 工具轮卡住几秒。宁可少算一条。
const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;

/// 行级 LCS 的**格子数**上界（`a.len() × b.len()`）。
///
/// 4M 格 ≈ 2000×2000 行，本仓生产代码单文件上限是 1200 行，因此绝大多数真实文件都能
/// 得到精确读数；超过就退化为「中段整段替换」（多算一些，但既不卡住也不报错）。
const MAX_DIFF_CELLS: usize = 4_000_000;

/// 交付块的小节标题（宿主生成，不接受模型指定）。
const BLOCK_TITLE: &str = "改动";

/// 临时产物的目录名（**根下第一段**匹配即算）。与 `.gitignore` 的忽略项保持一致。
///
/// 为什么按「根下第一段」而不是「路径里包含」判：`src/tmp/` 这种合法源码目录不该被排除，
/// 而 `.tmp/`、`tmp/` 这类约定俗成的目录**只可能在根上**（工作区级临时目录）。
/// 也不按「以 `.` 开头」泛化：`.coder/` 与 `.github/` 是**要进版本库的**，一刀切会把
/// 真实的规则与 CI 改动从交付里抹掉。
const SCRATCH_DIRS: [&str; 3] = [".tmp", "tmp", ".tmp-iso"];

/// 该文件是否属于临时产物（不进改了动统计）。`display` 是 [`display_path`] 的输出。
fn is_scratch_path(display: &str) -> bool {
    let first = display.split('/').next().unwrap_or("");
    SCRATCH_DIRS.contains(&first)
}

/// `full` 是否落在系统临时目录里**且在工作区之外**。
///
/// 判据与 [`is_scratch_path`] 同源（版本库不收的东西，交付里也不该出现），只是临时目录
/// 往往在**工作区之外**（`%TEMP%`）：`is_scratch_path` 只看相对展示路径的第一段，
/// 绝对路径的第一段是盘符，于是 `%TEMP%\duck_sum2.py` 这类临时脚本照常进了「改动」块，
/// 把真实改动淹掉（2026-12 复盘 P2-2）。
///
/// 工作区**之内**不排除：测试与被隔离的工作区可能本来就建在临时目录下，那时工作区里的
/// 文件是真改动。
fn is_outside_temp(cwd: &Path, full: &Path) -> bool {
    if full.starts_with(cwd) {
        return false;
    }
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    let t = norm(&std::env::temp_dir());
    let f = norm(full);
    !t.is_empty() && (f == t || f.starts_with(&format!("{t}/")))
}

/// 该工具是否计入改动统计。
pub fn is_tracked(tool: &str) -> bool {
    TRACKED_TOOLS.contains(&tool)
}

/// 一次写类工具调用**之前**的文件快照。
///
/// 只在 `is_tracked(tool)` 时构造一次，工具执行后再由 [`record`] 补齐「之后」。
pub struct Snapshot(Vec<Target>);

struct Target {
    /// 报告里展示的路径（相对会话 cwd、正斜杠）。
    display: String,
    /// 绝对路径（读文件用）。
    full: PathBuf,
    /// 调用前的内容（`None` = 文件不存在 / 读不出）。
    before: Option<String>,
}

/// 拍快照：解析出本次调用会碰的文件及其当前内容。
///
/// 路径来源有两个，都要收：旧式 `path` 与批量 `files[].path`（`edit_file` 一次可改多个
/// 文件）。同一个文件被两种写法重复提到时按绝对路径去重。
pub fn snapshot(cwd: &Path, args: &Value) -> Snapshot {
    let mut targets: Vec<Target> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    if let Some(p) = args.get("path").and_then(Value::as_str) {
        paths.push(p.to_string());
    }
    if let Some(list) = args.get("files").and_then(Value::as_array) {
        for f in list {
            if let Some(p) = f.get("path").and_then(Value::as_str) {
                paths.push(p.to_string());
            }
        }
    }
    for raw in paths {
        // `@` 前缀是调用方的记号（`edit_file` 自己会剥掉），快照必须按同一口径解析，
        // 否则会去读一个叫 `@src/a.rs` 的文件，读不到 → 该文件永远不计入。
        let raw = raw.trim_start_matches('@');
        if raw.trim().is_empty() {
            continue;
        }
        let full = resolve_path(cwd, raw);
        if targets.iter().any(|t| t.full == full) {
            continue;
        }
        // 临时产物在**拍快照时**就排除，而不是在装配时过滤：这样 `.tmp/` 里的写根本不
        // 产生记账行，`record` / 入库 / 交付三处都不需要知道这条规则（判据只住一处）。
        let display = display_path(cwd, &full);
        if is_scratch_path(&display) || is_outside_temp(cwd, &full) {
            continue;
        }
        let before = read_text(&full);
        targets.push(Target {
            display,
            full,
            before,
        });
    }
    Snapshot(targets)
}

/// 工具执行**之后**补记：重读文件、算行级差异、落库。
///
/// 失败只记日志、不打断工具轮：交付里少几条改动是可接受的降级，而让一次记账失败废掉
/// 整轮任务不可接受。日志必须在这里——否则症状是「改动块比实际少」，没有任何其它痕迹。
pub fn record(db: &Db, session_id: &str, run_id: &str, snap: &Snapshot) {
    let mut rows: Vec<(String, i64, i64)> = Vec::new();
    for t in &snap.0 {
        // 读不出「之后」就不记账（文件被删、变成二进制、超过上限）：
        // 什么都不写比写一个凭空的数字诚实。
        let Some(after) = read_text(&t.full) else {
            continue;
        };
        let (add, del) = line_diff(t.before.as_deref().unwrap_or(""), &after);
        if add == 0 && del == 0 {
            continue; // 内容没变（dryRun / 未命中 / 被拒）：不产生记录
        }
        rows.push((t.display.clone(), add, del));
    }
    if rows.is_empty() {
        return;
    }
    if let Err(e) = db.record_file_edits(run_id, session_id, &rows) {
        tracing::warn!(
            run = %run_id,
            "记录文件改动读数失败（本次交付的改动块会缺这些条目）: {e:#}"
        );
    }
}

/// 把宿主的权威改动读数装进 `finish_task` 的结果（唯一装配入口）。
///
/// 调用点只有一个：`agent::execute_tool_round` 的收尾分支。放在那里而不是 `finish::execute`
/// 里，是因为 `finish` 模块是纯函数（不碰库），而这份读数必须来自数据库。
pub fn attach_files_block(db: &Db, session_id: &str, run_id: &str, result: &mut Value) {
    // 失败的收尾（参数不合法）没有 blocks，什么都不做。
    if result.get("ok") != Some(&Value::Bool(true)) {
        return;
    }
    let items: Vec<Value> = match db.file_edits_for_delivery(session_id, run_id) {
        Ok(edits) => edits
            .into_iter()
            .map(|e: crate::platform::db::FileEdit| {
                serde_json::json!({ "path": e.path, "add": e.add, "del": e.del })
            })
            .collect(),
        Err(e) => {
            // 读不出权威读数时**仍然删掉模型写的那一块**：那串数字是估算，把它当事实
            // 展示正是本次要消灭的形态。空 items = 只删不补（见
            // `finish::apply_system_files_block` 的「空 = 只删」约定）。
            tracing::warn!(
                run = %run_id,
                "读取本次任务的改动读数失败（本次交付不展示改动块）: {e:#}"
            );
            Vec::new()
        }
    };
    crate::engine::finish::apply_system_files_block(result, BLOCK_TITLE, items);
}

/// 行级增删计数（git `--numstat` 口径）：先剥公共前后缀，中段再做 LCS。
///
/// 为什么不直接「中段整段算替换」：`write_file` 常见形态是**整篇重写但只改了几行**，
/// 整段算法会把一次小改报成「+800 −800」，比模型的估算还离谱。也不直接上全量 LCS：
/// 代价是两边行数之积，大文件会卡住工具轮——所以中段仍受 [`MAX_DIFF_CELLS`] 约束。
pub fn line_diff(before: &str, after: &str) -> (i64, i64) {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let mut head = 0usize;
    while head < a.len() && head < b.len() && a[head] == b[head] {
        head += 1;
    }
    let mut tail = 0usize;
    while tail < a.len() - head
        && tail < b.len() - head
        && a[a.len() - 1 - tail] == b[b.len() - 1 - tail]
    {
        tail += 1;
    }
    let am = &a[head..a.len() - tail];
    let bm = &b[head..b.len() - tail];
    match (am.is_empty(), bm.is_empty()) {
        (true, true) => (0, 0),
        (true, false) => (bm.len() as i64, 0),
        (false, true) => (0, am.len() as i64),
        // 中段两边都有内容：能精确算就精确算，算不动就按整段替换（多算，但不卡住）。
        (false, false) => match lcs_len(am, bm) {
            Some(lcs) => ((bm.len() - lcs) as i64, (am.len() - lcs) as i64),
            None => (bm.len() as i64, am.len() as i64),
        },
    }
}

/// 最长公共子序列长度；**格子数超过 [`MAX_DIFF_CELLS`] 时返回 `None`**（调用方据此降级）。
///
/// 滚动两行实现：内存是 `O(min 那一维)`，与文件大小无线性关系之外的惊喜。
fn lcs_len(a: &[&str], b: &[&str]) -> Option<usize> {
    if a.len().saturating_mul(b.len()) > MAX_DIFF_CELLS {
        return None;
    }
    // 内层取较短的一边，让两个缓冲区都小。
    let (rows, cols) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut prev = vec![0usize; cols.len() + 1];
    let mut cur = vec![0usize; cols.len() + 1];
    for x in rows {
        for (j, y) in cols.iter().enumerate() {
            cur[j + 1] = if x == y {
                prev[j] + 1
            } else {
                prev[j + 1].max(cur[j])
            };
        }
        std::mem::swap(&mut prev, &mut cur);
        // `cur` 现在装的是上一行；下一轮会写满 `1..=len`，而下标 0 两个缓冲区都恒为 0
        // （从未被赋值），所以不需要清空。
    }
    Some(prev[cols.len()])
}

/// 读文本：非文件、二进制、超上限、IO 失败一律 `None`（**不猜**）。
fn read_text(full: &Path) -> Option<String> {
    let meta = std::fs::metadata(full).ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() as usize > MAX_DIFF_BYTES {
        tracing::debug!(
            path = %full.display(),
            size = meta.len(),
            limit = MAX_DIFF_BYTES,
            "文件超过改动统计上限，本次不计入改动"
        );
        return None;
    }
    let raw = std::fs::read(full).ok()?;
    let decoded = crate::platform::encoding::decode_file_bytes(&raw);
    // 二进制（含 NUL）不参与行级对比：解码出的「文本」是乱码，行数没有意义。
    if decoded.text.contains('\0') {
        return None;
    }
    Some(decoded.text)
}

/// 报告里展示的路径：**相对会话 cwd**、正斜杠分隔；不在 cwd 下则给绝对路径。
///
/// 为什么把展示口径固定在这里：同一次任务里同一个文件可能被写成 `src/a.rs`、`./src/a.rs`、
/// 绝对路径三种形态，而报告里必须是同一行（否则同一个文件出现三行、数字被拆散）。
fn display_path(cwd: &Path, full: &Path) -> String {
    let rel = full.strip_prefix(cwd).unwrap_or(full);
    let s = rel.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_start_matches("./").trim_end_matches('/');
    if trimmed.is_empty() {
        s
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests;
