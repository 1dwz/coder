---
name: 工程事实
description: 工程事实现行值（路径、端口、库名、工具名前缀、编码口径）
inject: full
---
- 工作区根 = 进程工作目录，可由 `CODER_PROJECT_DIR` 覆盖；数据目录默认 `%APPDATA%/coder/`，可由 `CODER_DATA_DIR` 覆盖。
- 数据库是数据目录下的 `data.db`，不是 `coder.db`。
- HTTP 服务默认监听 `127.0.0.1:7610`，可由 `CODER_PORT` 覆盖。
- 规则 = 内置规则（宿主随附，见下）+ 全局 `<数据目录>/rules/` + 工作区（根 `AGENTS.md`、项目宪法、`.coder/rules/` 全部文件）；**同名时更具体的一层胜出**，不会两份并存。
- 记忆 = 三层的 `.md` / `.txt`：模式 `<模式容器>/.coder/memory/` > 工作区 `<工作区>/.coder/memory/` > 全局 `<数据目录>/memory/`；提示词里只有**介绍行**（层 + 名称 + 描述 + 路径），正文按需 `read_file`。
- 内置规则源文件在 `crates/app/resources/rules/*.md`（随版本发布，不可被工作区修改）；标 `inject: index` 的正文启动时落盘到 `<数据目录>/builtin-rules/<名>.md`，提示词介绍行里给出该路径，按需 `read_file` 取全文。
- 工作区规则 `.coder/rules/*.md` 的 frontmatter：`description`（介绍行）、`inject`（缺省 `index` = 只注入介绍，`full` = 注入正文）；`AGENTS.md` 恒全量。
- 模式定义：`<工作区>/.coder/modes/<模式名>/mode.md`（项目级优先），兜底 `<数据目录>/modes/<模式名>/mode.md`；**正文即该模式系统提示词的第一部分**（角色定义），`{{env}}` / `{{project_context}}` 会被替换，**没写的那段由宿主接在正文之后**。
- 子代理定义：`<工作区>/.coder/agents/<类型名>.md`；**正文即该类型系统提示词的第一部分**（两个占位符与补齐口径同模式），能力边界由 frontmatter `tools` 决定（空 = 不限制）。
- 扩展工具名前缀：MCP 为 `mcp__服务名__工具名`，插件为 `ex__插件名__工具名`。
- 配置读取经 `encoding::decode_file_bytes`（兼容 UTF-8 BOM / UTF-16 / UTF-32）；保存配置一律用 UTF-8 无 BOM，否则整份配置静默作废。
