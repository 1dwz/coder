---
name: codex CLI 直接调用
description: 用 codex CLI 当外部执行器（`run_command` / `background_run` 跑 `codex exec`），或排查「codex exec 不返回 / 卡住 / 拿不到最终正文 / -o 文件是空的」时读：本机路径、可用参数、JSONL 事件形状与四个实测陷阱
summary: codex 是 .cmd 脚本（Rust 里必须 cmd /c）；正文取 stdout 最后一条非空 agent_message（-o 时好时坏）；read-only 沙箱下拿不到写权限；非 git 目录要 --skip-git-repo-check
---

# codex CLI 作为外部执行器

适用条件：临时需要**另一个 agent** 干活时，用 `run_command` / `background_run` 起一次
`codex exec`。

> **子代理与它是两回事。** 子代理在本仓是「独立会话里的一个普通 run」（`request_teammate` /
> `assign_task` / `wait_teammate`，见 `.coder/memory/子代理分发.md`），**不**是专为派 codex 造的中间层；
> 旧的 `run_subagent`（`crates/app/src/engine/subagent/`，已删除，2026-12 移除，判据见 `docs/DESIGN-codex-parity.md` §3）天生只为一个外部执行器服务。
> 要让 codex 干活就直接跑命令：结果进工具卡、能回查、能 `background_kill`。

## 本机事实（2026-11-29 实测）

| 项 | 值 |
|---|---|
| 可执行文件 | `C:\Users\Administrator\AppData\Local\nodejs\codex.cmd`（**`.cmd` 脚本，不是 exe**） |
| 版本 | `codex-cli 0.172.0` |
| 非交互入口 | `codex exec [OPTIONS] [PROMPT]` |
| 当前默认 | `model: deepseek-v4.1-flash` / `provider: manifold` / `approval: never` |

## 四个实测陷阱

1. **`codex` 是 `.cmd`**：pwsh 里直接 `codex …` 正常（PATHEXT 会补 `.cmd`），
   但**从 Rust 直接 spawn 不行**，必须 `cmd.exe /c codex …`，且 `Start-Process -FilePath codex`
   报 `%1 不是有效的 Win32 应用程序`。这与 MCP 传输层的 `is_cmd_shim` 是同一个问题、同一个解法。
2. **stdin 不能留下管道**：`Start-Process` 重定向、或 PowerShell 管道喂入时，stderr 会打印
   `Reading additional input from stdin...` 并在某些环境下**等输入**。Rust 侧务必
   `.stdin(Stdio::null())`（`tools::exec` 的 `has_input=false` 分支就是 null，照抄）。
   经 `run_command` 且不给 `input` 时已经是 null，不必额外处理。
3. **最终正文别靠 `-o` 文件**（2026-11-29 实测 10 次，**时好时坏**）：
   `-o` 写的是最后一条 `agent_message`，而上游时常再追加一条**空文本**的同类型事件；
   实测同一命令 3 次全部出现 `agent_message=2` 且 `-o` 文件 **0 字节**，另一组只有 1 条时
   2～3 字节（正常）。正确做法：扫 `--json` 的 stdout，取**最后一条非空** `agent_message`。
4. **`-s read-only` 下 codex 拿不到写权限**：派「改代码」类任务必须给
   `-s workspace-write`（或 `--dangerously-bypass-approvals-and-sandbox`，但那是关掉防线）。
   非 git 目录必须加 `--skip-git-repo-check`，否则直接拒跑。

## JSONL 事件形状（`--json`）

```json
{"type":"thread.started","thread_id":"01a22751-…"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"…"}}
{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"ok"}}
{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":""}}
{"type":"turn.completed","usage":{"input_tokens":43763,"cached_input_tokens":4352,"output_tokens":21}}
```

`thread_id` 是续跑键：拿它配 `codex exec resume` 可以接着干（本仓未接）。

## 最小可用命令行

```text
codex exec -C <工作目录> --skip-git-repo-check -s workspace-write --json "<任务正文>"
```

## 实测耗时与用量

一次「只回复一个词」的调用：5.0s / input 43763 tok（其中 cached 4352）/ output 21 tok。
**固定开销很大**（系统提示与工具清单），只适合「一件值得单独跑的事」，
不要用它对小问题做批量调用。
