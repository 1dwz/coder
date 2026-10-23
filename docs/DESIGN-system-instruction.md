# 设计：单系统提示词（`.coder/system.md` + `.coder/append_system.md`）

> 时效定位：**现状描述**（2026-10-22 起）。模式系统已整份删除；本文只描述主 agent 的
> system 装配、子代理的类型指令、规则与记忆注入，以及预览端点。
> 权威实现：`crates/app/src/identity.rs`、`agent/mod.rs::build_system_prompt`、
> `prompt_render.rs`；判据与红线见 `.coder/rules/系统指令构建.md`。

## 1. 目标

主 agent **只有一条 system 装配路径**，不再有「模式」这一维：

1. `.coder/system.md` 存在且非空 → **整份替换**内置模板
   `crates/app/resources/prompt/system.md`；
2. 不存在 / 空白 / 读失败 → 用内置模板；
3. 模板经 `prompt_render::fill` 替换 `{{env}}` / `{{project_context}}`，
   作者没写的那两段由宿主补在正文之后；
4. `.coder/append_system.md` 存在且非空 → 经 `prompt_render::fill_inline` 只做占位符替换，
   然后作为**最后一个非空段**追加。

两份文件都**只作用于主 agent**。子代理的 system 是它自己的类型指令
（`resources/prompt/agent/*.md` 或 `.coder/agents/<名>.md`），不读这两份项目文件。

## 2. 载体

```text
<cwd>/.coder/system.md          # 主 agent system（整份替换；可选）
<cwd>/.coder/append_system.md   # 主 agent 追加段（末尾；可选）
crates/app/resources/prompt/system.md        # 内置默认 system（include_str!）
crates/app/resources/prompt/agent/{general,explore}.md  # 内置子代理类型
.coder/agents/<名>.md           # 自定义子代理类型（正文 = 该类型 system）
AGENTS.md / .coder/rules/ / .coder/memory/   # 经 {{project_context}} 注入
```

只认上述两个项目级文件名。`.pi/system.md`、`.coder/system_append.md`、数据目录下的
`system.md` / `system_append.md` **一律不读**——少一个候选就少一条「哪份在生效」的分叉。

## 3. 渲染

`prompt_render::fill(template, env, project_context)`：

- `{{env}}`：工作目录 + OS/ARCH + 本轮模型事实（配置名 / 上游 ID / 是否支持图片）。
- `{{project_context}}`：AGENTS.md 全文 + 内置规则 + 全局规则 + 工作区规则 + 记忆索引。
- 模板没写某个占位符时，宿主把该段接在正文之后；写了就按作者位置出现、不重复补。
- 空白模板 = 不产生 system（内置模板非空，因此正常路径不会为空）。

`prompt_render::fill_inline` 只替换、不补缺失段——专供 `append_system.md`，避免它被
补上环境/项目上下文后反而挤到中间。

## 4. 子代理

子代理类型指令 = 子代理 system 全文：`build_system_prompt_with_override` 接收类型
`instructions`，经 `render_system` 替换占位符并补缺失段；**不读** `.coder/system.md` /
`.coder/append_system.md`。任务正文是裸任务，不前置拼类型指令。

## 5. 规则与记忆

- 规则：内置（`resources/rules/*.md`，Cursor 三字段 `alwaysApply` / `globs` / `description`）+ 全局
  `<数据目录>/rules/` + 工作区 `.coder/rules/`（递归收 `*.md`）；层叠方向内置 < 全局 < 工作区，
  同名更具体者胜。`globs` 的命中依据是本会话内工具读写过的文件（无 IDE 上下文这一维）。
- 记忆：工作区 `.coder/memory/` > 全局 `<数据目录>/memory/`；只注入介绍行，正文按需
  `read_file`。模式容器层已随模式系统删除。
- `AGENTS.md` 恒全文注入，不解析 frontmatter。

## 6. 预览端点

- `GET /api/prompt?cwd=|session_id=`：主 agent 的 system + 首轮上下文。
- `GET /api/prompt/preview?kind=agent&name=&cwd=|session_id=`：子代理类型的 system + 首轮上下文。

两者与运行**同源**：直接调 `agent::build_system_prompt` /
`build_system_prompt_with_override`，不另写装配，避免「预览说一套、实际发一套」。

## 7. 历史（已删除，仅供追溯）

- 多模式、会话级模式锁定、模式专属技能容器
  （`.coder/modes/<名>/skills/`）、`plan` 内部只读模式、`external = false` 极简模式：
  2026-10-22 整份删除。
- 旧 `.coder/system.md` 曾作为「默认模式模板的前置身份」；本次改为**整份替换**。
- `.pi/system.md` / `system_append.md` / 全局 `system.md` 通道已于 2026-10-21 删除，
  本次不恢复。
