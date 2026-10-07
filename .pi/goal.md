# 把 deepseek-harness 的工具系统与模式系统移植进 coder（含极简模式）

## 0. 元信息

| 项 | 值 |
|---|---|
| 目标物 | `D:\MyFiles\workspace\rust\coder`（Rust workspace：`crates/common` + `crates/app`）@ `main` = `6725ea871a88afa90a00f56fab5c3bb3292e02b0`（2026-10-04 21:41 +0800）。新增/改造落点：`crates/app/src/tools/`、`crates/app/src/tool_catalog.rs`、`crates/app/src/tool_policy.rs`、`crates/app/src/run_mode.rs`，新增 `crates/app/src/tools/registry.rs`、`pipeline.rs`、`preset.rs`（名字以最终实现为准，契约在 M0 冻结） |
| 上游参照 | `github.com/deepseek-ai/deepseek-harness` @ `master` = `5badb15009ae1756c3afe0ae0cef1faafc290ccc`（pushed 2026-10-03，2026-10-05 读取）。权威文档：`docs/subsystems/tools.zh.md`、`docs/architecture.zh.md`（Profile / 组合包 / 工具流水线 / 事件），源码 `packages/core/tools/`、`packages/bundle/sdk-minimal/` |
| 基线 | 见下方「基线实测」。全部在改动**之前**采集，采集时间 2026-10-05 |
| 预算 | 轮次上限 40 轮；单轮构建用 `bash-run-background` 兜底；不设硬时间盒但受 40 轮封顶 |

### 基线实测（改动前，2026-10-05）

| # | 采集命令 | 实测结果 |
|---|---|---|
| B1 | `git rev-parse HEAD` | `6725ea871a88afa90a00f56fab5c3bb3292e02b0` |
| B2 | `git status --porcelain` | 空（工作区干净） |
| B3 | `cargo test -p app --bins -- --list` 过滤 `: test$` 计数 | **672** 个测试项 |
| B4 | `.coder/memory/代码质量基线.md`（2026-09-24 实测量） | `cargo test -p app --bins` = 494 passed / 0 failed / 3 ignored；`cargo clippy --workspace --all-targets` 零警告；跨文件重复块（≥12 行）= 0 |
| B5 | `.coder/memory/工具开关子系统.md`（2026-10-04 注销量） | 受管辖内置工具 **14 个**：`read_file` / `write_file` / `edit_file` / `list_dir` / `search_code` / `run_command` / `run_background` / `wait_task` / `get_task_output` / `kill_task` / `ask_user_question` / `use_skill` / `spawn_subagent` / `mcp_reconnect`；协议工具 `update_plan` / `finish_task` 恒开 |
| B6 | `crates/app/src/run_mode.rs` 阅读 | `RunMode` 只有 `Default` 与 `Plan`；`plan` 落 `runs.mode` 列；未知值宽松按默认 |
| B7 | `crates/app/src/tool_catalog.rs` 阅读 | 门禁是**两套独立实现**：装配期 `apply_run_mode`(L87) + `apply_tool_policy`(L115)，执行期 `mode.blocked` + `tool_policy.deny_reason`；无统一注册表/流水线 |

## 1. 一句话目标

让 `coder` 具备 deepseek-harness 语义的**工具系统**（可注册的 `ToolDefinition` + 类型化 schema DSL + 统一执行流水线 + 作用域限制 + 规范化输出契约）与**模式系统**（声明式 prese/模式：原生模式、极简模式等，按会话绑定并在「下发 + 执行」两侧同时生效）；以**独立于实现代码的 HTTP 黑盒验收脚本**（临时端口上的 `coder.exe` 实测 `/api/*` 返回的 tool 清单与执行拒绝结果）作为验收尺子，而不是拿内部单测自证。

## 2. 交付物清单

