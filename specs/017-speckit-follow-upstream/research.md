# Research: spec-kit 快照自动跟随上游

**Feature**: `017-speckit-follow-upstream`｜**Created**: 2026-10-17

本文是 `plan.md` 的事实底座：每条结论都附「怎么验的」，实现阶段不再重做调研。

## R1. 上游指针该从哪取（替换 `api.github.com`）

| 候选 | 实测结果 | 结论 |
|---|---|---|
| `GET https://api.github.com/repos/github/spec-kit/commits/main` | **403**：`API rate limit exceeded for <ip>`，`rate.remaining = 0`（未认证 60/h 已用尽） | 否掉：不稳定且需要凭据才可靠 |
| `GET https://github.com/github/spec-kit/commits/main/templates.atom` | 200，40 KB，首条 `<id>…Grit::Commit/<40 位 sha></id>`；`ETag: "a2de39ab529902703245fb3d481b3fc2"`；条件请求 → **304** | **否掉（重要发现）**：见下「atom 的路径陷阱」 |
| `GET https://github.com/github/spec-kit/releases.atom` | 200，119 KB，首条 `releases/tag/v1.2.1`；`ETag: W/"14af3abc…"`；条件请求 → **304** | 可用，但 119 KB；见下 `releases/latest` |
| `HEAD https://github.com/github/spec-kit/releases/latest`（不跟随重定向） | **302**，`Location: …/releases/tag/v1.2.1`，`Content-Length: 0`（零正文），`Cache-Control: no-cache`、**无 ETag** | **采用**（版本号：一次 0 字节的 HEAD；无条件请求可用，故与目录探测同轮执行、结果只在拿到新 tag 时落盘） |

### atom 的路径陷阱（实测推翻了我最初的设计）

`commits/<ref>/templates.atom` 与 `commits/<ref>/templates/commands.atom` 的 **ETag 完全相同**
（都是 `a2de39ab529902703245fb3d481b3fc2`），且前 5 条 commit 列表**逐条相同**——
说明对多级路径，GitHub 的 atom feed 退化成 `commits/<ref>.atom` 的**仓库级** feed，不按子路径过滤。
后果：拿它对 `templates/` 做条件请求，会在「`templates/` 其实变了、但仓库级 feed 未变」时误判 304。
作为对照，`commits/main.atom` 的 ETag 是 `3dd057af…`（与 `templates.atom` 不同），
交叉验证：把 `templates.atom` 的 ETag 发给 `commits/main.atom` → **200**（未命中），
发给 `templates/commands.atom` → **304**（命中，正因为它俩是同一份内容）。

⇒ **结论：不用 atom feed 做目录级变更侦测。**

## R2. 上游模板集合怎么枚举（漂移侦测 + 逐文件变更侦测）

| 候选 | 实测结果 | 结论 |
|---|---|---|
| `GET https://api.github.com/repos/github/spec-kit/contents/templates` | **403**（同上限流） | 否掉 |
| 抓 HTML 树页 `https://github.com/github/spec-kit/tree/main/templates` 正则 | 200，能抽出 7 条名字，但**依赖网页 DOM 结构**，改版即静默失效 | 否掉（不稳定且失败无声） |
| `GET https://github.com/github/spec-kit/tree-commit-info/main/templates`（`Accept: application/json` + `X-Requested-With: XMLHttpRequest`） | **200**，18 KB，`{"entries":{"<名>":{"oid","url","date","shortMessageHtmlLink"}}}`；顶层 7 条：`checklist-template.md`/`commands`/`constitution-template.md`/`plan-template.md`/`spec-template.md`/`tasks-template.md`/`vscode-settings.json`；`ETag: W/"4a927e0b…"`；条件请求 → **304** | **采用**（唯一的一站式来源：集合 + 逐文件指针 + 条件请求） |
| `.../tree-commit-info/main/templates/commands` | 200，10 条（`analyze/checklist/clarify/constitution/converge/implement/plan/specify/tasks/taskstoissues`） | 仅核对用，**不纳入**（非目标） |

三条配套实测：

- **缺 `Accept: application/json` 时返回 406**（reqwest 默认不发该头）⇒ 必须显式设置；
  另需 `X-Requested-With: XMLHttpRequest`（实测带它才稳定返回 JSON）。
- **ETag 按路径区分**（`main` = `98dab7a6…` / `main/templates` = `4a927e0b…` / `main/templates/commands` = `fe336dc4…`），
  且条件请求实测 304 ⇒ 可安全用于目录级「变没变」。
- **`oid` = 最后触及该路径的 commit**（不是 blob sha）：拿 `plan-template.md` 的 `oid`
  （`87a9690c…`）与 `commits/main/templates/plan-template.md.atom` 的首条 commit 比对——
  **完全一致**；而 `git hash-object` 算出的本地 blob sha（`36f2eab1…`）不相等。
  ⇒ 可用作「这个文件自上次以来改过没有」的逐文件指针（同 commit 改多个文件时 oid 相同，
  但每个文件的 oid 只在自己被触及的 commit 上变，因此判断成立）。
  副作用：`git mv`/revert 之类会保守地让 oid 变（多下载一次），方向安全。

`tree-commit-info` 是 GitHub 的**未文档化**端点 ⇒ 按 FR-007 处理：拿不到就是 `drift_unknown`，
绝不当成「无漂移」。目录名字段在 `entries` 里与文件混在一起（`commands` 那条 `oid` 是其最后提交），
靠 R3 的命名门排除。

