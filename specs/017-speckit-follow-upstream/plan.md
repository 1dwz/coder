# Implementation Plan: spec-kit 快照自动跟随上游

**Branch**: `017-speckit-follow-upstream` | **Date**: 2026-10-17 | **Spec**: [`spec.md`](./spec.md)

**Input**: Feature specification from `/specs/017-speckit-follow-upstream/spec.md`

## Summary

把「自动跟随上游」从「每 6 小时无条件问 5 个文件」升级成**以清单为锚的增量同步**：

```
每 6 小时一轮：
  ① GET  tree-commit-info/main/templates        （条件请求，18 KB / 304）
       → 得到 { 文件名 → oid(最后触及该路径的 commit) }，即「上游刷新面」
  ② 与本地刷新面（内置五份 ∪ auto.adopted）对账：
       新增 → 自动纳入并下载；消失 → 记 retired（本地副本保留）
       指针变 / 本地缺失 / 指纹与记账不符 → 下载
       指针未变且本地完好 → 跳过
  ③ HEAD releases/latest（不跟随重定向）→ 302 Location 尾部即版本号（零正文，失败不判失败）
  ④ 记账：ETag / 指针表 / adopted / retired / 版本号，全部落 _meta.json
```

同时修掉两个既有缺陷：**写盘失败被记成 `unchanged`**（`ApplyOutcome::failed` 从不回流
`UpdateReport::failed`）与**快照 README 声称刷新会更新 `UPSTREAM.json`**（代码从不改它）。

## Technical Context

**Language/Version**: Rust（workspace，edition 随 workspace）；`frontend/` 不动

**Primary Dependencies**: 无新增（`reqwest` / `serde_json` 已在；探测需要一个**独立的**
`redirect(Policy::none())` 客户端，见 D2）

**Storage**: 只动 `<数据目录>/spec-kit/_meta.json`（既有文件的字段扩展，`version` 保持 1 并靠
`#[serde(default)]` 向后兼容）；无 SQLite schema 变更

**Testing**:
- `cargo test -p app --bins spec_kit`（模块内单测，含新增的 `oid` 解析 / 纳入门 / 跳过判据纯函数）
- `cargo test -p app --bins`（全长；含既有 `commands::tests::内置命令与快照文件一致`）
- 新增桩服务器端到端用例（`axum` + `TcpListener::bind("127.0.0.1:0")`，与 `llm/tests.rs:259`
  同一手法）：断言请求计数、`If-None-Match`、304 时零文件 GET
- `pwsh ./check.ps1`（fmt + clippy `-D warnings` + Rust 三项 + 前端门禁），退出码 0

**Target Platform**: 本机 Windows x86_64；逻辑与平台无关

**Project Type**: 单仓库（Rust workspace + `frontend/`）；本次只改 `crates/app/src/spec_kit.rs`
（+ 其测试）、`routes/spec_kit_admin.rs`、快照两份文档（`README.md` / `UPSTREAM.json`）与三处 `docs/`

**Performance Goals**: 常态一轮由「5 个文件 GET（或 5 个 304）」降到「1 个 18 KB 或 304 + 1 个零正文
HEAD」；上游变更时只拉**变了的**那几份

**Constraints**:
- `tree-commit-info` 与 `releases/latest` 都是**未文档化**抓取面 ⇒ 失败 = `drift_unknown`，
  绝不判「无漂移」，也不进 `/api/health` 降级判据
- 快照正文与首轮上下文段**不得含反斜杠**（`spec_kit::tests::内嵌快照完整` 与
  `上下文段含路径与清单` 两条既有断言）
- 探测必须走 `github.com`，不得依赖 `api.github.com`（本机实测 403）
- 不得用 `commits/<ref>/<path>.atom` 做目录级侦测（实测该 feed 对多级路径退化为仓库级）
- `clippy --workspace --all-targets` 零警告

**Scale/Scope**: 改 2 个源码文件 + 2 份快照文档 + 3 处 docs；不新增依赖、不改 HTTP 路由路径、
不改前端、不改库表

## 结构决策

### D1 用 `tree-commit-info` 的 `oid` 作为唯一的「变没变」判据（选）