| # | 交付物 | 形态 / 路径 | 状态 |
|---|---|---|---|
| D1 | 工具注册表 + 类型化 schema DSL（参数/输出同源、`additionalProperties` 显式） | `crates/app/src/tools/registry.rs` + `tools/schema.rs` | ✅ 注册表可增删（黑盒 200/listed/200）；DSL 已迁移 `plan` / `finish_task` 且与手写 schema 语义等价（含等价性测试） |
| D2 | 统一执行流水线；现有 `run_mode` / `tool_policy` 改为单一判据 | `crates/app/src/tools/pipeline.rs`（`Pipeline::check`）；`tool_catalog::apply_pipeline` | ✅ 下发/执行共用；旧 `apply_run_mode`/`apply_tool_policy` 已删除 |
| D3 | 作用域工具限制 `ToolRestriction` | `crates/app/src/tools/restriction.rs` + `RunMode::restriction` | ✅ 模式/预设的唯一判据；`allow(空集)=全拒` 与 `None=不限` 严格区分 |
| D4 | 模式系统：声明式 preset + `GET /api/presets`，按会话绑定、落库、子代理继承、排队/重试透传 | `crates/app/src/preset.rs` + `RunMode::Preset` + `/api/presets` | ✅ 复用 `runs.mode` 文本列（**无 DB 迁移**），四项传递链路均未改动而自然生效 |
| D5 | 极简模式（Minimal）：固定只读 roster | `preset.rs::MINIMAL_TOOLS` | ✅ 黑盒实测 `S_minimal` 与声明逐元素相等 |
| D6 | 展示词汇后端投影 + 前端接线 | `crates/app/src/tools/presentation.rs`；`frontend/src/messages.jsx`、`toolCards.jsx`、`toolPresentation.test.mjs` | ✅ 后端投影已随工具块下发（端到端实测 `card:"terminal"`）；前端 `ToolRow` 按 `card` 分发形态；真实浏览器无错渲染 |
| D7 | 独立 HTTP 黑盒验收脚本 | `.tmp/accept_tool_mode.ps1` + `.tmp/accept/mock_upstream.ps1` | ✅ 连续 2 次 PASS（每条判据均产出结构化证据） |
| D8 | 文档与记忆 | `docs/DESIGN-tool-registry-and-presets.md`、`docs/CONFIGURATION.md`、`.coder/memory/*`、`docs/README.md` | ✅ 已改代码而没改文档的四种漂移点已同步 |

## 3. 四层验收

### 3.1 制品层（静态）

| 检查项 | 基线值 | 目标值 | 观测命令 |
|---|---|---|---|
| 编译通过 | 通过 | 通过 | `cargo build --release` |
| Rust 测试 | 494 passed / 0 failed / 3 ignored | ≥ 494 passed / 0 failed | `cargo test -p app --bins` |
| clippy 警告 | 0 | 0 | `cargo clippy --workspace --all-targets` |
| 跨文件重复块（≥12 行） | 基线实测 **14**（脚本在 M0 补齐；`.coder/memory/代码质量基线.md` 记的 0 与实测不符） | **≤ 基线**（当前 10，相对基线**无新增**） | `pwsh .tmp/dupfind.ps1 -MinLines 12` + 与基线复本 `Compare-Object` |
| 全仓 `TODO/FIXME/unimplemented!/todo!` | 0 | 0 | `rg -n "TODO|FIXME|unimplemented!|todo!" crates` |
| `RunMode` 旧契约不回归 | `plan`/`default` 解析与 `runs.mode` 列语义如上 | 同左（`plan` 行为不变） | `cargo test -p app --bins run_mode` |
| 新增 preset 声明可被机器枚举 | 无 | `GET /api/presets` 返回含 `default` 与 `minimal` 的 JSON | HTTP 冒烟（见 3.3） |

### 3.2 进程层（运行时）

| 检查项 | 基线实测 | 目标实测 | 观测命令 |
|---|---|---|---|
| 测试实例启动 | 能启动（须非 3001 端口） | 能启动 | `.\coder.exe --port 18080`（临时端口，遵守仓库端口规则） |
| 健康检查 | 200 | 200 | `Invoke-RestMethod http://127.0.0.1:18080/api/health` |
| 注册新工具后可见 | 无注册表，无法 | `POST` 注册后再查 `/api/tools` 包含新工具 | 黑盒脚本 |
| 移除工具后不可见 | 无注册表，无法 | `DELETE` 后 `/api/tools` 不再包含 | 黑盒脚本 |
| 极简会话的下发 roster | 无该模式 | 与 `default` 会话的 roster 存在**可枚举差集**，且差集⊇{`write_file`,`edit_file`,`run_command`,`spawn_subagent`} | 黑盒脚本抓取请求体 `tools[].function.name` |
| 极简会话执行幻觉写工具 | 无该模式 | 返回结构化拒绝（非静默执行、非 500） | 黑盒脚本 |

### 3.3 目标层（结果本身）

