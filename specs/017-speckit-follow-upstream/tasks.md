# Tasks: spec-kit 快照自动跟随上游

**Feature**: `017-speckit-follow-upstream` | **Plan**: [`plan.md`](./plan.md) | **Spec**: [`spec.md`](./spec.md)

约定：`[P]` = 可并行（不同文件、无共享状态）；`[USx]` = 所属用户故事；
每条都写**验证判据**（跑哪条命令 / 看到什么算通过）。

## 共享前置（先做完这一段，任何故事都不该在此之前开工）

- [X] T001 [P] 在 `crates/app/src/spec_kit.rs` 把 `AutoState` 追加七个新字段
      （`upstream_version` / `manifest_etag` / `manifest_digest` / `oids` / `adopted` / `retired` / `drift_unknown`），
      全部 `#[serde(default)]`；`FileStatus` 加 `upstream_oid: Option<String>`。
      验证：`cargo test -p app --bins spec_kit` → `旧记账缺新字段按默认值读回` 绿（25 passed）。
- [X] T002 [P] 在 `crates/app/src/spec_kit.rs` 加三个纯函数：`refresh_surface(&Meta)`、
      `is_adoptable_template(&str)`、`fetch_reason(..) -> FetchReason`（见 plan D3/D4）。
      验证：`cargo test -p app --bins spec_kit` → `纳入门挡住目录与非md与不安全名` /
      `跳过判据六分支` / `刷新面是内置并上已采纳` 三条绿。
- [X] T003 在 `crates/app/src/spec_kit.rs` 加 `probe_client()`（`redirect(Policy::none())`）与
      `parse_manifest(&[u8])`（`tree-commit-info` JSON → 名 → oid）。
      验证：`cargo test -p app --bins spec_kit` → `清单解析五种输入` 绿（正常/缺 oid/entries 空/非 JSON/缺 entries）。

## US1（P1）上游指针可见且取得到

- [X] T004 [US1] 实现 `probe_manifest(client, base, etag) -> ProbeOutcome`
      （`{base}/{repo}/tree-commit-info/{UPSTREAM_REF}/templates`；带 `Accept: application/json` 与
      `X-Requested-With: XMLHttpRequest`；304 → `NotModified`）。
      验证：`桩上一轮检查把读数与纳入跑通` 的请求记录断言里可见该请求、第二轮带 `If-None-Match` 命中 304。
- [X] T005 [US1] 实现 `probe_release_version(client, base) -> Option<String>`
      （`HEAD {base}/{repo}/releases/latest`，不跟随重定向，读 `Location` 尾部 tag 并去 `v` 前缀）。
      验证：同一条桩用例断言 `auto.upstream_version == Some("1.2.1")`（桩回 `302 Location: /releases/tag/v1.2.1`）。
- [X] T006 [US1] 在 `refresh()` 接入两个探测并把读数写进 `AutoState`（304 保留旧值、失败置
      `drift_unknown`）；**删除** `fetch_commit` / `GITHUB_API` 及其调用。
      验证：`cargo test -p app --bins spec_kit` 绿；`Select-String api.github.com crates/app/src` 无命中
      （仅 `WEB_BASE` 的注释里以「为什么不用它」的形式出现）。
- [X] T007 [US1] 在 `routes/spec_kit_admin.rs` 补注释说明新读数（字段由结构体序列化自动带上）。
      验证：`pwsh ./check.ps1 -Fast` → clippy 零告警（实跑 `cargo clippy --workspace --all-targets -- -D warnings` 退出码 0）。

## US2（P2）上游新增模板会被发现并自动纳入

- [X] T008 [US2] `refresh()` 用 `refresh_surface(&meta)` 取代 `UPSTREAM_TEMPLATES` 作为循环源；
      清单里通过纳入门且不在刷新面的条目 → 下载 → **写盘成功才**记入 `adopted`。
      验证：桩用例断言 `auto.adopted == ["templates/lessons-template.md"]` 且文件已落盘。
- [X] T009 [US2] 计算 `retired = adopted − 上游清单`：只记不删。
      验证：桩用例第三轮删掉该条目 → `auto.retired` 含它且本地文件仍在。
- [X] T010 [US2] 清单探测失败时 `drift_unknown = true`、不采纳、不报 retired、
      刷新面退回内置五份 ∪ 既有 adopted 并继续逐文件同步。
      验证：桩用例第四轮（桩回 500）→ `drift_unknown == true`、`oids` 未被清空、版本号保留旧值。
