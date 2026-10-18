# 设计：系统提示词（模式即 system 全文 + 规则系统）

> 时效定位：本文说明**分层与载体为何这样定**。完整模型、规则 frontmatter、硬红线与
> 「验证送达」的方法，权威在 `.coder/rules/系统指令构建.md`；正文本身在各模板文件里
> （`crates/app/resources/prompt/**`、`crates/app/resources/rules/**`）。
> 两边不一致时以代码与该规则为准。

## 目标

模型的 **system 消息就是「该模式的完整提示词」**，宿主不做分节拼接。
每个模式 = 一个独立智能体：切模式即换 system，抓包能直接看出差异。设置页的指令框只写
提示词的**第一部分**（**角色声明 + 模式专属规则**）；共享的事实与纪律由**内置规则**承载
（不往每个模式里复制），环境与项目上下文由宿主接在正文之后（见下「渲染」）。

## 载体：模板文件（编译期内嵌）

- 模式：`crates/app/resources/prompt/mode/{default,minimal,plan}.md`
  （`modes::builtin` 里用 `include_str!` 取为 `Mode::prompt`）。
- 子代理类型：`crates/app/resources/prompt/agent/{general,explore}.md`
  （`agents.rs` 的 `GENERAL_INSTRUCTIONS` / `EXPLORE_INSTRUCTIONS`）。
- 内置规则：`crates/app/resources/rules/*.md`（`rules::builtin`；与工作区规则同一套 frontmatter，
  缺省 `index` 只注入介绍行，正文由 `rules::materialize_builtin_rules` 启动时落盘到
  `<数据目录>/builtin-rules/` 供按需读取）。
- 全局规则：`<数据目录>/rules/*`（`paths::rules_dir`）——「这台机器上所有工作区共用」的规则；
  同名时被工作区那份覆盖（层叠：内置 < 全局 < 工作区）。
- 记忆库：三层的 `*.md` / `*.txt`（模式容器 > 工作区 > 全局，`crate::memory`）——**只注入介绍行**，
  正文一律按需 `read_file`。
- 自定义：`<工作区>/.coder/modes/<名>/mode.md` 正文、`.coder/agents/<名>.md` 正文。

历史沿革：最早是 XML + 两个 Rust 常量模块 → 2026-10-07 改为 `resources/*.md` + `include_str!`
→ 2026-10-08 改回**代码常量**（避开「改了 md 忘了重建」与多一个解析器）→ 2026-10-11 因
「每个模式 = 独立智能体」的需求**再次改为模板文件**，但这次**没有解析器**：见下。

## 渲染：替换两处占位符，没写的那段补在正文之后

`prompt_render::fill(template, env, project_context)`：

- `{{env}}`：工作目录 + OS/ARCH + **模型自述事实**（配置名 / 上游模型 ID / 能否读图，
  由调用方传入该 run 解析出的那份配置；反斜杠归一、无时间词）。
- `{{project_context}}`：`rules::render_project_context` = `rules::render_for_prompt`（AGENTS.md 全文
  + 内置规则（`full` 正文与 `index` 介绍行）+ 全局规则 + 工作区规则（介绍行 + `full` 正文））
  **再追加记忆库介绍行**（`memory::render_for_prompt`）。
- 模板**没写**某个占位符时，宿主把该段接在正文之后（结尾）：自定义模式
  只写角色定义即可，写了占位符则按作者指定的位置出现、不会补第二次；空白模板 = 不产生 system。
  **指令就是纯文本**：历史上有过 `<instructions>` 包裹层，2026-10-18 整份移除（它只是文字、
  不承载语义，却会漏进模式编辑框与内置模板）。

**无解析器、无 include 引擎、无分节拼接**——上次「代码常量」方案删掉解析器的理由仍然成立
（常量名即节名、引用不存在的节编译不过；改文案无需两步），本方案以「宿主只替换占位符 + 补齐
缺失段」继承同一纪律。

## 首轮上下文（`ContextBuilder`）

