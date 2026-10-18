# 工具注册表 / 执行流水线 / 模式系统（preset）设计契约

**时效定位：历史记录。** 本文记录 2026-10-05 ~ 10-06 那次「工具注册表 + 声明式 preset」
改造的施工流程与当时的验收依据（描述的是**当时的目标**，不是现状）。
**现状以代码与 `.coder/memory/运行模式与只读门禁.md` / `模式设置与工具白名单.md` 为准**；
模式系统已于 2026-10-08 扩为**多模式 + 专属系统指令 + 会话级锁定**，其现状见
`docs/DESIGN-modes.md`（现状描述）。下面 §3 里 `preset.rs::Preset` / `RunMode::Preset` 的
形态已**被取代**（现存 `modes.rs::Mode` / `RunMode::Mode`），读时以现状文档为准。

> 上游参照 deepseek-harness `packages/core/tools` + `docs/subsystems/tools.zh.md`（工具系统）、
> declarative agent presets + `sdk-minimal`（模式系统）。当时固定的上游参照 SHA 是
> `5badb15009ae1756c3afe0ae0cef1faafc290ccc`（**有意不追新**：上游自述会有破坏性变更，
> 追新会让验收基准漂移）；当时的目标书（已删除，结论已进入下文与 `.coder/memory/`）
> 另给出四条实施约束：上游那套 TS 运行时**不进 coder**（只移植 seam 契约与语义）、
> `RunMode::Plan` 的对外契约不得变、不引入 Node/pnpm 运行时、前端只做展示词汇投影与最小接线。

## 1. 基线与目标



黑盒观测（一次性探针脚本，当时 run `baseline-20261006-011334`）：

| 观测 | 基线值 |
|---|---|
| 上游实收 `tools[].function.name`（默认模式，`S_default`） | 15 个：`ask_user_question, edit_file, finish_task, get_task_output, kill_task, list_dir, mcp_reconnect, read_file, run_background, run_command, search_code, spawn_subagent, update_plan, wait_task, write_file` |
| `mode=minimal` | **HTTP 400** `mode 只支持 plan（只读）或省略（默认全能力）` |
| `GET /api/presets` | **404** `接口不存在：/api/presets` |
| `GET /api/tools` | 200，16 个内置（含未下发但已注册的 `use_skill`） |
| 对照（`plan` + mock 回 `write_file` 幻觉调用） | `MOCK_WRITE.txt` **未创建** → 执行侧兜底在 plan 下已生效 |

代码现状（**改造前**，2026-10-05）：门禁是**两套独立实现**（装配期 `tool_catalog::apply_run_mode` L87 +
`apply_tool_policy` L115；执行期 `agent::execute_tool_round` 的 `verdict` 闭包
L1214~1229），无注册表、无流水线、无 preset。本文件下方的组件契约已按 M1~M5
**落地后的实际形态**修订（实现路径以代码为准）。

> **再往后（2026-10-08）**：那两套里的 `apply_tool_policy` 一套已随项目级工具开关**整份删除**，
> 今天只剩模式 roster 这一道（`apply_pipeline` / `Pipeline::check`）。

### 1.2 目标（可观测）

1. 上游实收 `S_minimal ⊊ S_default`，且 `S_minimal` 恰等于声明 roster；
   `S_minimal ∩ {write_file, edit_file, run_command, spawn_subagent} = ∅`。
2. `mode=minimal` 被接受（202），`GET /api/presets` 200 且含 `minimal`。
3. 极简模式下 mock 回来的 `write_file` 幻觉调用**被判结构化拒绝且不落盘**
   （执行侧兜底，杜绝「只过滤下发」的假保证）。
4. 工具可经注册表在运行期增删，且 `/api/tools` 如实反映。
5. `plan` 与默认模式的既有行为、`cargo test` 基线、clippy 零警告**全部不回归**。

## 2. 术语对齐（coder ↔ deepseek-harness）

