//! 文件与目录浏览、剪贴板落盘、书签、工作区选择与新建。
//!
//! 从 `routes/mod.rs` 抽出：这组端点都围绕**本机文件系统**（列目录/列文件/落盘/
//! 书签/盘符/新建目录），与对话与任务主链路无关。

use axum::extract::{Query as AxumQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::state::SharedState;

use super::respond::{bad_request, resolve_query_cwd, server_err, session_not_found};
#[derive(Deserialize)]
pub(super) struct FilesQuery {
    session_id: String,
    #[serde(default)]
    q: String,
}

const FILE_LIST_LIMIT: usize = 200;
const FILE_WALK_DEPTH: usize = 8;
/// 遍历时跳过的目录（依赖/构建产物/版本库等）
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
];

/// 粘贴落盘的文件名。**纯函数**：判据是「同一个 `ts` 下也必须唯一」，
/// 而这条只有在能直接喂 `ts = 0` 时才测得到（系统时钟正常时纳秒时间戳本就不同，
/// 端到端用例抓不住这个缺陷——实测反向对照不红）。
///
/// 为什么序号不可省：`duration_since(UNIX_EPOCH)` 在系统时钟早于 1970（虚拟机快照回滚、
/// 手工改时间）时失败，调用侧 `unwrap_or(0)` 于是让**每一次**粘贴都拿到 `ts = 0`——
/// 没有序号就是同一个文件名，后一次静默覆盖前一次，而用户拿到的路径看起来完全正常。
pub(in crate::routes) fn paste_file_name(ts: u128, seq: u64) -> String {
    format!("paste{ts}-{seq:04}.txt")
}

/// @ 引用文件候选：递归列出会话工作目录下的文件（相对路径，/ 分隔，忽略大小写子串匹配 q）。
pub(super) async fn list_files(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<FilesQuery>,
) -> Response {
    let session = match state.db.get_session(&q.session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    let needle = q.q.to_lowercase();
    // 递归遍历磁盘放到**阻塞线程池**：`collect_files` 是同步 `read_dir` 递归，在机械盘 /
    // 网络共享 / 大仓库下可达数秒。直接跑在 Tokio worker 线程上会霸占调度线程，
    // 同期的心跳、SSE 推送、其它 API 全部排队（表现为「打开 @ 候选时整站卡一下」）。
    // 传 `cwd` 的 owned 副本进去，避免借用一个跨 await 的引用。
    let cwd = session.cwd.clone();
    let scanned = tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        collect_files(std::path::Path::new(&cwd), "", &needle, 0, &mut files);
        files
    })
    .await;
    let mut files = match scanned {
        Ok(f) => f,
        Err(e) => {
            // 阻塞任务 panic/被取消：如实报错，不要静默返回空列表
            //（空列表在前端表现为「这个工作区没有文件」，与真实故障不可区分）。
            return server_err(anyhow::anyhow!("扫描工作区文件失败: {e}"));
        }
    };
    files.sort();
    files.truncate(FILE_LIST_LIMIT);
    Json(files).into_response()
}

/// 行范围读取时是否越过工作区（拒绝软链/`..` 逃逸）。
fn resolve_in_cwd(cwd: &str, rel: &str) -> Result<std::path::PathBuf, String> {
    let root = std::fs::canonicalize(cwd).map_err(|e| format!("工作区不可访问: {e}"))?;
    let abs =
        std::fs::canonicalize(root.join(rel)).map_err(|_| format!("文件不存在或不可读: {rel}"))?;
    if !abs.starts_with(&root) {
        return Err("只能预览工作区内的文件".into());
    }
    Ok(abs)
}

/// 预览窗口：目标行前后各取多少行（结论卡里点开的那一眼，不是全文阅读器）。
const PREVIEW_BEFORE_LINES: usize = 40;
const PREVIEW_AFTER_LINES: usize = 120;