`system_prompt.rs` 只保留**首轮 user 消息**的组装（`ContextBuilder`）：可用技能清单
（`with_skills`）、可按需加载的 MCP 服务器清单（`with_mcp_servers`，`lazy` 语义的入口，
每条带配置里的 `whenUse` 适用场景提示，见 `docs/CONFIGURATION.md` §7.1）与工作区目录不存在提示。
曾经的「子代理协作 / MCP 连接状态 /
工具插件 / 工作区记忆」四段**已整份移除**（记忆索引采集随之下线）。工作区根目录清单仍以一次
`list_dir` 工具调用 + 结果注入（`inject_workspace_files`）。

**段注入与工具下发同判据**（`agent::build_initial_context`）：技能段与 MCP 段的文字都在命令
模型调用某个工具（`use_skill` / `mcp_reconnect`），因此注入前必须过与下发侧/执行侧同一个
`tools::Pipeline::check`——两道轴是运行模式（roster / 只读 / external）与子代理类型的 `tools`
白名单（主任务为 `None`）。门不过就整段省略：极简模式 roster 不含 `use_skill` 且
`external=false`（两段皆无）、只读模式拿不到 `mcp_reconnect`、收窄白名单的子代理（内置
`explore`）两段皆无。否则就是「提示词叫他调、下发的 tools 里没有」。

## 子代理：类型指令即 system

`subagent::SubagentRunner` 增加第 6 参 `system_override`：`run_single` 取该类型的
`instructions`（`agents::find` 回落内置 general）传入，经
`agent::build_system_prompt_with_override` 渲染为子代理的 system 全文。
`agent_instruction_prefix`（把类型指令拼进任务正文）**已删除**；任务正文是裸任务。

## 规则系统

规则（内置 / 全局 / 工作区三类）支持可选 frontmatter：`name` / `description` / `inject`。
**缺省 `inject: index`**——只注入一行介绍，模型按需 `read_file`；写 `inject: full` 才注入正文
（与技能的「清单 + 按需加载」同思想）。AGENTS.md 恒全量、不解析 frontmatter。
内置规则的 `index` 正文落盘在 `<数据目录>/builtin-rules/`（启动时幂等覆盖写，不承接用户修改）。
**层叠：内置 < 全局 < 工作区，同名时更具体的一层胜出**（收集期替换、渲染期丢内置那条）。
`GET /api/rules` 返回每条的 `description` / `inject` / `layer`，并单列 `builtin` 内置规则（含落盘 `path`）。

记忆库与规则同住 `{{project_context}}`，但只贡献**介绍行**（层 + 名称 + 描述 + 路径）：
三层位于模式容器 / 工作区 / 全局，正文一律按需 `read_file`。口径与上限见
[`CONFIGURATION.md`](./CONFIGURATION.md) §5.6 与 `.coder/rules/规则与记忆时效性.md`。

## 预览端点

`GET /api/prompt/preview?kind=mode|agent&name=&cwd=|session_id=`：返回该模式 / 类型最终下发的
system 全文与首轮上下文。它与运行**同源**——直接调 `agent::build_system_prompt` /
`build_system_prompt_with_override`，不另写装配（对齐 `tool_preview` 的「装配单点」纪律）。

## 验证

- `prompt_render.rs`：占位符替换 / 缺占位符时补在正文之后（写了则不重复补）/ 空白模板不产生 system /
  内置模板与规则无红线（无反斜杠、无时间词）/ 内置模式提示词含两个占位符。
- `rules/tests.rs`：frontmatter（description / inject / 缺省 index / 首行回退）/ `render_for_prompt`
  含 AGENTS + 内置 + 工作区 / 全局层参与注入且被工作区同名覆盖 / 自定义同名覆盖内置。
- `memory/tests.rs`：三层优先级与同名去重 / 模式层落点由定义文件推出 / 只收顶层 md 与 txt /
  GBK 不乱码 / 条数上限 / 介绍行渲染（正文不在场）。
- `system_prompt.rs`：`ContextBuilder` 的技能与预算行为。
- `agent/tests.rs`：模式提示词进 system、四段已移除、占位符已替换、项目规则进 system、
  收窄形态（子代理类型白名单 / 极简模式）的首轮上下文不指引缺失工具（技能段与 MCP 段门控）。
- `subagent/tests.rs`：类型指令作为 `system_override` 注入、任务正文是裸任务。
- `frontend/src/instructionDedup.test.mjs`：跨载体去重（内置提示词组内有意不比较）。
