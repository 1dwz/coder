//! spec-kit 内置快照：默认模式「规范驱动开发（SDD）」所用的模板与流程细则。
//!
//! # 为什么需要它
//!
//! 默认模式的系统指令（`resources/prompt/mode/default.md`）给出**契约与门禁**（产物路径、阶段顺序、
//! 每个阶段必须产出什么），而**细则与骨架**（逐阶段操作清单、spec / plan / tasks / constitution /
//! checklist 五份模板）体量大得多，不适合每轮都塞进 system。它们以「内置快照 + 首轮上下文给路径 +
//! 模型按需 `read_file`」的方式提供——与内置规则 `inject: index` 同一种手法。
//!
//! # 层叠（两层，读取侧逐文件取先命中者）
//!
//! ```text
//! crates/app/resources/speckit/**   内置（`include_str!` 编译期内嵌，随版本发布）
//!   ↑ 被覆盖
//! <数据目录>/spec-kit/**            本机层：可被上游刷新，也可手工替换单份文件
//! ```
//!
//! 与模式 / 子代理定义的「两层 + 同名覆盖」口径一致，但**没有项目级层**：项目里真正的产物是
//! `.specify/` 与 `specs/`（属于项目、随版本库走），宿主不再往工作区写第二份参考资料。
//!
//! # 三条更新路径（都是显式的，不存在静默覆盖）
//!
//! 1. **上游刷新**（[`update_from_upstream`]，`POST /api/spec-kit/update`）：拉取上游
//!    `templates/*.md` 写入本机层，记录 commit；只动模板，不动 `workflow.md` / `commands/`。
//!    每份带 [`FETCH_ATTEMPTS`] 次重试（本机到 raw.githubusercontent.com 实测间歇失败）。
//! 2. **手工替换单份文件**：直接改本机层同名文件（[`SNAPSHOT_DIR`] 下）。判据是
//!    [`FileMeta`] 里的**内容指纹**——指纹与记账不一致即视为「人改过」，之后宿主不再覆盖它
//!    （既不跟随内置升级，也不被上游刷新顺带改掉）。
//! 3. **换掉默认模式指令本身**：写 `<数据目录>/modes/default/mode.md` 或工作区
//!    `.coder/modes/default/mode.md`（`modes::collect` 的层叠语义，见 `crate::modes`）。
//!
//! # 指纹不是安全哈希（不要当哈希用）
//!
//! [`fingerprint`] 是 FNV-1a 64 + 长度，用途只有一个：回答「磁盘上这份还是不是宿主上次写的那份」。
//! 它不防篡改、不用于校验和比对，因此不引入密码学依赖——sha2 在本仓只是 rustls 的传递依赖，
//! 直接依赖它会把这份「变更检测」的口径绑到一个与安全无关的版本上。
//!
//! # 与首轮上下文的关系
//!
//! 本模块的落盘目录与文件清单要能被模型看到，否则「按需 read_file」无从谈起。承载它的是首轮
//! user 上下文段（[`context_section`]），注入**仅限引用了 [`CONTEXT_MARKER`] 的模式指令**
//! （见 [`wanted_in_context`]）——自定义模式不引用它时也不会凭空多出这一段。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::clock;

/// 本机层目录名（`<数据目录>/spec-kit`）。
pub const SNAPSHOT_DIR: &str = "spec-kit";
/// 本机层元数据文件名（记录逐文件来源与指纹、最近一次上游刷新）。
const META_FILE: &str = "_meta.json";
/// 首轮上下文段的标题（`ContextBuilder` 的段名）。
pub const CONTEXT_TITLE: &str = "spec-kit 参考快照";
/// 模式指令引用本快照的**标记**：模式提示词里出现它才注入首轮上下文段。
///
/// 判据放在提示词里而不是模式名上：模式定义可被用户按层覆盖（写一份自己的
/// `.coder/modes/default/mode.md`），那时「还需不需要这段」只有那份指令自己知道。
/// 引用即注入、不引用即不注入，两处永不漂移。
pub const CONTEXT_MARKER: &str = "spec-kit";
/// 上游仓库（`owner/repo`）。
pub const UPSTREAM_REPO: &str = "github/spec-kit";
/// 上游分支。
pub const UPSTREAM_REF: &str = "main";
/// 上游原始文件基址。
pub const RAW_BASE: &str = "https://raw.githubusercontent.com";
/// GitHub API 基址（只用于取 commit，失败不影响模板刷新）。
const GITHUB_API: &str = "https://api.github.com";
/// 单文件下载上限：模板都是几十 KB，超过即视为异常响应（错误页 / 反代提示页）。
const MAX_FILE_BYTES: usize = 256 * 1024;
/// 单次请求整体超时（本机链路实测：25 秒不重试时会在多文件刷新里零星失败）。
const FETCH_TIMEOUT_SECS: u64 = 25;
/// 单文件拉取尝试次数。
///
/// **为什么必须重试**（与 `model_catalog::fetch` 同一实测结论）：本机到 raw.githubusercontent.com
/// 的链路是**间歇**失败的——实测一次刷新里 5 份文件中有 1～4 份报「error sending request」。
/// 一次尝试的实现会让「点一下刷新就该齐」变成几乎不可能，而失败的那几份要等人工再点一次。
const FETCH_ATTEMPTS: usize = 3;
/// 重试前的递增等待基数（秒）。全部失败返回**最后一次**的错误（真实原因，不拿第一次的顶替）。
const RETRY_BACKOFF_SECS: u64 = 2;

