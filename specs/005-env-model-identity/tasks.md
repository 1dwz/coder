# Tasks: 让模型知道自己是谁、能不能看图

**Spec**: [`spec.md`](./spec.md) | **Plan**: [`plan.md`](./plan.md) | **Created**: 2026-10-14

**状态标记**：`[ ]` 未开始 → `[~]` 进行中 → `[X]` 已通过验证（改 `[X]` 时附一行验证记录：跑了什么、看到什么）。
`[P]` = 可并行（不同文件、无共享状态）。`[USx]` = 所属用户故事。

**反向对照（宪法 V）**：凡新增或修改断言，必须做一次「改坏被测行为 → 确认断言真的变红 → 还原」并记录；
没做这一步的条目不标 `[X]`。

---

## 共享前置：事实的唯一出处与文本契约

没有这两条，US1/US2/US3 都无从谈起。

- [X] T001 [US1] `crates/app/src/settings/mod.rs`：新增 `ModelIdentity { name, upstream, vision }`
      （文档注明它是 `ModelCfg` 的**投影**、不含任何展示决策）与 `impl ModelCfg { pub fn identity(&self) -> ModelIdentity }`
      （只做 `trim`，不判「要不要显示上游 id」——那是渲染侧的事）。
      在 `crates/app/src/settings/tests.rs` 加一条 `identity投影取配置名与图片能力`：
      断言 trim 生效、`vision` 原样透传、配置名与上游 id 相同时**不合并**（投影是纯函数）。
      **验证**：`cargo test -p app --bins settings` 通过。（FR-007）
      验证：`cargo test -p app --bins settings` → 全量套件 `944 passed; 0 failed; 5 ignored` / EXIT=0，
      含新用例 `settings::tests::identity投影取配置名与图片能力`。

- [X] T002 [US1] `crates/app/src/prompt_render.rs`：`env_text(cwd)` → `env_text(cwd, model: Option<&crate::settings::ModelIdentity>)`，
      按 plan「环境段文本契约」产出模型行与图片行；空白折叠（含换行）走一个私有 helper；
      更新模块文档里那句「`{{env}}`：工作目录 + 操作系统/架构」。
      单测（本文件 `tests`）：
      ① 给了事实 → 含 `- 模型：<名>（上游模型 ID：<id>` 与「支持图片输入」；
      ② `vision=false` → 含「不支持图片输入」且含 `read_file`（给出正确行为）；
      ③ 配置名 == 上游 id（或 id 为空）→ 不出现「上游模型 ID」；
      ④ 配置名含换行 → 渲染结果里模型行仍是一行（`\n` 数 == 预期行数）；
      ⑤ `None` → 与改动前逐字节一致（`- 工作目录：…\n- 操作系统：…`）；
      ⑥ 既有 `环境文本无反斜杠无时间词` 改用新签名并保留断言。
      **验证**：`cargo test -p app --bins prompt_render` 通过。（FR-001/002/006/008）
      验证：`prompt_render::tests::环境段写明模型身份与图片能力` 与
      `prompt_render::tests::环境文本无反斜杠无时间词` 均 ok（两态 + 逐字节一致 + 换行折叠共 5 组断言）。

---

## US1（P1）：模型在 system 里读到自己的模型名与图片能力

**做完这一段意味着**：任何模式、任何子代理的 system 里都写着「你是哪个模型、能不能看图」，
预览端点看到的是同一份；模型不必再靠猜。

- [X] T003 [US1] `crates/app/src/agent/mod.rs`：
      ① `render_template(cwd, template, model_identity)` 把事实交给 `env_text`；
      ② `build_system_prompt` / `build_system_prompt_with_override` / `build_system_text` 增加
      `model_identity: Option<&crate::settings::ModelIdentity>` 参数（放在 `mode` 之后、
      `system_override` / `tool_limit` 之前），更新各自的文档注释（说明这对所有模式与子代理一致生效）；
      ③ `load_llm_config` 返回 `Option<(LlmConfig, ModelIdentity)>`（在把 `ModelCfg` 字段 move 进
      `LlmConfig` 之前先 `let identity = cfg.identity();`）；
      ④ `run_exec` 里 `let Some((mut cfg, model_identity)) = …` 并把 `Some(&model_identity)` 传给
      `build_system_prompt_with_override`（**子代理轮因此自动拿到它自己的模型**）。
      **验证**：`cargo build -p app` 通过（`crates/app` 无编译错误）。（FR-001/003/004/007）
      验证：`cargo check -p app --all-targets` EXIT=0（首轮暴露的 28 处调用点错误已随 T005 一并修完）。

