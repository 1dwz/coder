---
name: system-装配与内置正文
description: system 由 minijinja 模板编排六个变量、内置正文全在 prompt_builtin.rs、项目覆盖只换身份
---
# system 装配与内置正文

适用条件：改提示词文案、加一段系统内容、排查「项目规则没生效 / 角色没换」时。

## 结构

```
prompt_builtin::SYSTEM_TEMPLATE（minijinja）
  {{ role }} {{ instructions }} {{ engineering_facts }}
  {{ rules }} {{ memory }} {{ env }}
```

- 变量来源：`role`（身份）可被 `.coder/system.md`（优先）或 `.pi/system.md` 替换；
  `instructions`（行为契约）与 `engineering_facts`（工程事实）是常量、**不可覆盖**；
  其余来自文件或环境。空变量渲染成空串，连续空行压成一个。
- 渲染入口 `prompt_render::render`（整份）与 `render_fragment`（项目文件这类片段）。
  **两者不可合并**：模板源里的 `{{ }}` 要取值，变量值里的必须按字面保留。
- 整份模板渲染失败 → 退回固定拼接 + `error!`（不能产出空 system）；
  片段渲染失败 → 按原文保留 + `warn`（丢一段比丢整个 system 代价小）。

## 三个易踩的坑

- **项目覆盖只换 `role`，不是整份替换**。旧语义下 `.coder/system.md` 里要自己写
  `{{project_context}}` 兜底；现在写不写都行，但**写了会把规则嵌到那个位置、不写就按模板位置**。
  用户报「我的 system.md 一加就把规则弄没了」是旧语义的遗留预期，改文件即可，不需要改代码。
- **身份与契约必须分家**。契约（任务连续性 / 反惰性 / 动作分级 / 完成判定 / 交付质量）住在
  `DEFAULT_INSTRUCTIONS`，不在 `DEFAULT_ROLE` 里。并进身份后，项目写一份 `system.md` 就顺手
  废掉整套约束，且没有任何报错——这是本仓最容易静默失守的一条，
  `prompt_builtin::tests::身份段不含行为契约` 守着它。
- **`.pi/system.md` 只是兼容回落**。两个文件同时存在时只读 `.coder/system.md`（日志会说一句），
  预览端点的 `role_source` 字段给出生效的那个文件路径。

## 内置正文没有文件

`prompt_builtin.rs` 的常量就是唯一副本：不落盘、不参与规则层叠、不可被文件覆盖。
`paths::purge_legacy_builtin_rules()` 在启动时清掉旧版 `<数据目录>/builtin-rules/*.md`——
不清的话那些旧 `.md` 会永久占磁盘，而且下一版改了文案后它们就是**过期指令**
（模型按旧路径 `read_file` 读到会当真）。

## 守卫

- `prompt_builtin::tests::模板引用全部变量`（漏一个变量 = 那段正文写了却不下发）
- `prompt_builtin::tests::身份段不含行为契约`、`契约引用的载体与仓库实况一致`
- `prompt_render::tests::模板写坏时退回固定拼接`、`空变量不留空段`、
  `角色里的模板记号按字面保留`、`变量按模板位置渲染`
- `rules::tests::内置正文经模板进场而不经规则层`
- `paths` 的旧副本清理没有单测：它是启动时的一次性副作用，靠部署后看日志
  「已清掉旧版内置规则落盘副本」确认（本轮实测命中过）。
- **跨载体去重门禁不覆盖英文正文**：`instructionDedup.test.mjs` 只比连续汉字，
  `DEFAULT_ROLE` / `DEFAULT_INSTRUCTIONS` 的 cjk 长度是 0。它另有一条用例把
  「几乎不含汉字却没登记 `LATIN_ONLY`」的载体点名，防止抽取失效变成假绿；
  但英文正文与中文载体之间的重复**只能人工核对**。