- [X] T011 [US2] 人工退出路径确认（复用既有 `untouched` 判据，不新增配置项）。
      验证：`改过的已采纳模板退出跟随` 绿（判成 `LocalModifiedUpstreamChanged`，跳过且 `report_kept()`）。

## US3（P3）常态成本下降，写盘失败可见

- [X] T012 [US3] `refresh()` 用 `fetch_reason(..)` 决定每份拉不拉。
      验证：桩用例第二轮断言 **零文件请求**（`round2` 里没有任何 `/main/templates/`），
      且第二轮附「删掉 plan-template.md → 该文件被补回」。
- [X] T013 [US3] `ApplyOutcome::failed` 改 `Vec<(路径, 原因)>` 并 `extend` 进 `report.failed`（在 `record_auto` 之前）。
      验证：`写盘失败必须可见` 绿（**在桩端到端里**：把目标做成目录 → `report.failed` 含该项、
      `last_result == "failed"`、`consecutive_failures >= 1`、错误信息指到具体文件）。
- [X] T014 [US3] 反向对照一（写盘失败回流）：见末尾「验证记录 A」——**已实测变红**，还原后复绿。
- [X] T015 [US3] 反向对照二（跳过下载）：见末尾「验证记录 B」——**已实测变红**，还原后复绿。

## 收尾（文档同步 + 全量验证）

- [X] T016 [P] `crates/app/resources/speckit/README.md`：`UPSTREAM.json` 改为「内置 pin、运行期不重写」；
      「三种更新路径」→「四条」（首条为自动跟随，含自动纳入语义）；模板表注明上游新增会被纳入。
      验证：`cargo test -p app --bins spec_kit` → `内嵌快照完整` 绿（无 NUL、无反斜杠、非空）。
- [X] T017 [P] `crates/app/resources/speckit/UPSTREAM.json`：`note` 同口径改写（无「由 update 更新」的旧说法）。
      验证：`内置pin可解析` 绿。
- [X] T018 [P] `docs/DESIGN-spec-kit.md`：§2.7 重写（先探测后定向下载、atom 路径陷阱、api.github.com 实测 403）、
      新增 §2.7b 语义边界、§2.8 补写盘失败回流与探测读数落盘、§4 契约面、§5 边界、§6 用例表。
      验证：`cd frontend && npm test` → `architectureDoc.test.mjs` 绿（引用符号存在 + 索引已登记）。
- [X] T019 [P] `docs/CONFIGURATION.md` §2.9 末节：四步流程、`auto` 各键含义表（含 `drift_unknown` 的操作含义）、
      四条更新路径、`UPSTREAM.json` 定位；§5.5 补「commands 不随上游刷新」。
      验证：`cd frontend && npm test` 绿。
- [X] T020 [P] `docs/DESIGN-architecture.md` 常驻任务表 `spec_kit_refresh` 行按新行为改写。
      验证：`cd frontend && npm test` 绿。
- [X] T021 同步 `.coder/memory/spec-kit-默认模式.md`（见该文件「自动跟随」段）。
      验证：人工复核无 `api.github.com` 作为「取 commit 的来源」的旧说法
      （`Select-String api.github.com .coder/memory/spec-kit-默认模式.md` 仅剩「不用它」的说明）。
- [X] T022 全量门禁：`pwsh ./check.ps1`。验证：退出码 0（见「验证记录 D」的第一轮与修正）。
- [X] T023 线上读数抽查：见「验证记录 E」——**未部署，故线上仍是旧版本**，如实标注。

## 追溯（任务 → 需求）

| 任务 | 对应 |
|---|---|
| T001 / T007 | FR-011（读数契约） |
| T002 | FR-004 / FR-005（纳入门）、FR-008（跳过判据）、FR-006（刷新面唯一实现） |
| T003 | FR-001（抓取面）、FR-002（条件请求） |
| T004 | FR-001 / FR-002 / FR-007（探测与降级） |
| T005 | FR-001（版本号来源） |
| T006 | FR-001 / FR-003 / FR-013 的读数部分 |
| T008 | FR-004 / FR-005 |
| T009 | FR-006 |
| T010 | FR-007 |
| T011 | 非目标「不新增配置项」的正向确认（复用既有判据） |
| T012 | FR-008 / FR-009 |
| T013 | FR-010 |
| T014 / T015 | SC-004（宪法 V） |
| T016 / T017 | FR-014 |
| T018 / T019 / T020 | FR-013 |
| T022 | SC-005 |

