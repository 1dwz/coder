---
name: 如何写子代理
description: 自定义子代理类型的写法：选型字段与 tools 真门禁
inject: index
---
# 如何写子代理

一个类型 = 一个 `.md` 文件，正文即该类型的系统提示词：

- 项目级：`<工作区>/.coder/agents/<类型名>.md`
- 全局：`<数据目录>/agents/<类型名>.md`

frontmatter：

- `name`：类型名；不写取文件名。派发子任务时，`spawn_subagent` 的 `agent` 字段按它匹配。
- `description`：一句话职责，主代理据此选型。
- `when_to_use`：何时选用（可选，写给选型者看）。
- `tools`：该类型可用的工具白名单；**空 = 不限制**。这是**真门禁**：下发与执行都按它裁剪，
  名字拼错等于把那个工具静默拿掉。

正文可用与模式相同的两个占位符（`{{env}}` / `{{project_context}}`），上限 32 KiB。
内置类型 `general` / `explore` 不可被同名文件覆盖（同名文件会被忽略）。
