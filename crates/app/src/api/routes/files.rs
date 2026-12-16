//! 文件与目录浏览、剪贴板落盘、书签、工作区选择与新建。
//!
//! 从 `routes/mod.rs` 抽出：这组端点都围绕**本机文件系统**（列目录/列文件/落盘/
//! 书签/盘符/新建目录），与对话与任务主链路无关。

use axum::extract::{Query as AxumQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::platform::state::SharedState;

use super::respond::{
    bad_request, error_response, resolve_query_cwd, server_err, session_not_found,
};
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
pub(in crate::api::routes) fn paste_file_name(ts: u128, seq: u64) -> String {
    format!("paste{ts}-{seq:04}.txt")
}

/// 「工作区不可访问」的**唯一**出口（`/api/file` 与 `/api/files` 共用）。
///
/// 判据是「用户 / 环境把会话的工作目录弄没了」——被删、改名、UNC 断开、盘符未挂载。
/// **这不是服务端缺陷**：重启进程修不好它，而 500 的语义恰恰是「重启我」。
///
/// 为什么必须共用一个出口：同一条事实两个答案本身就是缺陷。此前 `/api/file` 回
/// 400「工作区不可访问」、`/api/files` 回 500「服务端内部错误」——同一秒里的两个
/// 端点对同一个 cwd 各说各话，而 500 那一侧还会写一条 ERROR 日志。
/// 实测代价（2026-12）：一份 8MB 的 `coder.log` 里 5 条 ERROR 有 4 条是「工作区被删」，
/// 真正需要被看见的服务端故障被同一句话淹没。
///
/// 文案必须**带上路径**：用户手上通常有好几个会话 / 工作区，只说「不可访问」还要自己猜。
pub(in crate::api::routes) fn workspace_unreachable(
    cwd: &str,
    reason: &dyn std::fmt::Display,
) -> Response {
    // 留痕但**不是** ERROR：这是环境条件，重启进程不会改变它。
    tracing::warn!(cwd = %cwd, "工作区不可访问: {reason}");
    bad_request(format!("工作区不可访问: {cwd}（{reason}）"))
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
        let mut first_err = None;
        collect_files(
            std::path::Path::new(&cwd),
            "",
            &needle,
            0,
            &mut files,
            &mut first_err,
        );
        (files, first_err)
    })
    .await;
    let (mut files, first_err) = match scanned {
        Ok(v) => v,
        Err(e) => {
            // 阻塞任务 panic/被取消：如实报错，不要静默返回空列表
            //（空列表在前端表现为「这个工作区没有文件」，与真实故障不可区分）。
            return server_err(anyhow::anyhow!("扫描工作区文件失败: {e}"));
        }
    };
    if let Some(e) = first_err {
        // **一个文件都没扫到 + 第一层就读不出来** = 工作区不可访问（被删、改名、
        // UNC 路径已断开）。这时回 200 `[]` 等于编造一个读数：前端显示「这个工作区
        // 没有文件」，而同一会话的 `/api/file` 对同一个 cwd 回 400「工作区不可访问」——
        // 同一条事实两个答案，且错的那一边是**静默**的（2026-12 审查 P3）。
        if files.is_empty() {
            return workspace_unreachable(&session.cwd, &e);
        }
        // 部分目录读不出来但拿到了结果：降级可以，但必须留痕（不能长得跟全部成功一样）。
        tracing::warn!(
            cwd = %session.cwd,
            "扫描工作区文件时有目录读不出来（结果可能不全）: {e}"
        );
    }
    files.sort();
    files.truncate(FILE_LIST_LIMIT);
    Json(files).into_response()
}

/// 越界时的文案：**必须说出允许的三类位置**。只说「不许」时用户看得到路径、
/// 却不知道能看什么，也只能反复点同一个条目（2026-12 操作者截图）。
pub(in crate::api::routes) const PREVIEW_SCOPE_ERR: &str =
    "只能预览工作区、数据目录或本会话改过的文件";

