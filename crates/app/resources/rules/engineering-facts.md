---
name: 工程事实
description: 工程事实现行值（路径、端口、库名、工具名前缀、编码口径）
alwaysApply: true
---
- 工作区根 = 进程工作目录，可由 `CODER_PROJECT_DIR` 覆盖；数据目录默认 `%APPDATA%/coder/`，可由 `CODER_DATA_DIR` 覆盖。
- 数据库是数据目录下的 `data.db`，不是 `coder.db`。
- HTTP 服务默认监听 `127.0.0.1:7610`，可由 `CODER_PORT` 覆盖。
- 规则 = 内置规则（宿主随附，见下）+ 全局 `<数据目录>/rules/` + 工作区（根 `AGENTS.md`、`.coder/rules/` 递归收 `*.md`）；**同名时更具体的一层胜出**，不会两份并存。
- 记忆 = 两层的 `.md` / `.txt`：工作区 `<工作区>/.coder/memory/` > 全局 `<数据目录>/memory/`；提示词里只有**介绍行**（层 + 名称 + 描述 + 路径），正文按需 `read_file`。
- 内置规则源文件在 `crates/app/resources/rules/*.md`（随版本发布，不可被工作区修改）；正文不进提示词的那几条启动时落盘到 `<数据目录>/builtin-rules/<名>.md`，提示词介绍行里给出该路径，按需 `read_file` 取全文。
- 规则 frontmatter 是 Cursor 那三个字段：`alwaysApply`（true = 每轮注入正文）、`globs`（逗号分隔路径模式，本轮上下文里有文件命中时注入正文）、`description`（一行介绍，缺省取正文首行）。三者的交互只有一处实现（`rules::Rule::apply`）：`alwaysApply` 压过一切 > 有 `globs` > 有 `description` > 都没有。`AGENTS.md` 恒全量、不解析 frontmatter。
- `globs` 的「上下文里的文件」= 本会话内工具读写过的文件（`read_file` / `write_file` / `edit_file` 的 `path`，相对工作区、正斜杠）。没有编辑器上下文这一维，因此用工具访问做代理。
- 主 agent 的项目级 system：`<工作区>/.coder/system.md`（非空则**整份替换**内置模板）与 `<工作区>/.coder/append_system.md`（追加在最终 system 末尾）；两处运行期占位符（环境段 / 项目上下文段）按写到的位置替换，没写的段由宿主接在正文之后。两份文件都**只作用于主 agent**。
- 子代理定义：`<工作区>/.coder/agents/<类型名>.md`；**正文即该类型系统提示词的第一部分**（角色定义；占位符补齐口径同上），能力边界由 frontmatter `tools` 决定（空 = 不限制）。
- 扩展工具名前缀：MCP 为 `mcp__服务名__工具名`，插件为 `ex__插件名__工具名`。
- 配置读取经 `encoding::decode_file_bytes`（兼容 UTF-8 BOM / UTF-16 / UTF-32）；保存配置一律用 UTF-8 无 BOM，否则整份配置静默作废。
