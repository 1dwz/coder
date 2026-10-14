# Implementation Plan: 任务运行中切模型，从下一个工具轮起生效

**Branch**: `006-model-hot-switch` | **Date**: 2026-10-14 | **Spec**: [`spec.md`](./spec.md)

**Input**: Feature specification from `/specs/006-model-hot-switch/spec.md`

## Summary

在 `run_exec` 的工具循环**顶部**（每轮请求组装之前）重新解析当前生效的模型，与既有的
「能力边界每个工具轮重新确认」（模式 / 工作区 / MCP）**同一处置**、**同一处实现**：

```rust
loop {
    // 模型热切换：真变了才重建，稳态一个字节都不动
    if let Some((mut next_cfg, next_identity)) = load_llm_config(state, session_id, model_override).await {
        if next_identity != model_identity {
            next_cfg.session_id = session_id.to_string();
            // 只就地换 system 里的环境段（`prompt_render::refresh_env`），其余逐字节不动；
            // 换不掉（自定义指令改过它）才整份重渲染 —— system 说的模型必须等于本轮请求的那个。
            cfg = next_cfg;
        }
    }
    ... // 自动压缩检查（用新的 context_window）→ 注入 → 能力边界 → 请求
}
```

判定依据是**自述事实**（`ModelIdentity`：配置名 / 上游 id / 图片能力）——它正是渲染进 system 的那份投影，
因此「system 说的模型」与「本轮请求的模型」由**同一个比较**保证一致（宪法 II：判定唯一）。

## Technical Context

**Language/Version**: Rust（workspace）；前端零改动

**Primary Dependencies**: 无新增依赖；复用既有 `settings::resolve_model`、`agent::load_llm_config`、
`prompt_render::{env_text, refresh_env}`

**Storage**: 无 schema 变更（每轮重读 `llm_models` / `llm_active` / `session_models` 的既有读取路径）

**Testing**: `cargo test -p app --bins`；新增 3 条端到端（闸门造确定性窗口）；
`pwsh ./check.ps1` 退出码 0

**Target Platform**: 与平台无关

**Project Type**: 单仓库（Rust workspace + `frontend/`）

**Performance Goals**: 稳态下每轮多一次设置读取 + 一次模型列表 JSON 解析（既有 `load_models` 路径，
数量级 ~µs 级；一轮 LLM 请求是秒级）。**稳态请求体逐字节不变**（前缀缓存零影响）

**Constraints**:
- 不得在稳态下改变 system 任一字节（FR-004；这是「不破坏缓存」的可判定形式）
- 不得打断在飞的请求或工具（FR-006）；生效点严格在轮边界
- 解析失败一律沿用既有宽容策略（FR-008）
- `clippy --workspace --all-targets` 零告警；`cargo fmt` 干净

**Scale/Scope**: 改 2 个源码文件（`agent/mod.rs` 循环、`prompt_render.rs` 新增 `refresh_env`）
+ 1 个测试文件（3 条新用例）；文档 2 处

## 结构决策

### D1 判据用 `ModelIdentity`，不用整个 `LlmConfig`（选）

- **选它**：`ModelIdentity` 恰好是**进了 system 的那部分**。「它变了才重建 system」与
  「system 说的模型 == 请求用的模型」由同一个比较保证，不需要第二处判断；
  `base_url` / 密钥 / 思考档位变了不出现在提示词里，就不平白重写前缀。
- **否掉：比较整个 `LlmConfig`**。`LlmConfig` 没有 `PartialEq`，且它的变化里混着「与提示词无关」的字段
  （如 `session_id` 被调用方改写）。为它加 `PartialEq` 会把「哪些字段算变」变成要维护的清单。
- **否掉：只比较上游 `model` 字段**。配置名与图片能力也进提示词（`- 模型：<name>`、`- 图片输入：…`），
  只比 `model` 会让「重命名 / 改 vision 开关」这一类漏刷新，症状正是 005 要防的「提示词说 A、实际用 B」。

### D2 就地在 system 里换环境段（选）

- **选它**：环境段是 `env_text` 的确定性产物（工作目录 + OS + 模型事实），`str::replacen` 一次即可。
  system 的其余部分（AGENTS.md / 规则 / 模式正文）快照语义是「每个 run 取一次」，
  顺带刷新它们等于把「改规则从下一个任务生效」偷偷改成「下一轮生效」——那不是本特性要的。
- **否掉：整份重渲染**。会顺带把规则 / AGENTS.md 的最新内容拉进来（行为面扩大，且每轮都可能变）。
  但**保留它作兜底**：环境段不在 system 里（自定义指令改过）时若不重渲染，system 就会与请求自相矛盾。
- **否掉：不刷 system，只换 cfg**。那就是把 005 的缺陷从「下一个 run」提前到「下一轮」：模型会按
  旧的名字与旧的图片能力行事（它对能力只能靠 system 知道），而 `read_file` 已经按新能力放行/拒绝了。

### D3 不写库、不发出事件（选）

- **选它**：模型选择已是**立即写库**的（`POST /api/sessions/:id/model`），本特性只改变它被**读取**的时机；
  前端也已经是乐观更新。因此不需要新端点、新事件、新前端状态。
- **否掉：加一条「模型已切换」的 run 事件**。前端 `runPhase` 与消息流都不需要它；多一条事件就多一处
  需要维护的契约面，而它承载的信息（模型名）已在输入框里可见。

### D4 解析不出来时保持本轮配置（选）

- **选它**：`load_llm_config` 返回 `None` 表示「一个可用模型都没有」（设置被清空 / 模型被停用）。
  此时若按 mock 处理会**中断正在跑的任务**——用户改坏一个字段不该打断在跑的工作；
  下一轮配好了自然生效。