| dsh 概念 | coder 落点 | 说明 |
|---|---|---|
| `ToolDefinition` / `defineTool` | `common::ToolDef` + `tools/registry.rs` 的 `RegisteredTool` | 下发给模型的仍是 `{name,description,parameters}`，新增 host-only 元数据不入协议 |
| `ToolRuntime.register/restrict/schemas` | `ToolRegistry::{register_dynamic,unregister_dynamic,defs_for}` | 目的：把「有哪些工具」收敛为一处 |
| `tools/pre-execute` waterfall + `ToolGuard` | `tools/pipeline.rs` 的 `ToolGate` 链 | 现有 mode/policy 判据改挂为 gate |
| `ToolRestriction{allow,deny}` | `tools/registry.rs::ToolRestriction` | allow∩deny，作用域内注册不受限 |
| `ToolPresentationMode` | `preset.rs::ToolPresentationMode`（声明 + 切换点；`native` 有效，`ptc` **已声明未实现，提交即 400**） | 当时定下的方向：先只做 `native`，`ptc`（`run_code` 沙箱）单列为后续目标，**不得静默降级** |
| agent preset（per-session 能力集） | `preset.rs::Preset` + `RunMode::Preset` | 本次只做内置声明式 preset |
| `sdk-minimal` profile | `minimal` preset | 最小 roster |

## 3. 组件契约

### 3.1 `preset.rs` —— 声明式预设（D4/D5）

```rust
/// 一个声明式预设：名字 + 工具 roster + 只读性 + 提示词档位。
pub struct Preset {
    pub name: &'static str,
    pub description: &'static str,
    /// true = 改动物工具虽在 roster 内也一律禁止（叠加现有 RunMode::Plan 语义）
    pub read_only: bool,
    /// None = 不裁剪（全量）；Some = 白名单，白名单外一律不下发也不执行
    pub tools: Option<&'static [&'static str]>,
    /// 追加进系统提示词的一句话（None = 不加）
    pub notice: Option<&'static str>,
}

/// 内置预设表。顺序即 `GET /api/presets` 的顺序。
pub fn builtin() -> &'static [Preset];      // default, minimal
pub fn get(name: &str) -> Option<&'static Preset>;
pub const MINIMAL: &str = "minimal";
```

`minimal` 的 roster（D5 冻结值）：

```
read_file, list_dir, search_code, ask_user_question, update_plan, finish_task
```

- 只读：`read_only = true`（与 `plan` 同语义，防止 roster 内工具被用于改机）。
- 不含：`write_file` / `edit_file` / `run_command` / `run_background` / `wait_task` /
  `get_task_output` / `kill_task` / `spawn_subagent` / `use_skill` / `mcp_reconnect`。
- 协议工具 `update_plan` / `finish_task` 必须显式列入 roster（白名单语义下不列即不可用）。

`default` 的 `tools = None`（全量），`read_only = false`，与今天的省略 `mode` 等价。

> **预设与项目白名单曾经是两套正交门禁 —— 那已成为历史**：preset 按**任务**裁剪，
> `.coder/tools.json` 按**工作区**裁剪，两者取交集，各自在下发侧与执行侧都有一道。
> **该机制已于 2026-10-08 删除**（`ToolPolicy` / `.coder/tools.json` / `/api/tools/policy` /
> `tool_policy.rs` / `routes/tool_switch.rs` 全部消失）；工具限制改由**运行模式自己的 `tools`
> 白名单**承担，见 `docs/DESIGN-modes.md`。下文提及 `ToolPolicy` 之处均按此读。

