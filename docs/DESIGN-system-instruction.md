# 设计：内置系统指令（四节代码常量）

> 时效定位：本文只解释**分层与段序为何这样定**，以及预算为何取 0。
> 完整段序、新增/修改指令的步骤、测试护栏清单与「验证送达」的方法，权威在
> `.coder/rules/系统指令构建.md`；正文本身在 `crates/app/src/system_instruction.rs`
> 的四个常量（`ROLE` / `CORE` / `TOOL_RULES` / `FACTS`）。两边不一致时以代码与该规则为准
> （本文不重复其内容，只引用）。

## 目标

系统提示词固定部分保持三层：`ROLE` 承载身份/人格/方法论（**可被外部文件整段替换**），
行为指令在 `CORE`、客观事实在 `FACTS`（两者**不可被替换**），跨工具通用纪律在 `TOOL_RULES`；
动态信息由运行时按工作区组装。

工具**专属**规则不写进这些常量，而是**下沉到各工具的 `description`**——它们随请求的 `tools`
字段原生下发，只在模型真正看到该工具时出现，避免 system 文字里堆砌用不上的纪律。

## 载体：代码常量（不是随附 markdown）

正文是 `system_instruction.rs` 的 `pub const`。历史沿革与理由：

- 最早是 XML + 两个 Rust 常量模块；
- 2026-10-07 改为 `resources/system-instruction.md` + `tool-instructions.md`，经 `include_str!` 内嵌
  （两个文件均**已删除**，现无同名文件）；
- 2026-10-08 **改回代码常量**并删除 `crates/app/resources/` 目录。

改回的理由（那次 md 设计的实际代价）：

- **两步操作容易漏**：改 md 不重建就静默不生效，而「md 是纯文本，不用构建吧」是很自然的误判；
- **多一个解析器**：为从 md 里取节而写了手写分段器与一套契约校验（未知标题 / 重复标题 / 空节），
  而这些错误在代码常量下**根本不可能发生**（常量名即节名，引用不存在的节编译不过）；
- **「哪边是权威」的歧义**：md 与读取器注释两处都描述结构时，读的人得先判断谁说了算。

现在：单一来源、无解析、无契约校验代码；硬红线（无反斜杠、无时间词、身份段不含行为要求）
仍由测试守。

- 四节均非空、标题互不重复：`system_instruction.rs::tests::四节均可取到且非空` / `节标题互不重复`。
- 硬红线：`正文无反斜杠` / `正文无时间戳` / `身份段不含行为要求` / `工具规则不含专属小节`。
- `CORE` 各小节另由 `core_directives.rs` 的「不得被掏空」用例逐条钉住（工程质量与边界 / 改动范围 /
  完成态与交付物优先）。
- `.coder/system.md`（优先）、`.pi/system.md`（pi 兼容兜底）或全局 `system.md` 仍可替换身份段。
- `.coder/system_append.md`（优先）、`.pi/system_append.md`（pi 兼容兜底）或全局追加文件仍作为
  「## 自定义指令」段紧跟身份段注入。

## SystemPromptBuilder

`system_prompt.rs::build_system` 按固定顺序放入 system：

1. `## 身份与目标`（外部身份覆盖 > `system_instruction::ROLE`）
2. `## 核心指令`（`CORE`）
3. `## 工具指令规则`（`TOOL_RULES`）
4. `## 自定义指令`（可选，`.coder/system_append.md` / `.pi/system_append.md`）
5. `## 运行环境`（cwd / OS）
6. `## 工程事实`（`FACTS`）
7. 显式调用方追加的 system 段（`with_section`）

顺序由编号注释与测试双重固化（`核心指令段位置` 断言 身份<核心<工具规则<运行环境；
`工程事实段位于运行环境之后`），调整即破坏 KV cache 前缀复用。

`with_identity` 保留（外部身份入口）。`with_instruction` / `SystemInstruction` **已删除**：
它们是为「从文件加载的默认身份」准备的注入点，身份改为代码常量后没有消费者，
留着只会让人以为还有一个外部指令入口。

## 工具专属规则下沉

以下纪律写在各工具 `ToolDef.description`（不在四节常量里）：