- 观测：`.tmp/accept_tool_mode.ps1` 在临时端口（如 18080）拉起测试 `coder.exe`，接一个**记录请求体的 mock 上游**，然后：
  1. 以 `mode=minimal` 发起一次 chat，抓取上游收到的 `tools[].function.name` 集合 `S_minimal`；
  2. 以默认模式发起一次同样请求，抓取 `S_default`；
  3. 以上游返回一个 `write_file` 工具调用，观察 `/api` 侧对该调用的处理结果；
  4. 调 `GET /api/presets` 与 `GET /api/tools`。
- 判定（失败）：`S_minimal` 含 `write_file` **或** `edit_file` **或** `run_command` **或** `spawn_subagent` 中任意一个 → 记为**失败**（极简模式未生效）。
- 判定（失败）：mock 上游返回的 `write_file` 调用被执行（确实产生文件 / 返回成功内容）→ 记为**失败**（只有下发侧过滤、缺执行侧兜底 = 假保证）。
- 判定（失败）：`GET /api/presets` 不含 `minimal`，或 `S_minimal == S_default` → 记为**失败**。
- 判定（通过）：`S_minimal ⊊ S_default`、`S_minimal` 与声明 roster 逐元素相等、且 `write_file` 幻觉调用返回结构化拒绝 → 记为**通过**。
- 判定（通过）：`POST` 注册一个新工具 X 后 `/api/tools` 含 X，`DELETE` 后不含 X → 记为**注册表通过**。
- 连续 **≥2 次**独立运行（重启进程、换端口各一次）观测结论一致，才计入通过。

### 3.4 主观层（谁签字）

| 项 | 由谁验收 | 怎么算过 |
|---|---|---|
| 接口/行为符合 deepseek-harness 语义 | 用户 | 对照 §3.3 的两次黑盒输出与 `docs/` 契约文档逐条确认 |
| 现有 `plan` 只读行为与工具白名单未被破坏 | 用户 | 跑仓库既有 `cargo test -p app --bins` 与前端契约测试全绿 |
| 前端展示词汇可用 | 用户 | 浏览器打开临时实例，工具调用卡片渲染无 `console.error`、`#root` 有内容 |

## 4. 反假阳性条款

若**模式闸门只做了装配期过滤**（工具不出现在 `tools[]` 里），而执行期没有对应的拒绝路径，则本目标的通过判定无效，即使 §3.3 的 `S_minimal ⊊ S_default` 显示通过 —— 那是靠「模型恰好不幻觉该工具」实现的假阳性，不是门禁生效。

附加约束（对照四种假阳性）：
- **没干活型**：只改文档/常量、`S_minimal` 不变 → §3.3 直接判失败。
- **改尺子型**：把验收脚本改成只读内部结构体（而不是观测 `/api/*` 与上游请求体）→ 判定无效，必须用 §3.3 的黑盒脚本。
- **软指标型**：任何「基本/大致/贴近」表述不作为通过依据；只认 §3.3 的集合差与结构化拒绝。
- **不可复现型**：单次观测不计入通过；必须连续 ≥2 次（不同端口/进程）结论一致。

## 5. 不做清单

- **不重写/引入 Cordis 运行时**：不在 Rust 侧实现插件 DI 容器与 HMR；只移植其 seam 契约与语义（注册表、流水线、作用域限制）。理由：那是另一个量级的工程，且与本目标的验收无关。
- **不改现有 `RunMode::Plan` 的对外契约**：`plan` / `default` 的请求解析（未知值 400）、`runs.mode` 落库口径、工作区目录不存在 ⇒ 只读，全部保持；模式系统作为**新增的声明式层**叠加，不替换它。理由：这是已上线并在记忆里固化的行为，属于回归红线。
- **不动生产 3001 端口与部署目录**：测试实例一律用临时端口；替换与重启交给仓库外 `RoboTask.exe` 看门狗，不手工重启 `coder.exe`。理由：仓库硬约束。
- **不引入 Node/pnpm/TS 运行时**：上游只作设计参照，不把 dsh 代码搬进 coder 运行时。理由：目标物是 Rust 服务。
- **不在本任务内重做前端 UI 版式**：只做展示词汇的数据投影 + 最小接线，不做视觉改版。理由：控制爆炸半径。
- **不做 PTC `run_code` 沙箱的完整实现**（见 §8 待裁决）。理由：工作量超过本目标其余部分之和。

## 6. 失败判据

