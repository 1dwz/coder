---
name: 如何写模式
description: 自定义模式的写法：容器布局、frontmatter 键与生效时机
inject: index
---
# 如何写模式

一个模式 = 一个容器目录，里面放定义文件：

    <层>/modes/<模式名>/
      mode.md                     # 定义：frontmatter + 正文
      skills/<技能名>/SKILL.md    # （可选）该模式专属技能

两层载体（都有就用项目级那份）：

- 项目级：`<工作区>/.coder/modes/<模式名>/mode.md`
- 全局：`<数据目录>/modes/<模式名>/mode.md`

frontmatter 键都可选，含义与缺省如下：

- `name`：模式名；不写取目录名。只允许字母数字与 `-` `_` `.`，最长 64 字符。
- `description`：一行说明，显示在选择链里。
- `read_only: true`：写类工具一律拒绝（含命令执行）。
- `tools`：工具白名单。**不写 = 不裁剪（全量）**；写 `[]` = 全拒；写名字列表 = 只允许这些（`mcp__<服务名>__*` 这类前缀通配也认）。
- `external: false`：不接入 MCP / 插件 / 技能（缺省 true）。
- `skills`：`all`（缺省）/ `none` / 名字数组。
- `lock: true`：被用过一次后，本会话不能再换别的模式。

正文就是该模式的提示词（上限 32 KiB），可用两个占位符：`{{env}}`（工作目录与系统信息）、
`{{project_context}}`（AGENTS.md + 规则集合）；两个都不写时，该模式只收到纯粹的正文。

生效时机：能力面（read_only / tools / external）每个工具轮重新计算，改完下一个工具轮即生效；
提示词面在下一轮任务组装时重读。内置模式定义（default / minimal / plan）由宿主声明，
定制请新建一个不重名的模式，不要覆盖内置名。
