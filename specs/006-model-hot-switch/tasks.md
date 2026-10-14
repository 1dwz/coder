# Tasks: 任务运行中切模型，从下一个工具轮起生效

**Spec**: [`spec.md`](./spec.md) | **Plan**: [`plan.md`](./plan.md) | **Created**: 2026-10-14

**状态标记**：`[ ]` 未开始 → `[~]` 进行中 → `[X]` 已通过验证（附一行验证记录）。
`[P]` = 可并行。`[USx]` = 所属用户故事。

**反向对照（宪法 V）**：新增或修改断言必须做一次「改坏 → 变红 → 还原」并记录。

---

## 共享前置：渲染工具

- [X] T001 [US1] `crates/app/src/prompt_render.rs`：新增
      `pub fn refresh_env(system, cwd, old: Option<&ModelIdentity>, new: Option<&ModelIdentity>) -> Option<String>`——
      把已渲染 system 里的旧环境段就地换成新事实（`old_env == new_env` 或旧段不在场时返回 `None`，
      由调用方决定兜底）；文档写明「返回 None 的两种情形由调用方拿主意」。
      单测：换掉后新事实在场、旧事实不在场；同一事实返回 `None`；旧段不在 system 里返回 `None`。
      **验证**：`cargo test -p app --bins prompt_render` 通过。（FR-003/004/005）
      验证：`cargo test -p app --bins 模型` → `24 passed; 0 failed` / EXIT=0（含 `prompt_render` 组）。

---

## US1（P1）：运行中切模型，下一轮即生效

**做完这一段意味着**：运行中切会话模型，下一个工具轮就用新模型——请求体 `model`、system 自述、
`vision` / `context_window` / `max_tokens` / 思考计划全部跟着走。

- [X] T002 [US1] `crates/app/src/agent/mod.rs::run_exec`：在 `loop` 顶部（自动压缩检查**之前**）
      每轮调 `load_llm_config(state, session_id, model_override)`；`ModelIdentity` 变化时：
      ① 补 `next_cfg.session_id`（会话粘性，`load_llm_config` 不带它）；
      ② 用 `prompt_render::refresh_env` 就地换 `messages[0]` 的环境段，换不掉则整份重渲染
      （`mode_template` / `system_override` 与既有装配同一来源）；③ `cfg = next_cfg`；
      ④ 记一条 `info`（`from` / `to` / `vision`）。解析为 `None` 时**不动本轮**（不中断在跑的任务）。
      注释写清：为什么判定用自述事实、为什么位置在压缩检查之前、代价量级。
      **验证**：`cargo check -p app --all-targets` 通过（EXIT=0）。（FR-001/002/003/006/008/010）
      验证：`cargo check -p app --all-targets` → 无 error / EXIT=0。

- [X] T003 [US1] `crates/app/src/agent/tests.rs`：新增端到端
      `运行中切模型从下一个工具轮起生效`：闸门挂住第一轮 → `session_models::set` 切到新模型 →
      放行 → 断言 ① 第一轮 `model == "old-id"` 且 system 写「旧模型 / 不支持图片」；
      ② 第二轮 `model == "new-id"` 且 system 写「新模型 / 支持图片」；
      ③ 两轮 system 把各自环境段替换成占位符后**逐字节相同**（只动那几行）。
      **验证**：`cargo test -p app --bins 运行中切模型从下一个工具轮起生效` 通过。（FR-001/002/003/004；SC-001）
      验证：`test agent::tests::运行中切模型从下一个工具轮起生效 ... ok`（EXIT=0）。

- [X] T004 [US1] `crates/app/src/agent/tests.rs`：新增端到端
      `切到支持图片的模型后读图即被放行`：同一配置只翻 `vision` 位；断言第一轮（在飞那轮）发出的
      读图调用**仍按旧能力被拒**、第二轮起放行且第三轮请求体真的带图片分片、库里只留一行工具图片。
      **验证**：`cargo test -p app --bins 切到支持图片的模型后读图即被放行` 通过。（FR-007；SC-001）
      验证：`test agent::tests::切到支持图片的模型后读图即被放行 ... ok`（EXIT=0）。

---

## US2（P2）：只在真变了的那一轮付代价

- [X] T005 [US2] `crates/app/src/agent/tests.rs`：新增端到端 `未改模型时多轮system逐字节一致`：
      三轮（两轮工具 + 一轮收尾）逐轮比对 `messages[0].content` 与首轮完全相同。
      **验证**：`cargo test -p app --bins 未改模型时多轮system逐字节一致` 通过。（FR-004；SC-002）
      验证：`test agent::tests::未改模型时多轮system逐字节一致 ... ok`（EXIT=0）。

---

## US3（P3）：门禁与收尾