### 3.2 `run_mode.rs` —— 承载预设（不破坏 `plan` 契约）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    Default,
    Plan,
    /// 声明式预设：名字必须能经 `preset::get` 解析为内置预设。
    Preset(&'static str),
}
```

| 入口 | 口径（**不得变**） |
|---|---|
| `parse_requested` | `None/""/"default"` → `Default`；`"plan"` → `Plan`；**命中 `preset::get`** → `Preset(name)`；其它 → `Err`（400）。`plan`/`default` 行为与错误文案保持不变 |
| `parse`（读库，宽松） | `"plan"` → `Plan`；命中预设 → `Preset`；其它/未知 → `Default`（老库残留字符串不变半残） |
| `as_db` | `Plan` → `Some("plan")`；`Preset(n)` → `Some(n)`；`Default` → `None` |
| `readonly` | `Plan` → true；`Preset(p)` → `p.read_only`；`Default` → false |
| `blocked(tool)` | `Plan` → 现有 `is_mutating`；`Preset(p)` → 不在 `p.tools` 内 **或** (`p.read_only` 且 `is_mutating`)。`Default` → false |
| `effective(cwd)` | 目录不存在 ⇒ 只读（`Plan`）**优先级最高**，对 `Preset` 同样适用 |
| `notice` | 现有 plan 文案不变；`Preset(p)` 返回 `p.notice`（`Some` 时） |

> **持久化复用 `runs.mode` / `run_queue.mode`，不做 DB 迁移**。理由：两列本就是
> `Option<&'static str>` 文本，`plan` 与 `NULL` 已占两个值；preset 名字直接存进去语义
> 等价于新增列，且天然继承「排队/重试透传」「子代理继承」两条既有链路（见
> `.coder/memory/运行模式与只读门禁.md` 的 5 条保证）。新增列反而要重跑那 5 条保证的每一步。

### 3.3 `tools/registry.rs` —— 注册表（D1/D3）

```rust
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToolSource { Builtin, Dynamic, Mcp, Plugin, Conditional }

pub struct RegisteredTool {
    pub def: common::ToolDef,
    pub source: ToolSource,
    /// host-only：是否改变本机状态（供 preset.read_only / plan 判据复用）
    pub mutating: bool,
}

pub struct ToolRegistry {
    builtin: Vec<RegisteredTool>,          // 进程启动时装配一次（内置 14 + 协议 2 + 条件项）
    dynamic: Mutex<Vec<RegisteredTool>>,   // 运行期经 HTTP 注册（供注册表验收）
}

impl ToolRegistry {
    pub fn new(builtin: Vec<RegisteredTool>) -> Self;
    /// 全量定义（内置 + 动态），供 `/api/tools` 与装配期收集。
    pub fn all_defs(&self) -> Vec<common::ToolDef>;
    /// 名字集合（影子检测/测试用）。
    pub fn names(&self) -> Vec<String>;
    /// 动态注册：名字非空、不含 `mcp__`/`ex__` 前缀、不与既有名字冲突，否则 Err。
    pub fn register_dynamic(&self, def: common::ToolDef) -> Result<(), String>;
    pub fn unregister_dynamic(&self, name: &str) -> bool;
    pub fn is_dynamic(&self, name: &str) -> bool;
}
```

`ToolRestriction`（D3，实现于 `crates/app/src/tools/restriction.rs`）：

```rust
pub struct ToolRestriction {
    pub allow: Option<BTreeSet<String>>,   // Some ⇒ 只保留其中（Some(空集) = 一个都不许）
    pub deny: Option<BTreeSet<String>>,    // 与 allow 无关，命中即拒（deny 压过 allow）
}
impl ToolRestriction {
    pub fn permits(&self, name: &str) -> bool;
    pub fn and_deny<I: IntoIterator<Item = S>, S: Into<String>>(self, names: I) -> Self;
}
```

**唯一使用点**：任务级判据由 [`crate::run_mode::RunMode::restriction`] 构造
（`Default` = 不限；`Plan` = deny 写类；`Preset` = allow roster，`read_only` 时再 deny 写类；
未知预设 = `allow(空集)` = **全拒**），`Pipeline::check` 在**下发期与执行期共用**它。