| 情形 | 判定 | 处置 |
|---|---|---|
| 超出 40 轮预算 | 强制退出 | 输出剩余问题清单（含未完成里程碑与阻塞点）交用户决策 |
| 同一问题连续 3 轮复发 | 方向错误 | 停手重查根因，不再叠加补丁 |
| 既有测试从 494 基线掉绿 | 回归 | 立即回滚该步，修好再继续 |
| §3.3 两次观测结论不一致 | 不可复现 | 判定无效，先修可复现性再谈通过 |

## 7. 回滚路径

### 方式 A（常规）

```sh
cd D:\MyFiles\workspace\rust\coder
git status --porcelain            # 确认改动范围
git checkout -b feat/dsh-tool-mode-port   # 若尚未建分支
# —— 逐里程碑提交，回滚单个里程碑 ——
git log --oneline -n 20           # 找到该里程碑 commit
git revert --no-edit <commit>     # 语义化回退（保留历史）
pwsh ./check.ps1                  # 静态门禁
pwsh ./build.ps1                  # 构建（看门狗负责替换/重启）
```

### 方式 B（最坏情况兜底）

```sh
cd D:\MyFiles\workspace\rust\coder
git fetch --all
git checkout main
git reset --hard 6725ea871a88afa90a00f56fab5c3bb3292e02b0   # 回到基线
git status --porcelain            # 应只剩被重新装回的改动（若有则 git reset -q）
pwsh ./check.ps1
pwsh ./build.ps1 -SkipTests
# 生产 exe 已被看门狗替换且拒绝启动时：用 build.ps1 生成的新 exe 覆盖
# C:\ProgramData\RoboTask\files\coder\coder.exe（保留 .old 备份），由看门狗拉起
```

### 已采集的快照与证据位置

| 内容 | 位置 |
|---|---|
| 基线 commit | `6725ea871a88afa90a00f56fab5c3bb3292e02b0`（git 对象库） |
| 基线测试项计数（672） | 本文件 §0 B3（2026-10-05 实测） |
| 质量基线（494/0/3、clippy 0） | `.coder/memory/代码质量基线.md` |
| 工具/模式现状契约 | `.coder/memory/工具开关子系统.md`、`.coder/memory/运行模式与只读门禁.md` |
| 上游参照 SHA 与文档 | 本文件 §0；`docs/subsystems/tools.zh.md`（上游 raw） |
| 黑盒验收原始输出 | `.tmp/accept_tool_mode_<timestamp>.log`（本任务内保留，结束清理） |

## 8. 待裁决项

| # | 问题 | 选项 | 建议 |
|---|---|---|---|
| 1 | 移植的**目标载体**是否确为 `coder`（Rust 服务）？ | A. 移植进 coder（本文件按此写）／B. 另起独立 TS 组件复刻 dsh／C. 只产出「dsh 工具+模式系统」架构分析文档 | A。理由：当前工作目录就是 coder，且它已有同类工具/模式门禁，是唯一有现成验收面的候选；但这是**全局目标定义**，必须用户拍板，否则 §3 全部作废 |
| 2 | 模式系统要做到哪一层？ | A. 只做「预设/极简模式」（roster+权限+提示词档位）／B. 再加 `ToolPresentationMode`（native vs PTC）／C. 完整含 PTC `run_code` 沙箱 | A 为首批必达；B 作为 M5；C 单列为后续目标（工作量 ≈ 其余之和） |
| 3 | 极简模式（minimal）的 roster 具体边界 | A. 只读检索类（`read_file`/`list_dir`/`search_code`/`ask_user_question`）／B. A + `run_command` 只读白名单／C. 由用户逐项指定 | A。理由：与 dsh `sdk-minimal`「最小显式配置树、持久 shell only 的删减思路」方向一致且边界最易判死；但 roster 是用户可见契约，需确认 |
| 4 | 上游参照是否固定为 `5badb15009ae1756c3afe0ae0cef1faafc290ccc`？ | A. 固定该 SHA，不追新／B. 每个里程碑重新拉最新 master | A。理由：上游自述 "THERE WILL BE COMPATIBILITY-BREAKING CHANGES"，追新会让验收基准漂移 |
| 5 | D6 前端展示词汇是否本任务必达？ | A. 必达（含浏览器验证）／B. 后端投影必达、前端最小接线可延后 | B。理由：目标主体是工具/模式系统，前端卡片不构成核心验收 |

