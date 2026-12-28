---
name: Tavily 内置工具（8 个，多密钥池）
description: 用 / 改 / 排查「tavily_search 等 Tavily 工具」「Tavily 密钥从哪加载」「Tavily 调用报未加载密钥 / 换密钥 / 冷却 / 429」时读
summary: 2026-12 从 pi 扩展 C:\Users\Administrator\.pi\agent\extensions\tavily 整份移植为 coder 内置工具（tools/tavily：api / pool / format）；密钥来自 TAVILY_API_KEYS 或 <数据目录>/tavily-keys/*.txt，进程首次调用时加载一次
---

# Tavily 内置工具（`crates/app/src/tools/tavily/`）

适用条件：改 / 排查 Tavily 相关工具（`tavily_search` 等 8 个）、密钥轮换 / 冷却 /
「未加载任何 Tavily 密钥」、或要给 coder 再加外部 HTTP API 类内置工具（接线点清单在最后一节）。

## 位置与来源

| 项 | 值 |
| --- | --- |
| 实现 | `crates/app/src/tools/tavily/{mod,api,pool,format,tests}.rs` |
| 上游 | pi 扩展 `C:\Users\Administrator\.pi\agent\extensions\tavily`（`index.ts` / `api.ts` / `keys.ts`） |
| 工具名 | `TOOL_NAMES`（唯一清单）：`tavily_search` / `tavily_extract` / `tavily_crawl` / `tavily_map` / `tavily_research` / `tavily_usage` / `tavily_feedback` / `tavily_keys_status` |
| 端点 | `https://api.tavily.com`：`POST /search /extract /crawl /map /research /feedback`、`GET /research/{id}`、`GET /usage` |
| 用户文档 | `docs/CONFIGURATION.md` §6.5（§6.1 表里有一行总述） |

**形态：内置工具**，不是 MCP server、也不是 HTTP 插件——无 `mcp__` / `ex__` 前缀，
不进 `mcp.json` / `plugins.json`，无外部进程。`browser` / `computer-use` 那些仍是 MCP。

## 密钥从哪来（按优先级，取第一个命中的来源）

1. **设置层**：`settings` 表 `tavily_api_keys`（JSON 字符串数组；设置 → 扩展 → **Tavily 密钥**，
   `GET/PUT /api/settings` 读写；保存后**立即重建密钥池**，不重启）
2. 环境变量 `TAVILY_API_KEYS`（逗号 / 分号 / 换行分隔），或 `TAVILY_API_KEY`
3. 密钥目录 `*.txt`（每行一个密钥，**文件名 = 标签**）：`TAVILY_KEYS_DIR` 指定的目录，
   缺省 `<数据目录>/tavily-keys/`（`%APPDATA%\coder\tavily-keys`）

- 工具层拿不到 `Db`/`AppState`（只有 `ToolContext`），所以设置层密钥在进程内有个缓存：
  `boot::bootstrap` 启动时读库 → `tools::tavily::seed_settings_keys`；`PUT /api/settings`
  写库后调 `set_settings_keys`（写缓存 + `reload_pool`，后者同时重置一次性健康检查标志）。
- 池 `KeyPool::load_with(&settings_keys)`：设置层非空就独占；空则回退 env → 目录。
- 池是懒加载 + 可重建（`OnceLock<RwLock<Arc<KeyPool>>>`）：不是首次加载就永远不变。
- 本机（2026-12）：3 个密钥已通过 `PUT /api/settings` 写进 `settings.tavily_api_keys`（设置 → 扩展 →
  Tavily 密钥可改）；临时复制的 `%APPDATA%\coder\tavily-keys\` 已删。活服务冒烟：
  `tavily_keys_status` 显示 `settings-1/2/3`、`tavily_search` ok=true。
- 密钥原文不进日志、不进输出；状态文本只有标签（`settings-1` / `env-1` / 文件名）。

## 密钥池行为（`pool.rs`）

- 轮询调度；冷却中的被 `next_available` 跳过。
- 可重试（换密钥重试）：`401 / 429 / 432 / 433 / 434 / 5xx / 网络 / 超时`（`status=0`）。
- 不可重试（直接失败、不换密钥）：`400 / 403 / 404 / 422`。
- 冷却（`cooldown_ms`）：有 `Retry-After` 听它（1s–10min）；429 指数 60s→120s→240s→480s
  （封顶）；401 = 600s；432/433/434 = 300s；5xx/网络 30s→60s→120s→240s；其余 30s。
- 全部在冷却：报「当前没有可用密钥，可能都在冷却中，最近 Ns 后恢复」。
- 健康检查：首次触发池时起**一次性** `tokio::spawn` 逐个 `GET /usage`（失败记 warn + 冷却）；
  之后不再跑。`tavily_usage` 工具不轮换密钥（逐把直查）。
- 取消：`ToolContext.cancel` 用 `tokio::select!` 包住池调用与 research 轮询；取消**不**记密钥故障
  （上游 pi 会顺手把密钥冷却 30s，这里有意修掉）。

## research 的两条不变量

- 任务只能在**创建它的密钥**下查询：`research 任务 → 密钥` 映射住进程级
  `Mutex<ResearchKeys>`，上限 `MAX_RESEARCH_KEYS = 200`（队首淘汰）。
- 异步轮询：`max_wait_seconds`（0–300，缺省 120）、每 5s 一次 `GET /research/{id}`；
  未完成返回 `request_id` 给下次调用续等（不重新计费）。

## 输出与截断

`format.rs` 逐段移植上游文案：search 每条 `raw_content` ≤ 20 000 字符、crawl 单页 ≤ 6 000、
research 报告 ≤ 200 000（超限注明「已截断 N 字符」）。更外层走 `tools::limit::fit_result`
（50KB / 2000 行，超了落盘给 `stored`）；tavily 不在 `self_truncating` 名单里。
`source` / `attempts` / `key_used` 等上游 `details` 字段在 coder 没有承载处（`ExecuteResponse`
只有文本输出）——已删。

## 与上游 pi 扩展的差异（有意）

- **没有** `/tavily-status`、`/tavily-usage` 两个斜杠命令（coder 的命令是提示词载体，不是可执行
  handler）：读数由 `tavily_keys_status` / `tavily_usage` 两个工具给。
- `promptSnippet` / `promptGuidelines` 并入各工具 `description`（coder 只有 `description` 一个通道）。
- `settings.json` 的 `tavily.keys` / `tavily.keysDir` 与 `D:\A-BACKUP\…\tavily账号` 后备目录**不移植**
  （coder 没有那个 settings 概念；后备路径是 pi 机器上的私人路径）。

## 新增一个「HTTP API 类内置工具」要摸的接线点（清单）

1. `tools/<模块>` 的 `defs()` + 分发分支 → `tools/mod.rs::builtin_defs_for` 与 `dispatch`
2. `engine/agent/tool_names.rs::normalize_fs_tool_name` 的 `KNOWN`（有测试按 `builtin_defs` 反推）
3. `tools/pipeline/tests.rs::READ_ONLY_TOOLS` 或 `MUTATING_TOOLS`（必须二选一，有测试）
4. `tools/tests.rs::dispatch_covers_all_defs` 的期望名清单（**同序**）
5. `prompt/roles/policy.rs::tool_group`（Tavily 归 `Read`；不写就是「动态工具默认放行」）
6. `tools/catalog.rs::group_of`（Tavily 归「网络」）
7. `engine/context/microcompact.rs::COMPACTABLE_TOOLS`（大体积背景数据才加）
8. 用户文档：`docs/CONFIGURATION.md` §6.1 表 + 新小节；`docs/DESIGN-architecture.md` 内置工具行；
   根 `README.md` 目录结构