**为什么项目级（`.coder/tools.json`）当时没有折进这个名字集合**（实现中已踩过这个坑）：
策略的内置轴是名字集合，但 MCP 轴是「前缀 + 清单」语义（`mcp__*` 里只有清单内的放行，
而清单外的名字**无法枚举**），插件轴完全不受策略约束。把项目级强行折进名字集合会漏掉
MCP / 插件，反而制造「下发集合与开关面各算一遍」的回归（实测：3 条既有测试变红）。
因此当时的 `Pipeline::check` 是两段：先任务级名字集合，再 `ToolPolicy::deny_reason`。

> **2026-10-08 更新**：`ToolPolicy` 整份已删除，`Pipeline::check` 如今**只剩任务级名字集合一段**
> （即模式的 `ToolRestriction`）；MCP / 插件的裁剪改由模式的绝对白名单按名字剔除（`minimal` /
> `orchestrator`）或 `external = false`（极简，装配阶段就不接入）。下文保留当时的事故记录。

M1 范围外：M3 只把「模式 / 预设 → 名字集合」这一半收敛为唯一类型，
**不做**「每个会话叠加自定义 allow/deny」——那需要会话级配置载体，列入后续目标。

动态工具的执行：`BuiltinTools::dispatch` 在未知名字处先问注册表；动态工具返回
`{"ok":true,"output":"动态工具 <name> 已执行（args=<json>)"}`。**明确记入不做清单**：
动态注册只提供 stub 执行体，不是「把任意代码注入成工具」。

### 3.4 `tools/pipeline.rs` —— 统一执行流水线（D2）

```rust
pub enum GateVerdict { Allow, Deny { canonical: String, reason: String } }

/// 单调、有序的门禁。只能 Deny，不能把别人 Deny 的改回 Allow（对照 dsh ToolGuard）。
pub trait ToolGate: Send + Sync {
    fn check(&self, raw_name: &str, canonical: &str) -> GateVerdict;
}
```

流水线阶段（与 dsh 对齐，取 coder 需要的子集）：

```
resolve(raw) → 归一化规范名（resolve_builtin_tool → normalize_fs_tool_name）
  → gates（按序，任一 Deny 即短路）
  → dispatch（BuiltinTools::execute / MCP / 插件 / 动态工具）
  → 结果归一（补 duration_ms；`isError` 语义）
```

现有两道判据迁为 gate（**同一份判据对象由装配期与执行期共用**）：

| gate | 来源 | 当时的现状位置 |
|---|---|---|
| `RunModeGate`（含预设 roster） | `RunMode::restriction` + `deny_reason` | `tool_catalog::apply_pipeline`（下发）+ `Pipeline::check`（执行） |
| ~~`ToolPolicyGate`~~ | ~~`ToolPolicy::deny_reason`（前缀分流 MCP/插件）~~ | **已于 2026-10-08 随 `ToolPolicy` 删除** |
| 动态工具 | `ToolRegistry` 名字集合 | `BuiltinTools::dispatch`（stub 执行体） |

**两道闸门必须成对**（下发侧 `apply_*` + 执行侧 gate），这是当时用血换来的不变量。
该不变量本身仍然成立且必须保持（今由 `apply_pipeline` + `Pipeline::check` 共同实现）；
只是「两道闸门」里的项目级那一道已随 `ToolPolicy` 一并删除。

### 3.5 HTTP 契约

| 方法 | 路径 | 请求 | 响应 |
|---|---|---|---|
| `GET` | `/api/presets`（新） | — | `{"default":"default","presets":[{"name","description","read_only","tools","presentation","presentation_implemented"}]}`；`tools=null` 表示全量；`presentation` 目前恒为 `"native"`（`ptc` 已声明未实现） |
| `POST` | `/api/chat`（改） | `mode` 新增接受预设名 | 202；非法值仍 400 且文案保持「只支持 plan…或省略」的可读性（补上预设名枚举） |
| `GET` | `/api/tools`（现有） | — | 增加 `presets` 字段可选；内置清单改为读注册表 |
| `POST` | `/api/tools`（新） | `{name,description?,parameters?}` | 200 `{"ok":true,"name":...}`；冲突/非法名 400 |
| `DELETE` | `/api/tools`（新） | `?name=<name>` | 200 `{"ok":true}`；不存在 404 |