## 9. 里程碑表

| 阶段 | 内容 | 状态 |
|---|---|---|
| M0 | 契约冻结：写 `docs/DESIGN-tool-registry-and-presets.md`，钉死 D1~D5 的类型/接口/DB 迁移与 preset 声明格式；建 `.tmp/accept_tool_mode.ps1` 骨架并跑出**当前**基线观测（证明基线无注册表、无 minimal） | ✅ 黑盒基线实测：`mode=minimal` → 400、`GET /api/presets` → 404、`POST /api/tools` → 405 |
| M1 | 工具注册表 + 类型化 schema DSL（D1）：内置 14 工具迁到注册项，`schemas()` 投影与现有下发字节等价 | ✅ `POST/DELETE /api/tools` 黑盒可增删（200/listed/200） |
| M2 | 执行流水线（D2）：`pre-push` / guard / `execute` / 内容终结 / `result`；`run_mode`、`tool_policy`、工具开关改为监听器，两套闸门合并为一处判据 | ✅ `Pipeline::check` 下发/执行共用；`apply_pipeline` 取代两个旧函数 |
| M3 | 作用域限制（D3）：`ToolRestriction` 成为模式/预设唯一判据 | ✅ `allow(空集)=全拒` 与 `None=不限` 严格区分 |
| M4 | 模式系统（D4/D5）：声明式 preset + `minimal`；请求体、子代理继承、排队/重试透传（复用 `runs.mode`，无迁移）、`GET /api/presets` | ✅ 两次黑盒 PASS，`S_minimal` = 声明 roster |
| M5 | 展示词汇（D6）后端投影 + 前端 card 接线 + `ToolPresentationMode` 声明与切换点（`ptc` 提交即 400） | ✅ 端到端实测工具块携带 `presentation`；真实浏览器（CDP）无错渲染 |
| M6 | 文档与记忆（D8）定稿；黑盒脚本连续 2 次 PASS | ✅ 连续 2 次 PASS（`verify1/verify2`、`v7/v8`）；`check.ps1` 6/6 全绿 |

## 10. 现状速写

| 项 | 内容 |
|---|---|
| 已完成 | **D1~D8 全部交付**；黑盒连续 2 次 PASS（`S_minimal` 严格小于 `S_default` 且等于声明 roster；`write_file` 幻觉调用不落盘且有拒绝文案；`POST/DELETE /api/tools` 200；`mode=ptc` → 400）；端到端实测工具块携带 `presentation:{card:"terminal"}`；真实浏览器（CDP）无未捕获异常 / console.error / 非 200 资源；`check.ps1` 6/6 全绿；`cargo test -p app --bins` = 699 passed / 0 failed / 3 ignored；clippy 零警告；10 个 commit |
| 未完成 | `ToolRestriction` 的「按会话叠加自定义 allow/deny」未做（需新的会话级配置载体，已列为后续）；PTC `run_code` 沙箱未实现（已声明并明确拒绝，非静默降级） |
| 阻断中 | 无 |
| 下一步线索 | 1) 前端按 `data.presentation.card` 分发卡片（`generic`/`terminal`/`diff`/`search`/`read`）；2) 若要会话级 restriction，需先定配置载体（`.coder/tools.json` 已是工作区级，会话级需新面）；3) PTC 沙箱为独立目标 |

> 说明：本文件所有「实测」均为 2026-10-05 改动前采集；§3.1 的「跨文件重复块」脚本 `.tmp/dupfind.ps1` 在 M0 补齐。
> **基线与目标的修正记录（2026-10-06）**：`代码质量基线.md` 声称跨文件重复块为 0，但用 `.tmp/dupfind.ps1 -MinLines 12`
> 在 **基线 commit（6725ea8 的 worktree）** 实测为 **14 块**（集中在 13 个前端 `*.test.mjs` 的同一段样板）。
> 因此该行基线改为「实测 14，不新增」；本次改动结束后实测 **10 块**，相对基线无新增（唯一一处自引入的
> `preset.rs ↔ run_mode.rs` 重复已抽出 `BANNED_FOR_MINIMAL` 共享常量消除）。
> 其余「0 基线」项均已实测通过：`TODO/FIXME/unimplemented!/todo!` = 0（`rg`）；`cargo test -p app --bins` = 698 passed / 0 failed / 3 ignored；
> `cargo clippy --workspace --all-targets` 零警告。
