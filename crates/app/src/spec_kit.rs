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

/// 自动检查上游的周期（秒）：6 小时。
///
/// 上游 spec-kit 更新频繁（新增模板字段、改指令措辞），快照不能长期冻结；但也不必分分钟去问。
/// 单次检查是**条件请求**（`If-None-Match`）：上游未变时只传回 304（几百字节），成本极低。
const AUTO_REFRESH_SECS: u64 = 6 * 3600;
/// 自动检查失败后的**首次**重试间隔（秒）。
///
/// 失败要比重试周期更快重来（链路是间歇性坏的，等满 6 小时太浪费），
/// 但不能拿去粘死网络——按失败次数指数退避（见 [`next_due_secs`]）直到周期上限。
const AUTO_RETRY_BASE_SECS: u64 = 600;
/// 自动检查的常驻循环**心跳**周期（秒）。
///
/// 比 [`AUTO_REFRESH_SECS`] 小得多是**有意**的：循环只回答「到期了没」，到期才真发请求。
/// 心跳快才能让「失败退避」在下一轮就地生效（否则退避完还要再等一整个 6 小时周期），
/// 同时让 `/api/health` 的停摆判据（`interval × 3` = 30 分钟）有实际意义。
///
/// 它在 `main.rs` 里同时是常驻任务的注册间隔（读数的 `interval_secs`）。
pub const AUTO_TICK_SECS: u64 = 600;
/// 距下次自动检查还有多少秒（0 = 现在就到期）。
///
/// 纯函数，便于堆测试钉住「何时该拉」而不必真联网（与 `model_catalog::needs_refresh` 同一取向）。
/// 三条判据：
/// - **从未检查过**（记账缺失：首次运行 / 旧版本升级上来）→ 立即到期：
///   用户装上就该拿到当时的上游快照，而不是等到下一个周期；
/// - 距上次检查已过一个完整周期 → 到期；
/// - 有失败：按失败次数指数退避（10min → 20min → 40min…），但不超过一个完整周期。
pub fn next_due_secs(now_unix: u64, last_checked_unix: Option<u64>, failures: u32) -> u64 {
    let Some(last) = last_checked_unix else {
        return 0; // 从未检查过：立即到期
    };
    let elapsed = now_unix.saturating_sub(last);
    if elapsed >= AUTO_REFRESH_SECS {
        return 0;
    }
    // 失败越多等得越久（10min → 20min → 40min…），但不超过一个完整周期。
    if failures > 0 {
        let shift = (failures - 1).min(8);
        let retry = AUTO_RETRY_BASE_SECS
            .saturating_mul(1u64 << shift)
            .min(AUTO_REFRESH_SECS);
        if elapsed >= retry {
            return 0;
        }
        return retry - elapsed;
    }
    AUTO_REFRESH_SECS - elapsed
}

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
    /// 上次拿到这份内容时上游给的 `ETag`（条件请求用，`If-None-Match`）。
    ///
    /// 缺失（老记账 / 上游没给）时下一次检查退化为无条件 GET，拿到 200 后补记。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
}

/// 自动检查上游的记账（`_meta.json` 的 `auto` 字段）。
///
/// 它回答四个问题：「上次什么时候去看的」「结果如何」「连着失败几次」「下次什么时候去」。
/// 持久化在磁盘上而不是只存内存：重启后不该把已经检查过的事实忘掉，更不该把失败退避清零
/// （那会让一个反复重启的进程变成对上游的暴力轮询）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutoState {
    /// 上次检查时刻（Unix 秒；取不到时钟时为 0）。
    #[serde(default)]
    last_checked_unix: u64,
    /// 上次检查的结论（对外读数的 `last_result`）。
    #[serde(default)]
    last_result: String,
    /// 连续失败次数（成功一次即归零）：退避与对外报警都读它。
    #[serde(default)]
    consecutive_failures: u32,
    /// 最近一次失败的原因（截断后），供排查。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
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
    /// 自动检查的记账（见 [`AutoState`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto: Option<AutoState>,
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
    /// **因「人改过」而拒绝覆盖**的文件（相对路径）。
    ///
    /// 自动检查无人看着，覆盖就变成静默的；因此人改过的那几份**永远不被上游顶掉**，
    /// 而是如实报在这里——「为什么我的模板没跟着上游更新」必须有一个可查的答案。
    pub kept_modified: Vec<String>,
    /// 条件请求命中 304 的文件（上游与本地拿到的同一个版本）。
    pub not_modified: Vec<String>,
    /// 刷新时的上游 commit（取不到为 `None`）。
    pub commit: Option<String>,
    /// 刷新时刻。
    pub fetched_at: String,
    /// 本机层目录。
    pub dir: String,
}