/// 内嵌快照：`(相对路径, 正文)`。
///
/// 新增文件必须同时登记这里（`include_str!` 需要编译期字面路径，无法遍历目录）。
/// 顺序即 `GET /api/spec-kit` 的清单顺序（`templates/` 在前，随后是细则）。
const FILES: &[(&str, &str)] = &[
    (
        "templates/spec-template.md",
        include_str!("../resources/speckit/templates/spec-template.md"),
    ),
    (
        "templates/plan-template.md",
        include_str!("../resources/speckit/templates/plan-template.md"),
    ),
    (
        "templates/tasks-template.md",
        include_str!("../resources/speckit/templates/tasks-template.md"),
    ),
    (
        "templates/constitution-template.md",
        include_str!("../resources/speckit/templates/constitution-template.md"),
    ),
    (
        "templates/checklist-template.md",
        include_str!("../resources/speckit/templates/checklist-template.md"),
    ),
    (
        "workflow.md",
        include_str!("../resources/speckit/workflow.md"),
    ),
    (
        "commands/triage.md",
        include_str!("../resources/speckit/commands/triage.md"),
    ),
    (
        "commands/constitution.md",
        include_str!("../resources/speckit/commands/constitution.md"),
    ),
    (
        "commands/specify.md",
        include_str!("../resources/speckit/commands/specify.md"),
    ),
    (
        "commands/clarify.md",
        include_str!("../resources/speckit/commands/clarify.md"),
    ),
    (
        "commands/plan.md",
        include_str!("../resources/speckit/commands/plan.md"),
    ),
    (
        "commands/tasks.md",
        include_str!("../resources/speckit/commands/tasks.md"),
    ),
    (
        "commands/analyze.md",
        include_str!("../resources/speckit/commands/analyze.md"),
    ),
    (
        "commands/implement.md",
        include_str!("../resources/speckit/commands/implement.md"),
    ),
    (
        "commands/converge.md",
        include_str!("../resources/speckit/commands/converge.md"),
    ),
    (
        "commands/checklist.md",
        include_str!("../resources/speckit/commands/checklist.md"),
    ),
    (
        "commands/bugfix.md",
        include_str!("../resources/speckit/commands/bugfix.md"),
    ),
    ("README.md", include_str!("../resources/speckit/README.md")),
    (
        "UPSTREAM.json",
        include_str!("../resources/speckit/UPSTREAM.json"),
    ),
    ("LICENSE", include_str!("../resources/speckit/LICENSE")),
];

/// 上游逐字模板清单：**唯一的可刷新面**（`workflow.md` / `commands/` 是 coder 自写口径，
/// 不随上游刷新——上游同名文件是给另一套 harness 用的，拉过来只会与模式指令冲突）。
///
/// 用固定清单而不是「列出上游 `templates/` 目录」：前者只依赖 raw 文件，不依赖 GitHub API 的
/// 目录列举与速率限制；模板集合在 spec-kit 里是稳定的五份，新增模板需要一次代码改动（有意如此：
/// 新增的文件要不要进流程，是设计决定，不是拉取决定）。
pub const UPSTREAM_TEMPLATES: &[&str] = &[
    "templates/spec-template.md",
    "templates/plan-template.md",
    "templates/tasks-template.md",
    "templates/constitution-template.md",
    "templates/checklist-template.md",
];

/// 上游**内容**的许可文件（`LICENSE`）：`templates/*.md` 是上游逐字快照，
/// 再分发必须随附许可与版权声明（MIT 的硬要求）。
///
/// 它**不在刷新面**：上游许可不会随模板一起变，而「刷新时把那份许可也覆盖一遍」
/// 只会把一份与本仓版权信息无关的文件跟着上游漂移。
///
/// 非测试构建下无调用方（生产侧只需 `FILES` 里有它，许可就会随启动同步落盘）；
/// 保留下来的理由是它把「哪些文件是上游逐字内容」这条口径写成了可执行断言——
/// `template` 前缀与 `LICENSE` 之外的正文都不得含反斜杠，而 `LICENSE` 不得进刷新面。
#[allow(dead_code)]
const LICENSE_FILE: &str = "LICENSE";