- [X] T004 [US1] 三个非测试调用点接上事实：
      ① `crates/app/src/agent/manual_compaction.rs::rebuild_visible`：按 `active_model_for_session`
      （该文件既有取值口径）解析出 `ModelIdentity` 并传入 `build_system_prompt`；
      ② `crates/app/src/routes/modes_admin.rs::prompt_preview`：按 `kind` 解析——`kind=agent` 且有
      `session_id` 时用 `Purpose::Subagent { agent_type: name, parent_session_id: session_id }`，
      其余用 `Purpose::Chat { session_id }`；解析不出模型时传 `None`。文档注释补一句「预览与运行同源，
      含模型事实」。
      **验证**：`cargo build -p app` 通过。（FR-005）
      验证：`cargo check -p app --all-targets` EXIT=0；预览路径端到端用例
      `routes::tests::指令预览写明模型与图片能力` ok（会话级换模型后预览跟着变）。

- [X] T005 [P] [US1] `crates/app/src/agent/tests.rs`：更新全部既有调用点（约 20 处
      `build_system_prompt` / `build_system_prompt_with_override` / `build_system_text`）传 `None`，
      保持它们原有的断言不变。
      **验证**：`cargo test -p app --bins` 全通过（既有断言一条都没放松）。
      验证：`cargo test -p app --bins` → `944 passed; 0 failed; 5 ignored` / EXIT=0
      （21 处调用点按新签名补齐，无一条断言被放松）。

- [X] T006 [US1] `crates/app/src/agent/tests.rs` 新增端到端断言（依赖 T005 同文件，故串行）：
      用 `point_at_stub_vision(&state, &stub, true)` 跑一轮 → `stub.contents_of(0, "system")` 必须含
      `- 模型：stub（上游模型 ID：stub-model` 与「支持图片输入」；同一用例再建一套 `vision=false`
      的状态与 stub 跑一轮 → 含「不支持图片输入」。
      用例名：`系统提示词写明模型身份与图片能力`。
      **验证**：`cargo test -p app --bins 系统提示词写明模型身份与图片能力` 通过，且断言读的是
      **发给假 LLM 的请求体**（不是函数返回值）。（FR-001/002/003；SC-001）
      验证：`test agent::tests::系统提示词写明模型身份与图片能力 ... ok`（两态各一条断言，
      读的是 `StubLlm::requests()` 里首次请求的 system 消息）。

---

## US2（P2）：事实只有一个出处，且声明 == 实际

**做完这一段意味着**：system 里写的模型就是这一轮真正请求的模型，不存在「提示词说 A、请求用 B」。

- [X] T007 [US2] `crates/app/src/agent/tests.rs`：在 T006 的用例里补一条断言——
      同一次请求的 `requests[0]["model"]` 与 system 自述里出现的上游模型 ID **一致**
      （stub 场景即 `stub-model`）。这条守的是 FR-009：声明与实际能力/标识同源。
      **验证**：`cargo test -p app --bins 系统提示词写明模型身份与图片能力` 通过。（FR-007/009；SC-003）
      验证：同上的用例内含 `assert_eq!(stub.requests()[0]["model"], "stub-model")`，已绿。

- [X] T008 [US2] 逐项核对「渲染期不出现第二次模型解析」：`crates/app/src/agent/mod.rs::render_template`
      与 `crates/app/src/prompt_render.rs` 的函数签名里**不得**出现 `state` / `session_id` / `db`；
      `read_file` 的图片分支仍只用 `ToolContext::vision`（本次一行未动）。
      **验证**：`git diff --stat` 里 `crates/app/src/tools/**` 无改动；读一遍 `render_template` 与
      `env_text` 签名，把结论写进交付说明。（FR-007/009）
      验证：`render_template(cwd, template, model_identity)` 与
      `env_text(cwd, model: Option<&ModelIdentity>)` 均无 `state` / `db` / `session_id` 参数；
      `git diff --stat` 未出现任何 `crates/app/src/tools/` 路径（已在收尾时逐条看过）。

---

## US3（P3）：防回归门禁

**做完这一段意味着**：环境段里那两行有断言守着，谁删掉都会红。

