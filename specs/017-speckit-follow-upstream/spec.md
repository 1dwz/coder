# Feature Specification: spec-kit 快照自动跟随上游（加固 + 漂移侦测 + 自动纳入）

**Feature Branch**: `017-speckit-follow-upstream`

**Created**: 2026-10-17

**Status**: Draft

**Input**: 用户需求（2026-10-17，原话）：「优化 specs 的自动更新自动跟随 github 上游更新」
澄清结论（`ask_user_question`，2026-10-17）：范围 = **加固 + 漂移侦测 + 自动纳入**；检查节奏 = **保持 6 小时**。

## 背景（已查证的事实，非推测）

| 事实 | 查证方式 |
|---|---|
| 自动更新**已存在**：常驻任务 `spec_kit_refresh` 每 600s 醒一次，到期（6h）才发条件请求；失败指数退避 | `crates/app/src/spec_kit.rs:84-130`；`crates/app/src/main.rs:508-525` |
| 刷新面**写死在编译期常量**里，只有五份模板：`UPSTREAM_TEMPLATES` | `crates/app/src/spec_kit.rs:219-225` |
| 线上读数 `auto.last_result = unchanged`，但内置 pin 停在 `1.1.3 / 743539c`，上游已发布 **`v1.2.1`** | `GET http://127.0.0.1:7610/api/spec-kit` ＋ `https://github.com/github/spec-kit/releases.atom` 首条 `v1.2.1` |
| 上游**模板内容其实已是最新**（五份与 `main`、与 `v1.2.1` 逐字相同，`same=True`）——落后的是「出处读数」，不是内容 | 逐份下载 `raw.githubusercontent.com` 比对（`main` 与 `v1.2.1` 各跑一遍） |
| 取 commit 走 `api.github.com`，本机**实测 403 限流**（`rate.remaining = 0`）→ commit 永远取不到 | `GET https://api.github.com/rate_limit` 实测 |
| 但 `github.com` 的 atom feed **不受该限流**且**支持条件请求**（实测 304）：`commits/main/templates.atom`、`releases.atom` | 实测两个 feed 的 `ETag` 与 `If-None-Match → 304` |
| 目录条目可枚举且**支持条件请求**（实测 304）：`tree-commit-info/main/templates` 返回 `{entries:{名:{oid,date,...}}}`，7 条顶层条目（含 `commands` 目录与 `vscode-settings.json`） | 实测；同路径 `templates/commands` 返回 10 条，与 HTML 树页一致 |
| **缺陷 1（写盘失败不可见）**：`apply_upstream` 的写盘失败只加局部计数 `out.failed += 1`，从未回流进 `report.failed` → `record_auto` 把它记成 `unchanged`、失败计数不累加、退避不生效 | `crates/app/src/spec_kit.rs:709` vs `733-742` |
| **缺陷 2（文档与代码漂移）**：快照 `README.md` 声称 `POST /api/spec-kit/update` 会「更新 `UPSTREAM.json`」，代码只写本机层模板与 `_meta.json`，从不改内嵌的 `UPSTREAM.json` | `crates/app/resources/speckit/README.md` vs `crates/app/src/spec_kit.rs:665-724` |
| 首轮上下文段只告诉模型「五份模板」与一个手动刷新端点，没有版本/commits 读数 | `crates/app/src/spec_kit.rs:944-982` |

**核心矛盾（动机）**：自动化跑着，但**读不出它在跟谁**——commit 取不到（限流）、版本号不落盘、
上游模板集合变了也不会有人知道（刷新面是编译期常量）。于是「自动跟随上游」这句承诺无法被核对：
能不能算跟上，只能靠人去比对文件。

## User Scenarios & Testing

### User Story 1 - 上游指针可见且取得到（Priority: P1）

我在 `GET /api/spec-kit` 上就能读出「跟到上游哪一版、每份模板的上游指针是什么、上次何时探测」，
即使 `api.github.com` 被限流也必须拿得到——因为这份读数就是「自动跟随有没有在工作」的唯一凭据。

**Why this priority**：没有它，后面两条（漂移侦测、自动纳入）即使做了也无法核对是否生效。

**Independent Test**：临时桩服务器（本地 HTTP，喂 `tree-commit-info` JSON、`releases/latest` 的 302
与文件正文）→ 跑一次检查 → 断言 `auto.upstream_version` 等于 302 `Location` 里的 tag、
逐文件 `upstream_oid` 等于桩喂进的值；桩收到的路径里**没有** `/api/` 前缀的 API 调用。

