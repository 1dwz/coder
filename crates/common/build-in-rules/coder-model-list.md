---
name: 模型列表维护
description: 用户要增删改宿主的模型列表、换默认模型、或说「列表里没有这个模型」时读（住 data.db 的 settings 表，不是 Models 目录）
alwaysApply: false
---
# 模型列表维护

「模型列表」= 界面上能选的**上游模型配置**（名称、base URL、Key、上下文与输出上限、思考等级）。
它**不是** `<数据目录>/Models/` 下的角色预设（那是 `GET /api/models`，见 `coder-config-facts.md` §3）。
两者常被混为一谈，认错就会改错地方。

## 1. 它住哪

- 数据库：`<数据目录>/data.db`（校验先读 `%APPDATA%\coder\data.db`；`CODER_DATA_DIR` 可覆盖）的
  `settings` 表，两个键：
  - `llm_models`：JSON **数组**，每个元素是一条模型配置。
  - `llm_active`：默认模型名（空串 = 未设置）。
- 每条配置的字段（`crates/app/src/settings/mod.rs::ModelCfg`，多写忽略、缺失走缺省）：
  `name`（列表里显示的唯一名）、`base_url`、`api_key`、`model`（上游模型 id，**大小写敏感**）、
  `context_window`、`max_tokens`、`vision`、`turn_budget_limits`、
  `thinking_level` / `thinking_map` / `thinking_format` / `effort_mode`。

## 2. 正确改法（按优先级）

1. **走设置页或 `PUT /api/settings`**：请求体带 `llm_models`（可选 `llm_active`）。
   服务端 `settings::save_models` 会归一化，并遵守默认模型规则——这是**唯一推荐入口**。
2. **确需直接改库时**：先把 `data.db`（连 `-wal` / `-shm`）复制到 `.tmp/` 再改副本用于验证；
   线上库**不删除、不移动**（回滚点）。`sqlite3` CLI 在无 TTY 的环境里会挂起，改用
   `#[ignore]` 测试或一次性小工具。
3. **改完必须能解析**：`llm_models` 一旦不是合法 JSON 数组，`load_models` 会按「空模型库」
   处理——所有用途同时失效且没有界面提示。写完自己读回来解析一遍。

## 3. 默认模型（别自作主张改）

- 只发 `llm_models`（不带 `llm_active`）时：原默认**仍在**新列表里 → 保留；**不在** → 回落列表第一个。
- 读库失败**不得**被当成「用户没设过」——那会把默认模型重置掉（真实事故：改一个模型的字段，
  默认模型被换、后续回合跑在另一个上游上、额度耗尽）。判据用 `default_model_name_checked` 那种
  会把错误上抛的读法。
- `name` 是唯一键：新增前先确认没有同名条目，否则「改默认」与「按名取模型」都会指到旧的。

## 4. 改完怎么验

1. `GET /api/settings` → `llm_models` 条数、字段与你写的一致；`llm_active` 是预期的那个。
2. `GET /api/health` → `llm` 段没有 `problems`（缺 Key / 缺 base_url 会在这里露出来）。
3. 发一轮真实消息，确认 `status=done` 且模型名与预期一致（配置能读出不等于能跑通）。

## 5. 触发条件（什么时候该读这一页）

- 用户说「加一个模型 / 删掉某个模型 / 换默认模型 / 列表里没有某模型」。
- 用户要改某模型的 `base_url` / `api_key` / `max_tokens` / 上下文窗口 / 思考等级。
- 排查「换了模型但没生效」「模型名对不上」——先分清是**模型列表**还是**角色预设**。