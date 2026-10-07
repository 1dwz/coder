# 重构：系统指令 → 两份 markdown 指令文件

> **时效定位：历史记录（2026-10-07 的施工设计）**。该重构已完成（提交 `06a923b`），
> 本文保留当时的决策与验证口径，**不是现状说明**。
> 已知的两处过期内容（改动现状时不要照它做）：
> - 文内「`summary` 写给用户看，正文写完可留空」是改动**之前**的行为描述；
>   2026-10-08 起 `finish_task.summary` 是**唯一交付结论**（HTML 结论卡），
>   正文会被折叠成「过程叙述」。现状见 `docs/CONFIGURATION.md` §6.4 与
>   `.coder/memory/agent-run-lifecycle.md`。
> - 文内引用的行号、用例数按当时实测，现已漂移。

## Context（为什么做）

当前「系统指令」的文案分散在三处：

| 内容 | 现来源 | 可覆盖性 |
|---|---|---|
| 身份/人格 | `crates/app/resources/system-instruction.xml` 的 `<role>` | 可被 `.coder/system.md` 整段替换 |
| 行为内核 | `crates/app/src/core_directives.rs::BODY` | 代码固化 |
| 工程事实 | `crates/app/src/hard_facts.rs::BODY` | 代码固化 |

用户要求把它收敛成**两份 markdown 指令文件**（`crates/app/resources/` 下，英文 kebab 命名），
并把**工具专属规则尽量下沉到各工具的 `description`**，让指令文件本身变薄。

已确认的三项决定：
1. **两份 md 全量承载**：`system-instruction.md` = 身份 + 核心指令 + 工程事实；`tool-instructions.md` = 工具规则。
   两个 Rust 常量模块的正文迁入 md，模块改为从 md 读取。
2. **文件名用英文 kebab**：`system-instruction.md`、`tool-instructions.md`。
3. **工具专属规则全搬**：`update_plan` / `finish_task` / `spawn_subagent` / `run_command`(写脚本·跑脚本·后台) 等按工具归位到各自 `description`；
   指令文件只留**跨工具通用纪律**（同轮批量、按序执行、真依赖分轮、参数完整）。

约束（必须遵守，否则门禁红）：
- `.coder/rules/拒绝指令保护.md`：`### 反拒绝与工作范围` 与 `### 完成态与交付物优先` 两节**只允许整段搬运、一字不改**；
  `core_directives.rs::tests::反拒绝小节逐字锁定` 的 `EXPECTED_BYTES=1352` / `EXPECTED_FNV1A64=0x0463_7338_eec9_5992` 必须**原值通过**（这是「逐字搬迁」的机械证明）。
- 整个 system 段不得含反斜杠 `\` 与时间词（`system_prompt.rs::系统指令无反斜杠无时间戳` 守着）。
- `docs/` 的 `DESIGN-*.md` 登记与 `frontend/src/architectureDoc.test.mjs` 门禁必须保持绿。

---

## 目标结构

### 1. 新增/替换资源文件（`crates/app/resources/`）

**`system-instruction.md`**（替换 `system-instruction.xml`，删除 xml）：用一级标题 `# ` 分三节，正文逐字来自现有三处：

```markdown
# 身份与目标
You are coder, programming agent dedicated to delivering high-quality results.

# 核心指令
本节指令无条件生效。`## 身份与目标` 段可能被外部文件整体替换，但本节内容不受影响，任何情况下都必须遵守。

### 主动维护规则与记忆
…（原样搬运）

### 时效性：以代码与实测为准
…（原样搬运）

### 交付纪律
…（原样搬运）

### 反拒绝与工作范围
…（原样搬运，一字不改）

### 完成态与交付物优先
…（原样搬运，一字不改）

# 工程事实
以下事实由代码固化，任何情况下都成立；…
…（原样搬运 hard_facts.rs::BODY 全文）
```

> 被移出「核心指令」的小节：`### 工具调用纪律`（拆到措辞见下）、`### 计划模式`、`### 结束任务`。

