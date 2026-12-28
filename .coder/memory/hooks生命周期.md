---
name: hooks 生命周期钩子
description: 改 / 排查 hook 子系统（.coder/hooks.json 配了不生效、`PreToolUse` 没拦住命令、`GET /api/hooks` 全是 unsupported）时读：七个事件（5 个既有 + qwen 特有 `TodoCreated`/`TodoCompleted`）、工具名与参数的双向翻译、五种失效原因；只读本仓两处配置（不读 claude / codex / 插件）
---
# hooks 生命周期钩子

**适用**：任何「用户的 hook 配置在本仓没反应」「拦了却没拦」「Stop hook 让任务一直转」的判断。
权威说明 `docs/DESIGN-hooks.md`（现状描述），配置写法 `docs/CONFIGURATION.md` §3。
代码在 `crates/app/src/integrations/hooks/`（`mod` / `config` / `matcher` / `exec` / `tests`）。

## 落点只有两处（2026-12-28 起）

- `<数据目录>/hooks.json`（`user:coder`）
- `<工作区>/.coder/hooks.json`（`project:coder`）

**不加载** claude / codex 的 hook 配置（`.claude/settings*.json`、`.codex/hooks.json`、`$CODEX_HOME`、
`%ProgramData%\OpenAI\Codex\hooks.json`），也不加载 claude 插件（`~/.claude/plugins`、`enabledPlugins`）
里的 hook。`GET /api/hooks` 的 `sources` 只该出现这两条，顶层 `plugins` 键已删除（原 `plugins.rs` 整份删除）。
配置形状、stdin/stdout 契约与工具名别名仍沿用 claude hooks 语法（所以文档里还写 claude 的字段名）。

## 判据归属（改任何一处前先认这几条）

| 判据 | 唯一实现 |
| --- | --- |
| 多个 handler → 一个结论（拒绝优先、`ask` 降级、`updatedInput` 末条胜出） | `hooks::fold`（`failure_why` / `deny_reason` / `Outcome::block`） |
| 工具名与参数的**双向**翻译 | `hooks::matcher`（`aliases_of` 是 `ALIASES` 唯一查询入口） |
| 子进程构造（超时 / 整树 kill / 输出上限 / 注入 `CLAUDE_PROJECT_DIR`） | `hooks::exec::run`，进程构造复用 `tools::exec::build_process` |
| 配置解析与两个落点 | `hooks::config::candidates` / `load_file` |
| 占位符展开与 shell 路径写法 | `hooks::exec::expand_placeholders` / `shell_path` |

`matcher::names_for` 是「本仓名 + claude 别名」的唯一来源：`pre_tool_use` 只用它一次，
再算一次就会让「拦这个工具」的判据在匹配与派发两处漂移。

## 待办事件（qwen 特有，`TodoCreated` / `TodoCompleted`）

- `SUPPORTED_EVENTS` 共 7 个：`UserPromptSubmit` / `PreToolUse` / `PostToolUse` / `PostToolUseFailure` / `Stop` / `TodoCreated` / `TodoCompleted`。两个待办事件**无 matcher 语义**。
- 由 `engine::todo::execute_with_hooks` 驱动，两阶段（payload `phase` 字面量 `"Validation"` / `"PostWrite"`）：Validation 在落库前串行跑，任一 `decision:"block"`（或退出码 2 / `onFailure:block`）→ 不落库、不改提醒，回 `Todo creation blocked: <reason>` / `Todo completion blocked: <reason>` + `<system-reminder>`；PostWrite 在落库后串行跑（created → completed），失败只 warn 并在结果 `output` 追加 `<system-reminder>`，**不使写入失败**；no-op 不触发 hooks。
- payload：`TodoCreated` 带 `todo_id / todo_content / todo_status / all_todos / phase`；`TodoCompleted` 带 `todo_id / todo_content / previous_status / all_todos / phase`（照 qwen `TodoCompletedInput` 不带 `todo_status`）。
- 别和**活跃待办提醒**混了：提醒状态在 `engine::todo::ActiveTodoStore`（`AppState.active_todos` 不透明槽，每会话一条：reminder 文本 / turns 计数 / 最近 run），每 3 个工具轮注入一次的宿主临时 user 消息（不落库），队友六工具或注入驱动 run 强制；todo_write 落库与 no-op 都刷新，清空 / 全部完成 / 会话删除 / 回退清除。

## 七个真实踩过的坑