**Acceptance Scenarios**：

1. **Given** 本机首次运行（无探测记账），**When** 一轮自动检查完成，**Then**
   `GET /api/spec-kit` 的 `auto` 段同时给出 `upstream_version`（如 `1.2.1`）、`manifest`（清单指纹）、
   `last_checked_at`，且 `files[]` 每项带 `upstream_oid`（40 位十六进制或 `null`）。
2. **Given** 目录清单与上次探测**同版本**（条件请求命中 304），**When** 再跑一轮，
   **Then** 读数**保持不变**（304 不清空既有值），且本轮不重写任何文件。
3. **Given** 目录清单探测失败（离线 / 反代返回错误页），**When** 一轮检查结束，**Then**
   `last_result = failed` 且 `last_error` 含失败原因；**已记录的上游指针不被清空**，
   `drift_unknown = true`（一次网络抖动不得让「跟到哪」变成假确定）。
4. **Given** 版本号探测失败但目录清单成功，**When** 一轮检查结束，**Then** 检查结论**不是** `failed`
   （版本号只是读数），已记录的 `upstream_version` 保留。

---

### User Story 2 - 上游新增模板会被发现并自动纳入（Priority: P2）

上游往 `templates/` 加一份新模板时，本机不用改代码、不用等发版就能拿到；
同时「上游删了什么」也要如实报出，不能悄悄当成没发生。

**Why this priority**：用户明确要求「自动跟随」，而当前刷新面是编译期常量——上游加文件我们永远看不见。

**Independent Test**：桩服务器先用一份含 5 个模板的目录清单跑一轮；再把清单改成 6 个（多一个
`templates/lessons-template.md`）跑第二轮 → 断言该文件落到本机层、`GET /api/spec-kit` 的
`auto.adopted` 列出它、且下一轮它进刷新面（桩看到对它的请求）。

**Acceptance Scenarios**：

1. **Given** 上游目录清单里出现一个不在刷新面内的 `templates/<名>.md`，**When** 一轮检查完成，
   **Then** 该文件被写入本机层 `templates/<名>.md`，`auto.adopted` 增列它，来源标 `upstream`。
2. **Given** 某份**被自动纳入**的模板在上游清单里消失了，**When** 一轮检查完成，
   **Then** 本机层那份**保留不删**，`auto.retired` 如实列出它（删除是不可逆动作，不自动做）。
3. **Given** 目录清单探测失败（拿不到清单），**When** 一轮检查完成，**Then** `auto.drift_unknown = true`
   且**不**纳入、**不**报 retired（不知道 ≠ 没有漂移）。
4. **Given** 上游清单里出现不符合模板命名形态的条目（`vscode-settings.json`、目录 `commands`、
   带路径分隔符或 `..` 的名字），**When** 一轮检查完成，**Then** 一条都不纳入。
5. **Given** 用户想停止跟随某份被自动纳入的模板，**When** 他改本机层那份文件的内容，
   **Then** 按既有「人改过」判据它此后不再被覆盖（无需新增配置项）。

---

### User Story 3 - 常态成本下降，且写盘失败不再被记成「没变化」（Priority: P3）

上游没变的时候不该每次都去问每一份文件；写盘失败必须让结论变红（现在会被记成 `unchanged`，
失败计数也不涨，退避形同虚设）。

**Why this priority**：不改善能力面，但决定前两条在 7x24 下是否可持续、以及故障是否可发现。

**Independent Test**：桩服务器对目录清单回 304、且本机层文件齐全、指针未变 → 一轮检查**零次**文件 GET
（桩服务器计数为 0）；另一轮让某个文件写入失败（把目标路径变成目录）→ 断言结论 `failed` 且
`consecutive_failures` 递增。

**Acceptance Scenarios**：

1. **Given** 目录清单命中 304、刷新面内文件在本机层齐全且指纹与记账一致，**When** 一轮检查完成，
   **Then** 本轮**不发起任何**模板文件请求，`last_result = unchanged`，`last_checked_at` 推进。
2. **Given** 本机层缺一份刷新面内的文件（被误删），**When** 目录清单同样 304，
   **Then** 本轮仍然把缺失那份拉回来（不能因为「上游没变」就不自愈）。
3. **Given** 某份模板写入失败，**When** 一轮检查完成，**Then** `report.failed` 含该项与原因、
   `last_result = failed`、`consecutive_failures` 递增（下一轮按退避提前重试）。

