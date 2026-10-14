# Implementation Plan: 让模型知道自己是谁、能不能看图

**Branch**: `005-env-model-identity` | **Date**: 2026-10-14 | **Spec**: [`spec.md`](./spec.md)

**Input**: Feature specification from `/specs/005-env-model-identity/spec.md`

## Summary

在系统提示词的**既有环境段**（`{{env}}`）里补两行事实：

```
- 模型：DeepSeek V4.1 Flash（上游模型 ID：deepseek-v4.1-flash；被问到「你是什么模型」时以此为准）
- 图片输入：支持 —— `read_file` 读图片会把图片作为多模态输入直接发给你，你能看图（不要说自己看不了图片）
```

取值来自**该 run 实际解析出的那份模型配置**（`settings::resolve_model` → `ModelCfg`），
所以系统提示词说的模型、`read_file` 用的 `vision`、设置页显示的字段是同一个值（宪法 II）。
实现面是「给渲染链加一个入参」：`settings::ModelCfg::identity()` 产出事实，
`prompt_render::env_text(cwd, Option<&ModelIdentity>)` 产出文本，
`agent::{build_system_prompt, build_system_prompt_with_override, build_system_text}` 透传，
四个调用点（chat 主路径 / 子代理 / 手动压缩 / 预览端点）各自给出自己那份事实。

## Technical Context

**Language/Version**: Rust（workspace，edition 随 workspace）；`frontend/` 不动

**Primary Dependencies**: 无新增依赖（纯 Rust 改动 + 既有 `axum` 路由签名不变）

**Storage**: 无 schema 变更。模型事实来自既有设置项 `llm_models`（JSON 数组）/ `llm_active` /
`session_models`，只读不写

**Testing**:
- `cargo test -p app --bins`（单测 + 端到端）
- 端到端断言读**假 LLM 收到的请求体**（`agent/tests.rs::StubLlm::contents_of(n, "system")`），
  证明「真的发给了上游」而不是只证明函数返回值
- `pwsh ./check.ps1`（fmt + clippy `-D warnings` + Rust 三项 + 前端门禁），退出码 0

**Target Platform**: 本机 Windows x86_64；逻辑与平台无关（`env_text` 里 Windows 路径反斜杠归一）

**Project Type**: 单仓库（Rust workspace + `frontend/`）；本次只改 `crates/app/src` 与三处文档/规则

**Performance Goals**: 每次渲染多出 2 行文本（约 120 字符），可忽略；**不得引入时间字段**
（分钟级变化会击穿上游 KV cache 前缀复用，见 `prompt_render::env_text` 既有注释）

**Constraints**:
- 环境段是 system 前缀的一部分，**逐字节稳定**（同一输入两次渲染必须完全一致）
- 遵循既有红线：无反斜杠、无时间词（`prompt_render.rs::环境文本无反斜杠无时间词`）
- 不新增占位符：`{{env}}` / `{{project_context}}` 这两个名字被规则、注释与
  `docs/DESIGN-commands.md` / `DESIGN-spec-kit.md` 的「否掉第三占位符」决策引用，不得动
- `clippy --workspace --all-targets` 零警告（新增参数注意 `too_many_arguments` 阈值 7）

**Scale/Scope**: 改 3 个源码文件 + 2 个调用点文件 + 2 个测试文件的调用点 + 3 处文档/规则；
不新增文件类型、不改 HTTP 契约、不改前端

## 结构决策

### D1 事实放进既有 `{{env}}` 段（选）

- **选它**：`{{env}}` 的语义就是「你处在什么环境」——工作目录、操作系统、当前模型同属这一类。
  它已经在**所有模式与子代理**的渲染路径上（模板没写占位符时宿主也补），FR-003 自动满足。
- **否掉：新增 `{{model}}` 占位符**。会把「两个占位符」这条被规则与三处设计文档引用的契约改成三个，
  且要同步修改 `fill` 的签名与全部模式模板作者的心智模型——收益仅是「可以单独摆放」。
- **否掉：新增一个首轮上下文段**。事实属于「恒定环境」，不是「随工作区变化的动态清单」；
  放进上下文段还会多出一条落库的 `kind='context'` 消息，且**重建历史时不会重现**（只有首轮注入）。