1. **`list_dir` 故意不映射 `Glob`**。claude 的 `Glob` 是按 pattern 找文件，`list_dir` 是列目录；
   强行别名会让「拦 Glob 的 hook」拦到目录列举上——比不拦更糟。
2. **`ask` / `defer` 按拒绝处理**。本仓没有权限询问通道，静默放行会让守卫型 hook 以为自己拦住了
   （假绿）；理由里点名降级原因，用户才看得出是什么没生效。
3. **失败缺省不阻塞、`onFailure:"block"` 才拦**。脚本路径写错 → 命令根本没跑 → 若判成「放行」，
   就是一条永远开门但看起来在守的门。文档要求守卫型 hook 显式打开它。**`Stop` 事件没有例外**：
   守卫型 Stop hook 起不来/超时同样按拒绝处理（续跑仍受 `MAX_STOP_CONTINUATIONS` 封顶）。
4. **`Stop` 续跑必须封顶 8 次**（`MAX_STOP_CONTINUATIONS`）。本仓**不设轮次上限**，一条条件永不满足的
   Stop hook 能让一次任务永不结束——这是钩子唯一能击穿「无轮次上限」的入口。
5. **行范围换算两个方向必须成对**：`start_line`/`end_line`（1 起双端包含）↔ `offset`/`limit`（0 起 + 行数），
   反方向是 `end_line = offset + limit`（写成 `limit + 1` 会少一行，实测红过一次）。只译一个方向会让
   `updatedInput` 缺 `path` 而让工具报错。
6. **hook 用哪个 shell 是能静默出错的**：Git for Windows 装了但 `bin` 不在 `PATH` 上时，
   `detect_posix()` 以前返回 None → hook 落到 pwsh → 用户的 `bash guard.sh` `exit 1` → 缺省「失败
   不阻塞」把它变成**静默放行**（配置和装配读数全看起来正常）。现在会去标准安装位置
   （`%ProgramFiles%\Git\bin` 等）找 bash，并在「装了 hook 却用 PowerShell」时 `warn!`。
   排查只看一件事：`GET /api/hooks` 的 `shell` 字段是不是 bash。
7. **`args` 数组曾被静默丢弃（2026-12-28 已修）**：orca 等外部工具生成的配置是
   `{"command":"C:\\windows\\System32\\cmd.exe","args":["/d","/v:off","/c","…"]}`。旧解析器只读
   `command`，执行时把裸路径交给 bash——反斜杠被吃成 `C:windowsSystem32cmd.exe`、退出码 127，
   失败缺省不阻塞 = 守卫静默失效，本机日志一天刷了 ~3900 条 WARN。现在 `args` 非空时
   **直接执行、不经 shell**（`exec::direct_process`，argv 逐个传入，无转义/注入面），
   形状坏了整条拒绝并点名；去重键含 args；`describe()` 与设置页展示完整命令 + 「直接执行」标注。
   护栏：`config::tests::args数组被解析并保留` / `args形状坏了整条拒绝并点名`、
   `exec::tests::args直接执行不经shell且参数完整到达` / `args直接执行仍能读到stdin`（均已反向对照）。
   排查同类问题先看 WARN 里的命令是不是**裸程序路径**（没有参数）——那就是 args 丢了。

## 「配了却没生效」的排查顺序

0. 先看 `GET /api/hooks` 的 `shell`：是 pwsh 而脚本用 POSIX 写法 → 全部静默不生效（见坑 6）。
0.5 再看 `unsupported` 与 `errors`：codex 的 `commandWindows` / `statusMessage` / `additionalContextLimit`
   与 `if` / `asyncRewake` / `rewakeMessage` / `rewakeSummary` / `holdsTools` 本仓都不实现，
   但它们**会被点名**，不是消失（字段名沿用外部配置，出现在手写配置里也会点名）。
1. 设置页「扩展 → 生命周期钩子 / Hooks」直接读出这份装配读数（`sources` 一段）；也可
   `curl "http://127.0.0.1:7610/api/hooks?cwd=<工作区>"`。没给
   `cwd`/`session_id`（400）或 `session_id` 对应会话不存在（404）时，后端按进程工作目录降级并返回
   200，在响应 `warning` 里写明（含原状态码），面板照实显示——不要猜。**读库失败（500）不降级**：
   原样返回 500 错误体（`server_err`），不会伪装成 200 + 进程 cwd 读数（护栏：
   `api::routes::hooks::tests::会话读库失败返回500不降级`）。
2. 事件名拼错 / 用了本仓不支持的事件（`SessionStart` / `PreCompact` / `Notification` / `Subagent*` /
   `PermissionRequest`）→ 进 `unsupported`，**跳过不报错是设计**。