/// 预览范围的三类位置。**判据是「这次会话真的碰到过」**，不是「整块磁盘」：
///
/// - `root`：会话工作区（调用方已 canonicalize）；
/// - `data_root`：数据目录（`skills/` / `memory/` / `Agents/` / `logs/` 都住这里）。技能与
///   记忆由 agent 直接改，而它们**天然在工作区外**——只放行工作区时，交付卡片里
///   `C:/Users/…/AppData/Roaming/coder/skills/<技能>/references/<文件>.md` 点开只会得到
///   一句「只能预览工作区内的文件」；
/// - `touched`：本会话内工具真正读写过的路径（`Db::tool_touched_paths`）。用户交给 agent
///   的仓库可以落在任何位置，交付里列出的那些路径必须点得开。
///
/// 三者都是**已 canonicalize 的绝对路径**，被查的路径同样先 canonicalize：软链与 `..`
/// 在这一步被解析成真实位置，判据是真实位置，不是字符串前缀。
pub(in crate::api::routes) fn resolve_preview_path(
    root: &std::path::Path,
    data_root: Option<&std::path::Path>,
    touched: &[std::path::PathBuf],
    raw: &str,
) -> Result<std::path::PathBuf, String> {
    let asked = std::path::Path::new(raw);
    let target = if asked.is_absolute() {
        asked.to_path_buf()
    } else {
        root.join(asked)
    };
    let abs = std::fs::canonicalize(&target).map_err(|_| format!("文件不存在或不可读: {raw}"))?;
    let in_data = data_root.is_some_and(|d| abs.starts_with(d));
    if abs.starts_with(root) || in_data || touched.contains(&abs) {
        Ok(abs)
    } else {
        Err(PREVIEW_SCOPE_ERR.into())
    }
}