### D2 事实类型定义在 `settings`，渲染侧只做文本（选）

```rust
// settings/mod.rs
pub struct ModelIdentity { pub name: String, pub upstream: String, pub vision: bool }
impl ModelCfg { pub fn identity(&self) -> ModelIdentity { /* trim 后投影 */ } }
```

- **选它**：`ModelCfg` 是模型事实的**唯一出处**，投影函数与它同处一文件；`prompt_render` 保持
  「纯文本拼装、不查库、不解析模型」的定位。
- **否掉：把类型定义在 `prompt_render` 里由 `settings` 反向依赖**。依赖方向会变成
  「配置层依赖渲染层」，且类型语义（配置名 / 上游 id / 能力）是配置概念。
- **否掉：给 `LlmConfig` 加 `name` 字段**。它要改 14 处结构体字面量（含 `title.rs` /
  `manual_compaction.rs` / 两个测试文件），而「界面上的名字」并不是**请求配置**的一部分；
  自述事实是渲染期输入，用返回值携带更贴合语义。

### D3 `load_llm_config` 返回「请求配置 + 自述事实」两份（选）

```rust
// agent/mod.rs（唯一调用点：run_exec）
async fn load_llm_config(..) -> Option<(LlmConfig, ModelIdentity)>
```

- **选它**：模型解析在 `run_exec` 里只发生一次（`settings::resolve_model` 仍是唯一解析点），
  事实与请求配置同源取出，不存在「提示词里的模型 ≠ 实际请求的模型」的可能。
- **否掉：在 `render_template` 里按 `state` + session 重新解析一次**。那是第二份模型解析，
  子代理的 `model_override` 三层覆盖会在两处各算一次——本功能的失效形态正是
  「系统提示词说 A、实际请求用 B」。
- **否掉：把 `session_id` 传进 `render_template`**。渲染函数会从「纯文本 → 文本」变成要查库，
  且预览端点（可能没有会话）没有干净的语义。

### D4 解析不到模型时不产生模型行（选）

- **选它**：那时也不存在真实运行（chat 路径在 `load_llm_config` 为 `None` 时走 mock 回复，
  根本不组装 system）。不写「模型：未配置」= 不给提示词塞噪声事实，也使
  「未配置模型的工作区，system 与改动前逐字节一致」（SC-003）。
- **否掉：写「模型：未配置」**。模型会试图解释这句话（「我是什么？」），且它并不是一条能力事实。

### D5 预览端点按 `kind` 解析事实（选）

`/api/prompt/preview?kind=mode|agent&name=&session_id=`：`kind=agent` 且有 `session_id` 时走
`Purpose::Subagent { agent_type, parent_session_id }`；其余走 `Purpose::Chat { session_id }`；
解析不出模型时 `None`。

- **选它**：预览的存在意义是「预览 == 实际下发」（`DESIGN-system-instruction.md` §预览端点）；
  子代理类型的模型可由「类型专属 / 子代理默认 / 父会话」三层覆盖，只按 Chat 链展示会给出错误事实。
- **否掉：预览一律按 Chat 链**。在「给 explore 配了便宜模型」这种常见配置下，预览会显示错的模型名。

### D6 名字归一（`trim` + 折叠内部空白）在渲染侧唯一实现（选）

模型配置名与上游 id 都是用户输入串；含换行会撑破环境段的列表格式。归一（空白折叠）只在
`env_text` 里做一次，与 `mcp::McpServerConfig::when_use_text` 的既有手法一致。

- **否掉：在 `ModelCfg::normalize` 里改**。那会改动**落库/回写**的数据（`save_models` 路径），
  本次只需渲染安全。

## 数据与契约

### 环境段文本契约（唯一产出：`prompt_render::env_text`）

```
- 工作目录：<cwd，反斜杠归一为正斜杠>
- 操作系统：<OS> (<ARCH>)
- 模型：<配置名>（上游模型 ID：<id>；被问到「你是什么模型」时以此为准）
- 图片输入：支持 —— `read_file` 读图片会把图片作为多模态输入直接发给你，你能看图（不要说自己看不了图片）
```