/// 自动检查的对外读数（`GET /api/spec-kit` 的 `auto` 段）。
#[derive(Debug, Clone, Serialize)]
pub struct AutoStatus {
    /// 检查周期（秒）。
    pub interval_secs: u64,
    /// 常驻心跳周期（秒）：即 `auto_refresh` 多久被叫一次。
    pub tick_secs: u64,
    /// 上次检查时刻（本地偏移 RFC3339）；从未检查过为 `None`。
    pub last_checked_at: Option<String>,
    /// 距下次检查还有多少秒（0 = 轮到它了）。
    pub next_due_secs: u64,
    /// 上次检查的结论：`updated` / `unchanged` / `kept_modified` / `failed`。
    pub last_result: Option<String>,
    /// 连续失败次数（成功一次即归零）。
    pub consecutive_failures: u32,
    /// 最近一次失败的原因（截断后）。
    pub last_error: Option<String>,
}

/// 自动检查的当前状态（读盘，不触发任何网络）。
pub fn auto_status() -> AutoStatus {
    let auto = load_meta().auto.unwrap_or_default();
    let last = (auto.last_checked_unix > 0).then_some(auto.last_checked_unix);
    AutoStatus {
        interval_secs: AUTO_REFRESH_SECS,
        tick_secs: AUTO_TICK_SECS,
        last_checked_at: last.and_then(unix_to_rfc3339),
        next_due_secs: next_due_secs(now_unix(), last, auto.consecutive_failures),
        last_result: (!auto.last_result.is_empty()).then_some(auto.last_result),
        consecutive_failures: auto.consecutive_failures,
        last_error: auto.last_error,
    }
}