---

### Edge Cases

- 上游把模板**改名**（删旧名 + 加新名）：表现为「一条 retired + 一条 adopted」，两份都在读数里，不静默。
- 上游某份模板返回 404（清单里有但文件取不到）：该项进 `failed`，其余照常；已 adopt 的文件不留在
  `adopted` 里造成假象？——不：只把**成功写盘**的记进 `adopted`。
- `_meta.json` 被人删掉/写坏：按空记账处理（既有语义）→ 探测缓存与 `adopted` 一起丢失 ⇒ 下一轮
  退化成「全量拉一遍」，`adopted` 会在该轮重建（因为清单里那些文件仍在上游）。
- `releases.atom` 取不到但 `commits` feed 正常：`upstream_version` 保留旧值（`None` 时不写），
  不把整轮判失败——版本号只是读数。
- 目录 feed 未变但清单变了（理论上不该发生，但上游可能重写历史）：按**清单**为准（它才是刷新面的来源）。
- 上游在 `templates/` 里放**非 `.md`** 文件（`vscode-settings.json` 就是）：不纳入。

## Requirements

### Functional Requirements

- **FR-001**: 上游指针 MUST 从 `github.com` 的**网页抓取面**取得：模板集合与逐文件指针来自
  `tree-commit-info/<ref>/templates`，版本号来自 `releases/latest` 的 302 `Location`；
  **不得**依赖 `api.github.com`（本机实测 403 限流），**也不得**用 `commits/<ref>/<path>.atom`
  做目录级变更侦测（实测该 feed 对多级路径退化为仓库级，ETag 与内容都不按路径区分）。
- **FR-002**: 目录清单探测 MUST 使用条件请求（`If-None-Match`），ETag 落盘持久化，重启后仍生效。
- **FR-003**: 探测命中 304 时 MUST 保留既有读数（不得把逐文件指针表或版本号置空）。
- **FR-004**: 上游 `templates/` 顶层新增的 `*.md` MUST 自动纳入刷新面并写入本机层；
  纳入清单持久化，下一轮起进入刷新面（参与指针比对与更新）。
- **FR-005**: 自动纳入 MUST 只接受形如 `<名>.md` 的安全文件名（单段、无路径分隔符、无 `..`、非隐藏、
  长度有上限），非 `.md` 条目与子目录一律不纳入。
- **FR-006**: 刷新面内文件在上游清单里消失时，MUST 保留本地副本（不删除），并如实记入 `auto.retired`。
- **FR-007**: 目录清单探测失败时 MUST 置 `auto.drift_unknown = true`，且不纳入、不报 retired；
  此时退化为逐文件条件请求（既有行为），不得因探测失败而整轮判失败。
- **FR-008**: 目录清单命中 304、且刷新面内每份文件的本地指纹与记账一致、且指针未变时，
  本轮 MUST 跳过该文件的下载。
- **FR-009**: 刷新面内文件在本机层缺失时 MUST 仍然下载补齐（即使上游探测 304）。
- **FR-010**: 写盘失败 MUST 回流进 `UpdateReport::failed`（含相对路径与原因），从而让
  `last_result = failed` 且连续失败计数递增。
- **FR-011**: `GET /api/spec-kit` MUST 读得出：`auto.upstream_version`（最近 release 的版本号）、
  `auto.manifest`（上游逐文件指针表的内容指纹）、`auto.adopted` / `auto.retired`、
  `auto.drift_unknown`，以及逐文件的 `files[].upstream_oid`。
  `POST /api/spec-kit/update` 的响应沿用同一份状态。
- **FR-012**: 手动刷新（`POST /api/spec-kit/update`）MUST 仍然无条件拉全量（语义不变：现在就重新对一遍），
  但同样更新探测读数与纳入清单。
- **FR-013**: 首轮上下文段的措辞 MUST 与本机层实际内容一致（不再写死「五份模板」），
  并给出「自动跟随 → 用读数核对」的入口。
- **FR-014**: 快照 `README.md` 关于「刷新会更新 `UPSTREAM.json`」的说法 MUST 与代码一致（现在不一致）。

> **修订记录（2026-10-17，依据 `research.md` R1 的实测）**：FR-001 原写作「从 `commits/<ref>/templates.atom`
> 取 commit」；实测该 feed 对多级路径返回**仓库级**内容（与 `templates/commands.atom` 的 ETag 与
> 条目列表逐条相同），拿它做目录级侦测会误判 304。改为 `tree-commit-info` 的逐文件指针（`oid`）
> 作为「变没变」的判据，版本号走 `releases/latest` 的 302。FR-011 的 `templates_commit` 随之取消
> （目录级 commit 需要 330 KB 的根清单才能拿到，代价不成比例），改为逐文件 `upstream_oid` + 清单指纹。