- **选它**：一个请求同时给出三件事——**集合**（漂移侦测的基础）、**逐文件指针**（增量下载的依据）、
  **条件请求能力**（ETag 按路径区分，实测 304）。而 `oid` 实测等于「最后触及该路径的 commit」
  （与 `commits/<ref>/<path>.atom` 首条完全一致），因此「指针没变 ⇒ 内容没变」成立。
- **否掉：`commits/<ref>/templates.atom`**。实测该 feed 对多级路径返回**仓库级**内容：
  `templates.atom` 与 `templates/commands.atom` 的 ETag 同为 `a2de39ab…`、条目列表逐条相同，
  而 `commits/main.atom` 是 `3dd057af…`。用它做目录级条件请求会在「`templates/` 变了但仓库级 feed
  未变」时误判 304——**这是本方案最关键的一次实测纠正**（原 spec FR-001 已修订）。
- **否掉：逐个文件拉 `commits/<ref>/<path>.atom`**。每份一份 feed（实测 40 KB 量级），
  五份就是 200 KB/轮；且新增文件时还要先知道名字（同一条循环依赖）。
- **否掉：根清单 `tree-commit-info/<ref>`**（330 KB，实测）。它只为拿「`templates` 目录自身的 oid」
  ——而那只是「最近改过什么」的展示值，不是我们需要的最小判据；用逐文件 oid 已达目的。

### D2 探测用独立的 `redirect(Policy::none())` 客户端（选）

- **选它**：`releases/latest` 的版本号藏在 **302 的 `Location`** 里（实测 `Content-Length: 0`、
  无 ETag）。`reqwest` 默认跟随重定向，跟随后就只剩 `releases/tag/v1.2.1` 的 HTML 页面（几十 KB），
  还得再解析页面才能取 tag。关掉跟随 ⇒ 一次零正文 HEAD 就拿到。
- **否掉：跟随重定向再正则 `releases/tag/<tag>`**。那会把「读一个响应头」变成「下载并解析一个网页」，
  且网页改版即静默失效。
- **否掉：改 `llm::build_client()` 的重定向策略**。那是给 LLM 用的共享客户端，
  改它的行为会波及所有上游请求（有平台依赖）；本特性只需自己构造一个。
- **否掉：`releases.atom`（119 KB，实测 304 可用）**。它可用，但为拿一个 tag 传 119 KB 或
  发一次带条件的 119 KB 请求，不如零正文 HEAD；且 `releases.atom` 只给最近 10 个 tag 的正文，
  我们只需要最新那个。

### D3 纳入清单 = 内置清单 ∪ `auto.adopted`，**唯一的刷新面**（选）

```rust
/// 刷新面（唯一判定实现）：内置五份 ∪ 自动纳入。返回相对路径。
fn refresh_surface(meta: &Meta) -> Vec<String>
```

- **选它**：`UPSTREAM_TEMPLATES`（编译期常量）从此只表示「宿主保证存在于快照里的五份」，
  「这一轮要拉什么」由 `refresh_surface()` 单独回答。内置五份是**下限**（不因上游清单暂时读不到而消失），
  `adopted` 是**增量**。宪法 II（判据唯一）要求这个合并只实现一处。
- **否掉：直接把 `auto.adopted` 追加进 `UPSTREAM_TEMPLATES`**。那是 `const`，改不了；
  且「编译期内置」与「运行期发现」混进一个变量后，「为什么这份在刷新面里」就无从回答。
- **否掉：把 `adopted` 当成完整替身**。上游清单读不到时必须退回「拉内置五份」，
  否则一次探测故障就让模板完全停止更新。

### D4 「跳过下载」的判据写成纯函数，可单测（选）

```rust
/// 这一份要不要下载？返回原因（便于日志与测试断言）。
enum FetchReason { NewFile, Missing, LocalModified, PointerChanged, ForceFull }
fn fetch_reason(meta_entry: Option<&FileMeta>, local: Option<&[u8]>, upstream_oid: Option<&str>,
                force_full: bool) -> FetchReason
```