`POST/DELETE /api/tools` 只增删**动态工具**（`source=Dynamic`），不得删除内置/MCP/插件工具；
这条约束由注册表实现而非路由层，测试直接打注册表。

### 3.6 前端契约（D6，M5）

- 模式选择器的选项来源改为 `GET /api/presets`（`default` / `plan` / `minimal` 三者并列），
  而不是硬编码两个。
- `startChat/queueChat(sid, content, images, mode)` 第 4 参语义不变：只在校为受限模式/预设时
  传字符串，否则整个 `mode` 键不出现（现状契约，见 `frontend/src/runMode.test.mjs`）。
- 工具卡片：M5 只做 `card` 词汇的后端投影（`generic/terminal/diff/search/read/web`），
  前端按现有渲染路径最小接线，不做版式重做。

## 4. 反假阳性条款（落到实现）

1. **只过滤下发不算生效**：`S_minimal ⊊ S_default` 必须与「执行侧拒绝」同时成立；
   验收脚本用 mock 回 `write_file` 幻觉调用 + 检查 `MOCK_WRITE.txt` 未落盘来判死。
2. **预设必须能被外部枚举**：只加 `RunMode` 枚举分支而没有 `GET /api/presets`，
   脚本无法确认 roster，判为未完成。
3. **注册表必须双向可观测**：注册后 `/api/tools` 出现、注销后消失；只加不删判为未完成。
4. **两次观测一致**：同一黑盒探针至少跑 2 次（不同端口/进程），
   结论不一致即判定无效。

## 5. 迁移步骤（按当时的里程碑表 M1~M6，均已完成）

| 步 | 内容 | 交付物 |
|---|---|---|
| M1 | `tool_catalog::append_conditional_defs` + `BuiltinTools::all_defs` 的收集结果灌进 `ToolRegistry`；`/api/tools` 与 `run_exec` 装配读注册表；动态注册/注销 API | D1 |
| M2 | `pipeline.rs` 的 `Pipeline::check` 成为下发/执行共用判据；补齐 `RunMode::deny_reason` | D2 |
| M3 | `ToolRestriction` 成为模式/预设的唯一判据（`RunMode::restriction`）；当时项目级仍走前缀分流（**该分流已随 `ToolPolicy` 于 2026-10-08 删除**） | D3 |
| M4 | `preset.rs` + `RunMode::Preset` + `GET /api/presets` + `mode=minimal` 全链路（DB/队列/子代理/重试透传） | D4/D5 |
| M5 | 展示词汇后端投影 + `ToolPresentationMode` 声明切换点（`ptc` 提交即 400，不静默降级）+ 前端最小接线 | D6 |
| M6 | 契约定稿、`.coder/memory/` 更新、黑盒脚本连续 2 次 PASS | D8 |

## 6. 测试清单（必须在 `check.ps1` 口径内全绿）

- `preset::builtin` 至少含 `default`/`minimal`；`minimal.tools` 与 D5 冻结值逐元素相等。
- `RunMode::parse_requested`：`plan`/`default`/省略行为**与改造前逐字一致**；`minimal` → `Preset`；
  未知值仍 400。
- `RunMode::parse`（宽松）：老库未知字符串仍 → `Default`。
- 两道闸门成对：对 `minimal` 的每个 roster 外工具，装配期被剔除**且**执行期被拒绝。
  （当时还包含项目级那一道；项目级删除后，此用例只剩模式这一侧。）
- 注册表：注册/注销/重名拒绝/不得删内置；`/api/tools` 反映。
- `内置工具全部被显式分类`（现有测试）继续通过（新工具必须补 `is_mutating` 分类）。