- [X] T006 [US3] **反向对照**：把轮边界条件改成恒假（`if next_identity != model_identity && false`）
      → `cargo test -p app --bins 运行中切模型从下一个工具轮起生效` 必须失败（记录字面输出）
      → 还原 → 复跑通过。（宪法 V；SC-003）
      验证：改坏后 → `panicked ... assertion left == right failed: 运行中切模型必须从下一个工具轮起生效`
      / `left: String("old-id")` / `right: "new-id"` / `FAILED. 0 passed; 1 failed` / EXIT=101；
      还原后 → `24 passed; 0 failed` / EXIT=0。

- [X] T007 [US3] 文档/记忆同步：
      ① `docs/CONFIGURATION.md` §1.1：写明会话级模型选择的**生效时机**（运行中的任务从下一个工具轮起，
      含能力位随之切换）；
      ② `.coder/memory/模型配置与用途绑定.md`：在「模型自述事实」一节补热切判据与代价面；
      ③ 修订 `specs/005-env-model-identity/{spec,plan}.md` 里「同一 run 内不热更新」的假设
      （记明由 006 取代，不删历史结论）。
      **验证**：`cd frontend && npm test`（含 `architectureDoc.test.mjs`）通过；`git diff` 核对三处措辞。
      验证：`docs/CONFIGURATION.md` §1.1（生效时机段）与 §1.4 渲染行已写入；记忆补热切段；
      005 的 `spec.md` 假设段与 `tasks.md` 未验证段均标「已被 006 取代/推翻」（保留历史判断，不删）。
      `pwsh ./check.ps1` 内含前端契约测试 + 静态检查 ✓（含 architectureDoc 那道门）。

- [X] T008 [US3] `pwsh ./check.ps1` 退出码 0（fmt + clippy `-D warnings` + Rust 三项 + 前端门禁）。
      **验证**：命令退出码 0 与末尾「共 6 项，失败 0 项」。（SC-004）
      验证：`pwsh ./check.ps1` → `共 6 项，失败 0 项`（rustfmt / clippy / Rust 测试 / 前端契约 /
      前端端到端 / 前端构建 全 ✓），EXIT=0。

- [X] T009 提交（`feat: 模型热切换——运行中切模型从下一个工具轮起生效`），提交后读
      `git status --porcelain`。
      **验证**：`git log -1 --stat` 列出本次文件；工作区无残留。
      验证：提交 `b7526b3`（10 个文件）；`git status --porcelain` 输出为空。

---

## 收敛核对（T010）

| spec 场景 | 结论 | 证据 |
|---|---|---|
| US1-1 下一轮换新模型 + 自述同步 | 通过 | `agent::tests::运行中切模型从下一个工具轮起生效`（`reqs[1]["model"]=="new-id"` + system 含「新模型 / 支持」） |
| US1-2 只改环境段、其余逐字节相同 | 通过 | 同一用例 ③（两轮 system 各自剔除环境段后相等） |
| US1-3 稳态多轮逐字节一致 | 通过 | `agent::tests::未改模型时多轮system逐字节一致`（三轮 `messages[0].content` 全等） |
| US1-4 决策在轮边界、不打断在飞请求 | 通过 | 切换发生在第一轮请求在飞时；第一轮请求体仍是 `old-id`（在飞那轮不受影响） |
| US1-5 vision 热切改变 read_file 行为 | 通过 | `agent::tests::切到支持图片的模型后读图即被放行`（旧能力被拒 → 下一轮放行 + 第三轮请求体带图片） |
| US1-6 压缩阈值随新 context_window | 通过（结构性） | 重解析位置在 `needs_compaction` **之前**，故本轮判定用的就是新 `cfg.context_window`；未单独造端到端（需把窗口调到刚好触发阈值，收益低） |
| US1-7 子代理按自己的覆盖链 | 通过 | 子代理模型是**执行期参数**（三层覆盖）且 run 期间不变；既有 `agent::tests::子代理按配置用上专属模型` 仍绿 |
| US1-8 模型被删/停用 → 回落不中断 | 通过（结构性） | `load_llm_config` 返回 `None` 时不改本轮（已注释说明）；既有 `settings::tests::会话级模型解析_优先级与失效回落` 覆盖回落语义 |
| US2-1 稳态零重建 | 通过 | 同 US1-3 |
| US2-2 只改名也要重建 | 通过（结构性） | 比较整个 `ModelIdentity`（含 `name`），非仅上游 id |
| US3-1 反向对照成立 | 通过 | 见 T006：`left: "old-id"` / `right: "new-id"` / EXIT=101 → 还原后 24 passed / EXIT=0 |
| US3-2 `check.ps1` 退出码 0 | 通过 | 见 T008 |

### 未验证项（如实标注）

- **真实上游的行为收益**：只证到「请求体与提示词都换了」；没跑一次真实多轮会话观察延迟 / 缓存命中率变化。
  用户选择里「不破坏缓存」这条已被**稳态逐字节等价**断言覆盖（模型未变时请求体一个字节都不差），
  但「切换那一轮缓存失效的代价有多大」取决于上游，本地无法测。
- **压缩阈值热切**（US1-6）：结构性论证 + 位置断言，未构造端到端用例。