- **选它**：它把「跳过 vs 下载」的五个分支收进一个纯函数，测试不必造网络；
  日志里也就能直接说「因为 PointerChanged 才下载的」。
- **否掉：在 `refresh()` 的循环里内联 `if`**。五条分支 + 手动刷新（`force_full`）会让主循环
  变成一段没人敢改的条件泥潭，且无法单独测试。

### D5 `AutoState` 只**追加**字段，不重排既有字段（选）

```rust
pub struct AutoState {
    // 既有（顺序与含义都不动）
    last_checked_unix: u64, last_result: String, consecutive_failures: u32, last_error: Option<String>,
    // 新增，都带 #[serde(default)]
    upstream_version: Option<String>,      // 1.2.1（无 v 前缀）
    manifest_etag: Option<String>,         // 目录清单的 ETag
    manifest_digest: Option<String>,       // oid 表的内容指纹（对外读数用）
    oids: BTreeMap<String, String>,        // 相对路径 → 上游 oid
    adopted: BTreeSet<String>,             // 自动纳入的相对路径
    retired: BTreeSet<String>,             // 上游已消失的相对路径（本地保留）
    drift_unknown: bool,
}
```

- **选它**：老 `_meta.json` 缺这些字段时全部 `default` ⇒ 首次运行退化成「全量拉一遍」，
  与 `记账损坏时按空记账处理` 的既有取向一致（宁可多拉，不可猜）。
- **否掉：拆成 `_meta.json` 之外的新文件**。探测缓存、oid 表与 `adopted` 必须**同时**丢/同时重建；
  分开存会出现「有 adopted 但无 etag」这类半状态（spec Assumptions）。
- **否掉：把 `oid` 塞进 `FileMeta`（逐文件记账结构）**。`FileMeta` 回答「这份磁盘内容是谁写的」，
  而上游 `oid` 是「上游此刻是什么」——两者在 `kept_modified` 那类文件上会互相矛盾（本地改过但上游也变了）。
  分开两处，读数才能分别表达。

### D6 探测失败的三种降级（选）

| 探测 | 失败后果 |
|---|---|
| 目录清单 | `drift_unknown = true`；刷新面退回「内置五份 ∪ 既有 adopted」；**逐文件条件请求照旧**（既有行为，不丢）；不进 `failed` |
| 版本号 HEAD | 静默保留旧值；**不计入** `consecutive_failures`（它只是读数） |
| 单份文件下载 | 进 `report.failed`（既有行为不变） |

- **选它**：把「拿不到清单」与「拿不到文件」区分开——前者是**信息缺失**（我们照旧按已知清单工作），
  后者是**动作失败**（那一份确实没更新）。混成一种会把「上游端点改版」报成「模板更新失败」。
- **否掉：目录清单失败也算 `failed`**。那会让一次 GitHub 侧改动（`tree-commit-info` 下线）
  永久把 `last_result` 钉在 `failed`，而实际上模板仍在正常跟随（只是少了漂移侦测）。

### D7 写盘失败回流 `report.failed`（修既有缺陷）

`apply_upstream` 目前把写盘失败加进局部 `out.failed: usize`，而 `record_auto` 只看
`report.failed`（`Vec<(String,String)>`）⇒ 写盘失败被记成 `unchanged`、失败计数不涨、退避不生效。

改法：`ApplyOutcome.failed` 改成 `Vec<(String, String)>`，在 `refresh()` 里 `extend` 进
`report.failed`（在 `record_auto` 之前）。`out.failed` 是**唯一**的写盘失败来源，因此这是判据收敛到一个点。

### D8 `UPSTREAM.json` 与 README 的措辞：说清「谁改它」（修既有漂移）

- `UPSTREAM.json` 的 `note` 与 README 的「更新」一节都声称 `POST /api/spec-kit/update` 会更新
  `UPSTREAM.json`；代码不会（也不该：那是**编译期内嵌的 pin**，运行期改磁盘副本会让
  `GET /api/spec-kit` 的 `builtin` 段与磁盘副本各说一套）。