/// 上游快照的出处记录（`UPSTREAM.json` 的解析结果，内置那份的 pin）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuiltinPin {
    /// `owner/repo`。
    pub repo: String,
    /// 分支名。
    #[serde(rename = "ref")]
    pub reference: String,
    /// 快照对应的上游 commit。
    pub commit: String,
    /// 上游版本号（取自上游的版本声明，仅作文档用途）。
    pub upstream_version: String,
    /// 许可。
    pub license: String,
}

/// 最近一次上游刷新记录（本机层 `_meta.json` 的 `upstream` 字段）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpstreamPin {
    /// `owner/repo`。
    pub repo: String,
    /// 分支名。
    #[serde(rename = "ref")]
    pub reference: String,
    /// 刷新时的上游 commit（取不到则为 `None`，不影响模板已写入这一事实）。
    pub commit: Option<String>,
    /// 刷新时刻（本地偏移 RFC3339，与落库口径一致）。
    pub fetched_at: String,
}

/// 单份文件在本机层的记账。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileMeta {
    /// 这份内容是**谁**写进去的：`builtin`（宿主落盘，可跟随版本升级）/ `upstream`（上游刷新）
    /// / `local`（人手工放入）。三者都可能在之后被人改过——那由指纹判出来。
    origin: String,
    /// 写入时的内容指纹（[`fingerprint`]）。
    sha: String,
}

/// 本机层元数据（`_meta.json`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Meta {
    /// 结构版本（留作将来变更格式时的迁移判据）。
    #[serde(default)]
    version: u32,
    /// 逐文件记账，键为相对路径。
    #[serde(default)]
    files: BTreeMap<String, FileMeta>,
    /// 最近一次上游刷新。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    upstream: Option<UpstreamPin>,
}

/// 单份文件的**来源**（对外读数的取值面）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// 只在内嵌表里（本机层没有副本）。
    Embedded,
    /// 本机层有副本，且与宿主写下的那份逐字相同。
    Local,
    /// 本机层副本来自上游刷新，且未被改动。
    Upstream,
    /// 本机层副本与记账不符（人改过），或没有记账（手工放入）。
    Modified,
}

/// 一份文件的状态（`GET /api/spec-kit` 的 `files[]`）。
#[derive(Debug, Clone, Serialize)]
pub struct FileStatus {
    /// 相对路径。
    pub path: String,
    /// 来源。
    pub origin: Origin,
    /// 生效正文的字节数（本机层优先）。
    pub bytes: usize,
}

/// 启动同步的结果。
#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    /// 本次写盘的文件数（含「升级内置内容」与「补回缺失文件」）。
    pub written: usize,
    /// 因「人改过」而原样保留的文件数。
    pub kept: usize,
}

/// 上游刷新的结果（逐项独立成败，详见 [`update_from_upstream`]）。
#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateReport {
    /// 成功写盘的文件（相对路径）。
    pub written: Vec<String>,
    /// 失败项：`(相对路径, 原因)`。失败项的**旧内容原样保留**。
    pub failed: Vec<(String, String)>,
    /// 刷新时的上游 commit（取不到为 `None`）。
    pub commit: Option<String>,
    /// 刷新时刻。
    pub fetched_at: String,
    /// 本机层目录。
    pub dir: String,
}

/// 本机层目录（`<数据目录>/spec-kit`）。
pub fn layer_dir() -> PathBuf {
    crate::paths::data_dir().join(SNAPSHOT_DIR)
}

/// 本机层元数据文件路径。
fn meta_path() -> PathBuf {
    layer_dir().join(META_FILE)
}

/// 内置快照的 pin（解析 `UPSTREAM.json`）；解析失败返回 `None`（不影响快照本体可用）。
pub fn builtin_pin() -> Option<BuiltinPin> {
    let raw = FILES
        .iter()
        .find(|(rel, _)| *rel == "UPSTREAM.json")
        .map(|(_, body)| *body)?;
    serde_json::from_str(raw).ok()
}

/// 最近一次上游刷新记录（本机层 `_meta.json` 的 `upstream` 字段）；从未刷新过返回 `None`。
pub fn upstream_pin() -> Option<UpstreamPin> {
    load_meta().upstream
}

/// 内嵌快照的文件清单（相对路径）。
pub fn embedded_rels() -> Vec<&'static str> {
    FILES.iter().map(|(rel, _)| *rel).collect()
}

/// 逐文件状态：本机层优先，缺则内嵌。
///
/// 判据与 [`sync_layer`] 同一份记账，因此「这里报 `Modified`」与「同步时不覆盖它」永远同值。
pub fn status() -> Vec<FileStatus> {
    status_with(FILES)
}

