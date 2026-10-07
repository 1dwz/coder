# 设计：内置系统指令（resources/*.md）

> 时效定位：本文只解释**分层与段序为何这样定**，以及预算为何取 0。
> 完整段序、新增/修改指令的步骤、测试护栏清单与「验证送达」的方法，权威在
> `.coder/rules/系统指令构建.md`；正文本身在两份内置 markdown
> （`resources/system-instruction.md` / `tool-instructions.md`）。两边不一致时以代码与该规则为准
> （本文不重复其内容，只引用）。

## 目标

系统提示词固定部分保持三分层：内置 markdown 的 `# 身份与目标` 承载身份/人格/方法论
（**可被外部文件整段替换**），行为指令在 `# 核心指令`、客观事实在 `# 工程事实`
（两者**不可被替换**），跨工具通用纪律在另一份 markdown 的 `# 工具指令规则`；
动态信息由运行时按工作区组装。

工具**专属**规则不写进指令文件，而是**下沉到各工具的 `description`**——它们随请求的 `tools`
字段原生下发，只在模型真正看到该工具时出现，避免 system 文字里堆砌用不上的纪律。

## 固定提示词

文件：`crates/app/resources/system-instruction.md`（身份 / 核心指令 / 工程事实）与
`crates/app/resources/tool-instructions.md`（工具指令规则）。

- 用行首 `# `（一级标题）分节；正文为两标题之间的文本（去首尾空白）。
- `system-instruction.md` 必须含 `# 身份与目标` / `# 核心指令` / `# 工程事实` 三节且均非空；
  `tool-instructions.md` 只含 `# 工具指令规则` 一节。未知一级标题、重复标题、空节 → 解析 `Err`。
- 身份段承载身份、人格、工作风格与方法论；无长度上限，**不做内容校验**（仅要求非空）。
- **行为指令不得写进身份段**：它可被 `.coder/system.md`（或 `.pi/system.md`）整段替换，写进去等于「一次替换即永久丢失」。
  必须无条件生效的内容放 `# 核心指令` / `# 工程事实` / `# 工具指令规则`。
- **改文案必须重新构建**：两份 md 经 `include_str!` 编译期内嵌，改文件本身不生效。
- 硬红线（有测试断言）：正文不得出现反斜杠 `\` 与时间词。
- 分节正文内不得出现行首 `# `（`### ` 子标题不受影响），否则会被当作未知一级标题拒绝。
- `.coder/system.md`（优先）、`.pi/system.md`（pi 兼容兜底）或全局 `system.md` 仍可替换身份段。
- `.coder/system_append.md`（优先）、`.pi/system_append.md`（pi 兼容兜底）或全局追加文件仍作为「## 自定义指令」段紧跟身份段注入。

## SystemPromptBuilder

`system_prompt.rs::build_system` 按固定顺序放入 system：

1. `## 身份与目标`（外部身份覆盖 > 内置 md 的身份段默认）
2. `## 核心指令`（读 `system-instruction.md` 的 `# 核心指令`）
3. `## 工具指令规则`（读 `tool-instructions.md` 的 `# 工具指令规则`）
4. `## 自定义指令`（可选，`.coder/system_append.md` / `.pi/system_append.md`）
5. `## 运行环境`（cwd / OS）
6. `## 工程事实`（读 `system-instruction.md` 的 `# 工程事实`）
7. 显式调用方追加的 system 段（`with_section`）

顺序由编号注释与测试双重固化（`核心指令段位置` 断言 身份<核心<工具规则<运行环境；
`工程事实段位于运行环境之后`），调整即破坏 KV cache 前缀复用。
`with_identity` / `with_instruction` / `SystemInstruction` 保留为兼容接口。

## 工具专属规则下沉

以下纪律写在各工具 `ToolDef.description`（不在指令文件里）：

- `update_plan`：复杂任务先建 ≥2 步计划、每完成一步就更新、同一时刻只能一个 `in_progress`。
- `finish_task`：只有调用才收尾、已交付或确实无法继续才调用、有未完成工作时禁止调用。
- `spawn_subagent`：2 个及以上可并行的独立子任务才派发；一次命令能解决的并行用多条 `run_command`。
- `run_command`：反复试错/多步/超过一行的命令，先 `write_file` 落临时脚本再**同轮**执行。

## 动态上下文

首轮 user context 继续保留并由 `agent/mod.rs::build_system_prompt` 组装，**按登记顺序**包括：

- 可用 skills
- 子代理协作（仅在 `spawn_subagent` 真的会下发时注入）+ 可用子代理类型清单
- 项目规则（`AGENTS.md` + `.coder/rules/`）
- 工作区记忆索引（只列文件名 + 修改时间，**不注入正文**）
- 工作区根目录一层清单
- MCP 连接状态（**仅在有未连接 server 时**）
- 插件指令片段
- 运行模式（**仅只读时**）、工作区目录不存在提示（**仅目录确实不在时**）、
  项目工具白名单（**仅有裁剪时**）

MCP、memory、plugin 功能和工具 schema 不删除。工具及其专属规则仍通过请求的 `tools` 字段传递，
不重复写入 system。

完整段序、各段优先级与新增指令的流程见 `.coder/rules/系统指令构建.md`（权威）；本节只保留
「为什么分三层」的设计意图。

## 上下文预算

`CONTEXT_BUDGET_CHARS` 设为 `0`，表示**默认不限制**动态 context 的字符总量；`build_context`
按登记顺序保留所有非空段。

必须区分两件事：常量取 0 只意味着「当前不触发裁剪」，**丢弃机制本身仍然存在**——
`Priority`（High / Normal / Low）与「超预算时按优先级整段丢弃、并在末尾追加『N 个较小的段
已被省略』提示」都是现役代码（`system_prompt.rs::build_context`），常量改成正值即生效，
并有同文件的用例覆盖该行为。因此不得把它叙述成「已不再按 Low/Normal/High 丢弃」——
那是把「当前取值」当成了「能力已删除」。

会话整体 context window 的压缩、摘要和硬裁剪仍由 `context/mod.rs` / `agent/mod.rs` 负责，它们不是首轮动态 prompt 的 section budget。

## 外部文件优先级

项目级先于全局，且项目级本身分两档（coder 原生优先，pi 兼容兜底）：

- 身份：`.coder/system.md` → `.pi/system.md` → 全局 `system.md`
- 追加段：`.coder/system_append.md` → `.pi/system_append.md` → 全局 `system_append.md`

项目规则、skills、agents、memory、MCP 和 plugin 的原有收集与工具链保持不变。

## 验证

保留 md 分段器的结构测试，更新 system prompt 测试以验证：

- 身份段和运行环境仍存在；核心指令 / 工具指令规则 / 工程事实三段均送达；
- 外部身份覆盖和追加位置不变；
- 动态 context 默认不裁剪（预算取 0；预算为正时按优先级整段丢弃的行为仍有用例）；
- skills、rules、memory、MCP、plugin、agents 链路仍可使用。
