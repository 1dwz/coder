# PLAN-locate-tool：`locate_code` —— 主模型的一次调用式代码定位

> 状态：**进行中**（2026-12-28 起草；同日已落：`Purpose::Locate` + 设置页「代码定位」下拉（第 4 步）、
> `locate_code` 工具本体（第 1~3 步，`engine/locate.rs` + 校验器单测 + 反向对照））。
> 尚缺：端到端 A/B 对照（第 7.3 节）与并入 `DESIGN-architecture.md`；执行完毕删本文件。
> 背景与实测依据见 `.coder/memory/代码定位工具.md`。

## 0. 一句话

给主模型增加一个**只读**工具 `locate_code(question, scope?, limit?)`：主模型看到的是「一次搜索」，
后端是一个**独立配置（免费）小模型**在一个一次性子会话里跑的最小工具循环（`search_code` +
受限读取 + 只读 shell），把结果经**服务端校验**后回成一份结构化证据。

## 1. 目标 / 非目标

**目标**

- 主模型 **1 次工具调用**拿到 `文件:行` + 3–8 行片段 + 一句理由，替掉现在的 3–5 轮
  `search_code` → `read_file` → 再 `search_code`。
- 中间噪音不进主上下文（主上下文只多那份 ≤ 12 KB 的结果）。
- 子循环用**免费小模型**（用途 `Locate` 单独绑定），不消耗主对话模型的额度。
- 小模型写的每一条都要过服务端校验（文件存在 / 行号在范围 / 片段真的能对上）。

**非目标（v1 不做）**

- 不做调用图 / 影响面（`--callers` 类）——那是索引类工具的事；v1 只答「在哪」。
- 不用向量 / embedding；不动主模型上下文预算与压缩。
- 不把子会话留作持久队友（用完即删）。

## 2. 对外契约（主模型看到的部分）

### 2.1 名字与描述

```
locate_code(question, scope?, limit?)
```

描述（**只写行为，不写实现，不撒谎**）：

> 按描述、符号名或文件名找代码：一次调用返回最可能的 `文件 + 行号范围` + 一句理由
> （只给坐标——正文用 `read_file` 按这个范围读）。
> 支持自然语言描述与精确标识符；可能有延迟（数秒）；结果可能是 `not_found` / `cut`，按 `next` 再查一次。

注意：**不得**在描述里写 "uses a text embedding model" / 「向量检索」——既不是事实，也会把
模型对它的用法限制成「给相似代码」（详见会话记录；模型对矢量搜索的先验会害了它）。

### 2.2 参数

| 参数 | 必填 | 说明 |
|---|---|---|
| `question` | 是 | 要定位什么：一句自然语言，或一个符号名 |
| `scope` | 否 | 相对工作目录的子路径（默认整个工作目录） |
| `limit` | 否 | 返回条数 1..=10，默认 5 |

### 2.3 返回：**提纯坐标包**（工具结果 `output` 里的 JSON 文本）

子 agent 在子会话里做完 search / read / 分析，**只回坐标**——不回大片原文、不回散文：

```json
{
  "status": "found",
  "summary": "错误分类在 model/llm/mod.rs；回复侧在 reply.rs:196 调它",
  "hits": [
    {
      "path": "crates/app/src/model/llm/mod.rs",
      "start": 463,
      "end": 525,
      "symbol": "classify_inband_error",
      "why": "定义处",
      "anchor": "fn classify_inband_error(err: &serde_json::Value) -> LlmError {"
    }
  ],
  "searched": ["search_code: classify_inband", "read_file: mod.rs 458-530"],
  "next": null,
  "rejected": 0,
  "cost": { "rounds": 4, "tool_calls": 9, "ms": 1240, "model": "deepseek-free-flash" }
}
```

- `hits[]` 的键压到 **`path` / `start` / `end` / `symbol` / `why` / `anchor`** 六个；
  **`anchor` 是区间里那一行的原文**（唯一的一段原文，既是给主模型的方向感，也是服务端校验的凭据）。
  **不回 3–8 行 snippet**——主模型要看正文就按 `path:start-end` 用 `read_file` 精确读那几行。
- **合并与去重**：同一文件里相邻/重叠的区间合成一个（`start..end` 取并集）；同一
  `(path,start,end)` 只留一条（`why` 取第一条并补「+N」）。