/// 目标行 → `[start, end]`（1 起、双端包含）。目标行永远在窗口内。
///
/// 抽成纯函数是为了能单测「第 1 行不会算出 0 / 负数」这类边界：
/// `start` 必须 ≥1（`read_text_file_lines` 的契约是 1 起，传 0 会少一行）。
fn preview_window(line: usize) -> (usize, usize) {
    let line = line.max(1);
    let start = line.saturating_sub(PREVIEW_BEFORE_LINES).max(1);
    (start, line.saturating_add(PREVIEW_AFTER_LINES))
}
/// 单次预览的字节上限（与 `read_file` 工具同一数量级，够看一个文件的大半）。
const PREVIEW_MAX_BYTES: usize = 256 * 1024;

#[derive(Deserialize)]
pub(super) struct PreviewQuery {
    session_id: String,
    path: String,
    #[serde(default)]
    line: Option<usize>,
}

/// 文件预览（`GET /api/file?session_id=&path=&line=`）。
///
/// 结论卡里的 `files` 条目是 `path:line`，点开就得能看见那几行——这是本端点存在的
/// **唯一**理由。三条约束缺一不可：
/// - 只读**会话工作区内**的文件（`resolve_in_cwd` 挡 `..` 与软链逃逸）；
/// - 只返回窗口（目标行前后各若干行），大文件也有界（`read_text_file_lines` 流式扫）；
/// - 二进制/不存在/越界都如实报错，不返回空内容冒充「文件是空的」。
pub(super) async fn preview_file(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<PreviewQuery>,
) -> Response {
    let session = match state.db.get_session(&q.session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    let rel = q.path.trim().to_string();
    if rel.is_empty() {
        return bad_request("path 不能为空");
    }
    let path = match resolve_in_cwd(&session.cwd, &rel) {
        Ok(p) => p,
        Err(e) => return bad_request(e),
    };
    // `line` 是 1 起的绝对行号；没给就看文件头。
    let want = q.line.unwrap_or(1).max(1);
    let (start, end) = preview_window(want);
    let read = tokio::task::spawn_blocking(move || {
        crate::encoding::read_text_file_lines(&path, start, Some(end), PREVIEW_MAX_BYTES)
    })
    .await;
    let read = match read {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return bad_request(format!("读不了 {rel}: {e}")),
        Err(e) => return server_err(anyhow::Error::from(e)),
    };
    if read.binary {
        return bad_request("这是二进制文件，无法按文本预览");
    }
    let lines: Vec<serde_json::Value> = read
        .lines
        .iter()
        .map(|(n, t)| serde_json::json!({ "n": n, "t": t }))
        .collect();
    let first = read.lines.first().map(|(n, _)| *n).unwrap_or(0);
    let last = read.lines.last().map(|(n, _)| *n).unwrap_or(0);
    Json(serde_json::json!({
        "ok": true,
        "path": rel,
        "line": want,
        "first": first,
        "last": last,
        "total_lines": read.total_lines,
        "lines": lines,
        "truncated": read.capped || read.scan_limited,
        "encoding": read.encoding,
    }))
    .into_response()
}

/// 列表端点（`/api/rules` / `/api/skills` / `/api/commands` 等）的查询参数。
///
/// **两个字段都必须可缺省**：真正的取舍在 [`crate::routes::resolve_query_cwd`]
/// （`cwd` 优先 → 否则用 `session_id` 反查 → 两者都空即 400）。此前这里是必填的
/// `String`，序列化层直接挡掉任何只带其中一个的请求 —— 于是：
/// - 前端 `getRules(cwd)`（只带 cwd）**恒返回 400**，工具弹窗的「项目规则」一栏因此常年显示空，
///   且 `.catch()` 把错误吞掉了；
/// - `resolve_query_cwd` 的双源分支与「会话不存在 404」全是死码。
///
/// 所以缺省值不是宽容，而是让那条已写好的逻辑真正可达。
#[derive(Deserialize)]
pub(crate) struct RulesQuery {
    /// 直接指定工作目录（优先）；缺省 = 空串，交由 `session_id` 反查
    #[serde(default)]
    pub(crate) cwd: String,
    /// 或通过会话反查工作目录；缺省 = 空串
    #[serde(default)]
    pub(crate) session_id: String,
}

/// 规则列表（AGENTS.md + 宿主层 + 全局层 + 工作区层）：名称、介绍、生效档位、globs、层、
/// 来源、字节数与正文预览。
///
/// 宿主层的 `coder-*` 也在响应里、`layer` 报「宿主」：它们是本次重构后的**普通规则**，
/// 不是另一套载体。用户想在设置页看见「哪些是随版本来的、哪些是自己写的」，这个字段就是判据。
pub(super) async fn list_rules(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    let cwd = match resolve_query_cwd(&state, &q) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    let rules = crate::rules::collect(&cwd);
    let items: Vec<serde_json::Value> = rules
        .iter()
        .map(|r| {
            let preview: String = r.body.chars().take(crate::rules::PREVIEW_CHARS).collect();
            serde_json::json!({
                "name": r.name,
                "description": r.description,
                "apply": r.apply().label(),
                "alwaysApply": r.always_apply,
                "globs": r.globs,
                "layer": r.layer.label(),
                "source": r.source,
                "bytes": r.body.len(),
                "preview": preview,
            })
        })
        .collect();
    Json(serde_json::json!({ "cwd": cwd, "rules": items })).into_response()
}

/// 网页内置文件夹选择器：列出 `path` 下的子目录与父目录（跳过错目录与隐藏目录）。
/// 前端目录树浏览：每次只返回一层，点击子目录进入、点击父目录返回。
/// 返回体额外附带 `base`（默认基础路径=文档目录）与 `drives`（逻辑盘符），
/// 供前端做快捷跳转。
#[derive(Deserialize)]
pub(super) struct DirsQuery {
    /// 要浏览的路径；空/缺省 → 默认基础路径（文档目录），不可用时回落系统盘根
    #[serde(default)]
    path: String,
}

pub(super) async fn list_dirs(AxumQuery(q): AxumQuery<DirsQuery>) -> Response {
    use std::path::PathBuf;
    // 路径规范化：空 → 默认基础路径（文档目录）；盘根 X:\ 保留尾斜杠（见 normalize_dir_input）
    let raw = crate::folders::normalize_dir_input(&q.path);
    let path: PathBuf = if raw.is_empty() {
        crate::folders::default_base_dir()
    } else {
        PathBuf::from(&raw)
    };
    let base = crate::folders::default_base_dir();
    let drives = crate::folders::drives();
    // 目录枚举同样放进阻塞线程池：网络共享 / 休眠磁盘上 `read_dir` + 逐项 `metadata`
    // 可能各花几十毫秒到数秒，跑在 worker 线程上会卡住整个异步调度器。
    let scan_path = path.clone();
    let listing = tokio::task::spawn_blocking(move || {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        let is_dir = scan_path.is_dir();
        if let Ok(rd) = std::fs::read_dir(&scan_path) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // 跳过隐藏目录（. 开头）与常见超大目录，选择器聚焦工作区
                if name.starts_with('.')
                    || matches!(
                        name.as_str(),
                        "node_modules" | "target" | "dist" | "build" | ".git" | ".pi" | ".coder"
                    )
                {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_dir() {
                    dirs.push(name);
                } else {
                    files.push(name);
                }
            }
        }
        (is_dir, dirs, files)
    })
    .await;
    let (path_is_dir, mut dirs, mut files) = match listing {
        Ok(v) => v,
        // panic/取消如实报错：静默返回空列表会让用户以为目录是空的
        Err(e) => return server_err(anyhow::anyhow!("读取目录失败: {e}")),
    };
    if !path_is_dir {
        return bad_request(format!("目录不存在: {}", path.display()));
    }
    dirs.sort();
    files.sort();
    // 父目录：盘根/根目录 → null。
    // 相对路径输入（如 `path=target`）没有可表达的父路径——返回 null 而非空串，
    // 避免前端拿到 "" 后导航到无意义地址；同时 is_root 保持 true 以免前端尝试上溯。
    let parent: Option<String> = if path.parent().is_none() || is_drive_root(&path) {
        None
    } else {
        path.parent()
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|p| !p.is_empty())
    };
    let is_root = parent.is_none();
    Json(serde_json::json!({
        "path": path.to_string_lossy(),
        "is_root": is_root,
        "parent": parent,
        "dirs": dirs,
        "files": files,
        "base": base.to_string_lossy(),
        "drives": drives.into_iter().map(|(label, root)| serde_json::json!({"label": label, "path": root})).collect::<Vec<_>>(),
    }))
    .into_response()
}

