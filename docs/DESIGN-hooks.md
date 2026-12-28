# 生命周期钩子（Hooks）

**时效定位**：**现状描述**（2026-12-07 落地；2026-12-28 起只读本仓自己的两处配置，
**不加载** claude / codex 的 hook 配置与 claude 插件里的 hook）。外部契约取证于 2026-12-06 的
claude hooks 官方参考（`code.claude.com/docs/en/hooks`）；本仓侧的判据以代码为准
（`crates/app/src/integrations/hooks/`，按符号名寻址，不引行号）。

## 1. 要解决的问题

hook 让你在宿主自己的固定时机（收到提示词、工具调用前后、本轮收尾）跑自己的命令，
并按它的回答改变宿主行为：拦 `rm -rf` 的 `PreToolUse`、写完文件自动格式化的 `PostToolUse`、
收尾时「测试不过不许停」的 `Stop`。

于是：

- 配置**只**来自本仓自己的两处：`<数据目录>/hooks.json`（用户层）与 `<工作区>/.coder/hooks.json`
  （项目层）。**不读** `.claude` / `.codex` 的配置，也不读 claude 插件（plugin）里的 hook；
- 配置形状、输入输出沿用 claude hooks 的语法与契约（stdin JSON、stdout JSON、
  `0` / `2` 退出码语义）；
- 工具名与参数形状**双向翻译**（`hooks::matcher`，这是本子系统唯一「本仓特有」的部分）。

## 2. 生命周期与落点

| 事件 | 本仓时机 | 能否改变行为 |
| --- | --- | --- |
| `UserPromptSubmit` | `run_exec` 收到任务、历史与上下文装好、**发出第一次请求之前** | 可拒绝（本轮不产生任何模型调用）；可追加上下文（只进本次请求，不落库） |
| `PreToolUse` | 工具轮里**执行之前**（门禁 `pipeline` 之后） | 可拒绝（该调用不执行，理由作为工具结果回给模型）；可 `updatedInput` 改写参数；可追加上下文 |
| `PostToolUse` / `PostToolUseFailure` | 工具结果算出来**之后** | 只能反馈（`decision: block` 与 `additionalContext` 都拼进工具结果），不能撤销 |
| `Stop` | 本轮即将收尾（`finish_task` 成功、或以正文收尾） | 可拒绝 → 把理由作为下一条 user 消息继续本轮（上限 8 次，见 §5） |
| `TodoCreated` / `TodoCompleted` | `todo_write` 落库前后（qwen 特有事件，`phase` = `"Validation"` / `"PostWrite"`） | Validation 阶段 `decision:"block"`（或退出码 2 / `onFailure:block`）→ **不落库**并回 `Todo creation blocked: …` / `Todo completion blocked: …`；PostWrite 阶段失败只 `warn` 并把提醒追加进结果，不使写入失败。无 matcher 语义 |

其余 claude 事件（`SessionStart` / `PreCompact` / `Notification` / `SubagentStart` /
`SubagentStop` / `PermissionRequest` …）在本仓没有对应时机，配了会被解析层点名跳过——
**不静默消失**（`GET /api/hooks` 的 `unsupported` 数组就是这份名单）。

## 3. 一个 hook 怎么被解析与折叠

```
hooks.<事件>[] = { matcher, hooks: [ { type, command, args?, timeout, async, onFailure } ] }
```

- `type`：只支持 `command`；`http` / `mcp_tool` / `prompt` / `agent` 跳过并点名。
- `args`：可选的字符串数组（orca 等外部工具生成的配置形态）。**非空时直接执行、不经
  shell**：`command` 是程序路径，`args` 逐个作为独立 argv 传入——没有转义/注入面，
  Windows 反斜杠路径也不会被 bash 吃掉。形状坏了（非数组 / 元素非字符串 / 超过 64 个）
  整条拒绝并点名，不静默丢字段。缺省（无 `args`）仍走 shell 命令行。
  2026-12 前的实现静默丢掉 `args` 只跑裸程序路径：本机 orca 配置因此每次工具调用都
  退出码 127，失败缺省不阻塞 = 守卫静默失效 + 日志刷满 WARN（真实事故，已修）。
- `timeout`：**秒**（claude 口径），缺省 `UserPromptSubmit` 30s、其余 600s，上限 600s。
- `async`：`true` 时只起进程、不读答案（与 claude 一致：异步 hook 左右不了已发生的事），
  它的输出被丢弃。