### Key Entities

- **上游探测缓存**：三个探测各自的 `ETag` 与上次取到的值（commit sha / tag / 条目名集合）。
  它是「上游变没变」的唯一凭据，落盘在 `_meta.json`。
- **刷新面（refresh surface）**：内置五份模板 ∪ 自动纳入的模板。它是「哪些文件会被条件请求与更新」的唯一清单。
- **漂移**：上游目录清单与刷新面的差集（新增 = 待纳入，消失 = retired）。

## 非目标（明确不做）

- **不自动纳入上游 `templates/commands/*.md`**：那批是给上游 CLI 与另一套 harness 用的流程编排，
  coder 的 `commands/*.md` 是自写口径（依赖本仓工具与纪律），拉过来只会与模式指令冲突。
- 不做上游正文的**内容审查**：只做文件名与体积/编码的基本护栏，不判断「这份模板该不该进流程」。
- 不改检查周期（保持 6 小时）与心跳（10 分钟）、不改退避算法。
- 不改 `.specify/templates/` 的复制时机与所有权（项目自己的模板仍归项目，宿主不回归覆盖）。
- 不引入新的配置项/开关：纳入与退出的唯一旋钮是「改本机层那份文件」（既有 `人改过` 判据）。
- 不改前端（设置页不新增卡片、不加按钮）。
- 不给 `api.github.com` 加 token/认证（那是把外部凭据塞进本仓，另一件事）。

## Success Criteria

### Measurable Outcomes

- **SC-001**: 本地桩服务器端到端用例：一次检查后 `auto.upstream_version` 等于桩 `Location` 里的 tag、
  `auto.manifest` 非空且 `files[].upstream_oid` 等于桩喂进的值；桩服务器**零次**收到 `api.github.com`
  类请求（以桩收到的路径计数断言）。
- **SC-002**: 同一桩：第二轮把清单加一份模板 → 该文件落盘、`auto.adopted` 含它、
  且下一轮它进刷新面（桩看到对该文件的请求）。
- **SC-003**: 同一桩：两轮都 304 且本机层齐全 → 第二轮模板文件请求计数为 0（跳过下载）；
  人为删掉本机层一份 → 再跑一轮，该文件被补回。
- **SC-004**: 反向对照（必须实际执行并记录）：把「写盘失败回流 failed」改回只加局部计数 →
  `写盘失败必须可见` 那条用例变红；把「跳过下载」的判据去掉 → 跳过用例变红。还原后复绿。
- **SC-005**: `pwsh ./check.ps1` 退出码 0（fmt + clippy `-D warnings` + Rust 三项 + 前端门禁）。

## Assumptions

- `tree-commit-info/<ref>/<path>` 与 `releases/latest` 的 302 属于 GitHub 网页 UI 的公开抓取面：
  已实测可用、前者支持 `If-None-Match`（304）、后者零正文。两者都**未文档化**，因此失败一律按
  「不知道」处理（FR-007），不阻塞既有刷新、不进 `/api/health` 降级判据。
- 「跟到哪一版」取**最近 release 的 tag**（`v1.2.1` → `1.2.1`）：上游 `pyproject.toml` 的主版本号
  在 release 之间带 `.dev0` 后缀（实测 `1.2.2.dev0`），release tag 才是可对外声称的版本。
- 「这个文件改过没有」用 `tree-commit-info` 的 `oid`（实测 = 最后触及该路径的 commit，与
  `commits/<ref>/<path>.atom` 首条一致；**不是** blob sha）。同一 commit 改多个文件时 oid 相同，
  但每个文件的 oid 只在自己被触及的 commit 上变 ⇒ 判断成立；`git mv`/revert 会让 oid 保守地变
  （多下载一次，方向安全）。
- 自动纳入的代价（用户已在澄清里接受）：上游加什么就跟什么，新增文件的语义无人把关；
  代价的对冲是「读数可见 + 可手改退出 + 不自动删除」。
- 探测缓存、`oid` 表与 `adopted` 与其余记账同住 `_meta.json`（不新增文件）：它们必须一起丢、一起重建，
  分开存会出现「有 adopted 但无 etag」这类半状态。