/// 是否为盘根（如 `D:\`）——`list_dirs` 据此把 `parent` 置 `null`（前端禁用「↑ 上级」）。
///
/// 判据：父路径的 `os_str` 为**空**。Windows 上 `Path::new("D:\\").parent()` 得
/// `Some("")`——这正是盘根（回到自身，必须拦下）；`None`（Unix `/`）同理视为根。
///
/// **相对路径**（如 `foo`）的父同样是空串，但它在盘符枚举语境下**不是**根——只是当前
/// 目录下的一个名字。故此处额外要求路径本身是绝对路径/带根，否则一律返回 false，
/// 避免 `/api/dirs?path=target` 这类相对输入把「↑ 上级」错误禁用（回归见
/// `相对路径不视为盘根` 测试）。
pub(super) fn is_drive_root(p: &std::path::Path) -> bool {
    if !(p.is_absolute() || p.has_root()) {
        return false;
    }
    p.parent()
        .map(|par| par.as_os_str().is_empty())
        .unwrap_or(true)
}

#[derive(Deserialize)]
pub(super) struct PasteReq {
    pub(super) session_id: String,
    pub(super) content: String,
}

/// 大剪贴板文本落盘的**大小上限**：超过则拒绝。
///
/// 原本无上限：任何客户端（局域网开启时同网段任何设备）都能用一次请求把超大 body
/// 写进工作区 `.coder/tmp/`，且文件不会被自动清理（只有命令输出的 `%TEMP%` 有回收），
/// 反复请求即可撑爆磁盘。前端超阈值才走本接口，5MB 已远超实际粘贴需求。
pub(super) const MAX_PASTE_BYTES: usize = 5 * 1024 * 1024;