- **否掉：立刻转 mock**。那会把「配置短暂失效」升级为「任务失败」。

## 数据与契约

| 位置 | 变更 |
|---|---|
| `prompt_render::refresh_env(system, cwd, old, new) -> Option<String>` | 新增（唯一实现：把已渲染 system 里的环境段换掉） |
| `agent::run_exec` 循环 | 每轮顶部重解析 + 真变了才换（含 cfg 与 system） |
| HTTP 契约 | 不变（`POST /api/sessions/:id/model` 形状不动） |
| 落库形态 | 不变（system **不落库**，它每轮从模板重渲染；本改动只改内存里的那一条） |
| 日志 | 新增一条 `info`：`from` / `to` / `vision` + 「本轮起即时生效」 |

## 测试策略

| 层 | 测什么 | 怎么测 |
|---|---|---|
| 端到端（主） | 切模型后**下一轮**请求体 `model` 与 system 自述都换新；两轮 system 除环境段外逐字节相同 | `stub_llm_gated` + 第一轮请求在飞时 `session_models::set`；断言 `stub.requests()` |
| 端到端（代价面） | 未改模型时连续三轮 system 逐字节一致 | 同一 stub 连跑三轮，逐轮比对 `messages[0].content` |
| 端到端（能力面） | `vision` 热切后 `read_file` 行为随之改变（在飞那轮按旧能力拒、下一轮放行） | 翻转同一配置的能力位；断言两条 tool 结果文本 + 第三轮请求体的图片分片数 |
| 既有回归 | 全部既有 `agent` 用例 | `cargo test -p app --bins` |

反向对照（宪法 V）：把轮边界的条件改成恒假（`if next_identity != model_identity && false`）→
`运行中切模型从下一个工具轮起生效` 报 `left: "old-id" / right: "new-id"`、EXIT=101 → 还原复绿。

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| 条款 | 判定 | 依据 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | spec 背景表每条事实带查证位置（`agent/mod.rs:1080` 解析一次、`1288-1313` 每轮只重算模式、`routes/mod.rs:350-377` 立即写库、`App.jsx:1169-1199` 乐观更新）；落地后用请求体断言作证据 |
| II. 判据唯一 | 符合 | 「变了没」= `ModelIdentity` 比较，一处实现；「system 里的模型事实」= `prompt_render::env_text`，一处实现；reload 走既有 `load_llm_config` → `settings::resolve_model`，不新增解析点 |
| III. 长期存活的资源必须有界 | 不适用 | 无新增长期结构 / 循环 / 句柄；每轮的产品即用即弃 |
| IV. 破坏性改动先确认回滚 | 符合 | 无迁移、无删除、无落库改动；回滚 = revert 本次提交 |
| V. 门禁改动必做反向对照 | 符合（已执行） | 见上「反向对照」实测记录 |
| VI. 改动完整性 | 符合 | 变更面清点见下；反向自检：**谁还读模型？** 请求（`cfg`）、提示词（`identity`）、工具（`cfg.vision`）、压缩（`cfg.context_window`）四处都在本轮同一份配置下取值 |
| VII. 验证分级如实标注 | 符合 | 稳态零重建与热切换都有请求体断言；「上游是否因此表现更好」属行为观察，未做真实会话则如实标注 |

无违背项，Complexity Tracking 不适用。

## Project Structure

```text
specs/006-model-hot-switch/
├── spec.md
├── plan.md      # 本文件
└── tasks.md
```

### Source Code（改动面）

```text
crates/app/src/
├── prompt_render.rs        # + refresh_env()（就地换环境段）+ 单测
└── agent/mod.rs            # run_exec 循环顶部：每轮重解析 + 真变了才换
    └── tests.rs            # + 3 条端到端（热切 / 稳态 / vision 能力面）

docs/CONFIGURATION.md       # §1.1 模型选择：写明生效时机（下一轮）
.coder/memory/模型配置与用途绑定.md   # 结论补一行：热切的判据与代价面
specs/005-env-model-identity/{spec,plan,tasks}.md  # 修订：把「同一 run 内不热更新」标为已被本特性取代
```

## 变更面清点（七类）

| 类别 | 要不要动 | 动哪里 |
|---|---|---|
| 前端 | 不动 | 已是乐观更新；无需新 UI/事件 |
| 后端（循环） | 动 | `agent/mod.rs::run_exec` 的 `loop` 顶部 |
| 后端（渲染工具） | 动 | `prompt_render::refresh_env`（新增） |
| 接口契约 | 不动 | 端点与响应形状不变 |
| 数据读写点 | 不动 | 只读设置；system 不落库 |
| 配置项 | 不动 | 不新增字段 |
| 测试 | 动 | `agent/tests.rs` +3；`prompt_render.rs` 的 `refresh_env` 单测 |
| 文档/规则/记忆 | 动 | `docs/CONFIGURATION.md` §1.1、`.coder/memory/模型配置与用途绑定.md`、006 修订 005 的假设段 |

**反向自检（从需求倒推）**：① 请求用新模型 → 每轮重解析；② 提示词不撒谎 → 同步刷环境段；
③ 缓存不被无谓破坏 → 只在事实变化时重建 + 跨轮逐字节断言；④ 能力（vision/窗口/max_tokens）跟着变 →
同一份 `cfg` 供四处取值；⑤ 不打断在飞请求 → 位置在轮边界。

## 回滚路径

无数据面改动。回滚 = `git revert <本次提交>`；回到「run 入口解析一次」的旧语义，无残留状态。

## 部署

需 `pwsh ./build.ps1 -SkipFrontend` + 看门狗替换重启（会中断宿主进程与在跑任务）。
未部署时如实标注；离线门禁与端到端断言不受影响。
