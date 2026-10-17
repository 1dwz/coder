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

use std::collections::{BTreeMap, BTreeSet};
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
/// 上游**网页抓取面**基址（`tree-commit-info` 与 `releases/latest` 都挂在它下面）。
///
/// 为什么不用 `api.github.com`（2026-10-17 实测）：未认证配额 60/h 已被别的进程用尽，
/// 该域名对本机返回 403 `API rate limit exceeded`，于是 commit 永远取不到、还每次都白打一次。
/// 网页抓取面不消耗 API 配额（见 `research.md` R1/R5）。
pub const WEB_BASE: &str = "https://github.com";
/// `tree-commit-info` 响应体上限：实测 `main/templates` 18 KB，根清单 330 KB（不请求它）。
/// 取 512 KB 留足余量，同时挡住「反代返回整站页面」这类异常响应。
const MAX_MANIFEST_BYTES: usize = 512 * 1024;
/// 上游可自动纳入的模板名长度上限（正常名字 20 字符上下；这个值只防异常长的条目）。
const MAX_TEMPLATE_NAME_CHARS: usize = 128;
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

/// 上游 `templates/` 的**内置下限**清单：这五份随 coder 版本发布，永远在刷新面里。
///
/// 用固定清单而不是「列出上游 `templates/` 目录」：前者只依赖 raw 文件，不依赖任何目录列举；
/// 模板集合在 spec-kit 里是稳定的五份。
///
/// **它不再是刷新面的全部**（2026-10-17 改）：上游新增的 `templates/*.md` 会由
/// [`refresh_surface`] 合并进刷新面并自动纳入。本常量现在的语义是「即使上游清单探测失败，
/// 也一定能跟着走的五份」——是下限，不是上限。新增内置模板仍需要一次代码改动（要进 `FILES`）。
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
    /// 写下这份内容时，上游清单里该路径的 `oid`（= 最后触及该路径的 commit）。
    ///
    /// 与 `sha` 分工明确：`sha` 说「磁盘上这份还是不是宿主写的」（本地事实），
    /// `oid` 说「上游此刻是哪一版」（远端事实）。两者都要，才能区分
    /// 「没人动」「本地改了」「上游改了」「两边都改了」四种状态（见 [`fetch_reason`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oid: Option<String>,
}

/// 自动检查上游的记账（`_meta.json` 的 `auto` 字段）。
///
/// 它回答四个问题：「上次什么时候去看的」「结果如何」「连着失败几次」「下次什么时候去」；
/// 2026-10-17 起另加「跟到上游哪一版、每份对应哪个上游指针、上游新增/消失了什么」。
/// 持久化在磁盘上而不是只存内存：重启后不该把已经检查过的事实忘掉，更不该把失败退避清零
/// （那会让一个反复重启的进程变成对上游的暴力轮询）。
///
/// **新增字段全部 `#[serde(default)]`**：老记账（或损坏后重建的空记账）读回来是默认值 ——
/// 「没有指针」的后果只是下一轮多拉一遍，那是安全方向（见 `记账损坏时按空记账处理`）。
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
    /// 最近一次 release 的版本号（去掉 `v` 前缀，如 `1.2.1`）；取不到保留旧值。
    ///
    /// 来源是 `HEAD {WEB_BASE}/{repo}/releases/latest` 的 **302 `Location`**（实测零正文、无 ETag）。
    /// 它只是对外的「跟到哪一版」读数，**不参与**成功/失败判定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    upstream_version: Option<String>,
    /// 上游目录清单的 `ETag`（条件请求用；清单未变时只回 304）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest_etag: Option<String>,
    /// 上游逐文件指针表（相对路径 → `oid`）的内容指纹（对外读数 `manifest`）。
    ///
    /// 它是「上游刷新面此刻是什么」的一句话摘要：内容变了指纹就变，人不必逐个比对 `oids`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest_digest: Option<String>,
    /// 上游逐文件指针表（相对路径 → `oid`）。
    ///
    /// `oid` 实测 = **最后触及该路径的 commit**（不是 blob sha）：与
    /// `commits/<ref>/<path>.atom` 的首条 commit 逐字一致。拿它做「这份改过没有」的判据。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    oids: BTreeMap<String, String>,
    /// 被**自动纳入**刷新面的模板（上游新增、本地由本特性写入）。
    ///
    /// 只记「成功写盘」的：一份下载失败的文件不该在下轮被当成「已在刷新面里」而跳过重试。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    adopted: BTreeSet<String>,
    /// 上游清单里已消失、但本地副本**保留未删**的自动纳入文件。
    ///
    /// 删除是不可逆动作，周期任务不自动做：只如实报出，由人决定。人若真删了本地副本，
    /// 下一轮它会从 `retired` 里消失（见 [`refresh`]）。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    retired: BTreeSet<String>,
    /// 目录清单探测失败 ⇒「不知道有没有漂移」。
    ///
    /// 它 **不**意味着刷新停了（逐文件条件请求照旧），也不进 `/api/health` 的降级判据：
    /// 未文档化端点（`tree-commit-info`）随时可能变，那属于「信息缺失」而非「服务坏了」。
    #[serde(default)]
    drift_unknown: bool,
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