- `status`：`found` / `not_found` / `cut`（超时或超轮次）/ `error`（未配模型、子 run 失败）。
- `searched`：它真的跑过什么——**`not_found` 时必填**，否则主模型会把「没搜到」当「不存在」。
- `next`：被截断时给下一句可直接粘贴的查询；不许只写「已截断」。
- `rejected`：被校验丢掉几条（告诉主模型「小模型撒过谎」这个事实）。
- 体积：`hits` ≤ `limit`（默认 5、最多 10），整份结果走 `tools/limit.rs::fit_result` 既有裁剪。

## 3. 形态：一次性子会话 + 一次 run（复用队友那套）

每次 `locate_code` 调用：

1. 建 **child session**（`sessions.parent_session_id` = 父会话，title 自动）；
2. 绑定角色 **`researcher`**（只读；已有，不必新造角色）；
3. 建 run 并 `spawn_run`（`engine::agent::spawn_run`），首条 user 消息 = 任务模板（§4）；
4. **有界等待**（默认 60 s）；父 `ctx.cancel` 取消 ⇒ 立刻取消子 run；
5. 取最后一条 assistant 正文 → 解析 JSON → **服务端校验**（§4.2）；
6. **删除 child session**（级联 runs / messages），无论成败。

**为什么不自己写一个进程内 loop**：本仓的 run 链路已有取消 / panic 兜底 / 流式断流续写 /
思考回传 / 上下文溢出 / 事件落库 / 终态摘要一整串，复制一遍必漂移（规则：同一判据只有一处实现）。

**为什么不用 `request_teammate`**：队友是持久名册（有名字、可续接、占 16 名册 / 8 并发），
这个是**一次性、匿名、用完即删**。

**为什么必须有独立会话**：`runs` 上有 `idx_runs_one_active`（每会话至多一个活跃 run），
同会话再开会被数据库拒——是约束不是偏好。

### 3.1 上限与回收

| 维度 | 值 | 超额时 |
|---|---|---|
| 并发 | 每个父会话同时最多 2 个 locate（`MAX_ACTIVE_LOCATE`） | 立刻返回 `ok:false`「已有定位在跑」，**不排队** |
| 时间 | 默认 60 s（`LOCATE_TIMEOUT_SECS`，设置可改） | 取消子 run、删会话、返回 `cut` |
| 轮次 | 子会话内 ≤ `LOCATE_MAX_ROUNDS`（建议 6） | `cut` + `next` |
| 输出 | `limit` ≤ 10；整份结果走 `tools/limit.rs::fit_result`（12 KB） | 既有裁剪 + 续读提示 |
| 回收 | 子会话用完即删（含失败路径） | 用 scope guard / `defer` 写法保证删 |

### 3.2 子会话用「免费小模型」

- 新增 `Purpose::Locate`：`settings::resolve_model(db, Purpose::Locate)` + 键
  `llm_locate_model` + `purpose_views` 一行 + 设置页 `purposeLabel`/`purposeField` 两处
  （漏一处就是「配了不生效」——见 `.coder/memory/模型配置与用途绑定.md`）。
- 解析链：`llm_locate_model` → **空就不回落主对话模型**（避免用贵的）→ 工具直接返回
  `status:"error", error:"未绑定定位模型（设置 → 模型 → 用途绑定）"`。
- 小模型 `context_window` 小（8k~32k）⇒ 子会话**只做小切片读取**：`search_code` 的 `context`≤10；
  `read_file` 必带 `start_line/end_line`；单轮工具结果预算按 `context_window/4` 算。
- 免费额度：429/5xx 走 `llm-响应与重试` 的现成重试；**429 超阈值直接放弃**（不重试），返回 `error`+
  原因，避免主模型卡在等一个被限流的小模型上。
- 思考等级：对 `Locate` 固定「关闭」（`thinking::Plan` 的 `Off`），不探思考。

## 4. 子会话的提示词与校验

### 4.1 任务模板（首条 user 消息）

1. 「你只做定位，**不改任何文件**。」
2. 「先用 `search_code` 找候选；用 `read_file`（带 `start_line/end_line`）确认；最多 N 轮 / 最多 M 次工具调用。」
3. 「最后**只**回一个 JSON（schema 附后），不要散文。」

system 走正常装配（base 规则 + `researcher` 角色）；**子会话里不下发 `locate_code` 自身**
（`ctx.subagent_depth == 0` 才可见）；子会话拿不到队友工具。

### 4.2 服务端校验（不可省）

对每条 `hit`：

- `path` 相对 cwd 且文件存在；
- `1 <= start <= end <= 文件行数`；
- `anchor` 能在该区间找到（空白规范化后比对）；
- 给了 `symbol` ⇒ 该区间真的出现该符号（否则置 null 或丢条）。