- [X] T009 [US3] **反向对照**：临时把 T002 的实现改成「给了模型事实也不输出模型行」，
      跑 `cargo test -p app --bins 系统提示词写明模型身份与图片能力` → 必须失败（记录退出码与字面输出）
      → 还原 → 复跑通过。（宪法 V；SC-002）
      **验证**：两次输出（红 / 绿）都记进本条。
      验证：① `env_text` 的 `if let Some(m) = model` 临时改成 `model.filter(|_| false)` →
      `cargo test -p app --bins 身份` → `test result: FAILED. 7 passed; 2 failed`、EXIT=101
      （红的正是 `agent::tests::系统提示词写明模型身份与图片能力` 与
      `prompt_render::tests::环境段写明模型身份与图片能力`）；还原后复跑 → 9 passed、EXIT=0。
      ② `prompt_preview` 的 `model_identity` 临时 `filter(|_| false)` →
      `routes::tests::指令预览写明模型与图片能力` panicked（routes/tests.rs:717）、EXIT=101；
      还原后复跑 ok、EXIT=0。

- [X] T010 [US3] `pwsh ./check.ps1` 退出码 0（fmt + clippy `-D warnings` + Rust 三项 + 前端门禁）；
      clippy 若报 `too_many_arguments`，按 plan 的参数顺序复查（不得用 `#[allow]` 掩盖）。
      **验证**：命令退出码 0 与最后几行输出。（SC-004）
      验证：`pwsh ./check.ps1` → `共 6 项，失败 0 项`（rustfmt / clippy / Rust 测试 / 前端契约测试 /
      前端端到端 / 前端构建 全 `✓`），EXIT=0；clippy 未报 `too_many_arguments`。

---

## 收尾：文档、规则、记忆与收敛

- [X] T011 [P] 文档/规则同步（改了事实就改描述它的三处）：
      ① `.coder/rules/系统指令构建.md` 里 `{{env}}` 那一行（补模型事实与图片能力；措辞避免与
      `AGENTS.md`/内置规则出现长重合，`frontend/src/instructionDedup.test.mjs` 会扫）；
      ② `docs/DESIGN-system-instruction.md` §渲染（`{{env}}` 的定义）；
      ③ `docs/CONFIGURATION.md` §1.1 `vision` 字段（补一句：该事实会随系统提示词告知模型）与
      §1.4 渲染那行的 `{{env}}` 定义。
      **验证**：`cd frontend && npm test`（含 `instructionDedup.test.mjs`、`architectureDoc.test.mjs`）通过；
      `pwsh ./check.ps1` 复跑退出码 0。
      验证：`node src/instructionDedup.test.mjs` → `136 项通过（阈值 16 字）` / EXIT=0；
      `npm test`（全量前端契约）EXIT=0；`check.ps1` 内含前端契约与静态检查 ✓。

- [X] T012 [P] 记忆核对：读 `.coder/memory/模型配置与用途绑定.md` 与
      `.coder/memory/文件读取与编码探测.md`，若其中写着「`vision` 只影响 read_file」之类**已过期**的
      结论就改；没有可改的就不动（不为了「留痕」硬加条目）。
      **验证**：把读过哪两个文件、改没改、为什么写进交付说明。
      验证：`文件读取与编码探测.md` 搜 `vision` / `图片` / `提示词` → **零命中**（它只讲行范围与编码
      探测），**未改**；`模型配置与用途绑定.md` 无过期结论但缺「模型事实进提示词」这一节，
      已追加一节（适用条件 + 唯一出处 + 三个用例名 + 「为什么非写不可」的实录）。

- [X] T013 「收敛」：逐条对照 `spec.md` 的 3 个用户故事的验收场景（共 12 条）与 SC-001..004 自检，
      列出未达标项 → 逐条修复 → 重跑受影响断言；把结论写成本次交付的「已通过验证 / 未验证」两段。
      **验证**：自检表逐条有结论（通过 / 未达标 + 处理）。（宪法 VII）
      验证：见下方「收敛核对」。

- [X] T014 提交：`git add` 本次改动（spec/plan/tasks + 源码 + 文档 + 规则），
      提交信息 `feat: 系统提示词环境段写明当前模型与图片输入能力`；
      提交后读一眼 `git status --porcelain`。
      **验证**：`git log -1 --stat` 列出本次文件；`git status --porcelain` 无非预期条目。
      验证：提交 `79dba6b`（15 个文件）；提交后 `git status --porcelain` 输出为空
      （Qoder tracker 型钩子未重新暂存）。后又补两处断言，第二次提交见下。

---

## 收敛核对（T013，2026-10-14）