- 改法：把措辞改成「`UPSTREAM.json` 是**内置版 pin**（随 coder 版本发布），运行期不重写；
  运行期的上游读数在 `_meta.json` 的 `auto` 段」。这样文档与代码同义，且不新增行为。
- **否掉：让刷新真的去写本机层 `UPSTREAM.json`**。它会让「内置 pin」与「本机层副本」变成两份
  会漂移的出处；而 `builtin_pin()` 只读**内嵌**那份，用户看到的 `builtin` 段永远不会跟着变——
  等于写了一份没人读的文件。

## 数据与契约

### `_meta.json` 结构（唯一落盘面）

见 D5。既有 `files`（逐文件 `origin`/`sha`/`etag`）与 `upstream`（上次刷新记录）**不变**。

### `GET /api/spec-kit` 的 `auto` 段（对外读数）

```jsonc
{
  "auto": {
    // 既有四个 + 周期读数
    "interval_secs": 21600, "tick_secs": 600,
    "last_checked_at": "2026-10-17T15:29:28+08:00",
    "next_due_secs": 15289,
    "last_result": "unchanged",
    "consecutive_failures": 0, "last_error": null,
    // 新增
    "upstream_version": "1.2.1",          // 最近 release 的 tag（去 v 前缀）；未取到为 null
    "manifest": "9c1f...:7",              // 上游清单指纹（oid 表 + 条目数）；未取到为 null
    "adopted": ["templates/lessons-template.md"],
    "retired": [],
    "drift_unknown": false
  },
  "files": [ { "path": "templates/spec-template.md", "origin": "upstream", "bytes": 4556,
               "upstream_oid": "756d63212987152564ed0a52ddfd7f8e9b504e09" } ]
}
```

- `files[].upstream_oid`：本机层副本**对应**的上游指针（`oids` 表的投影）；没有记录时为 `null`。
  它回答「这份文件跟哪个上游版本对得上」，是 `origin` 之外唯一能回答「新不新」的读数。
- 所有新增键都有默认值，旧客户端（无前端消费方，纯运维读数）不受影响；`auto` 段原有键名与顺序不动。

### 内部接口（本次改动的契约面）

| 位置 | 变更 |
|---|---|
| `spec_kit::refresh_surface(&Meta) -> Vec<String>` | 新增（刷新面唯一实现） |
| `spec_kit::is_adoptable_template(&str) -> bool` | 新增（纳入门唯一实现，见 R3） |
| `spec_kit::fetch_reason(..) -> FetchReason` | 新增（跳过判据唯一实现） |
| `spec_kit::probe_manifest(client, base, etag) -> ProbeOutcome` | 新增（目录清单探测） |
| `spec_kit::probe_release_version(client, base) -> Option<String>` | 新增（`releases/latest` 的 302） |
| `spec_kit::probe_client() -> reqwest::Client` | 新增（`redirect(Policy::none())`） |
| `spec_kit::auto_refresh_if_due` / `refresh` | 改为「先探测、后按 `fetch_reason` 决定拉哪些」 |
| `ApplyOutcome::failed` | `usize` → `Vec<(String, String)>`，并 `extend` 进 `report.failed` |
| `AutoStatus` | + `upstream_version` / `manifest` / `adopted` / `retired` / `drift_unknown` |
| `FileStatus` | + `upstream_oid: Option<String>` |
| 路由 | **路径不变**；`status_payload` 的 `auto` 段与 `files[]` 自动带上新字段（结构体序列化） |

`UPSTREAM_TEMPLATES` 常量本身**保留**且语义收窄为「内置保证存在的五份模板」；
`refresh_surface()` 以它为下限。`fetch_commit`（`api.github.com`）**删除**：它已被实测证明取不到，
留着只会每年 60 次无效请求 + 一条误导性日志。

## 测试策略