- 配置名与上游 id 相同、或上游 id 为空 → 省略括号部分，只写 `- 模型：<配置名> —— 被问到「你是什么模型」时以此为准`
- `vision = false` 时第四行改为：
  `- 图片输入：不支持 —— `read_file` 读图片会直接报错；不要声称看过图片，也不要凭文件名/字节数猜测画面内容（需要图像内容时告诉用户改用支持图片输入的模型）`
- 模型事实为 `None` → 只有前两行（与改动前逐字节一致）
- 环境段**任何时候都不含时间字段**

### 内部接口（本次改动的契约面）

| 位置 | 变更 |
|---|---|
| `settings::ModelIdentity` + `ModelCfg::identity()` | 新增（事实的唯一投影） |
| `prompt_render::env_text(cwd)` | → `env_text(cwd, model: Option<&ModelIdentity>)` |
| `agent::render_template(cwd, template)` | + `model_identity` 参数（私有） |
| `agent::build_system_prompt(..)` | + `model_identity` 参数（`mode` 之后、`tool_limit` 之前） |
| `agent::build_system_prompt_with_override(..)` | 同上（`system_override` 之前） |
| `agent::build_system_text(cwd, mode)` | + `model_identity` 参数（调试入口，与真实路径同输入同输出） |
| `agent::load_llm_config(..)` | 返回 `Option<(LlmConfig, ModelIdentity)>` |
| HTTP 契约 | **不变**（`/api/prompt/preview` 的请求/响应形状不动，只是 `system` 内容更全） |

## 测试策略

| 层 | 测什么 | 怎么测 | 失败时怎么定位 |
|---|---|---|---|
| 单测（`prompt_render.rs`） | 有/无模型事实、`vision` 两态、配置名与 id 相同不重复、含换行折叠成一行、无模型时与旧版逐字节一致、无反斜杠无时间词 | 直接调 `env_text` 断言字符串 | 断言失败即定位到 `env_text` |
| 端到端（`agent/tests.rs`，假 LLM） | **发给上游的 system 正文**含模型名 + 图片能力（`vision=true` / `false` 两态各一条） | `point_at_stub_vision(state, stub, true/false)` + `stub.contents_of(0, "system")` | 若 system 不含事实：① 渲染链没穿参；② 调用点传了 `None`；③ 事实构造错 |
| 既有回归 | 全部既有 `build_system_prompt*` 相关断言（模式差异、四段已移除、占位符已替换、自定义模式补段顺序） | `cargo test -p app --bins` | 参数漏传在**编译期**就红（Rust 签名强制） |

反向对照（宪法 V）：临时让 `env_text` 在给了模型事实时也不输出模型行 → 端到端断言必须变红 →
还原后复绿，命令与输出记进 `tasks.md`。

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| 条款 | 判定 | 依据 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | spec 背景表每条事实带查证位置（`prompt_render.rs:37-43`、`settings/mod.rs:32-79`、`tools/fs/mod.rs:162-195`、`modes_admin.rs:431-481`、线上截图）；落地后用端到端断言读**真实请求体**作证据 |
| II. 判据唯一 | 符合 | 模型事实唯一出处 = `settings::resolve_model`（既有唯一实现）→ `ModelCfg::identity()`；渲染期不二次解析模型；`vision` 仍只有 `ModelCfg::vision` → `ToolContext::vision` → `read_file` 一条链，不新写判定 |
| III. 长期存活的资源必须有界 | 不适用 | 无新增长期结构 / 后台循环 / 句柄；`env_text` 产物即产即弃 |
| IV. 破坏性改动先确认回滚 | 符合 | 无迁移、无删除、无落库状态；回滚 = `git revert` 本次提交（无数据面残留） |
| V. 门禁改动必做反向对照 | 符合（任务里落实） | 新断言先做「去掉模型行 → 变红 → 还原」，记录命令与输出 |
| VI. 改动完整性 | 符合 | 变更面清点见表（含测试与文档）；反向自检：**谁还会组装 system？** 主路径 / 子代理 / 手动压缩 / 预览端点四处均已列，逐一给出事实来源 |
| VII. 验证分级如实标注 | 符合 | 「事实已送达上游」由离线端到端断言证明；**「上游模型因此不再误判自己的能力」属行为观察**，若未做真实会话验收则如实标「未验证」 |