/// 清理某工作区 `.coder/tmp/` 下**过期的粘贴落盘文件**（`paste*.txt`，mtime 早于 `cutoff`）。
///
/// `save_paste` 会为每次大文本粘贴落一个文件，且**落盘后无删除路径**：只有命令输出的
/// `%TEMP%` 有回收。对 7x24 不重启的进程而言，反复粘贴会让工作区磁盘单调增长。
/// 本函数由启动维护与周期性维护调用，按时间窗口回收。
///
/// 只删 `paste*.txt`：`.coder/tmp/` 下可能有其它用途的文件（如用户/工具放入的），
/// 不应越权清理。目录不存在或单个文件删除失败都只跳过。
pub(crate) fn cleanup_paste_dir(cwd: &str, older_than: std::time::Duration) -> usize {
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(older_than) else {
        return 0;
    };
    crate::tempfiles::purge_matching_in(
        &std::path::Path::new(cwd).join(".coder").join("tmp"),
        cutoff,
        crate::tempfiles::is_paste_file,
    )
}

/// 大剪贴板文本落盘：把超长粘贴内容写入 `<cwd>/.coder/tmp/paste<时间戳>.txt`，
/// 返回相对工作目录的路径与字节数。前端据此在输入框上方显示「文本附件」而非塞满输入框。
/// 文件名含纳秒时间戳，避免同一次会话内多次粘贴互相覆盖。
pub(super) async fn save_paste(
    State(state): State<SharedState>,
    Json(req): Json<PasteReq>,
) -> Response {
    let session = match state.db.get_session(&req.session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    if req.content.is_empty() {
        return bad_request("content 不能为空");
    }
    if req.content.len() > MAX_PASTE_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({
                "error": format!("粘贴内容过大（{} 字节，上限 {} 字节）", req.content.len(), MAX_PASTE_BYTES)
            })),
        )
            .into_response();
    }
    let tmp_dir = std::path::Path::new(&session.cwd)
        .join(".coder")
        .join("tmp");
    // 纳秒时间戳：同秒多次粘贴也不冲突。
    //
    // **加进程内序号**（2026-11-17）：`duration_since(UNIX_EPOCH)` 在系统时钟早于
    // 1970（虚拟机快照回滚、手工改时间）时失败，`unwrap_or(0)` 会让**每一次**粘贴
    // 都写成 `paste0.txt` —— 后一次静默覆盖前一次，而用户拿到的路径看起来完全正常。
    // 序号同时解决「同一纳秒内两次并发粘贴」这个理论窗口（原子写不冲突，但文件名会撞）。
    static PASTE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = PASTE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file_name = paste_file_name(ts, seq);
    let full = tmp_dir.join(&file_name);
    // 建目录 + 落盘放进阻塞线程池：这条路径一次最多写 5 MB，而机械盘 / 网络共享
    // （`cwd` 完全可以是 UNC 路径）上的同步写会让整个 Tokio worker 卡住。
    // 内容用 `Vec<u8>` 移进去，避免跨 await 借用 `req`。
    let bytes = req.content.into_bytes();
    // 先记下长度：`bytes` 随后被移进阻塞任务（避免复制最多 5 MB 的正文）。
    let content_bytes = bytes.len();
    let write_dir = tmp_dir.clone();
    let write_to = full.clone();
    let written = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&write_dir)?;
        // **必须原子写**：`std::fs::write` 在进程被杀 / 磁盘满时留下**半截文件**，
        // 而那份内容正是用户指望按路径读回来的粘贴原文（最多 5 MiB）。
        // 这是「原子写漏一处等于没有」的最后一个漏网者——其余落盘点都走
        // `crate::text::write_atomic*`（见 `.coder/memory/清理与级联的三处静默陷阱.md` §3）。
        crate::text::write_atomic_bytes(&write_to, &bytes)
            .map_err(|e| std::io::Error::other(e.to_string()))
    })
    .await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return server_err(anyhow::anyhow!("写入临时文件失败: {e}")),
        // panic/取消：不能报成功（前端会拿着一份不存在的路径去 @ 引用）
        Err(e) => return server_err(anyhow::anyhow!("写入临时文件失败（阻塞任务异常）: {e}")),
    }
    // 返回相对工作目录的路径（agent @引用 与前端展示都用相对路径）
    let rel = format!(".coder/tmp/{file_name}");
    Json(serde_json::json!({
        "path": rel,
        "abs_path": full.to_string_lossy(),
        "bytes": content_bytes,
    }))
    .into_response()
}