impl Meta {
    /// 某份文件的上游指针（`auto.oids` 的投影；未探测过为 `None`）。
    ///
    /// 抽出来是为了让 `status` / `status_with` 共用同一处取值——两处各读一次字段，
    /// 将来 `oids` 挪位置就会有一处静默变成 `None`。
    fn upstream_oid(&self, rel: &str) -> Option<String> {
        self.auto.as_ref().and_then(|a| a.oids.get(rel)).cloned()
    }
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
    /// 这份本机层副本对应哪个上游指针（`oid` = 最后触及该路径的 commit）。
    ///
    /// 它回答「这份跟哪个上游版本对得上」——`origin` 只说「谁写的」，说不了「新不新」。
    /// 上游清单探测失败或从未探测过时为 `None`（**不是**「与上游一致」）。
    pub upstream_oid: Option<String>,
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
    /// 刷新时的上游 commit（**本版起通常为 `None`**）。
    ///
    /// 2026-10-17 起不再向 `api.github.com` 查 commit（该域名未认证配额在本机被用尽，实测 403）：
    /// 「跟到哪一版」改由 `AutoState::upstream_version`（release tag）与逐文件 `oids` 回答，
    /// 它们比一个取不到的 commit 更可靠。字段本身保留（对外 JSON 契约不删键、老记账要能读回）。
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
    /// 跟到的上游版本号（`1.2.1`）；从未取到为 `None`。
    pub upstream_version: Option<String>,
    /// 上游逐文件指针表的指纹（`<hash>:<条目数>`）；从未探测成功为 `None`。
    pub manifest: Option<String>,
    /// 被自动纳入刷新面的模板（相对路径，按名称排序）。
    pub adopted: Vec<String>,
    /// 上游清单里已消失、本地仍保留的自动纳入文件（相对路径，按名称排序）。
    pub retired: Vec<String>,
    /// 目录清单探测失败 ⇒「不知道有没有漂移」（与 `last_result` 分工：后者说做了什么，前者说知不知道）。
    pub drift_unknown: bool,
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
        upstream_version: auto.upstream_version,
        manifest: auto.manifest_digest,
        adopted: auto.adopted.into_iter().collect(),
        retired: auto.retired.into_iter().collect(),
        drift_unknown: auto.drift_unknown,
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
///
/// 覆盖面 = 内嵌表 ∪ 自动纳入的模板：后者不在内嵌表里，但必须能被读出来，
/// 否则 `auto.adopted` 报了一个名字、`files[]` 里却找不到它——两处读数自相矛盾。
pub fn status() -> Vec<FileStatus> {
    let mut out = status_with(FILES);
    let meta = load_meta();
    let dir = layer_dir();
    for rel in meta
        .auto
        .as_ref()
        .map(|a| a.adopted.iter())
        .into_iter()
        .flatten()
    {
        if out.iter().any(|s| s.path == *rel) {
            continue;
        }
        let (origin, bytes) = match std::fs::read(dir.join(rel)) {
            Ok(body) => (origin_of(&meta, rel, &body), body.len()),
            // 已采纳但本地没了：如实报「已改」——它根本没有内嵌副本可回落。
            Err(_) => (Origin::Modified, 0),
        };
        out.push(FileStatus {
            path: rel.clone(),
            origin,
            bytes,
            upstream_oid: meta.upstream_oid(rel),
        });
    }
    out
}

/// 一份内容的来源判定（**唯一实现**）：指纹与记账一致才算「宿主写的」，否则一律「已改」。
///
/// `origin` 只区分宿主写的那份来自内嵌（`builtin`）还是上游（`upstream`），不影响判定本身。
fn origin_of(meta: &Meta, rel: &str, body: &[u8]) -> Origin {
    match meta.files.get(rel) {
        Some(m) if m.sha == fingerprint(body) => {
            if m.origin == "upstream" {
                Origin::Upstream
            } else {
                Origin::Local
            }
        }
        // 没记账（人手工放入）或指纹不符（人改过）：都按「已改」如实报出。
        _ => Origin::Modified,
    }
}

/// 刷新面（**唯一实现**）：内置五份 ∪ 自动纳入的模板，按名称排序。
///
/// 它回答「这一轮要跟哪些文件」，与「宿主保证有哪些文件」（[`FILES`]）是两件事：
/// 前者是运行期集合（可被上游改变），后者是编译期集合（随版本发布）。
///
/// 内置五份是**下限**：上游清单探测失败时 `adopted` 可能为空，但内置五份照旧跟，
/// 不能因为探测坏了就让模板停止更新。
fn refresh_surface(meta: &Meta) -> BTreeSet<String> {
    let mut surface: BTreeSet<String> = UPSTREAM_TEMPLATES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if let Some(auto) = &meta.auto {
        surface.extend(auto.adopted.iter().cloned());
    }
    surface
}

/// 上游某个条目能不能被自动纳入刷新面（**唯一实现**）。
///
/// 上游 `templates/` 顶层实测还有 `commands`（目录）与 `vscode-settings.json`（非 md），
/// 两者都必须挡在外面。判据全部是**形态**门（不看内容）：拿到的只是名字，
/// 「这份该不该进流程」这种语义判断无法机械完成，因此只保证不会写出危险路径。
fn is_adoptable_template(name: &str) -> bool {
    // 必须是单个路径段的 `.md`：`templates/<名>.md` 之外一律不认。
    let Some(stem) = name.strip_suffix(".md") else {
        return false;
    };
    if stem.is_empty() || stem.len() > MAX_TEMPLATE_NAME_CHARS {
        return false;
    }
    // 单段：不含路径分隔符、不含 `..`、不以 `.` 开头（隐藏文件与 `.`/`..` 本身）。
    if stem.contains('/') || stem.contains('\\') || stem.contains("..") || stem.starts_with('.') {
        return false;
    }
    // 控制字符 / Windows 保留字符：写盘会失败或写出意料之外的路径。
    if stem
        .chars()
        .any(|c| c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return false;
    }
    // 不得与内置的**不可刷新**文件同名：一次目录误报就能把出处记录本身覆盖掉。
    !NON_REFRESHABLE_FILES.contains(&name)
}

/// 内置但**不得**被上游刷新覆盖的文件名（即便上游真出现了同名文件）。
const NON_REFRESHABLE_FILES: &[&str] = &["UPSTREAM.json", "README.md", "LICENSE"];

/// 这一份要不要下载、以及为什么要下载（**唯一实现**，纯函数便于单测）。
///
/// 五条判据（缺一就得下载）：
/// - `force_full`（手动刷新）→ 无条件重下；
/// - 本地没有该文件 → 下载（含「刷新面新增」与「被误删」两种，都自愈）；
/// - 本地被改过 → **不下载**（`apply_upstream` 反正会拦；提前跳过省一次注定不写的请求），
///   但上游也变了时要如实报出——否则用户看不出「为什么我的模板没跟着更新」；
/// - 上游指针变了（含「从未记录过指针」）→ 下载；
/// - 其余 → 跳过。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FetchReason {
    /// 手动刷新：无条件对一遍。
    ForceFull,
    /// 刷新面新增、本地没有：自动纳入要下载。
    NewFile,
    /// 本地曾经有、现在没了：误删自愈。
    Missing,
    /// 本地被改过且上游也变了：跳过下载，但要报进 `kept_modified`。
    LocalModifiedUpstreamChanged,
    /// 本地被改过、上游未变：跳过，不报（本轮没有新内容被拦下）。
    LocalModified,
    /// 上游指针变了。
    PointerChanged,
    /// 指针未变、本地完好：本轮跳过。
    Unchanged,
}

impl FetchReason {
    /// 这一份本轮要不要真发请求。
    fn needs_download(self) -> bool {
        matches!(
            self,
            Self::ForceFull | Self::NewFile | Self::Missing | Self::PointerChanged
        )
    }

    /// 跳过但需要提示「上游有更新、被你的修改拦住」的那一档。
    fn report_kept(self) -> bool {
        matches!(self, Self::LocalModifiedUpstreamChanged)
    }
}