/// [`status`] 的实现体（`files` 可注入，供测试用合成表）。
fn status_with(files: &[(&str, &str)]) -> Vec<FileStatus> {
    let dir = layer_dir();
    let meta = load_meta();
    files
        .iter()
        .map(|(rel, body)| {
            let path = dir.join(rel);
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let origin = match meta.files.get(*rel) {
                        Some(m) if m.sha == fingerprint(&bytes) => {
                            if m.origin == "upstream" {
                                Origin::Upstream
                            } else {
                                Origin::Local
                            }
                        }
                        // 没记账（人手工放入）或指纹不符（人改过）：都按「已改」如实报出。
                        _ => Origin::Modified,
                    };
                    FileStatus {
                        path: (*rel).to_string(),
                        origin,
                        bytes: bytes.len(),
                    }
                }
                Err(_) => FileStatus {
                    path: (*rel).to_string(),
                    origin: Origin::Embedded,
                    bytes: body.len(),
                },
            }
        })
        .collect()
}

/// 启动同步：把内置快照落到本机层，**逐文件**判定（见模块文档「三条更新路径」）。
///
/// - 本机层没有该文件 → 写入；
/// - 有、且指纹与记账一致 → 跟随内置升级（内容不同才真写，避免每次启动都改 mtime）；
/// - 有、但指纹不符（人改过）或记账为 `upstream` → **不覆盖**。
///
/// 失败只 `warn`（退化为「读内嵌副本」），绝不阻塞启动——与 `rules::materialize_builtin_rules`
/// 同一取向。返回写盘与保留的计数，供日志核对。
pub fn sync_layer() -> SyncReport {
    sync_layer_with(FILES)
}

/// [`sync_layer`] 的实现体（`files` 可注入，供测试用合成表覆盖三条分支）。
fn sync_layer_with(files: &[(&str, &str)]) -> SyncReport {
    let dir = layer_dir();
    let mut report = SyncReport::default();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("spec-kit 本机层目录创建失败: {} ({e})", dir.display());
        return report;
    }
    let mut meta = load_meta();
    for (rel, body) in files {
        let path = dir.join(rel);
        let new_sha = fingerprint(body.as_bytes());
        match std::fs::read(&path) {
            // 本机层已有该文件：只在「它还是宿主上次写的那份」时才跟进内置内容。
            Ok(existing) => {
                let recorded = meta.files.get(*rel);
                let untouched = recorded.is_some_and(|m| m.sha == fingerprint(&existing));
                let from_upstream = recorded.is_some_and(|m| m.origin == "upstream");
                if untouched && !from_upstream {
                    if existing != body.as_bytes() {
                        if let Err(e) = write_file(&path, body.as_bytes()) {
                            tracing::warn!("spec-kit 内置内容升级失败: {rel} ({e})");
                            continue;
                        }
                        report.written += 1;
                    }
                    if let Some(m) = meta.files.get_mut(*rel) {
                        m.sha = new_sha;
                    }
                } else {
                    report.kept += 1;
                }
            }
            // 本机层没有：补入（无论之前是缺失还是被人删掉）。
            Err(_) => match write_file(&path, body.as_bytes()) {
                Ok(()) => {
                    meta.files.insert(
                        (*rel).to_string(),
                        FileMeta {
                            origin: "builtin".to_string(),
                            sha: new_sha,
                        },
                    );
                    report.written += 1;
                }
                Err(e) => tracing::warn!("spec-kit 快照落盘失败: {rel} ({e})"),
            },
        }
    }
    meta.version = 1;
    save_meta(&meta);
    if report.written > 0 || report.kept > 0 {
        tracing::info!(
            written = report.written,
            kept = report.kept,
            dir = %dir.display(),
            "spec-kit 快照同步完成"
        );
    }
    report
}

/// 从上游刷新模板（`POST /api/spec-kit/update` 的实现体）。
///
/// **逐项独立成败**：五份模板各拉各的，失败的项保留旧内容并如实进 [`UpdateReport::failed`]，
/// 成功的项照常落盘——一次网络抖动不该让整次刷新归零（与「维护循环里单项失败不中止整轮」同一纪律）。
/// 每份另带 [`FETCH_ATTEMPTS`] 次重试，理由见该常量。
/// commit 取不到不算失败：模板内容才是主体，commit 只是出处记录。
pub async fn update_from_upstream(client: &reqwest::Client, base: &str) -> UpdateReport {
    let base = base.trim_end_matches('/');
    let mut fetched: Vec<(String, Vec<u8>)> = Vec::new();
    let mut report = UpdateReport {
        dir: layer_dir().to_string_lossy().into_owned(),
        fetched_at: clock::now_rfc3339(),
        ..Default::default()
    };
    for rel in UPSTREAM_TEMPLATES {
        let url = format!("{base}/{UPSTREAM_REPO}/{UPSTREAM_REF}/{rel}");
        match fetch_bytes(client, &url).await {
            Ok(bytes) => fetched.push(((*rel).to_string(), bytes)),
            Err(e) => {
                tracing::warn!(url = %url, "spec-kit 上游文件拉取失败: {e}");
                report.failed.push(((*rel).to_string(), e.to_string()));
            }
        }
    }
    report.commit = fetch_commit(client).await;
    report.written = apply_upstream(&fetched, &report);
    report
}

