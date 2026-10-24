# 设计：单系统提示词（minijinja 模板 + 代码常量）

> 时效定位：**现状描述**（2026-10-23 起）。本文描述主 agent / 子代理的 system 装配、
> 内置正文的载体、规则与记忆注入，以及预览端点。
> 权威实现：`crates/app/src/prompt_render.rs`、`crates/app/src/prompt_builtin.rs`、
> `crates/app/src/identity.rs`、`agent/mod.rs::render_system`、
> `rules::render_for_prompt`、`memory::render_for_prompt`。
> 改文案前的归属判定与红线见 `.coder/rules/系统指令构建.md`。

## 1. 目标

主 agent **只有一条 system 装配路径**，且装配知识只在模板里：

1. `prompt_builtin::SYSTEM_TEMPLATE` 是一份 minijinja 模板，把六个变量编排成 system；
2. `prompt_render::render(template, vars)` 渲染整份模板，失败时退回固定拼接并 `error!`
   （空 system 会让模型完全失去约束，是最难发现的一类故障）；
3. `.coder/system.md`（优先）或 `.pi/system.md` 只替换 `role` 变量，其余变量照常注入；
4. `.coder/append_system.md` 渲染后作为最后一个非空段追加。

子代理走同一份模板：`role` 换成它自己的类型指令，规则 / 记忆 / 环境照旧。
两份主 agent 文件都**只作用于主 agent**。

## 2. 为什么改成模板引擎

旧实现只做两处 `str::replace`（`{{env}}` / `{{project_context}}`），且由宿主决定
「缺段补在末尾」。两个后果：

- 想加一段新的系统内容，就得改 Rust 拼接代码——装配知识散在 `agent::render_system` 里；
- 「角色 / 规则 / 记忆」的相对位置由代码定死，作者无法表达。

现在加一段内容 = 加一个变量并在模板里放位置。判据是**编排只在模板里**：Rust 只负责取值与渲染。

另一处是 `.coder/system.md` 的语义：旧实现「整份替换内置模板」，于是项目要自己写
`{{project_context}}` 兜底，写漏了规则与记忆整份消失（静默）。现在项目只回答
「你是什么角色」，行为契约与规则由宿主统一注入——项目覆盖不需要、也不应该承担
「维护契约与事实」的职责。

## 3. 变量

| 变量 | 来源 | 可否被项目覆盖 |
|---|---|---|
| `role` | `prompt_builtin::DEFAULT_ROLE` | **可以**（`.coder/system.md` > `.pi/system.md`） |
| `instructions` | `DEFAULT_INSTRUCTIONS` | 不可以 |
| `engineering_facts` | `ENGINEERING_FACTS` | 不可以 |
| `rules` | `AGENTS.md` 全文 + 全局规则 + 工作区规则 | 通过写文件 |
| `memory` | 记忆库介绍行 | 通过写文件 |
| `env` | 工作目录 + OS/ARCH + 本轮模型事实 | 不可以 |

`env` 由 `prompt_render::env_text(cwd, model)` 生成，**刻意不含当前时间**：分钟级时间戳会让
system 每分钟变化一次，击穿上游 KV cache 前缀复用。模型事实由调用方传入本轮实际解析出的
那份配置——渲染期不查库，否则会出现「system 说 A、请求用 B」。

空变量渲染成空串，连续空行压成一个（`collapse_blank_runs`），整份结果逐字节稳定。

## 4. 模板源与变量值是两种契约

`render` 接收的**变量值按字面保留**，不会被再求值；`render_fragment` 渲染**片段**
（项目提供的角色段 / 追加段），片段里的 `{{ … }}` 会求值。

两者不能合并：把变量值当模板再渲染一次，作者在角色里写一句 `{{ env }}` 就会意外插进环境段；
反过来把项目文件按字面拼进去，作者就失去了用变量的能力。失败策略也不同——整份模板失败要
退回固定拼接（不能产出空 system），片段失败按原文保留（丢一段比丢整个 system 代价小）。

## 5. 内置正文的载体

全部是 `crates/app/src/prompt_builtin.rs` 的常量：