## 验证记录

### A. 反向对照：写盘失败回流（T014 → SC-004 第一条）

改坏：把 `refresh()` 里的 `report.failed.extend(outcome.failed.iter().cloned());` 换成注释。

```
cargo test -p app --bins 写盘失败必须可见
→ FAILED
  panicked at crates\app\src\spec_kit.rs:2433:13:
  写盘失败必须进 report.failed 且带原因；实际: []
结果: 0 passed; 1 failed
```

还原后：`test result: ok. 25 passed; 0 failed; 1 ignored`。

> **过程中修掉了一条假绿**：这条用例第一版是「直接调 `apply_upstream` + `record_auto`，用例自己把
> 两份东西拼起来」。做反向对照时它**照样绿**——因为删掉的是生产里的合并逻辑，用例根本没走那条路。
> 已改成**在桩端到端里构造真实写盘失败**（把目标路径做成目录 + 指针变更），再跑反向对照才变红。

### B. 反向对照：跳过下载（T015 → SC-004 第二条）

改坏：把 `if !reason.needs_download() { continue; }` 换成 `let _ = reason;`（每轮全拉）。

```
cargo test -p app --bins 桩上一轮检查把读数与纳入跑通
→ FAILED
  US3-1 清单 304 且本地齐全时不得再拉文件；实际: [
    GET .../templates/checklist-template.md, .../constitution-template.md,
    .../lessons-template.md, .../plan-template.md, .../spec-template.md,
    .../tasks-template.md ]
```

还原后：绿。

### C. 反向对照：304 但无指针仍按「不知道」（新增判据）

改坏：把 `NotModified` 分支改回无条件 `manifest_known = true` + `drift_unknown = false`。

```
cargo test -p app --bins 清单304但无指针时仍按不知道处理
→ FAILED
  panicked at crates\app\src\spec_kit.rs:2636:13:
  304 但账本里没有指针时不得声称「无漂移」
```

还原后：绿。

> 还原后有一次启动失败，根因是 `Copy-Item` 保留备份的 mtime ⇒ cargo 增量编译没有重建
> （`(Get-Item …).LastWriteTime = Get-Date` 后复跑即绿）。不是代码问题。

### D. 全量门禁

第一轮 `pwsh ./check.ps1` → 退出码 **1**：`rustfmt` ✗（新增代码未格式化），其余五项 ✓。
第二轮 → **2 项失败**：`rustfmt` ✗ 与 `clippy` ✗（`field assignment outside of initializer`，
我把 `AutoState` 的字段赋值写在了 `Default::default()` 之后）。

修法：`cargo fmt --all`；把该处改成结构体字面量 `AutoState { manifest_etag: …, ..Default::default() }`。
逐项复核：`cargo fmt --all -- --check` = 0、`cargo clippy --workspace --all-targets -- -D warnings` = 0。

**最终**：`pwsh ./check.ps1` → 退出码 **0**，6 项全 ✓（rustfmt / clippy / Rust 测试 / 前端契约+静态检查 /
前端端到端 / 前端构建）。

### E. 联网真拉（真实 GitHub，非桩）

`cargo test -p app --bins 真实上游刷新可写盘 -- --ignored`

```
test spec_kit::tests::真实上游刷新可写盘 ... ok
test result: ok. 1 passed
```

这条同时证明：真实 `tree-commit-info` 拿得到清单指纹与逐文件指针、真实 `releases/latest`
拿得到版本号、第二轮**零下载**（`written` 与 `not_modified` 皆空）。

> 顺带修掉一处**旧断言过时**：它原断言「第二轮应全部命中 304（`not_modified.len() == 5`）」。
> 新语义下跳过发生在**下载之前**，因此第二轮一条文件请求都不发、`not_modified` 自然为空——
> 旧断言按新行为必然红。已改为断言「零下载 + 探测读数齐全」，理由写在用例文档注释里。

### F. 线上读数（未部署）

本机服务当前跑的是**旧构建**，因此 `GET /api/spec-kit` 仍报旧形状（无 `upstream_version` /
`manifest` / `adopted` / `retired` / `drift_unknown`）。**未验证**：新读数在线上进程里的实际取值。
原因：生效需要 `pwsh ./build.ps1` + 看门狗替换重启，会中断本会话与用户正在跑的任务，
不在本次自动执行范围内。同一路径已由「D 的 Rust 测试 + E 的真实上游拉取」覆盖。