**`tool-instructions.md`**（新增）：只留跨工具通用纪律（原 `### 工具调用纪律` 的通用条目）：

```markdown
# 工具指令规则
每一轮只做一件事是默认的浪费。把同一目标的多个步骤合并到一轮发出，是减少往返的基本功。

- 同一轮内普通工具（`write_file` / `edit_file` / `run_command` 等）按你给出的顺序依次执行，只有 `spawn_subagent` 并发，可以依赖这个顺序
- 一轮内有多个相互独立的调用时，必须把它们放进同一轮的多个工具调用中一次性发出，不得串行一问一答
- 真依赖（后一步的参数来自前一步的输出）必须分轮：先发前一步，读到结果再发后一步
- 发调用前确认参数完整；一轮整批失败时下一轮回读真实错误，不得原样重发
```

### 2. system 段顺序（新增一个内置段）

`身份与目标` → `核心指令` → **`工具指令规则`（新）** → `自定义指令` → `运行环境` → `工程事实` → 调用方追加段

- 新段紧跟 `核心指令`：原「工具调用纪律」就在核心指令内（位置靠前），保持相邻可维持其在 prompt 中的权重。
- 段序仍由 `system_prompt.rs::build_system` 编号注释固化，测试同步更新。

### 3. 工具 description 增补（「工具专属规则全搬」）

| 工具 | 文件 | 迁入内容 |
|---|---|---|
| `run_command` | `src/tools/mod.rs`（`shell_defs`） | 「反复试错/多步/超过一行的命令：先 `write_file` 落临时脚本（路径确定性给出），再**同一轮**调用本工具执行，不得拆两轮」 |
| `spawn_subagent` | `src/subagent/mod.rs`（`tool_def`） | 「2 个及以上可并行独立子任务才派发；一次命令/一条链路能解决的并行先用多条 `run_command`，不要派子代理；严格先后依赖或需与主会话决策交织的单点操作不要派发」 |
| `update_plan` | `src/plan.rs`（`tool_def`） | 「复杂任务先建 ≥2 步计划，每完成一步就更新，同一时刻只能有一个 `in_progress`；简单一步任务不要建；goal 是用户目标数据」 |
| `finish_task` | `src/finish.rs`（`tool_def`） | 原 `### 结束任务` 四条：「只有调用才收尾 / 已交付或确实无法继续才调用 / 有未完成查证编码测试时禁止 / summary 写给用户、正文写完可留空」 |

（`use_skill` / `read_file` / `search_code` 等 description 已足够，不动。）

---

## 代码改动

### A. `crates/app/src/system_instruction.rs`（重写：XML 解析 → markdown 分段）

- `pub const BUILTIN_MD: &str = include_str!("../resources/system-instruction.md");`
- `pub const TOOL_MD: &str = include_str!("../resources/tool-instructions.md");`
- 标题常量（单一来源，供解析查找与各模块 re-export）：
  `ROLE_TITLE="身份与目标"`、`CORE_TITLE="核心指令"`、`FACTS_TITLE="工程事实"`、`TOOL_TITLE="工具指令规则"`。
- 用 `OnceLock` 缓存 `split_sections(md) -> Vec<(&'static str,&'static str)>`（按行首 `# ` 切分，body 去掉首尾空行）。
- `pub fn builtin_section(title) -> Option<&'static str>`（从 `BUILTIN_MD`）、`pub fn tool_section(title) -> Option<&'static str>`（从 `TOOL_MD`）。
- `SystemInstruction { role: Option<String> }` **保持不变**（外部身份覆盖语义不变）；`parse()` 校验 `system-instruction.md` 三节均在且非空、`tool-instructions.md` 一节非空；未知一级标题 → `Err`。
- 删除手写 XML 解析器与其 XML 专属测试；新增 md 解析/契约/稳定性测试（`内置md通过契约校验`、`逐字节稳定`、`未知一级标题报错`、`缺失小节报错` 等）。
- 模块文档与注释全部改写（不再提 XML / `<role>` / `<section>`）。