无违背项，Complexity Tracking 不适用。

**设计后复查**：本方案不新增占位符、不改 HTTP 契约、不改工具下发集合，因此不引入新的跨模块耦合；
唯一的新耦合是 `prompt_render` 依赖 `settings::ModelIdentity`（同 crate 内的值类型），
不产生循环依赖（`settings` 不引用 `prompt_render`）。

## Project Structure

```text
specs/005-env-model-identity/
├── spec.md              # 本特性规范（已完成）
├── plan.md              # 本文件
└── tasks.md             # 任务清单（下一步产出）
```

### Source Code（改动面）

```text
crates/app/src/
├── settings/mod.rs               # + ModelIdentity / ModelCfg::identity()
├── prompt_render.rs              # env_text 增加模型事实参数 + 单测
├── agent/mod.rs                  # render_template 透传；build_system_prompt* 增加参数；
│                                 # load_llm_config 返回事实；run_exec 传参
├── agent/manual_compaction.rs    # rebuild_visible 解析事实并传参
├── routes/modes_admin.rs         # 预览端点按 kind 解析事实并传参
└── agent/tests.rs                # 调用点更新 + 新增端到端断言（两态）

.coder/rules/系统指令构建.md        # `{{env}}` 的描述（时效性：改了事实就改它）
docs/DESIGN-system-instruction.md  # 「渲染」一节的 `{{env}}` 定义
docs/CONFIGURATION.md              # §1.1 `vision` 字段说明 + §1.4 渲染一行的 `{{env}}` 定义
```

## 变更面清点（七类）

| 类别 | 要不要动 | 动哪里 |
|---|---|---|
| 前端 | 不动 | 无 UI 变更（设置页字段与预览界面都不改） |
| 后端（渲染链） | 动 | `prompt_render::env_text`；`agent::{render_template, build_system_prompt, build_system_prompt_with_override, build_system_text, load_llm_config, run_exec}` |
| 后端（调用点） | 动 | `agent/manual_compaction.rs::rebuild_visible`、`routes/modes_admin.rs::prompt_preview` |
| 接口契约 | 不动（响应内容变多） | `/api/prompt/preview` 的形状不变；`GET /api/settings` 不变 |
| 数据读写点 | 不动 | 只读 `llm_models` / `llm_active` / `session_models`，不写库、不新增表 |
| 配置项 | 不动 | 不新增配置字段；`vision` 语义不变（只是它现在会被告知模型） |
| 测试 | 动 | `prompt_render.rs`（新单测 + 改签名）、`agent/tests.rs`（约 20 处调用点 + 2 条端到端断言） |
| 文档/规则/记忆 | 动 | `.coder/rules/系统指令构建.md`（`{{env}}` 一行）、`docs/DESIGN-system-instruction.md` §渲染、`docs/CONFIGURATION.md` §1.1/§1.4；交付时对照 `.coder/memory/模型配置与用途绑定.md` 是否需要补一句（按实测决定） |

**反向自检（从需求倒推）**：① 模型名与图片能力 → 两行文本；② 「所有模式与子代理都能看到」→
补段路径（模板没写占位符）也要生效，端到端断言走默认模式、单测覆盖 `fill` 的补段；③「预览要一致」→
预览端点接上；④「不改工具行为」→ `read_file` 一行不动；⑤「未配置模型不变」→ 逐字节一致断言。

## 回滚路径

本次改动无数据面（不改库、不迁移、不落盘），回滚 = `git revert <本次提交>`（或
`git checkout -- crates/app/src/{prompt_render.rs,agent/mod.rs,...}`）。回滚后系统提示词回到两行环境段，
模型再次靠猜——没有残留状态需要清理。

## 部署

代码生效需要 `pwsh ./build.ps1`（前端未改可加 `-SkipFrontend`）+ 看门狗替换重启。
重启会中断宿主进程（含本会话与用户正在跑的任务），因此**执行前先取得用户授权**；
未授权时按「未部署」如实标注在交付说明里（`check.ps1` 全门禁与端到端断言不受影响）。