## R3. 纳入的护栏该定在哪

上游 `templates/` 顶层实测有 `commands`（目录）与 `vscode-settings.json`（非 md），两者都不得纳入。
判据（唯一实现将落在 `spec_kit::is_adoptable_template`）：

1. 必须以 `.md` 结尾（大小写敏感，与上游一致）；
2. 必须是单个路径段：不含 `/`、`\`，不含 `..`，不以 `.` 开头；
3. 长度上限 128 字符；
4. 不得与内置的不可刷新文件同名（`UPSTREAM.json` / `README.md` / `LICENSE`）——
   否则一次目录误报就能把出处记录本身覆盖掉。

## R4. 跳过逐份下载的判据（FR-008 / FR-009）

可以跳过的**全部**条件（缺一都要下载）：

- 目录清单条件请求命中 304（集合与 `oid` 表都与上次相同）；
- 刷新面内**每一份**文件都满足：本机层存在 且 记账指纹与内容一致（「还是宿主写的那份」）
  且 `oid` 与记账里存的那次相同。

第三条存在的理由（实测推论，不是假设）：本机层文件被删/被手改时，若只看前两条，就永远不会自愈——
既有 `sync_layer` 的「误删自愈」语义也会在周期检查里丢一半。而「人改过」的文件本来就不该下载
（`apply_upstream` 会拦）。

> 注意：跳过 ≠ 不更新记账。命中「无需下载」也要写 `last_checked_unix` 与 `AutoState`，否则
> `next_due_secs` 会立刻到期 → 变成每 10 分钟一轮的暴力轮询（既有退避逻辑的反向陷阱）。

## R4b. 版本号探测（`releases/latest` 的 HEAD）

`HEAD https://github.com/github/spec-kit/releases/latest` 实测：**302**，`Location` 尾部是 tag，
`Content-Length: 0`，**没有 ETag**（`Cache-Control: no-cache`）⇒ 无法条件请求，每次都是一个新的 HEAD。

取舍：

- 它零正文、单次开销约 200 ms（实测 3 次 2.0/2.5 s 含别的请求；HEAD 自身在 curl 计时里 < 400 ms），
  6 小时一次完全可接受，**但**必须保证它**不参与判定失败**：版本号只是读数，取不到就保留旧值（spec Edge Cases）。
- 因此它排在目录探测**之后**、且只在「目录探测本轮成功或命中 304」时才发，避免离线时白打一次超时。
- 失败不计入 `consecutive_failures`（那会把「只是没有 tag 可读」变成服务降级）。

## R5. 账号/凭据

`api.github.com` 未认证 60/h，本机出口 IP 已被别的进程用尽（实测）。**不引入 token**（非目标）：
所有探测都走 `github.com` 网页面（`tree-commit-info` 与 `releases/latest` 的 302），不消耗 API 配额。

## R6. 桩服务器测试的可行性

既有用例已多次用「`TcpListener::bind("127.0.0.1:0")` + `axum::Router` + `axum::serve`」
做进程内桩服务（`llm/tests.rs:259-266`、`plugins/tests.rs:106-114`、`agent/tests.rs:2079-2086`）。
本特性的测试同样走这条路径：桩 `/api/tree-commit-info/<path>`、`/releases/latest`（302）、
`/<ref>/<rel>`（文件正文）三类路由，全部基址都可注入 ⇒ 可断言请求次数、
`If-None-Match` 头、以及「304 时一次文件 GET 都没发」。

`reqwest` 的跟随重定向：`Client::builder()` 默认跟随，而本特性需要**读** `Location` 而不跟随。
既有 `llm::build_client()` 不关闭重定向，因此测试里桩的 `releases/latest` 应直接回 302
（`reqwest` 会跟到 `Location`——所以实现里必须用 `redirect(Policy::none())` 的客户端，
或者在测试里接受「跟随后的 200」）。**决定：实现侧为探测单独构造 `redirect(Policy::none())` 的
`reqwest::Client`**（一条 `Client::builder().redirect(reqwest::redirect::Policy::none())`），
使「读 Location」这件事在桩与真实环境行为一致；不改为共享 `state.http`（那会把重定向策略改给 LLM 用）。

## R7. 反斜杠与时间词红线

`spec_kit::tests::内嵌快照完整` 断言「非 `templates/` 且非 `LICENSE` 的正文不得含反斜杠」。
本特性要改的快照 `README.md`、`UPSTREAM.json` 都在该断言覆盖范围内 ⇒ 新增文字一律用正斜杠。
另外 `prompt_render` 的红线只管 prompt 与内置规则，不含本快照；但首轮上下文段（`context_section`）
的既有断言要求无反斜杠，新增读数也要遵守。

## R8. 上游清单的“已知非模板条目”

实测 `templates/` 顶层除五份模板外还有：`commands`（目录）、`vscode-settings.json`（非 md）。
上游未来也可能加 `templates/<别的>.json`。因此纳入门必须同时挡「目录」与「非 md」，
而不是靠一份黑名单。反过来，若上游改名某份模板（`spec-template.md` → `specification-template.md`），
表现为「一条 retired + 一条 adopted」——本特性**有意**不把它当同一次改名合并。