/// 判定单份文件的下载理由（见 [`FetchReason`]）。
///
/// `recorded` 是记账（判断「本地这份还是宿主写的吗」），`local` 是本机层现状，
/// `upstream_oid` 是上游清单给的指针，`manifest_known` = 本轮清单探测是否成功，
/// `force_full` = 手动刷新。
///
/// **清单探测失败时按「不知道」保守处理**：把每一份都当成「指针变了」→ 发条件请求
/// （带 ETag，多数回 304，成本仍然极低）。这是既有行为，探测坏了不能连带把同步停掉。
fn fetch_reason(
    recorded: Option<&FileMeta>,
    local: Option<&[u8]>,
    upstream_oid: Option<&str>,
    manifest_known: bool,
    force_full: bool,
) -> FetchReason {
    if force_full {
        return FetchReason::ForceFull;
    }
    let Some(local) = local else {
        return match recorded {
            // 记账里从没有过它 ⇒ 刷新面新增（上游新加的模板 / 首次跑）。
            None => FetchReason::NewFile,
            // 记账说宿主写过、磁盘上却没有 ⇒ 被误删，自愈。
            Some(_) => FetchReason::Missing,
        };
    };
    // 「本地被改过」与「上游指针变了」是两件独立的事：前者决定要不要下载，后者决定要不要提示。
    let untouched = recorded.is_some_and(|m| m.sha == fingerprint(local));
    let pointer_changed =
        !manifest_known || recorded.and_then(|m| m.oid.as_deref()) != upstream_oid;
    if !untouched {
        return if pointer_changed && manifest_known {
            FetchReason::LocalModifiedUpstreamChanged
        } else {
            FetchReason::LocalModified
        };
    }
    if pointer_changed {
        FetchReason::PointerChanged
    } else {
        FetchReason::Unchanged
    }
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
                    let origin = origin_of(&meta, rel, &bytes);
                    FileStatus {
                        path: (*rel).to_string(),
                        origin,
                        bytes: bytes.len(),
                        upstream_oid: meta.upstream_oid(rel),
                    }
                }
                Err(_) => FileStatus {
                    path: (*rel).to_string(),
                    origin: Origin::Embedded,
                    bytes: body.len(),
                    upstream_oid: meta.upstream_oid(rel),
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
                            // 同理不带上游指针：这份来自内嵌（随版本发布），不是上游下载的。
                            oid: None,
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
/// **逐项独立成败**：每份模板各拉各的，失败的项保留旧内容并如实进 [`UpdateReport::failed`]，
/// 成功的项照常落盘——一次网络抖动不该让整次刷新归零（与「维护循环里单项失败不中止整轮」同一纪律）。
/// 每份另带 [`FETCH_ATTEMPTS`] 次重试，理由见该常量。
pub async fn update_from_upstream(client: &reqwest::Client, base: &str) -> UpdateReport {
    refresh(client, base, WEB_BASE, false).await
}

/// 自动检查并刷新（常驻任务调它）。
///
/// 与 [`update_from_upstream`] 的区别：**先探测再决定拉什么**（`conditional`）。
/// 探测命中 304 且本地完好时一份文件都不拉；上游有变化时也只拉变了的那几份。
pub async fn auto_refresh(client: &reqwest::Client, base: &str) -> UpdateReport {
    refresh(client, base, WEB_BASE, true).await
}

/// 两个探测的基址与文件基址**分开注入**的版本（测试专用）。
///
/// 生产里文件来自 `raw.githubusercontent.com`、探测来自 `github.com`，是两个域名；
/// 桩服务器只有一个，所以测试要把两者都指向它。生产入口由上面两个函数固定为真实域名，
/// 这个入口只在 `#[cfg(test)]` 下存在——**不给生产留「能把探测指向任意域名」的口子**。
#[cfg(test)]
async fn auto_refresh_at(client: &reqwest::Client, raw_base: &str, web_base: &str) -> UpdateReport {
    refresh(client, raw_base, web_base, true).await
}

/// 一份待写入的文件（拉取结果 + 它的上游指针）。
struct FetchedFile {
    rel: String,
    bytes: Vec<u8>,
    etag: Option<String>,
    /// 上游清单里该路径的指针（清单探测失败时为 `None`）。
    oid: Option<String>,
}

/// [`update_from_upstream`] / [`auto_refresh`] 的共同实现体。
///
/// `conditional` = 真：先探测上游清单（条件请求），再按 [`fetch_reason`] 决定每份拉不拉；
/// 假（手动刷新）：跳过判定，无条件把刷新面内每一份都取一遍（语义是「我要现在就重新对一遍」）。
///
/// 顺序是**先探测、后对账、再下载**——这既是常态成本下降的来源（上游没变时零文件请求），
/// 也是漂移侦测（集合新增/消失）唯一的接入点。
async fn refresh(
    client: &reqwest::Client,
    raw_base: &str,
    web_base: &str,
    conditional: bool,
) -> UpdateReport {
    let raw_base = raw_base.trim_end_matches('/');
    let mut meta = load_meta();
    let mut report = UpdateReport {
        dir: layer_dir().to_string_lossy().into_owned(),
        fetched_at: clock::now_rfc3339(),
        ..Default::default()
    };
    let mut fetched: Vec<FetchedFile> = Vec::new();
    let mut not_modified: Vec<String> = Vec::new();

    // ---- ① 探测上游清单（集合 + 逐文件指针）----
    // 探测专用客户端关掉重定向：版本号藏在 302 的 Location 里（见 `probe_client`）。
    let probe = probe_client();
    let probe_etag = meta.auto.as_ref().and_then(|a| a.manifest_etag.clone());
    let mut manifest_known = false;
    match probe_manifest(&probe, web_base, probe_etag.as_deref()).await {
        Ok(ProbeOutcome::Manifest { oids, etag }) => {
            manifest_known = true;
            // 上游给的是**目录内的名字**（`spec-template.md`），而本模块内部一律用
            // **相对路径**（`templates/spec-template.md`）寻址（`files` / `adopted` / `files[]` 都是）。
            // 在这里统一一次，避免「指针查不到」这类静默失配（键对不上不会报错，只会一直是 None）。
            let rels: BTreeMap<String, String> = oids
                .into_iter()
                .map(|(name, oid)| (format!("templates/{name}"), oid))
                .collect();
            let auto = meta.auto.get_or_insert_with(AutoState::default);
            auto.manifest_etag = etag;
            auto.manifest_digest = Some(manifest_digest(&rels));
            auto.oids = rels;
            auto.drift_unknown = false;
        }
        Ok(ProbeOutcome::NotModified) => {
            // 304 = 清单与上次**同一版本**：指针表原样保留，照样可以逐文件判定。
            // 只有「记账里本来就有指针」时才算知道刷新面；否则（首次跑就撞上 304，或记账被清）
            // 必须退回「不知道」——否则会凭一张空表声称「无漂移、全部未变」。
            manifest_known = meta.auto.as_ref().is_some_and(|a| !a.oids.is_empty());
            if let Some(auto) = meta.auto.as_mut() {
                // 指针表未知时保持 drift_unknown（不谎称已知）。
                auto.drift_unknown = !manifest_known;
            }
        }
        Err(e) => {
            // 「不知道」≠「没有漂移」：不采纳、不报 retired，退化为逐文件条件请求（既有行为）。
            // 不进 report.failed —— 那是「动作失败」，这是「信息缺失」，两者不能混（见 plan D6）。
            tracing::warn!("spec-kit 上游清单探测失败（本轮退化为逐文件条件请求）: {e}");
            let auto = meta.auto.get_or_insert_with(AutoState::default);
            auto.drift_unknown = true;
        }
    }

    let oids: BTreeMap<String, String> = meta
        .auto
        .as_ref()
        .map(|a| a.oids.clone())
        .unwrap_or_default();

    // ---- ② 版本号（零正文 HEAD；失败不判失败，只是没有这行读数）----
    if let Some(version) = probe_release_version(&probe, web_base).await {
        let auto = meta.auto.get_or_insert_with(AutoState::default);
        auto.upstream_version = Some(version);
    }

    // 探测读数**此刻落盘**（2026-10-17 修）：不落盘就会被下面 ⑤ 的 `load_meta()` 读回旧值，
    // 表现为「探测全跑了、读数却一直是空的」。同时这也让「本轮后续步骤失败」不会连带丢掉读数。
    meta.version = 1;
    save_meta(&meta);

    // ---- ③ 对账：刷新面、待纳入、已退役 ----
    let surface = refresh_surface(&meta);
    // 上游此刻**可采纳**的模板（过滤掉目录/非 md/危险名，判据唯一实现是 `is_adoptable_template`）。
    //
    // `oids` 的键已是相对路径（`templates/<名>`），但采纳门吃的是**名字**——
    // 这里剥回名字再判，避免「门看到 `templates/x.md` 而拒绝全部」这类静默失配。
    let upstream_templates: BTreeSet<String> = oids
        .keys()
        .filter(|rel| {
            rel.strip_prefix("templates/")
                .is_some_and(is_adoptable_template)
        })
        .cloned()
        .collect();
    // 清单里有、自动采纳的候选（写盘成功后才真记进 `adopted`，见下面 ⑤）。
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    if manifest_known {
        candidates = upstream_templates
            .iter()
            .filter(|rel| !surface.contains(*rel))
            .cloned()
            .collect();
    }

    // ---- ④ 逐份判定（要拉哪些）----
    let dir = layer_dir();
    for rel in surface.iter().chain(candidates.iter()) {
        let local = std::fs::read(dir.join(rel)).ok();
        let upstream_oid = oids.get(rel).map(String::as_str);
        let reason = fetch_reason(
            meta.files.get(rel),
            local.as_deref(),
            upstream_oid,
            manifest_known,
            !conditional,
        );
        if reason.report_kept() {
            report.kept_modified.push(rel.clone());
            continue;
        }
        if !reason.needs_download() {
            continue;
        }
        let url = format!("{raw_base}/{UPSTREAM_REPO}/{UPSTREAM_REF}/{rel}");
        let etag = if conditional {
            meta.files.get(rel).and_then(|m| m.etag.clone())
        } else {
            None
        };
        match fetch_bytes(client, &url, etag.as_deref()).await {
            Ok(Fetched::Body { bytes, etag }) => fetched.push(FetchedFile {
                rel: rel.clone(),
                bytes,
                etag,
                oid: upstream_oid.map(str::to_string),
            }),
            Ok(Fetched::NotModified) => not_modified.push(rel.clone()),
            Err(e) => {
                tracing::warn!(url = %url, reason = ?reason, "spec-kit 上游文件拉取失败: {e}");
                report.failed.push((rel.clone(), e.to_string()));
            }
        }
    }

    // ---- ⑤ 写盘 + 采纳/退役记账 ----
    let outcome = apply_upstream(&fetched, &report, &oids);
    report.written = outcome.written.clone();
    report.failed.extend(outcome.failed.iter().cloned());
    report
        .kept_modified
        .extend(outcome.kept_modified.iter().cloned());

    {
        let mut meta = load_meta();
        let auto = meta.auto.get_or_insert_with(AutoState::default);
        // 采纳：只记**成功写盘**的那几份（下载失败的下一轮还会重试，不能被当成「已在刷新面」）。
        for rel in &outcome.written {
            if candidates.contains(rel) {
                auto.adopted.insert(rel.clone());
            }
        }
        // 退役：清单已知时，已采纳但上游没有了的 ⇒ 记 retired（**不删本地**）；
        // 人已经把本地那份删了 ⇒ 两处都不再记（它彻底退场了）。
        if manifest_known {
            let adopted_now: Vec<String> = auto.adopted.iter().cloned().collect();
            for rel in adopted_now {
                if upstream_templates.contains(&rel) {
                    auto.retired.remove(&rel);
                } else if !dir.join(&rel).is_file() {
                    auto.adopted.remove(&rel);
                    auto.retired.remove(&rel);
                } else {
                    auto.retired.insert(rel.clone());
                }
            }
        }
        meta.version = 1;
        save_meta(&meta);
    }
    report.not_modified = not_modified;
    record_auto(&outcome, &report);
    report
}

/// 上游指针表的内容指纹（对外读数 `manifest`）：`<FNV>:<条目数>`。
///
/// 用 [`fingerprint`] 而不是另写一个哈希：它在本模块的语义就是「这份内容还是不是上次那份」，
/// 用途完全一致（非安全用途）。
fn manifest_digest(oids: &BTreeMap<String, String>) -> String {
    let mut buf = String::new();
    for (name, oid) in oids {
        buf.push_str(name);
        buf.push(':');
        buf.push_str(oid);
        buf.push('\n');
    }
    format!("{}:{}", fingerprint(buf.as_bytes()), oids.len())
}

/// 写盘结果（[`apply_upstream`] 的产物）。
#[derive(Debug, Clone, Default)]
struct ApplyOutcome {
    written: Vec<String>,
    /// 因「人改过」而**拒绝覆盖**的文件（详见 [`apply_upstream`]）。
    kept_modified: Vec<String>,
    /// 因写盘失败而未能更新的文件：`(相对路径, 原因)`。
    ///
    /// 2026-10-17 之前这里是 `usize` 且**从未回流** `UpdateReport::failed` ——
    /// 后果是写盘失败被 [`record_auto`] 记成 `unchanged`、连续失败计数不涨、退避不生效，
    /// 故障彻底静默。改成带原因的列表由 [`refresh`] `extend` 进 `report.failed`。
    failed: Vec<(String, String)>,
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
/// `oid` 同理只在真写盘时更新——它记的是「我写下的这份对应上游哪个指针」。
fn apply_upstream(
    fetched: &[FetchedFile],
    report: &UpdateReport,
    oids: &BTreeMap<String, String>,
) -> ApplyOutcome {
    let dir = layer_dir();
    let mut out = ApplyOutcome::default();
    if !fetched.is_empty() {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            let reason = format!("本机层目录创建失败: {e}");
            tracing::warn!("spec-kit {reason} ({})", dir.display());
            // 目录都建不出来 ⇒ 这一批全部算写盘失败，而不是静默当成功。
            out.failed = fetched
                .iter()
                .map(|f| (f.rel.clone(), reason.clone()))
                .collect();
            return out;
        }
    }
    let mut meta = load_meta();
    for FetchedFile {
        rel,
        bytes,
        etag,
        oid,
    } in fetched
    {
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
                        // 指针以「写下的这一刻上游是什么」为准；清单探测失败时回落旧值。
                        oid: oid
                            .clone()
                            .or_else(|| oids.get(rel).cloned())
                            .or_else(|| meta.files.get(rel).and_then(|m| m.oid.clone())),
                    },
                );
                out.written.push(rel.clone());
            }
            Err(e) => {
                tracing::warn!("spec-kit 上游内容写盘失败: {rel} ({e})");
                out.failed.push((rel.clone(), e.to_string()));
            }
        }
    }
    if !out.written.is_empty() {
        meta.upstream = Some(UpstreamPin {
            repo: UPSTREAM_REPO.to_string(),
            reference: UPSTREAM_REF.to_string(),
            // 本版不再取 commit：`api.github.com` 实测 403 限流（见 `RAW_BASE` 旁的说明）。
            // 「跟到哪」由 `auto.oids` / `auto.manifest_digest` 回答，比一个取不到的 commit 可靠。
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

/// 目录清单探测的结果。
#[derive(Debug, Clone)]
enum ProbeOutcome {
    /// 上游给了一份新清单（含 ETag 与逐文件指针）。
    Manifest {
        oids: BTreeMap<String, String>,
        etag: Option<String>,
    },
    /// 条件请求命中 304：清单与上次**同一版本**。
    NotModified,
}

/// 探测上游 `templates/` 目录清单（`tree-commit-info`）：集合 + 逐文件指针 + 条件请求。
///
/// # 为什么是它（2026-10-17 实测，见 `specs/017-*/research.md` R1/R2）
///
/// - `commits/<ref>/templates.atom` **不能用**：对多级路径它退化成仓库级 feed
///   （`templates.atom` 与 `templates/commands.atom` 的 ETag 与条目列表逐条相同），
///   拿它做目录级条件请求会在「`templates/` 变了但仓库级 feed 未变」时误判 304。
/// - `api.github.com/contents/...` 不能用：本机实测 403（未认证配额已被别的进程用尽）。
/// - 本端点一次给出**集合**（漂移侦测的基础）与**逐文件指针**（增量下载的依据），
///   且 ETag 按路径区分（实测 `main` = `98dab7a6…` / `main/templates` = `4a927e0b…`）、支持 304。
///
/// # 它**未文档化**
///
/// 因此失败一律按「不知道」处理（见 [`ProbeOutcome`] 的调用方）：不阻塞既有刷新、
/// 不谎称「无漂移」、不进 `/api/health` 降级判据。
///
/// # 两个必带请求头
///
/// 缺 `Accept: application/json` 时实测返回 **406**；`X-Requested-With: XMLHttpRequest`
/// 让该端点稳定走 JSON 分支（不带它时行为随 GitHub 前端版本而变）。
async fn probe_manifest(
    client: &reqwest::Client,
    base: &str,
    etag: Option<&str>,
) -> anyhow::Result<ProbeOutcome> {
    let url = format!(
        "{}/{UPSTREAM_REPO}/tree-commit-info/{UPSTREAM_REF}/templates",
        base.trim_end_matches('/')
    );
    let mut req = client
        .get(&url)
        .header("User-Agent", "coder-spec-kit-updater")
        .header("Accept", "application/json")
        .header("X-Requested-With", "XMLHttpRequest")
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS));
    if let Some(tag) = etag {
        req = req.header("If-None-Match", tag);
    }
    let resp = req.send().await?;
    // 304 必须先判：它不是 2xx，先判成功会把它当成「上游异常」而白重试。
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(ProbeOutcome::NotModified);
    }
    if !resp.status().is_success() {
        anyhow::bail!("上游清单返回 {}", resp.status());
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_MANIFEST_BYTES as u64 {
            anyhow::bail!("清单响应体过大（{len} 字节 > {MAX_MANIFEST_BYTES}）");
        }
    }
    // ETag 要在取 body 之前读（`bytes()` 消费响应）。
    let new_etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        anyhow::bail!("清单响应体过大（{} 字节）", bytes.len());
    }
    let oids = parse_manifest(&bytes)?;
    Ok(ProbeOutcome::Manifest {
        oids,
        etag: new_etag,
    })
}