/// 把已拉取到的内容写入本机层并更新记账（`#[doc(hidden)]`：供测试直接喂内容，免网络）。
fn apply_upstream(fetched: &[(String, Vec<u8>)], report: &UpdateReport) -> Vec<String> {
    let dir = layer_dir();
    let mut written = Vec::new();
    if !fetched.is_empty() {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!("spec-kit 本机层目录创建失败: {} ({e})", dir.display());
            return written;
        }
    }
    let mut meta = load_meta();
    for (rel, bytes) in fetched {
        let path = dir.join(rel);
        match write_file(&path, bytes) {
            Ok(()) => {
                meta.files.insert(
                    rel.clone(),
                    FileMeta {
                        origin: "upstream".to_string(),
                        sha: fingerprint(bytes),
                    },
                );
                written.push(rel.clone());
            }
            Err(e) => tracing::warn!("spec-kit 上游内容写盘失败: {rel} ({e})"),
        }
    }
    if !written.is_empty() {
        meta.upstream = Some(UpstreamPin {
            repo: UPSTREAM_REPO.to_string(),
            reference: UPSTREAM_REF.to_string(),
            commit: report.commit.clone(),
            fetched_at: report.fetched_at.clone(),
        });
        meta.version = 1;
        save_meta(&meta);
    }
    written
}

/// 取上游 `main` 的 commit（失败只记日志，返回 `None`）。
async fn fetch_commit(client: &reqwest::Client) -> Option<String> {
    let url = format!("{GITHUB_API}/repos/{UPSTREAM_REPO}/commits/{UPSTREAM_REF}");
    let resp = client
        .get(&url)
        .header("User-Agent", "coder-spec-kit-updater")
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        tracing::warn!(status = %resp.status(), "spec-kit 上游 commit 查询失败（不影响模板刷新）");
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    body.get("sha")?.as_str().map(str::to_string)
}

/// 下载单个文件（带有限重试、整体超时与体积上限；错误一律带 URL 语境由调用方汇总）。
///
/// 重试的取值与理由见 [`FETCH_ATTEMPTS`]：本机到 `raw.githubusercontent.com` 是间歇失败的。
async fn fetch_bytes(client: &reqwest::Client, url: &str) -> anyhow::Result<Vec<u8>> {
    let mut last: Option<anyhow::Error> = None;
    for attempt in 0..FETCH_ATTEMPTS {
        if attempt > 0 {
            let wait = RETRY_BACKOFF_SECS * (1 << (attempt - 1));
            tracing::debug!(attempt, wait_secs = wait, url = %url, "spec-kit 上游文件下载失败，稍后重试");
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        }
        match fetch_once(client, url).await {
            Ok(bytes) => return Ok(bytes),
            Err(e) => {
                tracing::warn!(attempt = attempt + 1, url = %url, "spec-kit 上游文件下载失败: {e}");
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("下载失败（无错误详情）")))
}

/// 单次下载（一次 HTTP 请求）。
async fn fetch_once(client: &reqwest::Client, url: &str) -> anyhow::Result<Vec<u8>> {
    let resp = client
        .get(url)
        .header("User-Agent", "coder-spec-kit-updater")
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("上游返回 {}", resp.status());
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_FILE_BYTES as u64 {
            anyhow::bail!("响应体过大（{len} 字节 > {MAX_FILE_BYTES}）");
        }
    }
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_FILE_BYTES {
        anyhow::bail!("响应体过大（{} 字节）", bytes.len());
    }
    if bytes.is_empty() {
        anyhow::bail!("响应体为空");
    }
    Ok(bytes.to_vec())
}

/// 写文件（自动建父目录）。
fn write_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}

/// 读本机层元数据；缺失/损坏都按「空记账」处理（后果只是下一次同步会重写一遍内容）。
fn load_meta() -> Meta {
    let Ok(raw) = std::fs::read(meta_path()) else {
        return Meta::default();
    };
    match serde_json::from_slice::<Meta>(&raw) {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!("spec-kit 记账文件解析失败，按空记账处理: {e}");
            Meta::default()
        }
    }
}

/// 写本机层元数据（失败只记日志：记账丢了只会导致下次同步重写内容，不影响可用性）。
fn save_meta(meta: &Meta) {
    let path = meta_path();
    match serde_json::to_vec_pretty(meta) {
        Ok(bytes) => {
            if let Err(e) = std::fs::write(&path, bytes) {
                tracing::warn!("spec-kit 记账写盘失败: {} ({e})", path.display());
            }
        }
        Err(e) => tracing::warn!("spec-kit 记账序列化失败: {e}"),
    }
}