| 层 | 测什么 | 怎么测 | 失败时怎么定位 |
|---|---|---|---|
| 纯函数单测 | `is_adoptable_template` 的六条负例（目录名 / 非 md / 含 `/`、`\`、`..` / 隐藏 / 超长）与两条正例；`fetch_reason` 的五个分支；`refresh_surface` 的合并与去重 | 直接调函数 | 断言失败即定位到那个函数 |
| 解析单测 | `tree-commit-info` JSON → `{名 → oid}`：正常、缺 `oid` 字段、`entries` 为空、含目录项、非 JSON | 直接调解析函数 | 解析函数 |
| 桩端到端 | US1：一轮后读数齐全且没打 `api.github.com`；US2：清单加一份 → 采纳落盘 → 下一轮进刷新面；US3：两轮都 304 → 第二轮零文件 GET，删一份 → 补回 | `axum` 桩 + 请求计数 + 头断言 | 计数不对 = 跳过判据；读数不对 = 记账落盘 |
| 反向对照 | 写盘失败回流（SC-004 第一条）、跳过下载（SC-004 第二条） | 手工改坏 → 跑用例 → 记录红 → 还原 | — |
| 既有回归 | 内嵌快照完整性、pin 可解析、同步三条分支、上下文段无反斜杠、命令与快照一致 | `cargo test -p app --bins` | 编译期/断言直接指出 |

`_meta.json` 的向后兼容另有断言：写一份**缺全部新字段**的旧记账 → 读回不 panic、
`auto_status()` 的新字段全为默认值、`drift_unknown = false`。

## Constitution Check

*GATE: 必须先通过，设计后复查一次。*

| 条款 | 判定 | 依据 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | 本方案否掉了 spec 初稿的两处推测（atom feed 按路径、`oid` = blob sha），依据是 `research.md` R1/R2 的实测记录；交付时以桩用例与线上 `GET /api/spec-kit` 读数为证 |
| II. 判据唯一 | 符合 | 「刷新面」只由 `refresh_surface()` 回答、「要不要下载」只由 `fetch_reason()` 回答、「能不能纳入」只由 `is_adoptable_template()` 回答；`UPSTREAM_TEMPLATES` 降为下限常量，不再当刷新面用 |
| III. 长期存活的资源必须有界 | 符合 | 探测缓存新增三个 `BTreeMap`/`BTreeSet`，上限由**上游清单规模**决定（实测 7 条），且每轮**整体替换**而非累积；`retired` 同理。无常驻循环改动（沿用既有 `resident::drive`），无新句柄（探测客户端是短生命周期，每轮用完即弃） |
| IV. 破坏性改动先确认回滚 | 符合 | 不删任何文件（`retired` 只标记不删）；`_meta.json` 只加字段（`#[serde(default)]`）；回滚 = `git revert` + 删 `_meta.json`（下一轮重建）。**本特性无迁移脚本** |
| V. 门禁改动必做反向对照 | 符合（任务里落实） | SC-004 两条反向对照，命令与输出记进 `tasks.md` |
| VI. 改动完整性 | 符合 | 变更面见表（含测试与三处 docs）；反向自检见下 |
| VII. 验证分级如实标注 | 符合 | 桩用例证明「机制」；**「真实 GitHub 抓取面长期可用」属外部依赖，如实标未验证/有风险**（未文档化端点可能在任意时刻改变） |

无违背项，Complexity Tracking 不适用。

**设计后复查（本次特有的一处风险）**：探测依赖**未文档化**端点 `tree-commit-info`。
它一旦改版/下线，`drift_unknown` 会长期为 `true`——这是**正确**的降级（我们确实不知道漂移），
但读数的操作含义必须是「该看这个了」，因此 §读数里给了 `drift_unknown` 与 `last_result` 的分工：
前者说「不知道」，后者说「做了什么」。文档（`CONFIGURATION.md`）必须写清这一点，否则运维会把它当噪音。

## Project Structure

```text
specs/017-speckit-follow-upstream/
├── spec.md      # 本特性规范（已定稿，含 FR-001 的修订记录）
├── research.md  # 实测底座（R1 否掉 atom feed、R2 采用 tree-commit-info、R4b 版本号）
├── plan.md      # 本文件
└── tasks.md     # 任务清单（下一步）
```

### Source Code（改动面）