/// 解析 `tree-commit-info` 的响应体 → `{条目名 → oid}`。
///
/// 响应形如 `{"entries":{"<名>":{"oid":"<40 位 hex>","url":"…","date":"…"}}}`。
/// 目录条目（如 `commands`）与缺 `oid` 的条目**都留在结果里**：过滤是
/// [`is_adoptable_template`] 的职责（判据唯一），这里只做机械解析。
fn parse_manifest(bytes: &[u8]) -> anyhow::Result<BTreeMap<String, String>> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| anyhow::anyhow!("清单不是合法 JSON（{} 字节）: {e}", bytes.len()))?;
    let entries = value
        .get("entries")
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow::anyhow!("清单缺少 entries 对象"))?;
    let mut out = BTreeMap::new();
    for (name, meta) in entries {
        if let Some(oid) = meta.get("oid").and_then(|v| v.as_str()) {
            if !oid.is_empty() {
                out.insert(name.clone(), oid.to_string());
            }
        }
    }
    Ok(out)
}

/// 探测上游最近 release 的版本号（`HEAD {base}/{repo}/releases/latest` 的 302 `Location`）。
///
/// 实测：`302`、`Location: …/releases/tag/v1.2.1`、`Content-Length: 0`、**无 ETag**。
/// 因此它无法条件请求；单次是零正文 HEAD，6 小时一次可接受。
///
/// `client` **必须**是关掉重定向的那个（[`probe_client`]）：跟随之后就只剩
/// `releases/tag/<tag>` 的 HTML 页面，得再解析网页才能取 tag（网页改版即静默失效）。
///
/// 失败返回 `None`，**不参与**成功/失败判定：版本号只是「跟到哪一版」的读数。
async fn probe_release_version(client: &reqwest::Client, base: &str) -> Option<String> {
    let url = format!(
        "{}/{UPSTREAM_REPO}/releases/latest",
        base.trim_end_matches('/')
    );
    let resp = client
        .head(&url)
        .header("User-Agent", "coder-spec-kit-updater")
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .ok()?;
    if resp.status() != reqwest::StatusCode::FOUND {
        tracing::debug!(status = %resp.status(), "spec-kit releases/latest 未返回 302");
        return None;
    }
    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())?;
    // `…/releases/tag/v1.2.1` → `1.2.1`；形状不符就当没取到（不猜）。
    let tag = location.rsplit('/').next()?;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    if version.is_empty() || !version.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some(version.to_string())
}