- `onFailure`：`"block"` 时「起不来 / 超时 / 非 0、2 退出码」按拒绝处理；缺省
  （`false`）与 claude 一致，算非阻塞错误并留痕。**守卫型 hook 应该显式打开它**，
  否则脚本路径写错就成了一条永远放行的门。

折叠判据（多条 handler → 一个结论）：

| 输入 | 结论 |
| --- | --- |
| 任一 `permissionDecision: "deny"` / `decision: "block"` / 退出码 2 | 拒绝，理由取**第一条**拒绝的 |
| `permissionDecision: "ask"` / `"defer"` | **按拒绝处理**并点名（本仓没有权限询问通道；静默放行会让守卫以为拦住了） |
| 退出码 2 且没有 JSON 结论 | 理由是 **stderr**（claude 契约） |
| 失败（起不来 / 超时 / 其它退出码）且 `onFailure` 未设置 | 不阻塞，记一条错误 + `warn` |
| `additionalContext` | 全部保留（按执行顺序拼接，总长 10 000 字节封顶——按 UTF-8 字节截断，不切半个字符） |
| `updatedInput` | 取**最后一条**（后跑的覆盖先跑的） |
| `continue: false` | 非 `Stop` 事件按拒绝处理；`Stop` 上等同放行（结束本轮） |
| stdout 超 64 KiB 被截断 / 读取失败 | 结论不可判定 → **按拒绝处理**并点名原因（「该拦的没拦」是静默的；「多拦一次」会立刻撞上点名原因） |

## 4. 工具名与参数：双向翻译

用户的脚本是按 claude 的工具名写的，而本仓的工具名不同。别名表（唯一数据源：
`hooks::matcher::ALIASES`）：

| 本仓 | claude |
| --- | --- |
| `run_command` / `background_run` | `Bash` |
| `write_file` | `Write`、`apply_patch`（codex） |
| `edit_file` | `Edit`、`apply_patch`（codex） |
| `read_file` | `Read` |
| `search_code` | `Grep` |
| `todo_write` | `TodoWrite`（claude）、`update_plan`（codex） |
| `ask_user_question` | `AskUserQuestion` |
| `use_skill` | `Skill` |
| `request_teammate` | `Task`（claude）、`Agent`（codex） |

条目里第一个名字就是发给 hook 的 `tool_name`（用户脚本最熟的那个），其余只参与匹配。

`list_dir` **故意不映射**到 `Glob`：claude 的 `Glob` 是按 pattern 找文件，`list_dir` 是列目录——
强行别名会让「拦 Glob 的 hook」拦到目录列举上，比不拦更糟。

`tool_input` 按 claude 形状给：`path` → `file_path`（绝对路径、Windows 上是反斜杠），
行范围 `start_line`/`end_line`（1 起双端包含）↔ `offset`/`limit`（0 起 + 行数）。
`updatedInput` 走同一条换算的反方向。**两个方向必须成对**：只译一个方向会让
`updatedInput` 缺 `path` 而让工具报错。

## 5. 有界性（7x24 标准）

- 单条 handler 有超时（600s 封顶），单事件有**总预算** 60s（用尽后其余 handler 不执行并留痕）；
- 每事件 handler 上限 32；单条命令字符上限 4096（**超限拒绝而不是截断**——截断会执行成另一条命令）；
- 输出采集 64 KiB 封顶（截断或读失败即按拒绝处理，见 §3 折叠判据）；
- `Stop` 连续续跑上限 8 次（与 claude 一致）：没有它，一条条件永不满足的 Stop hook
  能让一次任务永不结束，而本仓不设轮次上限；
- 配置每个 run 读一次（`HookSet::load`），没有常驻注册表。

## 6. 可观测

- `GET /api/hooks?cwd=…`：每个事件实际装了几条、每条的命令 / 来源文件 / 层 / 是否 `async` /
  `onFailure`，以及**配了没生效的项**（坏 JSON、不支持的事件与类型、`disableAllHooks` 关掉的整层）。
- 日志：装配时一条 `hook 层已装配`；每条执行一条 `debug` 读数（含 `ms` 与退出码）；
  拒绝与非阻塞错误各一条带来源的 `info` / `warn`。
- 整层开关：任一配置文件写 `disableAllHooks: true`（更具体的层写 `false` 可推翻），
  或进程环境变量 `CODER_DISABLE_HOOKS=1`。