/// 内容指纹（FNV-1a 64 + 长度）：只用于判断「磁盘上这份还是不是宿主写的那份」。
///
/// 不是安全哈希，也**不得**当校验和用于跨机器比对（见模块文档）。
pub fn fingerprint(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}:{}", bytes.len())
}

/// 该模式指令是否引用了本快照（决定首轮上下文段是否注入，见 [`CONTEXT_MARKER`]）。
pub fn wanted_in_context(mode_prompt: &str) -> bool {
    mode_prompt.contains(CONTEXT_MARKER)
}

/// 首轮上下文段正文：本机层路径 + 首次建立的步骤 + 逐阶段细则清单 + 更新入口。
///
/// 段文只讲「东西在哪、怎么用」，不重复模式指令里的契约（产物路径、阶段门禁）——重复的那部分
/// 一旦漂移就会互相矛盾。
pub fn context_section() -> String {
    let dir = layer_dir().to_string_lossy().replace('\\', "/");
    let pin = builtin_pin();
    let pin_note = match &pin {
        Some(p) => format!(
            "内置版 pin：{}@{}（上游版本 {}）",
            p.repo,
            short_commit(&p.commit),
            p.upstream_version
        ),
        None => "内置版 pin：未记录".to_string(),
    };
    let meta = load_meta();
    let local_note = match &meta.upstream {
        Some(u) => format!(
            "本机层曾于 {} 从上游刷新（commit {}）",
            u.fetched_at,
            u.commit
                .as_deref()
                .map(short_commit)
                .unwrap_or_else(|| "未取到".to_string())
        ),
        None => "本机层内容随 coder 版本跟进".to_string(),
    };
    let commands: Vec<String> = FILES
        .iter()
        .filter_map(|(rel, _)| rel.strip_prefix("commands/"))
        .map(|name| name.trim_end_matches(".md").to_string())
        .collect();
    format!(
        "默认模式的规范驱动开发用它的模板与流程细则（{pin_note}；{local_note}）。本机副本目录：`{dir}`。\n\
         - 首次在本项目走 SDD：按 `{dir}/templates/constitution-template.md` 建 `.specify/memory/constitution.md`，\
         其余四份模板按同名文件建到 `.specify/templates/`，之后按项目实际填写——这些文件从此属于项目，宿主不再改它们。\n\
         - 需要某个阶段的细则时 read_file：`{dir}/workflow.md`（端到端总纲）与 `{dir}/commands/<阶段>.md`\
         （例如 `{dir}/commands/specify.md`；可选阶段名：{}）、`{dir}/templates/<模板>.md`（产物骨架）。\n\
         - 想改用上游最新模板：`POST /api/spec-kit/update`；当前生效层与逐文件来源：`GET /api/spec-kit`。",
        commands.join(" / ")
    )
}