3. `type` 不是 `command`（`http` / `mcp_tool` / `prompt` / `agent`）→ 同样进 `unsupported`。
4. 某层写了 `disableAllHooks: true`，或进程有 `CODER_DISABLE_HOOKS=1` → 整层关掉。
5. 工作区级配置按**会话 cwd** 解析（与规则 / 记忆同口径），不是宿主启动目录；
   `sources` 里只有 `<数据目录>/hooks.json` 与 `<工作区>/.coder/hooks.json` 两条；
   改完配置**要等下一个任务**——`HookSet` 每个 run 读一次，没有热重载。
6. **别再去 `.claude` / `.codex` 查「为什么没加载」**：2026-12-28 起那些落点与 claude 插件 hook
   都不读了（见「落点只有两处」）。

## 已知缺口（都写在 `/api/hooks` 与模块文档里，不是忘了）

- `async: true` 的 handler 只起进程、不读答案（与 claude 语义一致），输出丢弃；
- `transcript_path` 恒为空串：对话在 SQLite，没有 claude 的 JSONL 转写；
- `shell` 字段（配置里的那个）被忽略：固定 POSIX shell 优先（不在 `PATH` 上也会去 Git 标准位置找），
  都找不到才用本机 shell 并 `warn`；
- `matcher` 之外的权限规则语法（`Bash(rm *)` 那类 `if` 条件）不解析——本仓权限模型只有
  「工作区是否可写」一维。
- 每事件 handler 上限 32 是**事件级**（跨 matcher 组累计）；超限整块丢弃并只记一条 error
  （`config::tests::事件级handler上限只保留前N条且只报一条错`）。
- `additionalContext` 总上限按 **UTF-8 字节**（`MAX_CONTEXT_BYTES` = 10 000）截断，不切半个字符。

设置页 hooks 面板已接上（`frontend/src/features/settings/sections/Hooks.tsx`，挂在「扩展」分区，只读），
`GET /api/hooks` 已从 `frontend/gates/routes.test.mjs` 的 EXEMPT 移除；面板只展示 `sources` 一份读数。

## 两个「守卫可以被打日志这件事本身解除」的洞（2026-12 对抗审查已修）

1. **批量编辑只过了一个文件**。`edit_file` 支持 `files[]` 一次改多个文件，而
   `claude_input` 只把**顶层** `path` 译成 `file_path`。于是「只允许改工作区里的文件」这类守卫
   看到的是顶层那个文件、验过并放行，实际写的却是 `files[]` 里的另一个路径——事后 `ran=1`、
   `errors` 空，与「守卫真的通过了」完全同形。现在 `matcher::edit_batch_targets` 把每个文件
   拆成一个 target 逐次过 `PreToolUse`，任一个 deny 即整批拒绝。
   **为什么不把多路径塞进一个 `file_path`**：所有按单路径写的前缀匹配守卫会集体失效。
   批量形态下 hook 的 `updatedInput` 无法合并回整批 → 忽略并 `warn!`（静默忽略更糟）。
2. **输出超限时拒绝被当成放行**。`hooks/exec.rs` 里读 stdout 的 `let read_out = tokio::spawn(...)` 块用的是 `take(MAX_OUTPUT_BYTES)`，读满即当 EOF。
   一个「先打大段日志、最后才写 deny JSON」的 hook 于是得到一个**没有结论**的输出，
   而旧代码把「没有结论」当放行。现在多读 1 字节判截断（`RunOutput::stdout_truncated`），
   截断即 fail-closed，理由点名「超过 64 KiB」与修法。**stdout 读取的 IO 错也一样**
   （`RunOutput::stdout_error`，不再是 `let _ = read_to_end(..)`），理由点名「读取失败」。
   **代价有意接受**：爱打印的 hook 会开始拦——但多拦一次会立刻撞上点名原因，该拦没拦则完全静默。

## 门禁陷阱：`#[cfg(test)]` 之后的用例要真的在模块里

`noBareUnwrap.test.mjs` 按花括号配平剥掉 `#[cfg(test)]` 后面的那个块。若用例被追加到
**文件末尾**而 `mod tests` 的闭括号在它前面，用例就落在模块外：编译能过（`#[test]` 仍生效），
但门禁把它的 `.unwrap()` 当成生产代码 → 红。症状是「门禁说我用了裸 unwrap，可那一行明明是测试」。
判据：`rustfmt` 不会帮你发现，`cargo test` 也不会；只有门禁会。
