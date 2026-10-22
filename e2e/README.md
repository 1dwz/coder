# 独立验收（E2E）

本目录是**独立于真实上游**的验收工具：假 LLM 网关记录每一次真实请求（system / tools /
时间戳），PowerShell 驱动真实 HTTP、SQLite 与 git 工作树观测。它验证的是**结果**，不是
源码自述；任何“单测绿但实际发的是另一套 system”的改动都会在这里变红。

## 组成

| 文件 | 作用 |
| --- | --- |
| `fake-llm.mjs` | OpenAI 兼容假网关（`/v1/chat/completions` 的 SSE）。按用户消息里的标记选择场景，把每次请求追加到 JSONL（`ts` / `model` / `messages` / `tools`）。 |
| `single-mode.e2e.ps1` | 主验收脚本：单系统文件语义、模式 API/字段下线、异步派发、层级委派、worktree 隔离、取消、DB 死列。 |
| `db-query.py` | 只读 SQLite 查询（`mode=ro`），给脚本取真实落库事实。 |

## 运行

从仓库根执行（**不要用生产端口 7610**）：

```powershell
# 先准备可执行文件
cargo build --release

# 一次验收（使用全新临时数据目录与工作区）
pwsh -NoProfile -File e2e/single-mode.e2e.ps1 -Binary target/release/coder.exe

# 第二次：再跑一遍，脚本每次都会新建 .tmp/e2e/<时间戳>/
pwsh -NoProfile -File e2e/single-mode.e2e.ps1 -Binary target/release/coder.exe

# 退出码 = 失败断言数；日志目录在输出最后一行
```

默认端口：应用 `18080`、假网关 `18099`；数据目录固定在
`.tmp/e2e/<时间戳>/data`，不会触碰 `%APPDATA%\coder` 或生产 `data.db`。

## 断言覆盖

1. **单系统唯一性**：两个空工作区的 system 除 cwd 外逐字相同；`.coder/system.md` 整份替换
   （内置首句必须消失）；`.coder/append_system.md` 是最后一个非空段；只放一份也成立；
   system 中不得残留 `{{` 占位符。
2. **API/请求面**：`/api/modes` 与 `/api/presets` → 404；带 `mode` 的 `POST /api/chat` → 400，
   文案含“模式已移除”；两个工作区 `GET /api/tools` 名字集合相同。
3. **异步**：主 run 先结束、子 run 仍 `running`；`subagents_wait` 返回 `CHILD-OK`；主 run
   结束时间早于子 run。
4. **层级**：`depth=1` / `depth=2` 同时存在，`parent_subagent_run_id` 链接正确；depth=2 的
   请求 `tools` 不含 `spawn_subagent`。
5. **worktree**：运行期 `git worktree list` 含子工作树且文件已写；主工作区零改动；
   `patch_path` 文件含 `E2E_WORKTREE.txt`；结束后工作树清理、主工作区 `git status` 干净。
6. **取消**：5 秒内 `subagent_runs.status` 变为 `cancelled`（不是 `failed`）；该批次不再发新请求。
7. **DB**：`runs.mode` 全 NULL、`sessions.mode_locked` 全 0（四列作为回滚兼容死列保留）。

## 记录

- 2026-10-22/23：debug 与 release 各连续跑两次，均 **50/50** 通过：
  `.tmp/e2e/20261023-001819`、`20261023-001909`（debug），
  `.tmp/e2e/20261023-011024`、`20261023-011108`、`20261023-012734`、`20261023-012820`（release）。
  异步 `CHILD-OK`、worktree 文件、depth=2 工具面与取消都在真实网关日志/DB/文件系统上核对过；
  release 运行还对照了生产 `/api/health` 200 与 `/api/modes` 404。

## 回滚演练（2026-10-23）

- 旧产物：`.tmp/backup/20261022-214953/coder.exe`（改造前 16d999e 的 release）。
- 新库副本：把 release e2e 运行 `.tmp/e2e/20261023-011108/data` 复制到
  `.tmp/rollback/new-data`（含四列模式死列与新表结构）。
- 用**旧 exe** 指向该副本、端口 18082 启动：`/api/health` → 200，`/api/modes` → 200
  （旧入口按旧二进制恢复），说明新库没有删掉旧二进制要 SELECT 的列。
- 旧 exe 停止后再查 `pragma_table_info`：`runs.mode`、`sessions.mode`、
  `sessions.mode_locked` 仍在，`mode_locked` 值全为 0。
- 未操作生产 `%APPDATA%\coder\data.db`；生产实例全程使用独立的 `CODER_DATA_DIR` 副本演练。