fn collect_files(
    dir: &std::path::Path,
    prefix: &str,
    needle: &str,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth > FILE_WALK_DEPTH || out.len() >= FILE_LIST_LIMIT {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            if !SKIP_DIRS.contains(&name.to_lowercase().as_str()) && !name.starts_with('.') {
                subdirs.push((path, format!("{prefix}{name}/")));
            }
        } else if meta.is_file() {
            let rel = format!("{prefix}{name}");
            if needle.is_empty() || rel.to_lowercase().contains(needle) {
                out.push(rel);
                if out.len() >= FILE_LIST_LIMIT {
                    return;
                }
            }
        }
    }
    for (sub, sub_prefix) in subdirs {
        collect_files(&sub, &sub_prefix, needle, depth + 1, out);
        if out.len() >= FILE_LIST_LIMIT {
            return;
        }
    }
}

/// 弹出原生文件夹选择对话框，返回 {cwd}；用户取消时 cwd 为 null。
pub(super) async fn pick_workspace() -> Response {
    // rfd 同步对话框阻塞线程，放 blocking 池避免卡死异步运行时
    let picked = tokio::task::spawn_blocking(|| {
        // 后台进程的对话框会被 Windows 压在浏览器后面，启动监视线程把它拉到前台
        #[cfg(windows)]
        crate::win_dialog::bring_to_front_when_seen("选择工作区目录");
        rfd::FileDialog::new()
            .set_title("选择工作区目录")
            .pick_folder()
    })
    .await
    .ok()
    .flatten();
    match picked {
        Some(p) => Json(serde_json::json!({ "cwd": p.to_string_lossy() })).into_response(),
        None => Json(serde_json::json!({ "cwd": null })).into_response(),
    }
}