### 6.1 插件（plugin）里的 hook：不加载（2026-12-28 起）

claude 插件（`~/.claude/plugins`、`.claude/settings.json` 的 `enabledPlugins`）里带的 hook
**不再发现、不再解析**，也不在 `GET /api/hooks` 里出现：原 `hooks::plugins` 模块、
`describe().plugins` 字段、`/api/hooks` 的顶层 `plugins` 键与前端面板里的插件段已删除。
要为本仓写 hook，就写进 §1 的两处 `.coder` 配置。

## 7. 明确不做

- **不做 `http` / `mcp_tool` / `prompt` / `agent` 四种 handler**：它们要各自的执行体与
  判定链，而价值集中在 `command`（用户实际写的那一类）。
- **不做 `SessionStart` 等其余事件**：本仓没有对应时机，硬凑一个「大概在启动时」的时机
  会让语义变成猜的。
- **不读 `matcher` 之外的 `if` 条件**（`Bash(rm *)` 这类权限规则语法）：本仓的权限模型
  只有「工作区是否可写」一维，翻译成它只会制造假的精确感。
- **不提供 `transcript_path`**：对话在 SQLite 里，没有 claude 的 JSONL 转写文件。
  依赖它读历史的 hook 拿不到内容；`Stop` 用 `last_assistant_message` 可以绕过。
- **不拦截 `shell` 字段**：hook 命令固定走 POSIX shell——claude / codex 的 hook 脚本基本都是
  POSIX 写法，用 pwsh 跑它们会整片失败而不报错。

### 7.0 codex 自身有、本仓只做了一半的东西（都点名，不静默）

| codex 的能力 | 本仓 |
| --- | --- |
| `commandWindows`（Windows 上换一条命令） | 不实现，进 `unsupported` 点名（静静忽略 = 执行了另一条命令） |
| `additionalContextLimit` / `statusMessage` | 不实现，进 `unsupported`；`additionalContext` 总量另有 10 000 字节封顶 |
| claude 插件 hook 的字段名 `if` / `asyncRewake` / `rewakeMessage` / `rewakeSummary` / `holdsTools`
  （2026-12-07 从官方 `security-guidance` 插件实测到；插件现在不加载了，但用户手写配置里出现时仍点名） | 不实现，逐个进 `unsupported` 点名。`if` 最要紧：忽略它会让 hook 在**不该跑的时候也跑** |
| claude / codex / 插件里的 hook 配置（`.claude/settings*.json`、`.codex/hooks.json`、`$CODEX_HOME`、`%ProgramData%\OpenAI\Codex`、`~/.claude/plugins`） | **不读**（2026-12-28 起）——只读本仓自己的两处 `.coder` 配置 |
| `SessionStart` / `SessionEnd` / `PreCompact` / `PostCompact` / `SubagentStart` / `SubagentStop` /
  `PermissionRequest` / `Interrupt` / `PreModelRequest` / `PostModelRequest` | **不支持**（本仓没有对应时机），配了进 `unsupported` |
| `mcp_tool` 型 handler | **不支持**（本仓的 MCP 工具就是普通工具，走 `command` 一样能拦住） |

### 7.1 shell 是怎么选的（这一格写错过了一次真事故）

`hooks::hook_shell` → `tools::shell::detect_posix`：先找 `PATH` 上**非 WSL** 的 `bash.exe`，
找不到再看 Git for Windows 的标准安装位置（`%ProgramFiles%\Git\bin`、
`%ProgramFiles(x86)%\Git\bin`、`%LOCALAPPDATA%\Programs\Git\bin`）。都找不到才退回本机 shell。

为什么非要看标准位置：本机 2026-12-07 实测——Git 装在 `C:\Program Files\Git`，但 `PATH` 上
**没有** `bin` 目录。于是 hook 跑在 pwsh 里，用户的 `bash guard.sh` 直接 `exit 1`，而缺省
「失败不阻塞」把它变成了**静默放行**：配置、`/api/hooks`、装配日志看起来全是好的，只有工具
真的没被拦住。两条修法都已落地：① 去标准位置找 bash；② 装了 hook 却在用 PowerShell 时
`warn!` 点名（这是唯一能在跑起来之前说出这个错配的位置）。

自检问法：**`GET /api/hooks` 的 `shell` 字段是不是 bash？** 是 pwsh 而你又用了 POSIX 脚本，
那就是它。