/// 把工具记账里的原始路径（相对 / 绝对、正反斜杠、可能已被删）规范成绝对路径清单。
///
/// 解析不出来的跳过：交付卡片里可能有已删除的文件，它本来就预览不到，不该让整次
/// 预览因此失败。相对路径按工作区解析（与工具当时的解析口径一致）。
fn canonical_paths(root: &std::path::Path, raw: &[String]) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for p in raw {
        let asked = std::path::Path::new(p);
        let joined = if asked.is_absolute() {
            asked.to_path_buf()
        } else {
            root.join(asked)
        };
        if let Ok(abs) = std::fs::canonicalize(&joined) {
            if !out.contains(&abs) {
                out.push(abs);
            }
        }
    }
    out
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
/// - 只读**工作区 / 数据目录 / 本会话改过**这三类位置（`resolve_preview_path`，
///   按 canonicalize 后的真实路径判定，软链与 `..` 逃逸都落在范围外）；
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
    let root = match std::fs::canonicalize(&session.cwd) {
        Ok(p) => p,
        Err(e) => return workspace_unreachable(&session.cwd, &e),
    };
    // 数据目录可能还不存在（全新安装、`CODER_DATA_DIR` 指了别的盘）——不存在就等于没有
    // 这一档，而不是把预览整个拒掉。
    let data_root = std::fs::canonicalize(crate::platform::paths::data_dir()).ok();
    // 记账读不出来时**不静默缩小范围**：那样一句「只能预览…」就成了谎话，而用户会反复
    // 点同一个条目找原因。读库失败按服务端故障如实报。
    let touched_raw = match state.db.tool_touched_paths(&q.session_id) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let touched = canonical_paths(&root, &touched_raw);
    let path = match resolve_preview_path(&root, data_root.as_deref(), &touched, &rel) {
        Ok(p) => p,
        Err(e) => return bad_request(e),
    };
    // 目录不是文件：`read_text_file_lines` 对目录在 Windows 上回 `os error 5`（拒绝访问），
    // 于是文案变成「读不了 src: 拒绝访问」——用户会去查 ACL，而真实原因是「这是个目录」。
    // 判据放在读取之前：一次 `is_dir` 就把两种完全不同的处境分开，且不必进阻塞线程池。
    if path.is_dir() {
        return bad_request(format!(
            "{rel} 是目录，不是文件；列出目录里的文件请用 /api/files?session_id=…&q=…"
        ));
    }
    // `line` 是 1 起的绝对行号；没给就看文件头。
    let want = q.line.unwrap_or(1).max(1);
    let (start, end) = preview_window(want);
    let read = tokio::task::spawn_blocking(move || {
        crate::platform::encoding::read_text_file_lines(&path, start, Some(end), PREVIEW_MAX_BYTES)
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
    // 行号超出末尾时**必须明说**：回 `ok:true` + 空 `lines` 时前端只显示一片空白，
    // 既不知道文件有多少行、也看不出自己点错了（实测 `line=99999` 对 91 行的文件）。
    // 只在 `total_lines` 有值（已扫到文件尾）时判：大文件没扫到尾时不知道总数，不能臆造。
    if let Some(total) = read.total_lines {
        if total > 0 && want > total {
            return bad_request(format!(
                "行号 {want} 超出文件末尾（{rel} 共 {total} 行）；不带 line 参数可看文件头"
            ));
        }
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
/// **两个字段都必须可缺省**：真正的取舍在 [`crate::api::routes::resolve_query_cwd`]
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

/// 规则列表（AGENTS.md + 全局层 + 工作区层）：名称、介绍、生效档位、globs、层、
/// 来源、字节数与正文预览。
pub(super) async fn list_rules(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    let cwd = match resolve_query_cwd(&state, &q) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    let rules = crate::prompt::rules::collect(&cwd);
    let items: Vec<serde_json::Value> = rules
        .iter()
        .map(|r| {
            let preview: String = r
                .body
                .chars()
                .take(crate::prompt::rules::PREVIEW_CHARS)
                .collect();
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
    let raw = crate::workspace::folders::normalize_dir_input(&q.path);
    let path: PathBuf = if raw.is_empty() {
        crate::workspace::folders::default_base_dir()
    } else {
        PathBuf::from(&raw)
    };
    let base = crate::workspace::folders::default_base_dir();
    let drives = crate::workspace::folders::drives();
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
    crate::platform::tempfiles::purge_matching_in(
        &std::path::Path::new(cwd).join(".coder").join("tmp"),
        cutoff,
        crate::platform::tempfiles::is_paste_file,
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
        // `crate::platform::text::write_atomic*`（见 `.coder/memory/数据与回收.md` 的「凡写工作区文件都必须走 `write_atomic`」）。
        crate::platform::text::write_atomic_bytes(&write_to, &bytes)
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

/// `first_err`：**第一处**读目录失败（调用方据此区分「真的没有文件」与「读不出来」）。
///
/// 为什么不在第一个错误上就整批放弃：一个能读的子树里有一部分子目录读不出来（权限、
/// 断开的网络共享）时，把能读的给出去仍然有用。责任交给调用方：**一个都没扫到**才算失败。
fn collect_files(
    dir: &std::path::Path,
    prefix: &str,
    needle: &str,
    depth: usize,
    out: &mut Vec<String>,
    first_err: &mut Option<std::io::Error>,
) {
    if depth > FILE_WALK_DEPTH || out.len() >= FILE_LIST_LIMIT {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            first_err.get_or_insert(e);
            return;
        }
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
        collect_files(&sub, &sub_prefix, needle, depth + 1, out, first_err);
        if out.len() >= FILE_LIST_LIMIT {
            return;
        }
    }
}

/// 弹出原生文件夹选择对话框，返回 {cwd}；用户取消时 cwd 为 null。
pub(super) async fn pick_workspace() -> Response {
    // rfd 同步对话框阻塞线程，放 blocking 池避免卡死异步运行时
    // **三档不得合并**（2026-12 审查 P3）：`JoinError`（阻塞任务 panic / 被取消）与
    // 「用户点了取消」是两回事，旧实现用 `.ok().flatten()` 把它们压成同一个 `null`，
    // 于是对话框线程 panic 时前端静默当成「用户取消」，永远发现不了。
    // 同文件另四处 `spawn_blocking` 对 `JoinError` 都单独报错，本处必须同口径。
    let picked = match tokio::task::spawn_blocking(|| {
        // 后台进程的对话框会被 Windows 压在浏览器后面，启动监视线程把它拉到前台
        #[cfg(windows)]
        crate::platform::win_dialog::bring_to_front_when_seen("选择工作区目录");
        rfd::FileDialog::new()
            .set_title("选择工作区目录")
            .pick_folder()
    })
    .await
    {
        Ok(picked) => picked,
        Err(e) => {
            tracing::error!("文件夹对话框任务失败: {e}");
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "打开文件夹对话框失败，请重试",
            );
        }
    };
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
    let root = crate::platform::paths::data_dir().join("workspace");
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

    /// 一份隔离的磁盘布局：`<tmp>/ws`（工作区）、`<tmp>/data`（数据目录）、`<tmp>/other`（范围外）。
    /// 三个目录都拿 canonicalize 后的真实路径——判据就是拿它们比；`temp_dir()` 在 Windows 上
    /// 可能带短名（`ADMINI~1`），拿未规范的路径比会假红。
    struct Layout {
        base: std::path::PathBuf,
        ws: std::path::PathBuf,
        data: std::path::PathBuf,
        other: std::path::PathBuf,
    }

    impl Layout {
        fn new(tag: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("coder-peek-{}-{tag}", std::process::id()));
            let ws = base.join("ws");
            let data = base.join("data");
            let other = base.join("other");
            for d in [&ws, &data, &other] {
                std::fs::create_dir_all(d).unwrap();
            }
            std::fs::write(ws.join("a.txt"), "hello\n").unwrap();
            std::fs::write(data.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
            std::fs::write(other.join("outside.txt"), "secret\n").unwrap();
            Self {
                base,
                ws: canon(&ws),
                data: canon(&data),
                other: canon(&other),
            }
        }
    }

    impl Drop for Layout {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn canon(p: &std::path::Path) -> std::path::PathBuf {
        std::fs::canonicalize(p).unwrap()
    }

    fn s(p: &std::path::Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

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

    /// 工作区内放行；`..` 逃逸、范围外绝对路径、不存在的文件都拒绝。
    #[test]
    fn 工作区内放行而越界拒绝() {
        let l = Layout::new("scope");

        assert!(
            resolve_preview_path(&l.ws, Some(&l.data), &[], "a.txt").is_ok(),
            "工作区内的文件应放行"
        );
        assert!(
            resolve_preview_path(&l.ws, Some(&l.data), &[], "./a.txt").is_ok(),
            "相对写法同样按工作区解析"
        );
        assert_eq!(
            resolve_preview_path(&l.ws, Some(&l.data), &[], "../other/outside.txt").unwrap_err(),
            PREVIEW_SCOPE_ERR,
            "`..` 逃逸必须拒绝"
        );
        assert_eq!(
            resolve_preview_path(&l.ws, Some(&l.data), &[], &s(&l.other.join("outside.txt")))
                .unwrap_err(),
            PREVIEW_SCOPE_ERR,
            "指向范围外的绝对路径必须拒绝"
        );
        let err = resolve_preview_path(&l.ws, Some(&l.data), &[], "missing.txt").unwrap_err();
        assert!(err.starts_with("文件不存在"), "不存在要如实报错: {err}");
    }

    /// 数据目录放行（技能 / 记忆 / 角色都在那里）；拿不到数据目录时不得因此放行一切。
    #[test]
    fn 数据目录内的技能与记忆放行() {
        let l = Layout::new("data");
        let skill = s(&l.data.join("SKILL.md"));

        assert!(
            resolve_preview_path(&l.ws, Some(&l.data), &[], &skill).is_ok(),
            "数据目录内的文件应放行"
        );
        assert_eq!(
            resolve_preview_path(&l.ws, None, &[], &skill).unwrap_err(),
            PREVIEW_SCOPE_ERR,
            "数据目录不可用时这一档不存在，不能因此变成全放行"
        );
    }

    /// 本会话改过的路径（工作区外的绝对路径）放行——这是操作者点开 skills/… 那个文件的真实形状。
    /// **反向对照**：同一路径不在记账里就必须拒，否则这个用例对「去掉 `touched` 判据」不敏感。
    #[test]
    fn 本会话改过的路径放行而没碰过的仍拒() {
        let l = Layout::new("touched");
        let outside = s(&l.other.join("outside.txt"));
        let touched = canonical_paths(&l.ws, std::slice::from_ref(&outside));

        assert!(
            resolve_preview_path(&l.ws, Some(&l.data), &touched, &outside).is_ok(),
            "记账里有它就必须能点开（正斜杠写法也算）"
        );
        assert_eq!(
            resolve_preview_path(&l.ws, Some(&l.data), &[], &outside).unwrap_err(),
            PREVIEW_SCOPE_ERR,
            "没碰过的相同路径仍要拒"
        );
    }

    /// 记账里的相对路径按工作区解析，已删除的条目跳过（交付卡片里可能有已删文件）。
    #[test]
    fn 记账路径按工作区解析并跳过不存在的() {
        let l = Layout::new("archived");
        let touched = canonical_paths(
            &l.ws,
            &[
                "a.txt".to_string(),
                "missing.txt".to_string(),
                "../other/outside.txt".to_string(),
            ],
        );

        assert!(
            touched.contains(&canon(&l.ws.join("a.txt"))),
            "相对路径按工作区解析"
        );
        assert!(
            touched.contains(&canon(&l.other.join("outside.txt"))),
            "`..` 写法的记账同样解析成真实路径"
        );
        assert_eq!(touched.len(), 2, "不存在的条目跳过，而不是让整次预览失败");
    }
}