/// 探测专用 HTTP 客户端：**不跟随重定向**。
///
/// 为什么独立于 `state.http`（`llm::build_client()`）：重定向策略是「探测的实现细节」，
/// 而共享客户端服务于 LLM 请求（上游中转常靠 302 做负载均衡，改它的策略会波及全部对话）。
/// 这条约束是本特性唯一的客户端新建，且每次探测调用都短生命周期、用完即弃（无句柄泄漏）。
fn probe_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|e| {
            // 与 `llm::build_client` 同一条处置：TLS/代理配置错是启动期配置错误，
            // 让错误直接指向来源，而不是在探测里变成一句含糊的「请求失败」。
            tracing::error!("构建 spec-kit 探测客户端失败（请检查代理/TLS 环境变量）: {e}");
            std::process::exit(1);
        })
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
///
/// **必须先建父目录**（2026-10-17 修）：`refresh()` 会在「探测器刚跑完、还没有任何文件要写」
/// 的时候就落一次账（把上游指针/版本号记下来）。此前的实现直接 `fs::write`，
/// 而 `<数据目录>/spec-kit/` 可能还不存在（全新机器、或本轮零下载）——写失败只留一句 warn，
/// 症状是「探测明明跑了，`auto` 读数却一直是空的」，且下一轮还会重新全量探测。
fn save_meta(meta: &Meta) {
    let path = meta_path();
    match serde_json::to_vec_pretty(meta) {
        Ok(bytes) => {
            if let Some(parent) = path.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    tracing::warn!("spec-kit 记账目录创建失败: {} ({e})", parent.display());
                    return;
                }
            }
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
    let auto = meta.auto.clone().unwrap_or_default();
    // 上游读数：优先给「自动跟随跟到哪一版」，因为那才是运行期事实；
    // 内置 pin 只说「随版本发布的那份对应上游哪里」。
    let local_note = match (&auto.upstream_version, &meta.upstream) {
        (Some(v), _) => format!("本机层跟随上游 v{v}"),
        (None, Some(u)) => format!(
            "本机层曾于 {} 从上游刷新（commit {}）",
            u.fetched_at,
            u.commit
                .as_deref()
                .map(short_commit)
                .unwrap_or_else(|| "未取到".to_string())
        ),
        (None, None) => "本机层内容随 coder 版本跟进".to_string(),
    };
    // 模板份数**不写死**：自动纳入会让它变（2026-10-17 起刷新面 = 内置五份 ∪ 自动纳入）。
    let template_count = refresh_surface(&meta).len();
    let adopted_note = if auto.adopted.is_empty() {
        String::new()
    } else {
        format!("；其中 {} 份是上游新增、已自动纳入", auto.adopted.len())
    };
    let drift_note = if auto.drift_unknown {
        "（注：上次探测上游清单失败，漂移情况未知，逐文件同步照旧进行）"
    } else {
        ""
    };
    let commands: Vec<String> = FILES
        .iter()
        .filter_map(|(rel, _)| rel.strip_prefix("commands/"))
        .map(|name| name.trim_end_matches(".md").to_string())
        .collect();
    format!(
        "默认模式的规范驱动开发用它的模板与流程细则（{pin_note}；{local_note}）。本机副本目录：`{dir}`。\n\
         - 产物骨架共 {template_count} 份模板{adopted_note}，都在 `{dir}/templates/`。\n\
         - 首次在本项目走 SDD：按 `{dir}/templates/constitution-template.md` 建 `.specify/memory/constitution.md`，\
         其余模板按同名文件建到 `.specify/templates/`，之后按项目实际填写——这些文件从此属于项目，宿主不再改它们。\n\
         - 需要某个阶段的细则时 read_file：`{dir}/workflow.md`（端到端总纲）与 `{dir}/commands/<阶段>.md`\
         （例如 `{dir}/commands/specify.md`；可选阶段名：{}）、`{dir}/templates/<模板>.md`（产物骨架）。\n\
         - 快照**自动跟随上游**（周期检查，上游没变就不下载）：跟进到哪一版、每份对应哪个上游指针、\
         上游新增/消失了什么，都读 `GET /api/spec-kit` 的 `auto` 段；想立刻重新对一遍用 `POST /api/spec-kit/update`。{drift_note}",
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

    /// 造一份「已拉取待写盘」的文件（测试专用，省去到处写四个字段）。
    fn fetched(rel: &str, body: &str, etag: Option<&str>, oid: Option<&str>) -> FetchedFile {
        FetchedFile {
            rel: rel.to_string(),
            bytes: body.as_bytes().to_vec(),
            etag: etag.map(str::to_string),
            oid: oid.map(str::to_string),
        }
    }

    /// 造一条逐文件记账（测试专用）。
    fn file_meta(origin: &str, body: &str, oid: Option<&str>) -> FileMeta {
        FileMeta {
            origin: origin.to_string(),
            sha: fingerprint(body.as_bytes()),
            etag: None,
            oid: oid.map(str::to_string),
        }
    }

    /// 测试隔离：本模块全部路径都从 `CODER_DATA_DIR` 派生。实现收敛到
    /// [`crate::test_support::with_temp_data_dir`]（建目录 + 钉变量 + 清理一处完成）。
    fn with_data_dir<T>(f: impl FnOnce(&std::path::Path) -> T) -> T {
        crate::test_support::with_temp_data_dir("speckit", f)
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
                &[fetched(
                    "templates/a.md",
                    "上游版",
                    Some("\"etag-1\""),
                    Some("oid-1"),
                )],
                &report,
                &BTreeMap::new(),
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
                &[fetched(
                    "templates/a.md",
                    "上游新版",
                    Some("\"etag-new\""),
                    Some("oid-new"),
                )],
                &report,
                &BTreeMap::new(),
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
                &[fetched("templates/a.md", "上游版", None, None)],
                &UpdateReport::default(),
                &BTreeMap::new(),
            );
            assert_eq!(
                std::fs::read_to_string(layer.join("templates/a.md")).unwrap(),
                "我手放的"
            );
            assert_eq!(outcome.kept_modified.len(), 1);
        });
    }

    /// 人改过一份**已采纳**的文件后，它的 `oid` 与指纹都与记账不符 ⇒
    /// `fetch_reason` 判成「本地改了 + 上游也变了」→ 跳过下载并报 `kept_modified`。
    ///
    /// 这条守的是「不新增配置项也能退出跟随」：用户改一下文件就够（非目标里的承诺）。
    /// 反向对照：把 `fetch_reason` 里 `!untouched` 那一支去掉（改回无条件「按指针下载」），
    /// 第一条断言即红（文件会被上游顶掉）。
    #[test]
    fn 改过的已采纳模板退出跟随() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            std::fs::create_dir_all(layer.join("templates")).unwrap();
            // 模拟「上一轮已采纳并写盘」：记账与内容一致，且带着当时的指针。
            let body = "上游采纳时的正文";
            std::fs::write(layer.join("templates/lessons-template.md"), body).unwrap();
            let mut meta = load_meta();
            meta.files.insert(
                "templates/lessons-template.md".to_string(),
                file_meta("upstream", body, Some("oid-1")),
            );
            let mut auto = AutoState::default();
            auto.adopted
                .insert("templates/lessons-template.md".to_string());
            meta.auto = Some(auto);
            save_meta(&meta);

            // 人改了它，同时上游也变了（指针不同）。
            std::fs::write(layer.join("templates/lessons-template.md"), "我自己改的").unwrap();
            let reason = fetch_reason(
                meta.files.get("templates/lessons-template.md"),
                Some("我自己改的".as_bytes()),
                Some("oid-2"),
                true,
                false,
            );
            assert_eq!(
                reason,
                FetchReason::LocalModifiedUpstreamChanged,
                "人改过就必须退出跟随（不是被上游顶掉）"
            );
            assert!(!reason.needs_download());
            assert!(reason.report_kept(), "且要如实报出「为什么没跟着更新」");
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
                &[fetched("templates/a.md", "上游版", None, Some("oid-a"))],
                &report,
                &BTreeMap::new(),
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
                &[fetched("templates/a.md", "上游版2", None, None)],
                &ok_report,
                &BTreeMap::new(),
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
            let out = apply_upstream(&[], &UpdateReport::default(), &BTreeMap::new());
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
    /// 断言的是「拉下来的内容确实是上游的模板且写进了本机层」，而不是与线上逐字比对
    /// （上游每天都在动，那会让用例变成随机红）。
    ///
    /// 同时覆盖 2026-10-17 改过的两条命脉：
    /// - **探测链真能用**：`tree-commit-info` 与 `releases/latest` 在真实 GitHub 上都拿得到
    ///   （`auto.upstream_version` / `auto.manifest` / 逐文件 `upstream_oid` 都非空）；
    /// - **增量跳过真生效**：紧接着再 `auto_refresh` 一次，上游未变 ⇒ **一份都不下载**
    ///   （`written` 与 `not_modified` 都为空：跳过发生在下载之前，连条件请求都没发）。
    ///
    /// 这条也能抓住「ETag 没落盘」「304 被当成失败重试」「探测端点改版」这几个易错点。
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
            // 条件请求：ETag 已落盘（上游未变时才有机会用到）。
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

            // 第二轮：探测链 + 增量跳过。
            let second = rt.block_on(auto_refresh(&client, RAW_BASE));
            assert!(
                second.failed.is_empty(),
                "第二次检查不应有失败（304 不是错误）: {:?}",
                second.failed
            );
            assert!(
                second.written.is_empty(),
                "上游未变时不应重写任何文件；实际: {:?}",
                second.written
            );
            // 新语义：跳过发生在**下载之前**，因此 `not_modified` 也是空的
            // （旧实现每份都发条件请求，才会在这里看到 5 条 304）。
            assert!(
                second.not_modified.is_empty(),
                "上游未变时应零文件请求（不走条件请求也照样跳过）；实际: {:?}",
                second.not_modified
            );
            // 记账应跟上：结论是 unchanged、没有失败累加，且探测读数齐全。
            let st = auto_status();
            assert_eq!(st.consecutive_failures, 0);
            assert_eq!(st.last_result.as_deref(), Some("unchanged"));
            assert!(
                st.manifest.is_some(),
                "真实 GitHub 的 tree-commit-info 应能拿到清单指纹"
            );
            assert!(
                st.upstream_version.is_some(),
                "真实 GitHub 的 releases/latest 应能拿到版本号"
            );
            assert!(
                UPSTREAM_TEMPLATES.iter().all(|rel| {
                    load_meta()
                        .auto
                        .as_ref()
                        .is_some_and(|a| a.oids.contains_key(*rel))
                }),
                "每份内置模板都应有上游指针（否则增量跳过永不生效）"
            );
        });
    }

    // ==================== 本特性的新增用例 ====================

    /// 老记账（只有既有四个键）读回来不得 panic，新字段全取默认值。
    ///
    /// 反向对照：把某条 `#[serde(default)]` 去掉，本用例会因「缺字段」解析失败 →
    /// 记账被当成空记账（症状是「每次启动都重写全部文件」），断言 `last_result` 时报红。
    #[test]
    fn 旧记账缺新字段按默认值读回() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            std::fs::create_dir_all(&layer).unwrap();
            std::fs::write(
                layer.join(META_FILE),
                r#"{"version":1,"files":{},"auto":{"last_checked_unix":100,"last_result":"updated"}}"#,
            )
            .unwrap();
            let st = auto_status();
            assert_eq!(
                st.last_result.as_deref(),
                Some("updated"),
                "既有字段要读出来"
            );
            assert_eq!(st.upstream_version, None);
            assert_eq!(st.manifest, None);
            assert!(st.adopted.is_empty() && st.retired.is_empty());
            assert!(!st.drift_unknown, "默认应是「已知无漂移」而不是 unknown");
        });
    }

    /// 纳入门：上游 `templates/` 顶层实测混着目录 `commands` 与非 md 文件，另有危险名要挡。
    #[test]
    fn 纳入门挡住目录与非md与不安全名() {
        // 正例
        for name in ["lessons-template.md", "spec-template.md"] {
            assert!(is_adoptable_template(name), "{name} 应可纳入");
        }
        // 负例：实测存在的非模板条目 + 各类危险/无效名
        for name in [
            "commands",             // 目录（无 .md 后缀）
            "vscode-settings.json", // 非 md
            "README.md",            // 内置不可刷新文件
            "UPSTREAM.json",        // 内置不可刷新文件
            "LICENSE",              // 内置不可刷新文件
            "",                     // 空
            ".md",                  // 只有后缀
            ".hidden.md",           // 隐藏文件
            "a/b.md",               // 含路径分隔符
            "a\\b.md",              // 含反斜杠
            "..template.md",        // 含 ..
            "a:b.md",               // Windows 保留字符
            "a\u{0}b.md",           // 控制字符
        ] {
            assert!(!is_adoptable_template(name), "{name:?} 不得纳入");
        }
        // 超长名
        let long = format!("{}.md", "a".repeat(MAX_TEMPLATE_NAME_CHARS + 1));
        assert!(!is_adoptable_template(&long), "超长名不得纳入");
    }

    /// 跳过判据的六个分支（纯函数；端到端另有用例覆盖真实请求计数）。
    #[test]
    fn 跳过判据六分支() {
        let body = b"content";
        let sha = fingerprint(body);
        // 1) 本地没有 + 没记账 ⇒ 刷新面新增
        assert_eq!(
            fetch_reason(None, None, Some("oid-1"), true, false),
            FetchReason::NewFile
        );
        // 2) 本地没有 + 有记账 ⇒ 被误删，要自愈
        let rec = FileMeta {
            origin: "builtin".into(),
            sha: sha.clone(),
            etag: None,
            oid: Some("oid-1".into()),
        };
        assert_eq!(
            fetch_reason(Some(&rec), None, Some("oid-1"), true, false),
            FetchReason::Missing
        );
        // 3) 本地完好 + 指针未变 ⇒ 跳过
        assert_eq!(
            fetch_reason(Some(&rec), Some(body), Some("oid-1"), true, false),
            FetchReason::Unchanged
        );
        assert!(!FetchReason::Unchanged.needs_download());
        // 4) 本地完好 + 指针变了 ⇒ 下载
        assert_eq!(
            fetch_reason(Some(&rec), Some(body), Some("oid-2"), true, false),
            FetchReason::PointerChanged
        );
        // 5) 本地被改过 + 上游未变 ⇒ 跳过且不报（本轮没有新内容被拦下）
        let changed = b"human edited";
        assert_eq!(
            fetch_reason(Some(&rec), Some(changed), Some("oid-1"), true, false),
            FetchReason::LocalModified
        );
        assert!(!FetchReason::LocalModified.needs_download());
        assert!(!FetchReason::LocalModified.report_kept());
        // 6) 本地被改过 + 上游也变了 ⇒ 跳过但必须报出
        assert_eq!(
            fetch_reason(Some(&rec), Some(changed), Some("oid-2"), true, false),
            FetchReason::LocalModifiedUpstreamChanged
        );
        assert!(!FetchReason::LocalModifiedUpstreamChanged.needs_download());
        assert!(FetchReason::LocalModifiedUpstreamChanged.report_kept());
        // 7) 手动刷新无条件重下
        assert_eq!(
            fetch_reason(Some(&rec), Some(body), Some("oid-1"), true, true),
            FetchReason::ForceFull
        );
        // 8) 清单探测失败（manifest_known = false）⇒ 保守地当成「指针变了」发条件请求
        assert_eq!(
            fetch_reason(Some(&rec), Some(body), None, false, false),
            FetchReason::PointerChanged
        );
        // 但被改过的文件在清单未知时仍按「只跳过不报」处理：不知道上游变没变，不能谎报「被拦下」。
        assert_eq!(
            fetch_reason(Some(&rec), Some(changed), None, false, false),
            FetchReason::LocalModified
        );
    }

    /// 刷新面 = 内置五份 ∪ 已采纳；不重复、按名称排序。
    #[test]
    fn 刷新面是内置并上已采纳() {
        let mut meta = Meta::default();
        assert_eq!(refresh_surface(&meta).len(), UPSTREAM_TEMPLATES.len());
        let mut auto = AutoState::default();
        auto.adopted.insert("templates/lessons-template.md".into());
        // 与内置同名的一条：不得重复计数。
        auto.adopted.insert("templates/spec-template.md".into());
        meta.auto = Some(auto);
        let surface = refresh_surface(&meta);
        assert_eq!(surface.len(), UPSTREAM_TEMPLATES.len() + 1);
        assert!(surface.contains("templates/lessons-template.md"));
        let sorted: Vec<&String> = surface.iter().collect();
        let mut expect = sorted.clone();
        expect.sort();
        assert_eq!(sorted, expect, "刷新面必须有序（读数与日志才稳定）");
    }

    /// 清单解析：正常 / 缺 oid 字段 / entries 为空 / 非 JSON / 缺 entries。
    #[test]
    fn 清单解析五种输入() {
        let ok =
            br#"{"entries":{"spec-template.md":{"oid":"abc123"},"commands":{"oid":"def456"}}}"#;
        let got = parse_manifest(ok).unwrap();
        assert_eq!(
            got.get("spec-template.md").map(String::as_str),
            Some("abc123")
        );
        // 目录条目也留在结果里：过滤是 `is_adoptable_template` 的职责。
        assert_eq!(got.get("commands").map(String::as_str), Some("def456"));
        // 缺 oid 的条目被跳过（不产生伪造指针）。
        let partial = br#"{"entries":{"a.md":{},"b.md":{"oid":"x"}}}"#;
        let got = parse_manifest(partial).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got.get("b.md").map(String::as_str), Some("x"));
        // entries 为空
        assert!(parse_manifest(br#"{"entries":{}}"#).unwrap().is_empty());
        // 非 JSON
        assert!(parse_manifest(b"<html>not json</html>").is_err());
        // 缺 entries
        assert!(parse_manifest(br#"{"nope":1}"#).is_err());
    }

    /// 指针表指纹：条目变/指针变都会让它变（对外读数 `manifest` 的可比性）。
    #[test]
    fn 清单指纹随内容变化() {
        let mut a = BTreeMap::new();
        a.insert("x.md".to_string(), "oid1".to_string());
        let mut b = a.clone();
        assert_eq!(manifest_digest(&a), manifest_digest(&b), "同内容应同指纹");
        b.insert("y.md".to_string(), "oid2".to_string());
        assert_ne!(manifest_digest(&a), manifest_digest(&b), "集合变了要变");
        let mut c = a.clone();
        c.insert("x.md".to_string(), "oid9".to_string());
        assert_ne!(manifest_digest(&a), manifest_digest(&c), "指针变了要变");
        assert!(manifest_digest(&a).ends_with(":1"), "指纹带条目数");
    }

    /// 写盘失败必须回流 `report.failed`（2026-10-17 修的既有缺陷）：**走真实路径**。
    ///
    /// 为什么必须在**桩端到端**里测，而不是直接调 `apply_upstream` + `record_auto`：
    /// 后者是「用例自己把两份东西拼起来」，改坏生产的合并逻辑它照样绿——本仓库 2026-10-17
    /// 实测过一次正是如此（第一版这条用例就是假绿）。真正要守的是
    /// `refresh()` 里那一行 `report.failed.extend(outcome.failed…)`。
    ///
    /// 构造方式：把本机层目标路径**做成目录**（写文件必失败，不需要改权限），
    /// 再让上游清单说这份的指针变了 ⇒ `refresh()` 一定会去写它并失败。
    /// 反向对照（已实测会红）：删掉 `refresh()` 里那行 `extend`，第一条断言即红。
    #[test]
    fn 写盘失败必须可见() {
        with_data_dir(|dir| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let target = "templates/spec-template.md";
            // 先把本机层那份做成「看起来正常」的宿主副本，好让 fetch_reason 判成 PointerChanged。
            let layer = dir.join(SNAPSHOT_DIR);
            std::fs::create_dir_all(layer.join("templates")).unwrap();
            std::fs::write(layer.join(target), "旧正文").unwrap();
            let mut meta = load_meta();
            meta.files.insert(
                target.to_string(),
                file_meta("upstream", "旧正文", Some("oid-old")),
            );
            let mut auto = AutoState::default();
            auto.oids.insert(target.to_string(), "oid-old".to_string());
            meta.auto = Some(auto);
            save_meta(&meta);
            // 再把它换成同名的**目录**：内容读不出来（Missing）且写入必失败。
            std::fs::remove_file(layer.join(target)).unwrap();
            std::fs::create_dir_all(layer.join(target)).unwrap();

            let mut bodies = BTreeMap::new();
            for rel in UPSTREAM_TEMPLATES {
                bodies.insert((*rel).to_string(), format!("桩里的 {rel} 正文"));
            }
            let mut entries = BTreeMap::new();
            entries.insert("spec-template.md".to_string(), "oid-new".to_string());
            let (base, _cfg, _hits) = stub::spawn(stub::Cfg {
                entries,
                bodies,
                tag: "v1.0.0".to_string(),
                manifest_etag: String::new(),
            });

            let report = rt.block_on(auto_refresh_at(&reqwest::Client::new(), &base, &base));
            assert!(
                report
                    .failed
                    .iter()
                    .any(|(rel, reason)| rel == target && !reason.is_empty()),
                "写盘失败必须进 report.failed 且带原因；实际: {:?}",
                report.failed
            );
            let st = auto_status();
            assert_eq!(
                st.last_result.as_deref(),
                Some("failed"),
                "写盘失败必须让结论变红（旧实现记成 unchanged，故障静默）"
            );
            assert!(st.consecutive_failures >= 1, "失败要累加（否则退避不生效）");
            assert!(
                st.last_error
                    .as_deref()
                    .unwrap_or_default()
                    .contains(target),
                "报错要指到具体文件；实际: {:?}",
                st.last_error
            );
        });
    }

    /// 探针：本地 HTTP 桩服务器（`research.md` R6 的做法）。
    ///
    /// 与 `llm/tests.rs:259` / `plugins/tests.rs:106` 同一手法：`bind("127.0.0.1:0")` +
    /// `axum::serve`，端口由内核分配（并行测试不打架）。
    ///
    /// **为什么单一路由 + 自己分发**：真实 URL 都带 `github/spec-kit` 前缀
    /// （`/github/spec-kit/tree-commit-info/main/templates`、
    /// `/github/spec-kit/releases/latest`、`/github/spec-kit/main/templates/<名>.md`），
    /// axum 的通配路由要写三条且易与真实前缀漂移；一个 `/{*path}` 分发更贴近被测行为，
    /// 桩收到的原始路径也正好能直接断言「打的是哪几个 URL」。
    mod stub {
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use axum::extract::State;
        use axum::http::{HeaderMap, StatusCode};
        use axum::response::{IntoResponse, Response};
        use axum::routing::any;
        use axum::Router;

        /// 桩的配置：清单内容、文件正文、版本号 tag、清单 ETag。
        #[derive(Clone, Default)]
        pub struct Cfg {
            /// `templates/` 目录的 `entries`（名 → oid）。
            pub entries: BTreeMap<String, String>,
            /// 相对路径（`templates/<名>.md`）→ 正文。
            pub bodies: BTreeMap<String, String>,
            /// `releases/latest` 的 Location 尾部（如 `v1.2.1`）；空则回 404。
            pub tag: String,
            /// 清单 ETag：与请求的 `If-None-Match` 相同则回 304（模拟上游未变）。
            pub manifest_etag: String,
        }

        /// 桩的共享状态（用例可在两轮之间改配置）。
        pub type Shared = Arc<Mutex<Cfg>>;
        /// 桩收到的请求（`METHOD 路径`，一条一行），供断言请求次数与条件请求头。
        pub type Hits = Arc<Mutex<Vec<String>>>;

        #[derive(Clone)]
        struct App {
            cfg: Shared,
            hits: Hits,
        }

        /// 启动桩，返回 `(base_url, 配置句柄, 命中记录)`。
        pub fn spawn(cfg: Cfg) -> (String, Shared, Hits) {
            let cfg = Arc::new(Mutex::new(cfg));
            let hits: Hits = Arc::new(Mutex::new(Vec::new()));
            let app = Router::new()
                // axum 0.7 的 catch-all 语法是 `/*path`（`{*path}` 属于 0.8）。
                .route("/*path", any(dispatch))
                .with_state(App {
                    cfg: cfg.clone(),
                    hits: hits.clone(),
                });
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    tx.send(listener.local_addr().unwrap()).unwrap();
                    let _ = axum::serve(listener, app).await;
                });
            });
            let addr = rx.recv().unwrap();
            (format!("http://{addr}"), cfg, hits)
        }

        async fn dispatch(
            State(app): State<App>,
            axum::extract::Path(path): axum::extract::Path<String>,
            method: axum::http::Method,
            headers: HeaderMap,
        ) -> Response {
            let inm = headers
                .get("if-none-match")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            app.hits.lock().unwrap().push(format!(
                "{} /{path} inm={}",
                method,
                inm.clone().unwrap_or_else(|| "-".into())
            ));
            let cfg = app.cfg.lock().unwrap();

            // ① 清单：…/tree-commit-info/<ref>/templates
            if path.ends_with("/tree-commit-info/main/templates") {
                if !cfg.manifest_etag.is_empty() && inm.as_deref() == Some(&cfg.manifest_etag) {
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                if cfg.entries.is_empty() {
                    // 让用例模拟「清单探测失败」（未文档化端点随时可能变）。
                    return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
                }
                let entries: serde_json::Map<String, serde_json::Value> = cfg
                    .entries
                    .iter()
                    .map(|(name, oid)| {
                        (
                            name.clone(),
                            serde_json::json!({"oid": oid, "url": "/x", "date": "2026-10-17"}),
                        )
                    })
                    .collect();
                let body = serde_json::json!({ "entries": entries }).to_string();
                let etag = cfg.manifest_etag.clone();
                return (StatusCode::OK, [("ETag", etag.as_str())], body).into_response();
            }

            // ② 版本号：…/releases/latest（302 + Location）
            if path.ends_with("/releases/latest") {
                if cfg.tag.is_empty() {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return (
                    StatusCode::FOUND,
                    [("Location", format!("/releases/tag/{}", cfg.tag))],
                )
                    .into_response();
            }

            // ③ 文件正文：…/main/templates/<名>.md
            if let Some(idx) = path.find("/main/") {
                let rel = &path[idx + "/main/".len()..];
                return match cfg.bodies.get(rel) {
                    Some(body) => (StatusCode::OK, body.clone()).into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                };
            }
            StatusCode::NOT_FOUND.into_response()
        }
    }

    /// 304 但记账里**没有指针**（首次跑就撞上 304 / 记账被清）⇒ 仍按「不知道」处理。
    ///
    /// 反向对照（已实测会红）：把 `Ok(ProbeOutcome::NotModified)` 分支改回无条件
    /// `drift_unknown = false` + `manifest_known = true`，第二条断言即红——
    /// 症状是「凭一张空表声称无漂移、全部未变」，后果是所有模板停止更新且读数说一切正常。
    #[test]
    fn 清单304但无指针时仍按不知道处理() {
        with_data_dir(|dir| {
            let layer = dir.join(SNAPSHOT_DIR);
            std::fs::create_dir_all(&layer).unwrap();
            // 记账里只有 ETag，没有 oids 表（模拟「老版本升级上来」或「记账被清了一半」）。
            let mut meta = load_meta();
            meta.auto = Some(AutoState {
                manifest_etag: Some("\"m1\"".to_string()),
                ..Default::default()
            });
            save_meta(&meta);

            let mut bodies = BTreeMap::new();
            for rel in UPSTREAM_TEMPLATES {
                bodies.insert((*rel).to_string(), format!("桩里的 {rel} 正文"));
            }
            let (base, _cfg, _hits) = stub::spawn(stub::Cfg {
                entries: BTreeMap::new(), // 空 ⇒ 若真发请求会回 500，但本用例应命中 304
                bodies,
                tag: "v1.0.0".to_string(),
                manifest_etag: "\"m1\"".to_string(), // 与记账里的 ETag 相同 ⇒ 桩回 304
            });
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _ = rt.block_on(auto_refresh_at(&reqwest::Client::new(), &base, &base));
            let st = auto_status();
            assert!(st.drift_unknown, "304 但账本里没有指针时不得声称「无漂移」");
            assert_eq!(st.manifest, None, "也不得凭空表产出指纹");
        });
    }

    /// 一轮检查的完整端到端（US1 + US2 + US3 一起）。
    ///
    /// 断言的是「对外读数 + 落盘 + 请求次数」三件真实事实，而不是内部变量：
    /// - US1-1：`upstream_version` / `manifest` / `files[].upstream_oid` 都读得出来；
    /// - US2-1：清单新增一份 ⇒ 落盘 + `adopted`；目录与非 md 一条都不采纳；
    /// - US2-2：清单删掉它 ⇒ `retired`（本地保留不删）；
    /// - US3-1：清单 304 + 本地齐全 ⇒ **零文件请求**；
    /// - US1-4：版本号探测失败不把结论判成失败。
    #[test]
    fn 桩上一轮检查把读数与纳入跑通() {
        with_data_dir(|_dir| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            // 起点自检：本用例依赖「全新记账」（首轮全量拉、第二轮零请求）。
            // 若这里不为 None，说明数据目录被串扰了——直接在此报错，不要让症状漂到 US3-1。
            assert!(
                load_meta().auto.is_none(),
                "测试数据目录不是全新的（记账已存在），并行用例串扰"
            );
            let mut entries = BTreeMap::new();
            entries.insert("spec-template.md".to_string(), "oid-spec-1".to_string());
            // 上游新增（内置五份里没有它）——这一份要被自动采纳。
            entries.insert(
                "lessons-template.md".to_string(),
                "oid-lessons-1".to_string(),
            );
            // 实测存在、必须被挡在采纳门外的两类条目。
            entries.insert("commands".to_string(), "oid-cmd".to_string());
            entries.insert("vscode-settings.json".to_string(), "oid-json".to_string());
            let mut bodies = BTreeMap::new();
            // 内置五份也要备齐：首轮本机层是空的，刷新面 = 内置五份 ∪ 待采纳，会全量拉一遍。
            for rel in UPSTREAM_TEMPLATES {
                bodies.insert((*rel).to_string(), format!("桩里的 {rel} 正文"));
            }
            bodies.insert(
                "templates/lessons-template.md".to_string(),
                "上游 lessons 正文".to_string(),
            );
            let (base, cfg, hits) = stub::spawn(stub::Cfg {
                entries,
                bodies,
                tag: "v1.2.1".to_string(),
                manifest_etag: "\"m1\"".to_string(),
            });
            let client = reqwest::Client::new();

            // ---- 第一轮：全部命中 200，该拉的都拉 ----
            let report = rt.block_on(auto_refresh_at(&client, &base, &base));
            assert!(
                report.failed.is_empty(),
                "首轮不应有失败: {:?}",
                report.failed
            );

            let st = auto_status();
            assert_eq!(
                st.upstream_version.as_deref(),
                Some("1.2.1"),
                "US1-1 版本号；桩收到的请求: {:?}",
                hits.lock().unwrap()
            );
            assert!(st.manifest.is_some(), "US1-1 manifest 指纹");
            assert_eq!(
                st.adopted,
                vec!["templates/lessons-template.md".to_string()],
                "US2-1 只采纳新增的那一份；目录与非 md 不得进 adopted"
            );
            assert!(!st.drift_unknown);
            assert_eq!(
                std::fs::read_to_string(layer_dir().join("templates/lessons-template.md")).unwrap(),
                "上游 lessons 正文",
                "US2-1 采纳必须真的落盘"
            );
            let status = status();
            let spec = status
                .iter()
                .find(|s| s.path == "templates/spec-template.md")
                .expect("spec 模板必须出现在 files[] 里");
            assert_eq!(
                spec.upstream_oid.as_deref(),
                Some("oid-spec-1"),
                "US1-1 指针"
            );
            // 已采纳的新文件也必须出现在 files[] 里（否则 adopted 与 files 自相矛盾）。
            assert!(
                status
                    .iter()
                    .any(|s| s.path == "templates/lessons-template.md"),
                "已采纳的文件必须能在 files[] 里看到"
            );

            // ---- 第二轮：清单回 304、本地齐全 ⇒ 零文件请求 ----
            let before = hits.lock().unwrap().len();
            rt.block_on(auto_refresh_at(&client, &base, &base));
            let after: Vec<String> = hits.lock().unwrap().clone();
            let round2 = &after[before..];
            let file_reqs: Vec<&String> = round2
                .iter()
                .filter(|h| h.contains("/main/templates/"))
                .collect();
            assert!(
                file_reqs.is_empty(),
                "US3-1 清单 304 且本地齐全时不得再拉文件；实际: {file_reqs:?}"
            );
            assert!(
                round2
                    .iter()
                    .any(|h| h.starts_with("GET") && h.contains("tree-commit-info")),
                "第二轮仍要探测清单（否则不知道上游变没变）: {round2:?}"
            );

            // ---- 第二轮附：本地误删一份 ⇒ 即使清单 304 也要补回（US3-2 自愈） ----
            std::fs::remove_file(layer_dir().join("templates/plan-template.md")).unwrap();
            let before = hits.lock().unwrap().len();
            rt.block_on(auto_refresh_at(&client, &base, &base));
            let after: Vec<String> = hits.lock().unwrap().clone();
            let round2b = &after[before..];
            assert!(
                round2b
                    .iter()
                    .any(|h| h.contains("/main/templates/plan-template.md")),
                "US3-2 本地缺文件时必须补回（不能因为「上游没变」就不自愈）: {round2b:?}"
            );
            assert!(
                layer_dir().join("templates/plan-template.md").is_file(),
                "US3-2 补回后必须真的在磁盘上"
            );

            // ---- 第三轮：上游删掉已采纳的那份 ⇒ retired，本地保留 ----
            cfg.lock().unwrap().entries.remove("lessons-template.md");
            cfg.lock().unwrap().manifest_etag = "\"m2\"".to_string();
            rt.block_on(auto_refresh_at(&client, &base, &base));
            let st = auto_status();
            assert_eq!(
                st.retired,
                vec!["templates/lessons-template.md".to_string()],
                "US2-2 上游消失要如实报出"
            );
            assert!(
                layer_dir().join("templates/lessons-template.md").is_file(),
                "US2-2 删除不可逆，本地副本必须保留"
            );

            // ---- 第四轮：清单探测失败 ⇒ drift_unknown，既有指针不清空、版本号失败不判失败 ----
            let before_oids = load_meta().auto.unwrap().oids.clone();
            {
                let mut c = cfg.lock().unwrap();
                c.entries.clear(); // 桩对空 entries 回 500
                c.manifest_etag.clear(); // 不清会让桩先命中 304（304 判定在 entries 之前）
                c.tag.clear(); // 版本号也拿不到
            }
            let report = rt.block_on(auto_refresh_at(&client, &base, &base));
            let st = auto_status();
            assert!(st.drift_unknown, "US1-3 探测失败必须标「不知道」");
            assert_eq!(
                load_meta().auto.unwrap().oids,
                before_oids,
                "US1-3 探测失败不得清空既有指针"
            );
            assert_eq!(
                st.upstream_version.as_deref(),
                Some("1.2.1"),
                "US1-4 版本号取不到时保留旧值"
            );
            assert!(
                st.last_result.as_deref() != Some("failed") || !report.failed.is_empty(),
                "US1-4 版本号失败本身不得把结论判成 failed（实际: {:?}）",
                st.last_result
            );
        });
    }
}