/// 新建默认工作区：`%APPDATA%/coder/workspace/YYYYMMDD-<六位随机字符>`，
/// 单级目录、每次点击独立，返回 {cwd}。
///
/// 为什么用数据目录而不是 `~/.coder`：数据目录由 `CODER_DATA_DIR` 覆盖、
/// 默认落在漫游配置下，与库（`data.db`）同一处，备份/迁移只有一份根。
/// 随机字符由 [`workspace_suffix`] 用系统 CSPRNG 生成（**不复用时间戳**——
/// 时间戳在同秒内不唯一，且可被预测）；撞名由 [`next_available_dir`] 兜底追加序号。
pub(super) async fn new_workspace() -> Response {
    let root = crate::paths::data_dir().join("workspace");
    let stem = format!(
        "{}-{}",
        chrono::Local::now().format("%Y%m%d"),
        workspace_suffix()
    );
    let dir = next_available_dir(&root, &stem);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return server_err(anyhow::anyhow!("创建工作区失败: {e}"));
    }
    Json(serde_json::json!({ "cwd": dir.to_string_lossy() })).into_response()
}

/// 目录名的随机后缀：6 位小写字母与数字（`a-z0-9`，36 进制 ≈ 31 bit 熵）。
///
/// 取自系统 CSPRNG（与局域网口令同一来源 `getrandom`），**不得**改用时间/进程号派生：
/// 后者可预测且同秒内会撞名。取随机数失败时退化为全 `0` 后缀——
/// 目录名只要求唯一，[`next_available_dir`] 仍会消歧，接口不该因此 500。
pub(super) fn workspace_suffix() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut buf = [0u8; 6];
    if getrandom::fill(&mut buf).is_err() {
        return "0".repeat(buf.len());
    }
    buf.iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect()
}

/// 在 `base` 下为 `stem` 找一个不存在的目录名：`stem` 可用则用之，否则依次尝试
/// `stem-2`、`stem-3`…（上限 100，防不可能的撞名循环空转）。
pub(super) fn next_available_dir(base: &std::path::Path, stem: &str) -> std::path::PathBuf {
    let mut dir = base.join(stem);
    for n in 2..=100 {
        if !dir.exists() {
            return dir;
        }
        dir = base.join(format!("{stem}-{n}"));
    }
    dir
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    /// 目标行必须落在窗口里，且 `start` 恒 ≥1（`read_text_file_lines` 是 1 起）。
    #[test]
    fn 预览窗口边界() {
        // 第 1 行：start 不允许算出 0
        assert_eq!(preview_window(1), (1, 121));
        // 目标行在窗口内
        let (start, end) = preview_window(500);
        assert!(
            start <= 500 && 500 <= end,
            "目标行必须落在窗口内: {start}..{end}"
        );
        assert_eq!(end - start, PREVIEW_BEFORE_LINES + PREVIEW_AFTER_LINES);
    }

    /// 工作区外的路径一律拒绝：`..` 逃逸、绝对路径、以及指向外部的软链。
    #[test]
    fn 只允许工作区内的文件() {
        let root = std::env::temp_dir().join(format!("coder-peek-{}", std::process::id()));
        let inside = root.join("a.txt");
        let outside = std::env::temp_dir().join("coder-peek-outside.txt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&inside, "hello\n").unwrap();
        std::fs::write(&outside, "secret\n").unwrap();

        let root_s = root.to_string_lossy().to_string();
        assert!(resolve_in_cwd(&root_s, "a.txt").is_ok(), "工作区内应放行");
        assert!(
            resolve_in_cwd(&root_s, "../coder-peek-outside.txt").is_err(),
            "`..` 逃逸必须拒绝"
        );
        assert!(
            resolve_in_cwd(&root_s, &outside.to_string_lossy()).is_err(),
            "绝对路径指向工作区外必须拒绝"
        );
        assert!(
            resolve_in_cwd(&root_s, "missing.txt").is_err(),
            "不存在要报错"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(&outside);
    }
}