/// commit 缩写（前 7 位；不是 SHA 就原样返回）。
fn short_commit(commit: &str) -> String {
    if commit.len() > 12 && commit.chars().all(|c| c.is_ascii_hexdigit()) {
        commit[..7].to_string()
    } else {
        commit.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内嵌表里某份文件的正文（测试专用；生产路径不需要按路径取内嵌正文——
    /// 读取侧是模型自己 `read_file` 本机层）。
    fn embedded(rel: &str) -> Option<&'static str> {
        FILES.iter().find(|(r, _)| *r == rel).map(|(_, b)| *b)
    }

    /// 测试隔离：本模块全部路径都从 `CODER_DATA_DIR` 派生，复用 `paths::ENV_LOCK` 串行化。
    fn with_data_dir<T>(f: impl FnOnce(&std::path::Path) -> T) -> T {
        let _guard = crate::paths::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CODER_DATA_DIR").ok();
        let dir = std::env::temp_dir().join(format!(
            "coder-speckit-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("CODER_DATA_DIR", &dir);
        let out = f(&dir);
        match prev {
            Some(v) => std::env::set_var("CODER_DATA_DIR", v),
            None => std::env::remove_var("CODER_DATA_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    /// 内嵌表本身要完好：路径唯一、正文非空、无 NUL，且模板 / 细则 / 出处文件一样不少。
    #[test]
    fn 内嵌快照完整() {
        let mut seen = std::collections::HashSet::new();
        for (rel, body) in FILES {
            assert!(seen.insert(*rel), "内嵌表有重复路径: {rel}");
            assert!(body.trim().len() > 200, "{rel} 正文过短，疑为占位");
            assert!(!body.contains('\0'), "{rel} 含 NUL（疑似二进制）");
        }
        for must in [
            "workflow.md",
            "README.md",
            "UPSTREAM.json",
            LICENSE_FILE,
            "commands/specify.md",
            "commands/converge.md",
            "commands/bugfix.md",
        ] {
            assert!(seen.contains(must), "内嵌表缺 {must}");
        }
        // 上游模板清单必须与内嵌表一一对应（否则「刷新」会写到读取侧看不到的路径）。
        for rel in UPSTREAM_TEMPLATES {
            assert!(embedded(rel).is_some(), "上游清单里的 {rel} 不在内嵌表里");
        }
        // coder 自写的说明与细则一律用正斜杠：它们要被模型与人在 Windows 上照抄，
        // 反斜杠会变成转义歧义（上游逐字模板与 LICENSE 不受此约束，不参与本断言）。
        for (rel, body) in FILES
            .iter()
            .filter(|(rel, _)| !rel.starts_with("templates/") && *rel != LICENSE_FILE)
        {
            assert!(!body.contains('\\'), "{rel} 含反斜杠——路径一律写正斜杠");
        }
        // 再分发上游逐字内容必须随附其许可（MIT 的硬要求），且许可不得被当成「待刷新」的模板。
        let license = embedded(LICENSE_FILE).expect("必须内置上游 LICENSE");
        assert!(
            license.contains("MIT License"),
            "LICENSE 不是 MIT：{license}"
        );
        assert!(
            !UPSTREAM_TEMPLATES.contains(&LICENSE_FILE),
            "LICENSE 不得进刷新面（它不随模板版本漂移）"
        );
        let embedded_templates: Vec<&&str> = FILES
            .iter()
            .map(|(rel, _)| rel)
            .filter(|rel| rel.starts_with("templates/"))
            .collect();
        assert_eq!(
            embedded_templates.len(),
            UPSTREAM_TEMPLATES.len(),
            "templates/ 下出现了不在上游清单里的文件（刷新不会覆盖它，来源会说不清）"
        );
    }

    /// 出处记录可解析，且 commit 形状正确（它是「内置版对应哪个上游快照」的唯一凭据）。
    #[test]
    fn 内置pin可解析() {
        let p = builtin_pin().expect("UPSTREAM.json 必须可解析");
        assert_eq!(p.repo, UPSTREAM_REPO);
        assert_eq!(p.reference, UPSTREAM_REF);
        assert_eq!(p.commit.len(), 40, "commit 应为完整 SHA: {}", p.commit);
        assert!(p.commit.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!p.upstream_version.is_empty());
        assert_eq!(p.license, "MIT");
    }

    #[test]
    fn 指纹随内容变化() {
        assert_eq!(fingerprint(b"abc"), fingerprint(b"abc"));
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abd"));
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abc "));
    }

    /// 首次同步：整份落到本机层，逐文件全是 `Local`（= 宿主自己写的、未被改动）。
    #[test]
    fn 首次同步全量落盘() {
        with_data_dir(|dir| {
            let files: &[(&str, &str)] = &[("a.md", "甲"), ("sub/b.md", "乙")];
            let r = sync_layer_with(files);
            assert_eq!(r.written, 2);
            assert_eq!(r.kept, 0);
            assert_eq!(
                std::fs::read_to_string(dir.join(SNAPSHOT_DIR).join("a.md")).unwrap(),
                "甲"
            );
            assert!(
                dir.join(SNAPSHOT_DIR).join(META_FILE).is_file(),
                "记账必须落盘"
            );
            let st = status_with(files);
            assert!(st.iter().all(|s| s.origin == Origin::Local), "{st:?}");
        });
    }

    /// 内置升级会跟进；人改过的文件**不动**；被删掉的补回来。
    ///
    /// 反向对照：把 `untouched` 判据去掉（改成无条件覆盖），第二条断言即红。
    #[test]
    fn 同步跟进内置但保留人工修改() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            let files: &[(&str, &str)] = &[("a.md", "甲"), ("b.md", "乙")];
            sync_layer_with(files);

            // 人改 a.md：之后内置再升级也不得覆盖它。
            std::fs::write(layer.join("a.md"), "人改过的内容").unwrap();
            let upgraded: &[(&str, &str)] = &[("a.md", "甲2"), ("b.md", "乙2")];
            let r = sync_layer_with(upgraded);
            assert_eq!(
                std::fs::read_to_string(layer.join("a.md")).unwrap(),
                "人改过的内容",
                "人工修改必须保留"
            );
            assert_eq!(std::fs::read_to_string(layer.join("b.md")).unwrap(), "乙2");
            assert_eq!(r.kept, 1);
            assert_eq!(r.written, 1);

            let st = status_with(upgraded);
            assert_eq!(
                st[0].origin,
                Origin::Modified,
                "改过的文件要如实报 Modified"
            );
            assert_eq!(st[1].origin, Origin::Local);

            // 删掉 b.md：下一次同步补回（这是「本机层被误删」的自愈路径）。
            std::fs::remove_file(layer.join("b.md")).unwrap();
            sync_layer_with(upgraded);
            assert_eq!(std::fs::read_to_string(layer.join("b.md")).unwrap(), "乙2");
        });
    }

    /// 上游刷新写入本机层并改判来源；随后**内置同步不得把它顶回去**。
    ///
    /// 反向对照：去掉 `sync_layer_with` 里的 `from_upstream` 判据，第二条断言即红。
    #[test]
    fn 上游刷新不被内置同步顶回() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            let files: &[(&str, &str)] = &[("templates/a.md", "内置版")];
            sync_layer_with(files);

            let report = UpdateReport {
                fetched_at: clock::now_rfc3339(),
                commit: Some("d".repeat(40)),
                ..Default::default()
            };
            let written = apply_upstream(
                &[("templates/a.md".to_string(), "上游版".as_bytes().to_vec())],
                &report,
            );
            assert_eq!(written, vec!["templates/a.md".to_string()]);
            assert_eq!(
                std::fs::read_to_string(layer.join("templates/a.md")).unwrap(),
                "上游版"
            );
            assert_eq!(status_with(files)[0].origin, Origin::Upstream);

            // 即使绑定的内置内容与上游不同，也不得覆盖「来自上游」的副本。
            let other: &[(&str, &str)] = &[("templates/a.md", "内置版2")];
            sync_layer_with(other);
            assert_eq!(
                std::fs::read_to_string(layer.join("templates/a.md")).unwrap(),
                "上游版",
                "上游刷新的内容不得被内置同步顶回"
            );
        });
    }

    /// 记账损坏（人手工删了 `_meta.json` 或写坏它）不得让流程断掉：按空记账处理，
    /// 后果只是「已存在的文件一律视为人改过」——宁可少覆盖，也不静默丢人的修改。
    #[test]
    fn 记账损坏时按空记账处理() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            let files: &[(&str, &str)] = &[("a.md", "甲")];
            sync_layer_with(files);
            std::fs::write(layer.join(META_FILE), "{ 不是 JSON").unwrap();
            let r = sync_layer_with(files);
            assert_eq!(r.written, 0, "已有文件不得被重写");
            assert_eq!(r.kept, 1);
            assert_eq!(status_with(files)[0].origin, Origin::Modified);
        });
    }

    /// 首轮上下文段：给出可照做的路径与清单（缺了这些，模型的「按需 read_file」就没有落点）。
    #[test]
    fn 上下文段含路径与清单() {
        with_data_dir(|dir| {
            sync_layer();
            let s = context_section();
            let layer = dir.join(SNAPSHOT_DIR).to_string_lossy().replace('\\', "/");
            assert!(s.contains(&layer), "必须给出本机副本目录: {s}");
            assert!(s.contains(".specify/memory/constitution.md"), "{s}");
            assert!(s.contains(".specify/templates/"), "{s}");
            assert!(s.contains("workflow.md"), "{s}");
            for name in [
                "specify",
                "plan",
                "tasks",
                "implement",
                "converge",
                "bugfix",
            ] {
                assert!(s.contains(name), "阶段清单缺 {name}: {s}");
            }
            assert!(s.contains("/api/spec-kit/update"), "{s}");
            assert!(
                !s.contains('\\'),
                "段文里不得出现反斜杠路径（Windows 反斜杠在提示词里不可引用）: {s}"
            );
        });
    }

    /// 上下文段的注入判据挂在**模式指令**上：引用即注入，不引用即不注入。
    #[test]
    fn 注入判据看模式指令() {
        assert!(wanted_in_context("细则见首轮上下文「spec-kit 参考快照」段"));
        assert!(!wanted_in_context("你是一名只读模式智能体，只查证不改动"));
        // 真身也必须命中（默认模式指令就是这样引用的）。
        assert!(wanted_in_context(include_str!(
            "../resources/prompt/mode/default.md"
        )));
    }

    /// 真实上游刷新（联网用例，默认不跑）：`cargo test -p app --bins -- --ignored spec_kit`。
    ///
    /// 断言的是「拉下来的内容确实是五份模板且写进了本机层」，而不是与线上逐字比对
    /// （上游每天都在动，那会让用例变成随机红）。
    #[test]
    #[ignore]
    fn 真实上游刷新可写盘() {
        with_data_dir(|_dir| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let client = reqwest::Client::new();
            let report = rt.block_on(update_from_upstream(&client, RAW_BASE));
            assert!(
                report.failed.is_empty(),
                "有文件拉取失败: {:?}",
                report.failed
            );
            assert_eq!(report.written.len(), UPSTREAM_TEMPLATES.len());
            for rel in UPSTREAM_TEMPLATES {
                let body = std::fs::read_to_string(layer_dir().join(rel)).unwrap();
                assert!(body.len() > 200, "{rel} 内容过短");
            }
        });
    }
}