```text
crates/app/src/
├── spec_kit.rs               # 主要改动：探测、纳入门、跳过判据、记账字段、写盘失败回流、新单测
└── routes/spec_kit_admin.rs  # status_payload 的 auto 段说明（字段由结构体自动带上，注释要跟上）

crates/app/resources/speckit/
├── README.md                 # 「刷新会更新 UPSTREAM.json」→ 改成「内置 pin，运行期读数在 auto 段」
└── UPSTREAM.json             # 同一条措辞（note 字段）

docs/
├── CONFIGURATION.md          # §2.9 末节：自动跟随的新读数字段 + drift_unknown 的操作含义
├── DESIGN-spec-kit.md        # §2.7/§2.8 与契约面表：探测来源、纳入语义、被否掉的做法
└── DESIGN-architecture.md    # 常驻任务表里 spec_kit_refresh 那一行（描述已过时）
```

## 变更面清点（七类）

| 类别 | 要不要动 | 动哪里 |
|---|---|---|
| 前端 | 不动 | 无 UI 消费方（`grep api/spec-kit` 于 `frontend/src` 为空，已查证） |
| 后端（探测） | 动 | `spec_kit::{probe_manifest, probe_release_version, probe_client, parse_manifest}` |
| 后端（同步） | 动 | `spec_kit::{refresh_surface, is_adoptable_template, fetch_reason, refresh, apply_upstream, record_auto}` |
| 后端（读数） | 动 | `spec_kit::{AutoState, AutoStatus, FileStatus, auto_status, status}`；`routes/spec_kit_admin.rs` |
| 接口契约 | 动（**只增不改**） | `GET /api/spec-kit` 的 `auto.*` 新增 5 个键、`files[].upstream_oid`；原键名与语义不动 |
| 数据读写点 | 动 | `_meta.json` 的 `auto` 段字段（**无** SQLite 变更） |
| 配置项 | 不动 | 不新增开关；「停止跟随某份」= 改本机层那份文件（既有判据） |
| 测试 | 动 | `spec_kit.rs` 单测 + 新增桩用例；既有 `commands::tests::内置命令与快照文件一致` 必须保持绿（刷新面变了，但 `FILES`/`UPSTREAM_TEMPLATES` 不变） |
| 文档/规则/记忆 | 动 | 上面「改动面」三份 docs + 两份快照文档；`.coder/memory/spec-kit-默认模式.md` 的「自动更新」与「端点」两条要同步（交付时按实测定稿） |

**反向自检（从需求倒推）**：

1. 「跟到上游哪一版」→ `auto.upstream_version`（D6 + FR-011）✓
2. 「每份对上哪个上游版本」→ `files[].upstream_oid` ✓
3. 「上游加了模板自动跟」→ `refresh_surface` ∪ `is_adoptable_template` + 下载 ✓
4. 「上游删了要报出来」→ `retired`（不删本地）✓
5. 「探测失败不能谎称无漂移」→ `drift_unknown` ✓
6. 「api.github.com 不能用」→ 删 `fetch_commit` ✓
7. 「常态不要每次问 5 个文件」→ `fetch_reason` 跳过 ✓
8. 「写盘失败要可见」→ D7 ✓
9. 「文档别再说刷新会改 `UPSTREAM.json`」→ D8 ✓
10. 「不动 commands/ 与工作区模板」→ 非目标，`FILES` 与 `.specify/templates/` 都不动 ✓

## 回滚路径

- **代码**：`git revert <本次提交>`（无库表、无迁移、无删除动作）。
- **状态**：`_meta.json` 只加了字段，回滚后的旧代码读它会忽略未知键（`serde` 默认行为）⇒ 无需清理。
  若要彻底复位：删掉 `<数据目录>/spec-kit/_meta.json`，下一轮重建（既有语义：空记账 ⇒ 只补缺、不覆盖人改）。
- **本机层文件**：`retired` 只标记不删 ⇒ 回滚不会留下孤立文件。

## 部署

代码生效需 `pwsh ./build.ps1`（前端未改可 `-SkipFrontend`）+ 看门狗替换重启。
重启会中断宿主进程（含本会话与用户正在跑的任务）——本计划**不**自动执行构建部署；
`check.ps1` 全门禁与桩用例不依赖重启。交付说明里按实际情况标「未部署（原因）」。