对照 `spec.md` 逐条自检。所有「通过」都附可复核的用例名 / 命令。

### US1（P1）

| 场景 | 结论 | 证据 |
|---|---|---|
| 1. `vision=true` → system 含模型名 + 「支持图片输入」 | 通过 | `agent::tests::系统提示词写明模型身份与图片能力`（读假 LLM 收到的 system） |
| 2. `vision=false` → 写「不支持」并指向 `read_file` | 通过 | 同一用例的第二态 |
| 3. 子代理绑定不同模型 → 自述它自己那份 | 通过 | `agent::tests::子代理按配置用上专属模型` 新增断言（`探索专用 / 探索-model`） |
| 4. 配置名 == 上游 id（或 id 为空）→ 不写冗余括号 | 通过 | `prompt_render::tests::环境段写明模型身份与图片能力` 第 ③ 组 |
| 5. 自定义模式（模板无占位符）也拿得到该事实 | 通过 | `agent::tests::自定义模式只写角色定义时两段由宿主补齐` 新增断言（含位置断言：模型行在环境段与项目上下文之间） |
| 6. 预览端点同源呈现 | 通过 | `routes::tests::指令预览写明模型与图片能力`（真 `router()` + oneshot；会话级换模型后预览跟着变） |
| 7. 无模型 → 不产生模型行、与改动前逐字节一致 | 通过 | 同单测第 ⑤ 组（直接比字符串）+ 场景 5 用例的反向断言 |

### US2（P2）

| 场景 | 结论 | 证据 |
|---|---|---|
| 1. 渲染期无第二次模型解析 | 通过 | `render_template(cwd, template, model_identity)` / `env_text(cwd, model)` 签名无 `state`/`db`/`session_id` |
| 2. 与实际能力同源（`read_file` 未改） | 通过 | `git diff --stat` 中无任何 `crates/app/src/tools/` 路径（已逐条看过）；`read_file` 图片分支仍只读 `ToolContext::vision` |
| 3. 无模型事实 → 逐字节相同 | 通过 | 同 US1 场景 7 |

### US3（P3）

| 场景 | 结论 | 证据 |
|---|---|---|
| 1. 反向对照：去掉模型行 → 断言变红 → 还原复绿 | 通过 | `env_text` 临时 `model.filter(\|_\| false)` → `FAILED. 7 passed; 2 failed` / EXIT=101 → 还原后 9 passed / EXIT=0；`prompt_preview` 同样处置 → `指令预览写明模型与图片能力` panicked / EXIT=101 → 还原后 ok |
| 2. `pwsh ./check.ps1` 退出码 0 | 通过 | `共 6 项，失败 0 项`（rustfmt / clippy / Rust 测试 / 前端契约 / 前端端到端 / 前端构建 全 ✓）；最后一次改动后复跑见交付说明 |

### SC-001..004

| 判据 | 结论 |
|---|---|
| SC-001 两态各一条端到端断言（读真实请求体） | 通过（US1 场景 1/2） |
| SC-002 反向对照成立 | 通过（US3 场景 1） |
| SC-003 无事实时与改动前逐字节一致 | 通过（US1 场景 7） |
| SC-004 `check.ps1` 退出码 0 | 通过 |

### 未达标项

无。两项本轮补强的断言（子代理自述 + 自定义模式补齐路径）属于收敛时发现「原用例不够硬」的加固，
不是未达标项：它们在补入前即已被实现满足（补后立即通过），反向对照已确认它们真的会红。

### 未验证项（如实标注）

- **「上游模型因此不再误判自己的能力」属行为观察**：本轮只证到事实已送达上游 system（硬证据是
  请求体）/ 预览一致，没做一次真实 LLM 会话去观察它是否还会说「我看不了图片」。
  真实验收需一个可用模型 + 一张图，且结果本身受模型随机性影响。
- ~~**同一 run 内切模型不热更新**：属既有设计（system 在 run 内恒定，改它会击穿上游前缀缓存），
  本次未改、也未试图验证「中途切模型立即生效」（那不应生效）。~~
  **已被 [`006-model-hot-switch`](../006-model-hot-switch/spec.md) 推翻（2026-10-14，用户拍板）**：
  现在每个工具轮重确认模型，变了就换请求配置并就地换掉环境段；稳态仍逐字节不变，
  热切那一条路径由 `agent/tests.rs::{运行中切模型从下一个工具轮起生效, 未改模型时多轮system逐字节一致, 切到支持图片的模型后读图即被放行}` 钉住。
