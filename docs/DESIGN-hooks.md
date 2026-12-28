# 生命周期钩子（claude / codex 兼容）

**时效定位**：**现状描述**（2026-12-07 落地）。外部契约取证于 2026-12-06 的
claude hooks 官方参考（`code.claude.com/docs/en/hooks`）与 codex 的 hooks 说明；
本仓侧的判据以代码为准（`crates/app/src/integrations/hooks/`，按符号名寻址，不引行号）。

## 1. 要解决的问题

用户已经在用 claude code / codex，手里有一批 hook 脚本：拦 `rm -rf` 的
`PreToolUse`、写完文件自动格式化的 `PostToolUse`、收尾时「测试不过不许停」的 `Stop`。
换到本仓，这些东西**不该重写一遍**。判据因此不是「我们自己发明一套 hook 机制」，而是
「**把它们的配置与脚本原样吃下来**」。

于是：

- 配置形状与落点按 claude / codex 原样（`.claude/settings.json`、`.claude/settings.local.json`、
  `.codex/hooks.json`，另加本仓自己的 `.coder/hooks.json` 与 `<数据目录>/hooks.json`）；
- 输入输出按 claude 的契约（stdin JSON、stdout JSON、`0` / `2` 退出码语义）；
- 工具名与参数形状**双向翻译**（这是本子系统唯一的「本仓特有」部分）。

## 2. 生命周期与落点

| 事件 | 本仓时机 | 能否改变行为 |
| --- | --- | --- |
| `UserPromptSubmit` | `run_exec` 收到任务、历史与上下文装好、**发出第一次请求之前** | 可拒绝（本轮不产生任何模型调用）；可追加上下文（只进本次请求，不落库） |
| `PreToolUse` | 工具轮里**执行之前**（门禁 `pipeline` 之后） | 可拒绝（该调用不执行，理由作为工具结果回给模型）；可 `updatedInput` 改写参数；可追加上下文 |
| `PostToolUse` / `PostToolUseFailure` | 工具结果算出来**之后** | 只能反馈（`decision: block` 与 `additionalContext` 都拼进工具结果），不能撤销 |
| `Stop` | 本轮即将收尾（`finish_task` 成功、或以正文收尾） | 可拒绝 → 把理由作为下一条 user 消息继续本轮（上限 8 次，见 §5） |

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

### 6.1 插件（plugin）里的 hook

插件是「一层装了就能用的 hook 包」，与用户自己的配置不同：**装了但被关掉的插件一条都不该跑**。
实现在 `hooks::plugins`，三件事分开：发现（磁盘上有谁）、判定（谁被启用）、解析（启用者的 hook 长什么样）。

**hooks 的三条来源**（官方 `plugin.json` 契约，2026-12-07 实测两个都不缺）：

| 来源 | 形状 |
| --- | --- |
| `<插件根>/hooks/hooks.json` | 顶层有 `hooks` 包裹（可另有 `description`） |
| manifest `hooks` 里的 `.json` 路径 | 同上；路径必须 `./` 开头、不得含 `..` |
| manifest `hooks` 里的对象 | **没有包裹**，它就是事件表本身（`{"PreToolUse": [...]}`） |

默认文件先加载，manifest 再合并进去；三者内的事件表共用同一个解析器（`config::parse_event_table`）——
「哪个事件 / 哪个字段不认识」只许有一份判据。

**启用的判据**：`enabledPlugins` 住在 settings，三层（低 → 高）：
`~/.claude/settings.json` < `<cwd>/.claude/settings.json` < `<cwd>/.claude/settings.local.json`，
**按插件 id 逐键合并**（高层没提某个 id 就不覆盖低层——不是「最后那份文件说了算」）。缺省三条：

- 已安装（`installed_plugins.json` 里有 `installPath`）且三层都没提 → **启用**：安装动作本身表达了意图，
  按「没提即停用」会让 `claude plugin install` 装完却不生效，而两边都不报错。
- `@skills-dir` 插件（`<用户目录>/.claude/skills/<名>/` 或 `<cwd>/.claude/skills/<名>/` 下带
  `.claude-plugin/plugin.json` 的目录）→ 看 manifest 的 `defaultEnabled`（缺省 `true`）。
- 显式 `false` 停用，**在 `GET /api/hooks` 的 `plugins[].reason` 里写清是哪一层关的**。

**两个路径变量**（插件脚本 100% 靠它们找自己的文件）：

- `${CLAUDE_PLUGIN_ROOT}` = 插件根；`${CLAUDE_PLUGIN_DATA}` = `<plugins root>/data/<id 规范化>/`，
  id 规范化 = 非 `[A-Za-z0-9_-]` 的字符换成 `-`。
- 两条路都必须到位：命令行里的 `${…}` **内联展开**（PowerShell 不做 `$VAR` 展开），
  同时作为环境变量注入（`$CLAUDE_PLUGIN_ROOT/x.sh` 那种写法）。
- 路径交给 POSIX shell 时用**正斜杠**（`C:\x` 在 bash 里会被吃成 `C:x`），PowerShell 保留反斜杠。

**两条边界**：插件来源的 `disableAllHooks` 一律不采纳（否则一个插件写 `true` 会把用户的守卫一起关掉）；
插件的 skills / commands / agents / `.mcp.json` **不装载**（本子系统只管 hooks）。

实测样本（2026-12-07）：`claude plugin marketplace add anthropics/claude-plugins-official` +
`claude plugin install security-guidance@claude-plugins-official` → 本仓读到 8 条 handler，
其中 `SessionStart` 与 `if` / `asyncRewake` / `rewakeMessage` / `rewakeSummary` / `holdsTools`
都在 `unsupported` 里点名（不静默）。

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
| 插件 hook 的 `if` / `asyncRewake` / `rewakeMessage` / `rewakeSummary` / `holdsTools`
  （2026-12-07 从官方 `security-guidance` 插件实测到） | 不实现，逐个进 `unsupported` 点名。`if` 最要紧：忽略它会让 hook 在**不该跑的时候也跑** |
| `.codex/config.toml` 里的内联 `[hooks]` 表 | **不读**（TOML 解析与内联合并是另一件事） |
| 插件的 skills / commands / agents / `.mcp.json` | **不装载**（本子系统只管 hooks，见 §6.1） |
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