校验不过 ⇒ 丢掉该条并 `rejected += 1`；整份 JSON 解析失败 ⇒ `status:"error"` + 原文（截断）带回来。
**小模型会编行号**，这一步是把「概率」变「可查」的唯一地方。

## 5. 与现有构件的关系（到底要改哪）

| 要做的事 | 落点 |
|---|---|
| 工具定义 | 新增 `crates/app/src/tools/locate.rs`（`def()` + `run(ctx, args)`） |
| 分发分支 | `tools/mod.rs::dispatch` 加 `"locate_code" => locate::run(ctx, args).await` |
| 注册 | `tools/mod.rs::builtin_defs()` 链上 `chain(once(locate::def()))` |
| 深度门 | 执行处判 `ctx.subagent_depth == 0`；下发侧看 `tools/assembly.rs` |
| 工具名一致性 | `engine/agent/tool_names.rs`（护栏：与 `builtin_defs()` 一致） |
| 描述守卫 | `tools/desc_tests.rs`（必填项、不得出现实现字样） |
| 新引擎模块 | 新增 `engine/locate.rs`：建子会话 / 跑 run / 有界等待 / 取结论 / 删会话 |
| 模型用途 | `settings` 的 `Purpose` 枚举 + `llm_locate_model` + `purpose_views` + 设置页两处 |
| 前端工具卡 | `frontend/src/features/chat/ToolCard.tsx` 加 `locate_code: { icon, verb }` |
| 文档 | 本 PLAN 已在 `docs/README.md` 登记 |

## 6. 观测

- 每次调用一行 `tracing::info!`：`locate status=… rounds=… tool_calls=… ms=… model=… rejected=…`
- 返回 JSON 里的 `cost` 字段（主模型能看到）
- 子 run 的 `run_events` 照常落；子会话删除后不留痕。

## 7. 验证计划（每条都要反向对照）

1. **校验器**（纯函数单测）：合法通过；行号越界 / 文件不存在 / 片段不符 → 丢弃并计数。
   反向对照：把校验去掉，该用例必须红。
2. **边界**：`limit` 钳位；超时 ⇒ `cut`；父取消 ⇒ 子 run 也取消；`subagent_depth > 0` 时工具不可见。
3. **端到端**（本仓 10 个已知答案的问题；复用 3 个现成的：`classify_inband_error`、
   `SUMMARY_PROMPT`、`INSERT INTO messages`）：A 组直接 `search_code`+`read_file`；B 组走
   `locate_code`。记录：正确率 / 主模型轮次 / 主上下文新增 token / 端到端延迟。
4. **回归**：`cargo test -p app --lib tools::`、`engine::`；`pwsh ./check.ps1`。
5. **上线冒烟**：一次真实任务用 `locate_code` 完成定位 → 改，确认 `status=done`。

## 8. 分步落地（每步独立可验、可回滚）

| 步 | 做什么 | 验收 |
|---|---|---|
| 1 | `locate_code` 定义 + 空实现（恒返回 `status:"error","未实现"`）+ 描述测试 | `cargo test -p app --lib tools::` 绿；模型能看到工具 |
| 2 | 校验器 + 单测（含反向对照） | §7.1 全绿 |
| 3 | `engine/locate.rs`：子会话 + run + 等待 + 删会话 | 手调 1 次拿到合法 JSON 或 `cut` |
| 4 | `Purpose::Locate` + 设置页用途绑定 | `GET /api/settings` 出现「定位模型」；绑定后跑通，不绑定时如实报错 |
| 5 | 小流量：加一条路由规则（「找代码先调 locate_code」） | 一次真实任务；对比 A/B 轮次 |
| 6 | 并入 `DESIGN-architecture.md`，删本 PLAN | 文档登记一致 |

## 9. 回滚

- 开关：`CODER_LOCATE=0` ⇒ 不挂 `locate_code` 定义（恢复只有 `search_code`）。
- 代码：每步一个提交，单步 `git revert`。
- 数据：子会话用完即删，没有要清的数据。

## 10. 待定问题

- 免费模型的 429 / 限速把子循环卡住 ⇒ 已定「429 立刻放弃」，阈值待实测后再调。
- 子会话是否需要保留 N 分钟供调试（像 `get_teammate_transcript` 那样）——还是立刻删。
- 一次允许多个 question？v1 只允许 1 个。
- v2：后端可选接 ripwire 的 `--defs/--callers`（确定性索引）而不只用 `search_code`。