- `update_plan`：复杂任务先建 ≥2 步计划、每完成一步就更新、同一时刻只能一个 `in_progress`。
- `finish_task`：只有调用才收尾、已交付或确实无法继续才调用、有未完成工作时禁止调用。
- `spawn_subagent`：2 个及以上可并行的独立子任务才派发；一次命令能解决的并行用多条 `run_command`。
  **完整的派发判据、参数形态与汇总纪律都在此 description**——子代理协作段不复述（只讲「为什么要派、
  汇总时守什么」）。子代理协作段与 `spawn_subagent` 由**同一判据**决定是否下发与注入
  （`agent/mod.rs::subagents_dispatchable`），所以段内可以直接引用该工具说明。
- `run_command`：反复试错/多步/超过一行的命令，先 `write_file` 落临时脚本再**同轮**执行。

## 内置子代理（两类）

子代理的**专属指令**也是代码常量，在 `crates/app/src/agents.rs`：

| 类型 | 只读 | 职责 | 与其它类型的区分点 |
| --- | --- | --- | --- |
| `general` | 否 | 通用执行者，能读写文件与执行命令 | **唯一能动手改东西**的类型 |
| `explore` | 是 | 广度优先定位「东西在哪」 | 要答案（路径:行号），不要分析报告 |

- 两个类型**各有专属指令且互不重复**（`agents.rs::tests::内置两类各有专属指令且互不重复`）：
  两段指令逐字相同意味着「两个类型其实是一个」，而清单里却让模型以为自己有得选。
- `explore` 的 `tools` 只含 `read_file` / `list_dir` / `search_code`
  （`只读类型的工具建议不含写与执行类`）。**它是真门禁**：宿主按它裁剪下发集合，
  执行期由同一个 `Pipeline::check` 再拒一次（与运行模式那条轴求交）。
- `render_catalog` 开头给**选型指引**（「要改文件 → general / 只要知道在哪 → explore」）：
  只列名字与描述时，模型倾向于全选 `general`（它看起来最通用），于是把「查个符号在哪」
  也派成一次完整执行——多花时间还更容易改出意外。

## 动态上下文

首轮 user context 继续保留并由 `agent/mod.rs::build_system_prompt` 组装，**按登记顺序**包括：

- 可用 skills
- 子代理协作（仅在 `spawn_subagent` 真的会下发时注入）+ 两类内置与自定义类型清单
- 项目规则（`AGENTS.md` + `.coder/rules/`）
- 工作区记忆索引（只列文件名 + 修改时间，**不注入正文**）
- MCP 连接状态（**仅在有未连接 server 时**）
- 插件指令片段
- 运行模式（**仅非默认时**）、工作区目录不存在提示（**仅目录确实不在时**）

工作区根目录一层清单**不在上面这些文字段里**：它注入为一次 `list_dir` 的**工具调用 + 结果**
（`agent/mod.rs::inject_workspace_files`，落库 `assistant`（带 `tool_calls`、`kind='workspace_files'`）
+ `tool`（清单正文）两行，只在会话首轮注入一次）。这样模型看到的与它亲自调 `list_dir` 得到的结果
逐字同形，而不是一段需要另作理解的散文。判据与上下文段同源（查 `kind` 结构化标记，不做正文嗅探）。

模式 `external = false`（极简）时，**前四类外部来源的段一律不注入**（技能 / 子代理协作 /
MCP 状态 / 插件指令），与「外部工具不下发」同一判据。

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

项目规则、技能、子代理、记忆、MCP 和插件的收集与工具链保持不变。

## 验证

- `system_instruction.rs` / `core_directives.rs` / `tool_instructions.rs` / `hard_facts.rs` 的
  结构测试：四节非空、标题不重复、无红字、身份段不含行为要求。
- `system_prompt.rs`：身份段与运行环境仍在；三节（核心/工具规则/工程事实）均送达且不依赖身份段；
  外部身份覆盖与追加位置不变；system 段不含工具清单与技能清单；逐字节稳定。
- `agents.rs`：四类内置存在、各有专属指令且互不重复、只读类型不含写类工具、清单有选型指引。
- 动态 context 默认不裁剪（预算取 0；预算为正时按优先级整段丢弃的行为仍有用例）；
  skills、rules、memory、MCP、plugin、agents 链路仍可使用。