/// Unix 秒 → 本地偏移 RFC3339（与落库口径一致，见 `clock`）。取不到时钟返回 `None`。
fn unix_to_rfc3339(secs: u64) -> Option<String> {
    use chrono::TimeZone as _;
    chrono::Local
        .timestamp_opt(secs as i64, 0)
        .single()
        .map(|dt| dt.to_rfc3339())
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
                            // 内置落盘不带上游 ETag：下一次自动检查对这个文件发无条件请求，
                            // 拿回 200/304 后自然补记（首次要拿到上游版本，本来就得真传一次）。
                            etag: None,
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

/// 一份模板的拉取结果。
enum Fetched {
    /// 上游给了新内容（含新 ETag，上游没给则为 `None`）。
    Body {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
    /// 条件请求命中 304：上游与本地拿到的那份**同一个版本**，无需重写。
    NotModified,
}

/// 从上游刷新模板（`POST /api/spec-kit/update` 的实现体：**无条件**全量拉一遍）。
///
/// **逐项独立成败**：五份模板各拉各的，失败的项保留旧内容并如实进 [`UpdateReport::failed`]，
/// 成功的项照常落盘——一次网络抖动不该让整次刷新归零（与「维护循环里单项失败不中止整轮」同一纪律）。
/// 每份另带 [`FETCH_ATTEMPTS`] 次重试，理由见该常量。
/// commit 取不到不算失败：模板内容才是主体，commit 只是出处记录。
pub async fn update_from_upstream(client: &reqwest::Client, base: &str) -> UpdateReport {
    refresh(client, base, false).await
}

/// 自动检查并刷新（常驻任务调它；也可手动触发同一路径）。
///
/// 与 [`update_from_upstream`] 的唯一区别是：**带条件请求**（`If-None-Match`）。
/// 上游未变时只传回 304，既不重写磁盘也不多传正文——这是「频繁检查但不折腾」的关键。
pub async fn auto_refresh(client: &reqwest::Client, base: &str) -> UpdateReport {
    refresh(client, base, true).await
}

/// [`update_from_upstream`] / [`auto_refresh`] 的共同实现体。
///
/// `conditional` = 真：带上记账里的 ETag 做条件请求（304 = 未变、跳过）；
/// 假（手动刷新）：无条件取全量（语义是「我要现在就重新对一遍」，即使上游未变）。
async fn refresh(client: &reqwest::Client, base: &str, conditional: bool) -> UpdateReport {
    let base = base.trim_end_matches('/');
    let meta_before = load_meta();
    let mut fetched: Vec<(String, Vec<u8>, Option<String>)> = Vec::new();
    let mut not_modified: Vec<String> = Vec::new();
    let mut report = UpdateReport {
        dir: layer_dir().to_string_lossy().into_owned(),
        fetched_at: clock::now_rfc3339(),
        ..Default::default()
    };
    for rel in UPSTREAM_TEMPLATES {
        let url = format!("{base}/{UPSTREAM_REPO}/{UPSTREAM_REF}/{rel}");
        let etag = if conditional {
            meta_before.files.get(*rel).and_then(|m| m.etag.clone())
        } else {
            None
        };
        match fetch_bytes(client, &url, etag.as_deref()).await {
            Ok(Fetched::Body { bytes, etag }) => {
                fetched.push(((*rel).to_string(), bytes, etag));
            }
            Ok(Fetched::NotModified) => not_modified.push((*rel).to_string()),
            Err(e) => {
                tracing::warn!(url = %url, "spec-kit 上游文件拉取失败: {e}");
                report.failed.push(((*rel).to_string(), e.to_string()));
            }
        }
    }
    // commit 只在真有内容要写时才去问：它只是出处记录，不值得为「一切都未变」多打一次 API
    // （GitHub 未认证调用有速率上限，且本机实测 api.github.com 有时整段超时）。
    if !fetched.is_empty() {
        report.commit = fetch_commit(client).await;
    } else if let Some(prev) = &meta_before.upstream {
        report.commit = prev.commit.clone();
    }
    let outcome = apply_upstream(&fetched, &report);
    report.written = outcome.written.clone();
    report.kept_modified = outcome.kept_modified.clone();
    report.not_modified = not_modified;
    record_auto(&outcome, &report);
    report
}

/// 写盘结果（[`apply_upstream`] 的产物）。
#[derive(Debug, Clone, Default)]
struct ApplyOutcome {
    written: Vec<String>,
    /// 因「人改过」而**拒绝覆盖**的文件（详见 [`apply_upstream`]）。
    kept_modified: Vec<String>,
    /// 因写盘失败而未能更新的文件。
    failed: usize,
}

/// 把已拉取到的内容写入本机层并更新记账。
///
/// **人改过的文件不覆盖**（2026-10-13 加，之前是无条件覆盖）：自动检查一旦跑起来，
/// 无人看着它，覆盖就变成静默的——用户手改的模板会在下一次周期被无提示地顶掉。
/// 判据与 [`sync_layer_with`] 同源：**指纹与记账一致**才算「这份还是宿主写的」，
/// 不一致就是人改过（或没记账）→ 跳过并如实报出。
///
/// 跳过时仍更新 **ETag**（但不更新 `sha`）：下一次条件请求直接命中 304，
/// 不必反复下载一份注定不写的正文；而 `sha` 不动使它继续保持「已改」的判定。
fn apply_upstream(
    fetched: &[(String, Vec<u8>, Option<String>)],
    report: &UpdateReport,
) -> ApplyOutcome {
    let dir = layer_dir();
    let mut out = ApplyOutcome::default();
    if !fetched.is_empty() {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!("spec-kit 本机层目录创建失败: {} ({e})", dir.display());
            return out;
        }
    }
    let mut meta = load_meta();
    for (rel, bytes, etag) in fetched {
        let path = dir.join(rel);
        // 「这份还是宿主写的吗」：指纹与记账一致才行；本机层没有该文件（首次落盘）算作可写。
        let existing = std::fs::read(&path).ok();
        let untouched = match (&existing, meta.files.get(rel)) {
            (Some(cur), Some(m)) => m.sha == fingerprint(cur),
            (None, _) => true,
            // 有文件但没记账（人手工放进去的）→ 不能覆盖。
            (Some(_), None) => false,
        };
        if !untouched {
            if let Some(m) = meta.files.get_mut(rel) {
                m.etag = etag.clone();
            }
            out.kept_modified.push(rel.clone());
            continue;
        }
        match write_file(&path, bytes) {
            Ok(()) => {
                meta.files.insert(
                    rel.clone(),
                    FileMeta {
                        origin: "upstream".to_string(),
                        sha: fingerprint(bytes),
                        etag: etag.clone(),
                    },
                );
                out.written.push(rel.clone());
            }
            Err(e) => {
                tracing::warn!("spec-kit 上游内容写盘失败: {rel} ({e})");
                out.failed += 1;
            }
        }
    }
    if !out.written.is_empty() {
        meta.upstream = Some(UpstreamPin {
            repo: UPSTREAM_REPO.to_string(),
            reference: UPSTREAM_REF.to_string(),
            commit: report.commit.clone(),
            fetched_at: report.fetched_at.clone(),
        });
    }
    meta.version = 1;
    save_meta(&meta);
    out
}

/// 把本次检查的结论记进记账（`_meta.json` 的 `auto`），供退避与对外读数使用。
///
/// 结论口径（对外 `last_result`）：
/// - `updated`：写进过至少一份新内容；
/// - `unchanged`：一份都没变（304 或内容相同）；
/// - `kept_modified`：上游有更新但**全部被「人改过」拦下**；
/// - `failed`：还有失败项（部分失败也记 `failed`，具体名单在响应的 `failed` 里）。
fn record_auto(outcome: &ApplyOutcome, report: &UpdateReport) {
    let result = if !report.failed.is_empty() {
        "failed"
    } else if !outcome.written.is_empty() {
        "updated"
    } else if !outcome.kept_modified.is_empty() {
        "kept_modified"
    } else {
        "unchanged"
    };
    let mut meta = load_meta();
    let auto = meta.auto.get_or_insert_with(AutoState::default);
    auto.last_checked_unix = now_unix();
    auto.last_result = result.to_string();
    if report.failed.is_empty() {
        auto.consecutive_failures = 0;
        auto.last_error = None;
    } else {
        auto.consecutive_failures = auto.consecutive_failures.saturating_add(1);
        auto.last_error = report
            .failed
            .first()
            .map(|(rel, err)| crate::text::truncate_chars(&format!("{rel}: {err}"), 200));
    }
    meta.version = 1;
    save_meta(&meta);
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
/// `etag` 为 `Some` 时发条件请求（`If-None-Match`）。
async fn fetch_bytes(
    client: &reqwest::Client,
    url: &str,
    etag: Option<&str>,
) -> anyhow::Result<Fetched> {
    let mut last: Option<anyhow::Error> = None;
    for attempt in 0..FETCH_ATTEMPTS {
        if attempt > 0 {
            let wait = RETRY_BACKOFF_SECS * (1 << (attempt - 1));
            tracing::debug!(attempt, wait_secs = wait, url = %url, "spec-kit 上游文件下载失败，稍后重试");
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        }
        match fetch_once(client, url, etag).await {
            Ok(r) => return Ok(r),
            Err(e) => {
                tracing::warn!(attempt = attempt + 1, url = %url, "spec-kit 上游文件下载失败: {e}");
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("下载失败（无错误详情）")))
}

/// 单次下载（一次 HTTP 请求）。`etag` 非空时发条件请求，命中 304 返回 [`Fetched::NotModified`]。
async fn fetch_once(
    client: &reqwest::Client,
    url: &str,
    etag: Option<&str>,
) -> anyhow::Result<Fetched> {
    let mut req = client
        .get(url)
        .header("User-Agent", "coder-spec-kit-updater")
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS));
    if let Some(tag) = etag {
        req = req.header("If-None-Match", tag);
    }
    let resp = req.send().await?;
    // 304 必须在 `is_success()` 之前判：`not_modified()` 不是 2xx，
    // 先判成功会把它归到「上游异常」而白白重试三次。
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(Fetched::NotModified);
    }
    if !resp.status().is_success() {
        anyhow::bail!("上游返回 {}", resp.status());
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_FILE_BYTES as u64 {
            anyhow::bail!("响应体过大（{len} 字节 > {MAX_FILE_BYTES}）");
        }
    }
    // ETag 要在取 body 之前读：`bytes()` 会消费响应。
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_FILE_BYTES {
        anyhow::bail!("响应体过大（{} 字节）", bytes.len());
    }
    if bytes.is_empty() {
        anyhow::bail!("响应体为空");
    }
    Ok(Fetched::Body {
        bytes: bytes.to_vec(),
        etag,
    })
}