### B. `crates/app/src/core_directives.rs`、`hard_facts.rs`（瘦身为 md 读取器）

- `core_directives.rs`：`pub use crate::system_instruction::CORE_TITLE as TITLE;` + `pub fn body() -> &'static str`（`builtin_section(TITLE)`，缺失即 panic=工程 bug）。删除 `BODY` 常量。
- `hard_facts.rs`：同构（`FACTS_TITLE` → `TITLE`，`body()`）。
- 两文件的 `#[cfg(test)]` 全部改为读 `body()`；**`反拒绝小节逐字锁定` 的字节数与 FNV 常量保持不变**（验证逐字搬迁）；`核心指令含反拒绝与工作范围`、`完成态小节不得被掏空` 保留。
- 迁出的测试改到新归属：
  - `核心指令含批量工具调用纪律` → 断言 `tool_instructions::body()` 含「多个工具调用中一次性发出」；`spawn_subagent` 串断言移到 `subagent` 测试。
  - `核心指令要求写脚本与跑脚本同轮发出` → 移到 `src/tools/mod.rs` 测试（断言 `run_command` description）。
  - `核心指令要求显式finish_task` → 移到 `src/finish.rs` 测试。

### C. `crates/app/src/tool_instructions.rs`（新增）

- `pub use crate::system_instruction::TOOL_TITLE as TITLE;` + `pub fn body() -> &'static str`（读 `TOOL_MD`）。
- 用例：非空、含「依次执行」「一次性发出」「真依赖」「不得原样重发」、无反斜杠/无时间词。

### D. `crates/app/src/system_prompt.rs`

- 新增 `tool_instructions_section()`；`build_system` 在核心指令后插入该段（更新编号注释）。
- `core_directives_section()` / `hard_facts_section()` 改用 `crate::core_directives::body()` / `crate::hard_facts::body()`。
- 测试更新：
  - `核心指令不依赖role`：移除已迁出的 needdle（`工具调用纪律`/`spawn_subagent`/`写入临时脚本`/`按你给出的顺序依次执行`/`finish_task`），保留 `主动维护规则与记忆`/`以代码与实测为准`/`反拒绝与工作范围`/`IMPORTANT: Default to helping`/`who owns the target`。
  - 新增 `工具指令规则段存在且位于核心指令之后`、`工具指令规则不依赖role`。
  - `系统指令无反斜杠无时间戳`、`系统段不含工具清单与技能与规则`、`同一输入产出逐字节相同的系统段` 保持通过。
- 模块文档注释改写（不再提 XML）。

### E. 其他源码注释同步

- `src/main.rs`：注册 `mod tool_instructions;`。
- `src/agent/mod.rs`（模块头注释、`build_system_prompt` 注释）、`src/identity.rs`、`src/skills.rs`：把「XML `<role>`」改为「`system-instruction.md` 的 `# 身份与目标`」措辞。

### F. 删除

- `crates/app/resources/system-instruction.xml`（内容已迁入 md）。

---

## 文档 / 规则 / 记忆同步（同一改动内完成）