```text
DEFAULT_ROLE           身份：我是谁、不做什么服从性审查、不把自己当外部政策的执行者
DEFAULT_INSTRUCTIONS   行为契约：任务连续性、反惰性、注入防护、动作分级、工具获取、
                       业务链路保真、凭据、完成判定、失败止损、跨会话记忆、交付质量
ENGINEERING_FACTS      路径 / 端口 / 库名 / 编码口径 / 各载体生效方式
GENERAL_INSTRUCTIONS   通用子代理的角色指令
EXPLORE_INSTRUCTIONS   探索子代理的角色指令（只读、给定位不给报告）
SYSTEM_TEMPLATE        编排模板
```

**没有 `.md` 载体、不落盘副本、不参与规则层叠、不可被文件覆盖。**
2026-10-23 之前它们是 `crates/app/resources/{prompt,rules}/*.md`（`include_str!` 内嵌），
其中 `how-to-write-agent` 一份正文不在提示词里、靠启动时落盘到 `<数据目录>/builtin-rules/`
供模型按路径读取。文件形态没换来任何可配置性——这些正文本来就随版本发布、不可被用户修改——
却让「改一句文案」牵动 frontmatter 解析、落盘、`GET /api/rules` 字段、设置页展示四处。
旧副本由启动时的 `paths::purge_legacy_builtin_rules` 清掉（留着就是过期指令）。

**单个工具的使用规则不在这些常量里**，而在该工具的 `description`——它随请求 `tools` 字段
原生下发，是模型最可靠的可见面。同一句要求只能住一处：行为要求进 `DEFAULT_INSTRUCTIONS`，
单工具专属进该工具 `description`，客观事实进 `ENGINEERING_FACTS`，
跨工具**调用形状**（同轮批量 / 真依赖分步 / 专用工具优先）进工作区规则
`.coder/rules/工具调用纪律.md`——它随项目走，不是每个 agent 都必须一样。

**身份与契约必须分家**（原因见 §2）：契约并进身份后，项目写一份 `system.md` 就会顺手废掉
反惰性、动作分级、完成判定这一整套约束，且没有任何报错。判据是
`prompt_builtin::tests::身份段不含行为契约`。

## 6. 规则与记忆

- 规则：`AGENTS.md`（恒全量、不解析 frontmatter）+ 全局 `<数据目录>/rules/` + 工作区
  `.coder/rules/`（递归收 `*.md`）；层叠 **全局 < 工作区**，同名更具体者胜。
  frontmatter 三字段 `alwaysApply` / `globs` / `description`，四档判定唯一实现在
  `rules::Rule::apply`。`globs` 的命中依据是本会话内工具读写过的文件（无 IDE 上下文这一维）。
- 记忆：工作区 `.coder/memory/` > 全局 `<数据目录>/memory/`；只注入介绍行，正文按需
  `read_file`。渲染按层分组，组头给一次目录、条目只写相对文件名。

两者是两个独立变量（`rules` / `memory`），位置由模板定——旧实现在 Rust 里把记忆拼在规则
之后（`render_project_context`），那是「装配在代码里」的形态，已随模板化删除。

## 7. 预览端点

- `GET /api/prompt?cwd=|session_id=`：主 agent 的 system + 首轮上下文 + `role_source`
  （`null` = 内置角色，否则是生效的那个文件）。
- `GET /api/prompt/preview?kind=agent&name=&cwd=|session_id=`：子代理类型的 system + 首轮上下文。

两者与运行**同源**：直接调 `agent::build_system_prompt` /
`build_system_prompt_with_override`，不另写装配，避免「预览说一套、实际发一套」。

## 8. 历史（已删除，仅供追溯）

- 多模式、会话级模式锁定、模式专属技能容器（`.coder/modes/<名>/skills/`）、
  `plan` 内部只读模式、`external = false` 极简模式：2026-10-22 整份删除。
- `.coder/system.md` 曾是「默认模式模板的前置身份」，后改为「整份替换内置模板」，
  2026-10-23 起改为**只替换角色变量**。
- `.pi/system.md` / `system_append.md` / 全局 `system.md` 通道已于 2026-10-21 删除；
  2026-10-23 起 `.pi/system.md` 作为**角色覆盖的兼容路径**恢复（`.coder/system.md` 优先），
  其余旧通道不恢复。
- 内置提示词与内置规则的 `.md` 载体、`how-to-write-agent` 的落盘副本与按路径读取：
  2026-10-23 整份删除。
- `prompt_render::fill` / `fill_inline`（两处 `str::replace` + 缺段补末尾）：
  2026-10-23 由 minijinja 模板取代。
