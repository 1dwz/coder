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
    let mut files = Vec::new();
    collect_files(
        std::path::Path::new(&session.cwd),
        "",
        &needle,
        0,
        &mut files,
    );
    files.sort();
    files.truncate(FILE_LIST_LIMIT);
    Json(files).into_response()
}

/// `GET /api/rules` 与 `GET /api/agents` 的查询参数（两个端点共用同一判据）。
///
/// **两个字段都必须可缺省**：真正的取舍在 [`crate::routes::resolve_query_cwd`]
/// （`cwd` 优先 → 否则用 `session_id` 反查 → 两者都空即 400）。此前这里是必填的
/// `String`，序列化层直接挡掉任何只带其中一个的请求 —— 于是：
/// - 前端 `getRules(cwd)`（只带 cwd）与 `getAgents(sessionId)`（只带 session_id）**恒返回 400**，
///   工具弹窗的「项目规则 / 子代理类型」两栏因此常年显示空，且 `.catch()` 把错误吞掉了；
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

/// 规则列表（AGENTS.md + 全局层 + 工作区层）：名称、介绍、生效档位、globs、层、来源、
/// 字节数与正文预览。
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
                "truncated": r.truncated,
                "preview": preview,
            })
        })
        .collect();
    // 内置规则（宿主随附、按 frontmatter 分档）单独一段返回，供设置页并列展示。
    // `path` = 落盘副本路径（正文不进提示词的规则要按它读取）。
    let builtin: Vec<serde_json::Value> = crate::rules::builtin()
        .iter()
        .map(|r| {
            serde_json::json!({
                "name": r.name,
                "description": r.description,
                "apply": r.apply().label(),
                "alwaysApply": r.always_apply,
                "globs": r.globs,
                "path": r.source,
                "bytes": r.body.len(),
            })
        })
        .collect();
    Json(serde_json::json!({ "cwd": cwd, "rules": items, "builtin": builtin })).into_response()
}

/// 网页内置文件夹选择器：列出 `path` 下的子目录与父目录（跳过错目录与隐藏目录）。
/// 前端目录树浏览：每次只返回一层，点击子目录进入、点击父目录返回。
/// 返回体额外附带 `base`（默认基础路径=文档目录）、`drives`（逻辑盘符）与 `bookmarks`（书签），
/// 供前端做快捷跳转。
#[derive(Deserialize)]
pub(super) struct DirsQuery {
    /// 要浏览的路径；空/缺省 → 默认基础路径（文档目录），不可用时回落系统盘根
    #[serde(default)]
    path: String,
}

pub(super) async fn list_dirs(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<DirsQuery>,
) -> Response {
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
    let bookmarks = crate::folders::load_bookmarks(&state.db);
    if !path.is_dir() {
        return bad_request(format!("目录不存在: {}", path.display()));
    }
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&path) {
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
        "bookmarks": bookmarks,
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
    purge_paste_in(
        &std::path::Path::new(cwd).join(".coder").join("tmp"),
        cutoff,
    )
}

/// 删除 `dir` 中名为 `paste*.txt` 且 mtime 早于 `cutoff` 的普通文件，返回删除数量。
/// 抽成纯函数便于测试（用可控 `cutoff` 覆盖「过期/未过期」两侧边界）。
pub(super) fn purge_paste_in(dir: &std::path::Path, cutoff: std::time::SystemTime) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0; // 目录不存在 = 无落盘，正常情况
    };
    let mut removed = 0;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("paste") || !name.ends_with(".txt") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(mtime) = meta.modified() else { continue };
        if mtime < cutoff && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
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
    if let Err(e) = std::fs::create_dir_all(&tmp_dir) {
        return server_err(anyhow::anyhow!("创建 .coder/tmp 失败: {e}"));
    }
    // 纳秒时间戳：同秒多次粘贴也不冲突
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = format!("paste{ts}.txt");
    let full = tmp_dir.join(&file_name);
    if let Err(e) = std::fs::write(&full, req.content.as_bytes()) {
        return server_err(anyhow::anyhow!("写入临时文件失败: {e}"));
    }
    // 返回相对工作目录的路径（agent @引用 与前端展示都用相对路径）
    let rel = format!(".coder/tmp/{file_name}");
    Json(serde_json::json!({
        "path": rel,
        "abs_path": full.to_string_lossy(),
        "bytes": req.content.len(),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct BookmarkReq {
    /// 目录路径；空 → 报错
    path: String,
    /// 书签显示名；空 → 取路径末段
    #[serde(default)]
    name: String,
}

/// 新增/更新书签（同名路径幂等覆盖，按 path 去重）。
pub(super) async fn add_bookmark(
    State(state): State<SharedState>,
    Json(req): Json<BookmarkReq>,
) -> Response {
    let path = crate::folders::normalize_dir_input(&req.path);
    if path.is_empty() {
        return bad_request("path 不能为空");
    }
    if !std::path::Path::new(&path).is_dir() {
        return bad_request(format!("目录不存在: {path}"));
    }
    let name = if req.name.trim().is_empty() {
        std::path::Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone())
    } else {
        req.name.trim().to_string()
    };
    let mut list = crate::folders::load_bookmarks(&state.db);
    match list.iter_mut().find(|b| b.path.eq_ignore_ascii_case(&path)) {
        Some(b) => b.name = name.clone(),
        None => list.push(crate::folders::Bookmark {
            name: name.clone(),
            path: path.clone(),
        }),
    }
    if let Err(e) = crate::folders::save_bookmarks(&state.db, &list) {
        return server_err(e);
    }
    Json(serde_json::json!({"bookmarks": list})).into_response()
}

/// 删除书签（按 path 精确匹配，忽略大小写）。
pub(super) async fn remove_bookmark(
    State(state): State<SharedState>,
    Json(req): Json<BookmarkReq>,
) -> Response {
    let path = crate::folders::normalize_dir_input(&req.path);
    let mut list = crate::folders::load_bookmarks(&state.db);
    list.retain(|b| !b.path.eq_ignore_ascii_case(&path));
    if let Err(e) = crate::folders::save_bookmarks(&state.db, &list) {
        return server_err(e);
    }
    Json(serde_json::json!({"bookmarks": list})).into_response()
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