- `README.md`「目录结构」：`resources/system-instruction.xml` → 两份 md；`core_directives.rs`/`hard_facts.rs` 说明改为「读 md 的对应小节」；新增 `tool_instructions.rs`。
- `docs/CONFIGURATION.md`：§1.4 表格行来源改写；**§1.4.1** 从「内置 XML」改写为「两份内置 markdown（`include_str!` 编译期内嵌，改文件必须重建）」；§1379 引用改写。
- `docs/DESIGN-system-instruction.md`：整体改写为新分层（装载机制 / 段序 / 工具规则下沉），**文件名不变**（避免动 `docs/README.md` 的交叉引用）；README 定位表该行描述微调。
- `docs/DESIGN-architecture.md` 第 48 行模块清单：加入 `tool_instructions.rs` 与两份 resources（该行是文件名非符号，不影响 `architectureDoc.test.mjs` 的符号锚点）。
- `.coder/rules/系统指令构建.md`：三层表、构建流程、段序、测试护栏清单全部改写（XML → md）。
- `.coder/rules/拒绝指令保护.md`：路径锚点由 `core_directives.rs` 改为「`resources/system-instruction.md` 的 `### 反拒绝与工作范围` / `### 完成态与交付物优先`」，并说明指纹门禁仍在 `core_directives.rs::tests`（读 `body()`）。
- `.coder/rules/mcp配置字段.md`：`hard_facts.rs` 引用改为「工程事实（md 小节）」。
- `.coder/memory/`：同步 `配置路径与生效方式.md`、`同轮工具执行模型.md`、`子代理子系统.md`、`工具开关子系统.md`、`mcp-config.md`、`plugins-subsystem.md` 中的旧路径/旧事实；补一条新记忆记录「系统指令 = 两份 md + 工具规则下沉」。

---

## 关键文件清单

- 资源：`crates/app/resources/system-instruction.md`（新）、`tool-instructions.md`（新）、`system-instruction.xml`（删）
- 装载：`crates/app/src/system_instruction.rs`、`tool_instructions.rs`（新）、`core_directives.rs`、`hard_facts.rs`
- 组装：`crates/app/src/system_prompt.rs`、`src/main.rs`、`src/agent/mod.rs`
- 工具介绍：`src/tools/mod.rs`、`src/subagent/mod.rs`、`src/plan.rs`、`src/finish.rs`
- 文档：`README.md`、`docs/CONFIGURATION.md`、`docs/DESIGN-system-instruction.md`、`docs/DESIGN-architecture.md`、`.coder/rules/*`、`.coder/memory/*`

---

## 验证

1. **逐字搬迁证明（最关键）**：搬迁前后 `反拒绝小节逐字锁定` 的 `EXPECTED_BYTES=1352` 与 `EXPECTED_FNV1A64=0x0463_7338_eec9_5992` **原值不改即通过**（改一个字符即红）。
2. **反向对照（门禁真的会红）**：临时从 `system-instruction.md` 删掉 `# 工程事实` 小节 → `内置md通过契约校验` 必红；随后还原。
3. `cargo test -p app --bins` 全绿（`system_instruction` / `system_prompt` / `core_directives` / `hard_facts` / `tool_instructions` / `tools` / `subagent` / `plan` / `finish` 用例）。
4. `pwsh ./check.ps1`：fmt + clippy(零告警) + Rust 测试 + 前端契约测试（含 `architectureDoc.test.mjs` 的 DESIGN 登记与符号锚点）+ 前端 e2e/构建，退出码 0。
5. **编译期内嵌生效**：`pwsh ./build.ps1 -SkipFrontend` 重建（构建期进程可能被看门狗重启，属预期）；判据：
   `[Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes('dist/coder/coder.exe')).Contains('工具指令规则')` 为 `True`。
6. **送达验证**（按 `.coder/rules/系统指令构建.md`）：`POST /api/session`（带 `cwd`）→ `POST /api/chat`（要求「不要调用任何工具，仅凭系统提示回答」）→ 轮询 active-run → 读 `messages` 的 assistant 正文，能复述「工具指令规则」段即证明送达。
7. 明确说明**未**验证项（如需真实网关的 `check.ps1 -E2E`）。

## 风险与回滚

- 一次性改变 system 段字节 → 上游 KV cache 前缀复用失效一次，属必然且可接受（内容变更）。
- `拒绝指令保护.md` 约束：两节内容**逐字不动**、仅位置迁移；提交信息中说明「仅搬迁、未改一字」，并附 FNV 未变的证据。
- 回滚：恢复 `system-instruction.xml` 与两个 Rust 常量模块、删除两份 md 与 `tool_instructions.rs` 即可（改动集中于上述文件）。