/// 当前 Unix 秒（与 [`next_due_secs`] 同一口径）。
fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 常驻任务的一轮：**到期就检查上游，未到期什么也不做**。
///
/// 这是「自动更新」的入口，由 `main.rs::spawn_spec_kit_refresh` 每 [`AUTO_TICK_SECS`] 调一次。
/// 返回 `None` = 本轮未到期（未发任何网络请求）；`Some(report)` = 真检查了一次。
///
/// 三件事必须同时成立，否则自动化会变味：
/// - **不折腾**：未到期直接返回；到期也只发条件请求，上游未变就只回 304；
/// - **不骚扰上游**：失败后按 [`next_due_secs`] 指数退避，不每轮重试；
/// - **不静默覆盖**：人改过的文件拒续覆盖并如实报出（见 [`apply_upstream`]）。
pub async fn auto_refresh_if_due(client: &reqwest::Client, base: &str) -> Option<UpdateReport> {
    let auto = load_meta().auto.unwrap_or_default();
    let last = (auto.last_checked_unix > 0).then_some(auto.last_checked_unix);
    if next_due_secs(now_unix(), last, auto.consecutive_failures) > 0 {
        return None;
    }
    let report = auto_refresh(client, base).await;
    tracing::info!(
        written = report.written.len(),
        not_modified = report.not_modified.len(),
        kept_modified = report.kept_modified.len(),
        failed = report.failed.len(),
        commit = report.commit.as_deref().unwrap_or("未取到"),
        "spec-kit 自动检查完成"
    );
    Some(report)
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
            let outcome = apply_upstream(
                &[(
                    "templates/a.md".to_string(),
                    "上游版".as_bytes().to_vec(),
                    Some("\"etag-1\"".to_string()),
                )],
                &report,
            );
            assert_eq!(
                outcome.written,
                vec!["templates/a.md".to_string()],
                "本机层这份还是宿主写的（指纹一致），应可写入"
            );
            assert!(outcome.kept_modified.is_empty());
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

    /// **自动检查不得覆盖人改过的文件**（2026-10-13 新增，自动化之前的关键前提）。
    ///
    /// 之前 `apply_upstream` 是无条件覆盖：一旦自动检查跑起来，用户手改的模板会在下一个
    /// 周期被无提示地顶掉——而自动化的本质就是「没人在旁边看着」。
    /// 反向对照（已实测会红）：去掉 `apply_upstream` 里的 `untouched` 判据，
    /// 第一条断言（文件内容）与第二条（kept_modified 名单）同时变红。
    #[test]
    fn 自动检查不覆盖人改过的文件() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            let files: &[(&str, &str)] = &[("templates/a.md", "初始版")];
            sync_layer_with(files);
            let report = UpdateReport {
                fetched_at: clock::now_rfc3339(),
                ..Default::default()
            };

            // 人改过它。
            std::fs::write(layer.join("templates/a.md"), "人改的").unwrap();
            let outcome = apply_upstream(
                &[(
                    "templates/a.md".to_string(),
                    "上游新版".as_bytes().to_vec(),
                    Some("\"etag-new\"".to_string()),
                )],
                &report,
            );
            assert_eq!(
                std::fs::read_to_string(layer.join("templates/a.md")).unwrap(),
                "人改的",
                "人改过的文件不得被自动检查覆盖"
            );
            assert_eq!(
                outcome.kept_modified,
                vec!["templates/a.md".to_string()],
                "被拦下的文件必须如实报出（否则用户看不出「为什么没跟着更新」）"
            );
            assert!(outcome.written.is_empty());

            // 但 ETag 要记下来：下一次条件请求直接命中 304，不必反复下载一份注定不写的正文。
            // 而 `sha` 保持旧值，使「已改」的判定不被自己抹掉。
            let meta = load_meta();
            assert_eq!(
                meta.files
                    .get("templates/a.md")
                    .and_then(|m| m.etag.clone()),
                Some("\"etag-new\"".to_string()),
                "跳过写入仍应记录新 ETag"
            );
            assert_eq!(
                status_with(files)[0].origin,
                Origin::Modified,
                "仍应报「已改」"
            );
        });
    }

    /// 本机层没记账的文件（人手工放进来的）同样不得被覆盖——
    /// 它连「宿主写过」这一前提都没有，属于最应保守对待的一类。
    #[test]
    fn 手工放入的文件不被覆盖() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            std::fs::create_dir_all(layer.join("templates")).unwrap();
            std::fs::write(layer.join("templates/a.md"), "我手放的").unwrap();
            let outcome = apply_upstream(
                &[(
                    "templates/a.md".to_string(),
                    "上游版".as_bytes().to_vec(),
                    None,
                )],
                &UpdateReport::default(),
            );
            assert_eq!(
                std::fs::read_to_string(layer.join("templates/a.md")).unwrap(),
                "我手放的"
            );
            assert_eq!(outcome.kept_modified.len(), 1);
        });
    }

    /// 到期与退避的判据（纯函数，不联网）。
    ///
    /// 三条：从未检查过 → 立即到期；满周期 → 到期；有失败 → 指数退避但不超过周期。
    #[test]
    fn 到期与退避判据() {
        let t = 1_000_000u64;
        // 从未检查过：立即到期（新装就该先把上游对一遍，而不是干等一个周期）。
        assert_eq!(next_due_secs(t, None, 0), 0);
        // 刚检查完：还差将近一个周期。
        assert_eq!(
            next_due_secs(t, Some(t), 0),
            AUTO_REFRESH_SECS,
            "刚检查完应距下个周期还有整段时长"
        );
        // 满周期（含超过）：到期。
        assert_eq!(next_due_secs(t, Some(t - AUTO_REFRESH_SECS), 0), 0);
        assert_eq!(next_due_secs(t, Some(t - AUTO_REFRESH_SECS * 3), 0), 0);
        // 有失败：按次数退避（10min → 20min → 40min）。
        assert_eq!(
            next_due_secs(t, Some(t), 1),
            AUTO_RETRY_BASE_SECS,
            "一次失败后应 10 分钟就重试，而不是等满 6 小时"
        );
        assert_eq!(next_due_secs(t, Some(t), 2), AUTO_RETRY_BASE_SECS * 2);
        assert_eq!(next_due_secs(t, Some(t), 3), AUTO_RETRY_BASE_SECS * 4);
        // 很多次失败：封顶在一个完整周期（不会退避到超过周期，那会让恢复变成等很久）。
        assert_eq!(next_due_secs(t, Some(t), 20), AUTO_REFRESH_SECS);
        // 退避时间已过：到期。
        assert_eq!(next_due_secs(t, Some(t - AUTO_RETRY_BASE_SECS), 1), 0);
        // 时钟回拨（last 在未来）不得 panic，也不得永远不到期。
        assert_eq!(next_due_secs(t, Some(t + 999), 0), AUTO_REFRESH_SECS);
    }

    /// 自动检查的记账要落盘并回读得到（重启后不该忘记「已检查过」与失败退避）。
    #[test]
    fn 自动检查记账落盘() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            sync_layer_with(&[("templates/a.md", "内置版")]);
            let report = UpdateReport {
                fetched_at: clock::now_rfc3339(),
                failed: vec![("templates/b.md".to_string(), "链路断了".to_string())],
                ..Default::default()
            };
            let outcome = apply_upstream(
                &[(
                    "templates/a.md".to_string(),
                    "上游版".as_bytes().to_vec(),
                    None,
                )],
                &report,
            );
            record_auto(&outcome, &report);

            let st = auto_status();
            assert_eq!(
                st.last_result.as_deref(),
                Some("failed"),
                "有失败项就记 failed"
            );
            assert_eq!(st.consecutive_failures, 1);
            assert!(st
                .last_error
                .as_deref()
                .unwrap_or_default()
                .contains("链路断了"));
            assert!(st.last_checked_at.is_some(), "应记下检查时刻");
            assert_eq!(st.interval_secs, AUTO_REFRESH_SECS);
            assert_eq!(st.tick_secs, AUTO_TICK_SECS);
            assert!(layer.join(META_FILE).is_file(), "记账必须真的落盘");

            // 成功一次就把连续失败清零（否则一次抖动会永久拖慢后续所有检查）。
            let ok_report = UpdateReport {
                fetched_at: clock::now_rfc3339(),
                ..Default::default()
            };
            let ok_outcome = apply_upstream(
                &[(
                    "templates/a.md".to_string(),
                    "上游版2".as_bytes().to_vec(),
                    None,
                )],
                &ok_report,
            );
            record_auto(&ok_outcome, &ok_report);
            let st2 = auto_status();
            assert_eq!(st2.consecutive_failures, 0);
            assert_eq!(st2.last_result.as_deref(), Some("updated"));
            assert_eq!(
                st2.next_due_secs, AUTO_REFRESH_SECS,
                "刚成功过，应等一个周期"
            );
        });
    }

    /// 空入参不写盘、不报错（`auto_refresh` 在「全部 304」时就是这条路径）。
    #[test]
    fn 空入参不写盘() {
        with_data_dir(|_| {
            let out = apply_upstream(&[], &UpdateReport::default());
            assert!(out.written.is_empty() && out.kept_modified.is_empty());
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

    /// 交付终态纪律：默认指令与细则必须同口径（用户明确要求的行为面的机械守护）。
    ///
    /// 断言关键词而不是整句：措辞会随版本演进，**纪律本身**才是契约——
    /// 「一次做到交付终态 / 阶段边界不设批准门 / 不得用正文反问把决定权交回 / 提问只走卡片」
    /// 这四条里删掉任一处，该纪律就出现缺口（用户报的症状正是「半途停下来反问」）。
    ///
    /// 反向对照（已实测会红）：删掉 `default.md` 里的「交付终态」四字，第一条断言即红。
    #[test]
    fn 交付终态纪律在指令与细则里可核对() {
        let default_md = include_str!("../resources/prompt/mode/default.md");
        for needle in [
            "交付终态",
            "人工批准门",
            "需要我继续做",
            "ask_user_question",
        ] {
            assert!(
                default_md.contains(needle),
                "默认指令缺交付纪律关键词「{needle}」——该纪律被删或改走了口径"
            );
        }
        // 总纲与指令同口径（阶段边界、结束方式）。
        let workflow = embedded("workflow.md").expect("workflow.md 必须在快照里");
        for needle in ["交付终态", "批准门", "要不要继续"] {
            assert!(
                workflow.contains(needle),
                "workflow.md 与指令不同口径，缺「{needle}」"
            );
        }
        // 命令正文：最容易误停的两处各自写明（就地提醒，不重复定义判据）。
        let implement = embedded("commands/implement.md").expect("implement.md 必须在快照里");
        assert!(
            implement.contains("不要停在阶段边界"),
            "implement.md 缺「不在阶段边界停下询问」的纪律"
        );
        let converge = embedded("commands/converge.md").expect("converge.md 必须在快照里");
        assert!(
            converge.contains("收尾即交付"),
            "converge.md 缺「收敛通过即交付」的纪律"
        );
    }

    /// 真实上游刷新（联网用例，默认不跑）：`cargo test -p app --bins -- --ignored spec_kit`。
    ///
    /// 断言的是「拉下来的内容确实是五份模板且写进了本机层」，而不是与线上逐字比对
    /// （上游每天都在动，那会让用例变成随机红）。
    ///
    /// 同时覆盖**条件请求**这条自动检查的命脉：先无条件拉一遍（拿回 ETag），
    /// 紧接着再用 `auto_refresh` 对一次——上游未变，应当**全部命中 304**、一份也不重写。
    /// 这条也能抓住「ETag 没落盘」与「304 被当成失败重试」这两个易错点。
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
            // 条件请求：ETag 已落盘，第二次应对全部命中 304。
            let meta = load_meta();
            for rel in UPSTREAM_TEMPLATES {
                assert!(
                    meta.files
                        .get(*rel)
                        .and_then(|m| m.etag.as_deref())
                        .is_some(),
                    "{rel} 未记下 ETag（条件请求会退化为每次全量下载）"
                );
            }
            let second = rt.block_on(auto_refresh(&client, RAW_BASE));
            assert!(
                second.failed.is_empty(),
                "第二次检查不应有失败（304 不是错误）: {:?}",
                second.failed
            );
            assert_eq!(
                second.not_modified.len(),
                UPSTREAM_TEMPLATES.len(),
                "上游刚拉过，应全部命中 304；实际: not_modified={:?} written={:?}",
                second.not_modified,
                second.written
            );
            assert!(second.written.is_empty(), "304 不应重写任何文件");
            // 记账应跟上：结论是 unchanged，且没有失败累加。
            assert_eq!(auto_status().consecutive_failures, 0);
            assert_eq!(auto_status().last_result.as_deref(), Some("unchanged"));
        });
    }
}
