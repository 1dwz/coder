# coder 配置文档

> 文档索引与「docs / `.coder/rules/` / `.coder/memory/` 三者分工」见 [`README.md`](./README.md)。

**章节导航**（新增小节请一并登记本表）：

| § | 主题 |
| --- | --- |
| 1 | LLM 配置（模型来源、用途绑定 §1.1.1、思考等级 §1.1.2、模型编辑界面与目录自动填充 §1.1.3、mock、系统提示词 §1.4、监听地址与局域网鉴权 §1.5） |
| 2 | 上下文压缩（§2.1–2.4，含手动压缩 §2.4）、任务管理（§2.5）、工具图片保留上限（§2.6）、健康读数（§2.7）、运行模式（§2.9，含**默认模式的三层骨架与专属行为要求**、可选的内置 spec-kit 快照）、文件快照与撤销（§2.10）、会话与工作区命名（§2.11）、提示音（§2.12）、**运行中插入与排队（§2.13）** |
| 3 | 无人值守（Autopilot）与 headless CLI |
| 4 | 子代理（Sub-Agent） |
| 5 | 规则系统（Rules，含注入强度（介绍/全量）与目录清单的采集口径 §5.4）、**命令（§5.5，人机双入口的流程指引）**、**记忆库（§5.6，三层：模式/工作区/全局）** |
| 6 | 工具系统（Tools，含用户提问 §6.3、任务结论卡 §6.4） |
| 7 | MCP 与工具插件（外部工具） |
| 8 | 环境变量与数据目录布局 |
| 9 | 构建说明 |
| 10 | 常用故障排查 |

> 编号有缺口（§2.8、§2.9.5 没有对应小节）：那是被移除的功能留下的空号，**不要为了连续而重编号**——
> （§2.4 一度也是空号，后来新增了「手动压缩上下文」小节，现已占用。）
> `.coder/memory/`、`AGENTS.md` 与源码注释都以字面 §号交叉引用本节（例如 §1.5 被
> `frontend/src/uiCopy.test.mjs` 与 `routes/mod.rs` 的注释引用）。新增小节请**补一个未被占用的新号**
> 并登记上面的导航表。

**界面入口的统一口径**（本文各处只写分区名，不再重复描述形态）：设置页是**全屏页面**
（不是弹窗，`position: fixed; inset: 0`），共十个分区，键 → 显示名依次为
`model` 模型、`general` 常规、`goal` 提问与目标、`mcp` MCP 服务器、`plugin` 工具插件、
`modes` 模式、`agents` 子代理、`catalog` 工具与能力、`tasks` 任务监控、`storage` 存储。权威清单在
`frontend/src/settingsModel.js::SETTINGS_GROUPS`，布局契约与验收方法见
`.coder/memory/设置页布局.md`。注意两处高频误写：局域网/技能目录在**「常规」**（不叫「通用」），
任务面板的显示名是**「任务监控」**。历史上曾有「无人值守」分区、侧栏「🧰 工具」弹窗
与「项目工具开关」分区，三者都已删除（`modes` 是**原位替换** `tools`，分区总数不变），
别再按旧名去找入口。

Windows AI 编程服务器（Rust + axum + SQLite）。本文档覆盖 LLM 配置、上下文压缩、无人值守（Autopilot）、子代理（Sub-Agent）、工具系统、MCP 与 HTTP 插件、规则、环境变量与构建说明。

---

## 1. LLM 配置

### 1.1 配置来源

模型配置持久化在 SQLite（`<data_dir>/data.db`）的 `settings` 表中：

| key | 说明 |
| --- | --- |
| `llm_models` | JSON 数组，全部模型配置（`ModelCfg`） |
| `llm_active` | **默认模型**名（对应 `llm_models[].name`） |
| `subagent_models` | 子代理模型：`{"default": "<名>", "types": {"<子代理类型>": "<名>"}}`；**空串 = 不覆盖、跟随上一层** |
| `skills_dir` | 技能目录（默认 `<数据目录>/skills`，即 `%APPDATA%\coder\skills`） |

> 兼容旧版单模型字段：`llm_models` 缺失时会从 `llm_base_url` / `llm_api_key` / `llm_model` 合成；保存时也会反向同步旧字段。

### 1.1.1 模型「用途」——谁在用哪个模型

同一个模型库被**多个用途**共用，每个用途一条**显式解析链**，全部收敛在
`settings::resolve_model`（唯一实现）：

| 用途 | 解析链（从左到右优先） |
| --- | --- |
| 主对话 | 会话级指定（`session_models`）→ **默认模型**（`llm_active`）→ 首个可用模型 |
| 子代理 | 类型专属（`subagent_models.types[类型]`）→ 子代理默认（`subagent_models.default`）→ **父会话级指定** → 默认模型 → 首个可用模型 |

- **子代理链里的「父会话级指定」是有意加的**：子代理跑在独立子会话里，而子会话在
  `session_models` 没有条目，所以历史实现下「父会话选了模型 X、子代理却用默认模型」——
  用户无法解释。纳入链条后默认行为是「子代理与父会话一致」，而前两层让「让探索类子代理
  用便宜模型」变成显式配置。
- **解析不报错，失效要可见**：候选模型被删/改名/未启用（`base_url` 为空）时**跳过并继续下一层**，
  同时把「哪个绑定没生效」记进 `GET /api/settings` 的 `model_purposes[].problems`，
  设置页会把它列成「失效引用」并提供逐条清除。

### 1.1.3 模型编辑界面：列表 + 两个弹窗（改完就落盘）

设置页「模型」分区（键 `model`）分三块：**用途绑定**（每用途一个下拉 + 右侧「→ 实际生效」）→
**模型库**（一行一个模型的摘要列表，行上有「修改 / 删除」）→ **失效引用**（逐条可清除）。

新增与修改是**两个**弹窗，各管一件事：

- **新增**：头部「＋ 添加模型」开两步向导（第 1 步问「连哪个上游」：Base URL / Key / Model ID；
  第 2 步问「能做什么」：名称、上下文窗口、最大输出、能力、思考强度）。
- **修改**：模型行上点「修改」开一张能改的表单，底部三个动作：`取消` / `设为默认` / `保存修改`。
  弹窗里的改动**只活在弹窗自己的草稿里**，点「保存修改」才写入；取消（或点遮罩、✕）等于没发生。

**最大输出（`max_tokens`）**：常用档位下拉 + 数字输入（与「上下文窗口」同一形态）。
`0` = 不发送该字段、由上游决定，且它**列在档位里**（写作「上游默认」）而不是当成「自定义」——
它是默认行为，藏起来会让人以为「没设」。

**同名 Model ID 靠上游主机区分**：列表里同一个 `model` 出现多次时，模型卡头会多显示一段
上游地址（`host:port`）；其余卡不显示。例如本机有两个 `deepseek-v4.1-flash`，唯一区别是网关
端口，不显示地址时两行完全相同，点「修改」前无法确认改的是哪一个。

**弹窗里候选列表默认收起**：模型目录一次能匹配十几二十条，展开会盖住要改的能力字段。
头部有「候选 N 条 / 收起候选」按钮切换；「刷新目录」始终可见。

**设置页没有底部保存按钮**：新增/修改之外的操作（用途下拉、失效引用清除、设为默认、删除模型）
都是**操作即写**；「常规」的技能目录与「提问与目标」三个数字在**失焦**时写。
落盘时机与理由见 `.coder/memory/设置页布局.md` 的「改动落盘」一节。
- 标题生成（`title.rs`）跟随**该会话**的默认模型，固定 `max_tokens` 上限。

#### 模型目录自动填充（models.dev）

Model ID 输入框下方是**模型目录候选列表**，数据来自 `https://models.dev/api.json` 的本地缓存：

| 端点 | 说明 |
| --- | --- |
| `GET /api/model-catalog?q=<词>&limit=<n>` | 候选查询。返回 `{ready, updated_at, age_secs, results[]}`；`ready:false` = 缓存还没就绪（首次拉取未完成），**与「查不到这个模型」是两件事**；空 `q` 返回空表（不是全量）；`limit` 缺省 20、上限 50 |
| `POST /api/model-catalog/reload` | 手动刷新（不必等下一轮维护）；失败返回 500 并**保留**现有缓存 |

三条行为约定：

1. **为空自动填、填过就不动**：输入到与目录条目**逐字相等**时自动补上还空着的字段
   （上下文窗口 / 最大输出 / 图片 / 思考强度），Base URL 留空时填本机默认网关
   `http://127.0.0.1:3099/v1`（**不是**供应商官方地址）。用户手改过的字段一律不覆盖。
   唯一的例外是**目录自己刚写进去的值**：可被后一条目录数据纠正（见下条）。
2. **候选列表只是建议**：点一条才写入（Model ID 一定写，其余只补空字段）。同一 id 在目录里
   有上百家供应商、参数并不一致，自动挑一条等于替用户做了他不知道的选择。
3. **逐字相等才自动填**：输入到一半（`glm-5`）不触发——那会让人以为「这个模型就叫 glm-5」。

#### 逐字符输入下的自动填充（易错：真前缀常是另一个真实 id）

Model ID 要逐字符敲，而**一个 id 的真前缀常常本身就是目录里的另一条真实条目**：
`GLM-5` 与 `GLM-5.3` 都是独立条目（实测上下文分别是 202752 与 1000000）。敲到 `GLM-5`
那一刻已逐字相等，旧型号的参数就先写进了草稿；之后敲完 `GLM-5.3` 时，
「只填空字段」会把正确值挡在门外——界面显示 1,000,000 的候选行，进第 2 步却是 202752。

因此自动填充维护一份**记账**（`settingsModel::catalogAutoMark`）：记下「哪些字段是目录写的、
写的是什么值」。判据从「字段是不是空的」变成「空 **或** 当前值仍等于上次目录写入的那个值」，
于是目录写的值可被纠正、用户改过的值仍然一个都不动。三条推论：

- 用户一旦手改过某字段，该字段立即从记账里摘掉，后续目录数据不再碰它；
- 编辑弹窗的草稿来自**已保存的配置**（用户定过的值），记账视为空 ⇒ 只补真空字段；
- 点候选行与自动填充共用同一份记账，两条入口不会互相打架。

其它细节：目录条目 `output` 为 0 时不写（0 在 `max_tokens` 里是「上游默认」这种**有语义的值**）；
`effort` 档位由后端归一后前端直接用，本仓不认识的档位名会被 `levelsToSpec` 过滤掉。

缓存落在数据目录的 `model_catalog.json`（整体覆盖写），刷新挂在周期维护任务里
（`REFRESH_SECS` = 24 小时，实际是「每 5 分钟检查一次、每天真下载一次」；失败按
`RETRY_SECS` = 5 分钟重试）；拉取失败**保留**
上一次快照，绝不清空。`/api/health` 的 `catalog` 段给出 `{ok, updated_at, age_secs, models,
raw_total}`，**不参与 `status` 判定**（它只是一份可选的便利数据，离线环境不该因此报红）。

归并口径：同一模型 id 出现在多家供应商时合成一条，上下文/输出取**众数**（平票取较大），
`vision` 取「任一为真」，`reasoning` 取多数，思考档位取并集，`providers` 记家数。


### 1.1.2 思考等级（模型能力 × 发送格式）

设计取舍取自 [earendil-works/pi](https://github.com/earendil-works/pi)（`packages/ai/src/models.ts`
的 `clampThinkingLevel` / `getSupportedThinkingLevels`，`packages/ai/src/api/openai-completions.ts`
的 `thinkingFormat` 分支）。`ModelCfg` 四个字段（都带 `#[serde(default)]`，老库读回即默认值）：

| 字段 | 取值 | 行为 |
| --- | --- | --- |
| `thinking_level` | `""`（默认，不指定）/ `off` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max` | 空串→**不发任何思考参数**（跟随上游默认）；否则按能力收敛后按格式发送 |
| `thinking_map` | `""`（未声明）/ `low,high,max` / `low=low1,max` | 该模型支持哪些等级；未声明默认除 `xhigh` / `max` 外全部可用；非空即白名单（`-` 显式声明不支持） |
| `thinking_format` | `auto`（默认）/ `openai` / `openrouter` / `deepseek` / `together` / `zai` / `qwen` / `string-thinking` / `chat-template` | 思考参数字段写哪种；`auto` 按 `base_url` 与**模型 id** 探测 |
| `effort_mode` | `auto`（默认）/ `on` / `off` | 是否发送 `reasoning_effort`；`auto` 避开已知不认它的上游（z.ai / GLM / x.ai / moonshot / kimi / together） |

四条硬规则：

1. **等级是单一维度**，不再是「开关 + 等级」两个字段（后者天然产生「等级有值但开关是 off」这种
   必须靠约定排除的组合，也表达不了「这个模型不支持 xhigh」）。旧字段会被
   `settings::migrate_legacy_thinking` 迁移一次：旧 `thinking=off` → 新 `off` 等级；
   旧 `on` + `thinking_effort=X` → 新 `X`。迁移后旧键不再写回（`skip_serializing`）。
2. **等级先按模型能力收敛**（`thinking::clamp_level`）：请求 `max` 而模型只声明到 `high` 时发
   `high`；先向上找最近的更高等级，再向下找，都没有则 `off`。
3. **关闭思考必须发关闭形态**（`thinking.type=disabled` / `reasoning.effort="none"` /
   `enable_thinking=false` / `chat_template_kwargs.enable_thinking=false`），否则等于「跟随上游默认」。
   `openai` 与 `string-thinking` 两种格式**没有**公认的关闭值，只在 `thinking_map` 显式写了
   `off=值` 时才发（凭空发 `reasoning_effort: "off"` 对多数上游是非法值）。
4. **不发任何思考预算**。`budget_tokens` / `thinking_budget` / `thinking_token_budget`
   那一套是旧玩法，已整套移除：发一个被静默忽略的字段只会让人以为它生效了。

**为什么「不指定」是不发参数**：2026-10-04 对本机 OpenAI 兼容网关逐参数真打实测——

- `thinking.type=disabled` **生效**（reasoning 帧 74 → 0，reasoning_tokens 300 → 0）；
- `thinking.type=enabled` / `enable_thinking` / `reasoning_effort` / `chat_template_kwargs` /
  `thinking_budget` 全部被**静默忽略**（HTTP 200、无错、无效果）；
- 基线下 `deepseek-v4-pro` / `-flash` / `glm-5.3` 等推理模型**默认就思考**。

因此「不指定」= 不干预才是正确默认；`thinking_format = auto` 对这类网关探测出 `deepseek`
（按模型名命中），于是只发实测有效的 `thinking.type`，不白发 `reasoning_effort`。
**等级是否真的改变上游行为取决于上游**，设置页文案不得写成承诺。

**参数被拒时的降级**（`llm::post_chat_request`）：带思考参数收到 400/422 时，
**去掉思考参数再发一次**（只降一次）；第二次仍失败就返回第二次的错误。
被拒一次即记住（`llm::mark_thinking_rejected`，FIFO 上限 64），后续请求直接按「不发送」构造，
不再每个请求先白撞一次 4xx；保存模型设置会清掉该记忆（重新给一次机会）。
降级状态随 `GET /api/settings` 的 `thinking.degraded` 下发，设置页展示为「思考降级」徽标
（**静默降级必须可见**）。

**另修一处静默丢数据**：部分网关用 `reasoning` 而不是 `reasoning_content` 返回思考，
客户端现在并列解析两者（`StreamDelta`），否则那些模型的思考内容永远为空、
思考块不显示——用户会以为「思考配置没反应」。

`ModelCfg` 字段：

```json
{
  "name": "deepseek-v3",
  "base_url": "https://api.deepseek.com/v1",
  "api_key": "sk-xxxx",
  "model": "deepseek-chat",
  "context_window": 65536,
  "max_tokens": 8192,
  "vision": false,
  "thinking_level": "high",
  "thinking_map": "off,low,medium,high",
  "thinking_format": "auto",
  "effort_mode": "auto"
}
```

- `context_window`：上下文窗口（tokens），`0` = 未设置（不做历史裁剪、不触发自动压缩）
- `max_tokens`：最大输出 tokens，`0` = 未设置（不传给上游）
- `vision`：是否支持图片输入（同时决定 `read_file` 能不能读图，并随系统提示词的环境段告知模型：`- 图片输入：支持 / 不支持`）
- 四个思考字段：见上面 §1.1.2 的表

**会话级模型选择的生效时机**：输入框右下角的模型下拉只作用**当前会话**（`POST /api/sessions/:id/model`）。
运行中的任务**从下一个工具轮起**改用新模型，并同步刷新系统提示词里那段自述事实；同一个工具轮内不换。
因此 `vision`（能否读图）、上下文窗口（压缩阈值）、最大输出与思考档位都随之切换——下一轮起才拿得到
图片，或反过来开始拿不到。轮内已发出的工具调用照常跑完，不被打断。模型未变时系统提示词逐字节不变
（上游前缀缓存不受影响）。

### 1.2 HTTP API 配置示例

```bash
# 保存模型列表并把第一个设为激活模型（llm_active 省略时自动取第一个）
curl -X PUT http://127.0.0.1:7610/api/settings \
  -H "Content-Type: application/json" \
  -d '{
    "llm_models": [
      {
        "name": "deepseek-v3",
        "base_url": "https://api.deepseek.com/v1",
        "api_key": "sk-xxxx",
        "model": "deepseek-chat",
        "context_window": 65536,
        "max_tokens": 8192,
        "vision": false
      }
    ]
  }'

# 仅切换默认模型
curl -X PUT http://127.0.0.1:7610/api/settings \
  -H "Content-Type: application/json" \
  -d '{"llm_active": "deepseek-v3"}'

# 子代理模型：默认用便宜的，探索类用强的；类型值留空 = 不覆盖
curl -X PUT http://127.0.0.1:7610/api/settings \
  -H "Content-Type: application/json" \
  -d '{"subagent_models": {"default": "deepseek-v3", "types": {"explore": "claude-sonnet"}}}'

# 查看当前配置（带 ?cwd= 时会额外列出该工作区的自定义子代理类型）
# 响应含 model_purposes（各用途的生效模型与来源）/ model_references（谁引用了哪个模型）
# / thinking（等级表与格式表，前端不硬编码）
curl http://127.0.0.1:7610/api/settings
```

兼容任意 OpenAI 格式的中转/代理：`base_url` 填到 `/v1` 为止（服务自动拼接 `/chat/completions`），支持流式（SSE）与非流式，流式请求自动附带 `stream_options.include_usage` 以获取 token 用量。

> **`PUT /api/settings` 是部分更新**：`SettingsPut` 的每个字段都是 `Option`，**没写的字段不动**。
> 因此不必先 `GET` 再整份回写（那种写法容易把 `api_key` 覆盖成空）。唯一例外是
> `subagent_models`——它是「整份覆盖」语义：省略 = 不动这一项，要清空得显式传空对象。
> 模型字段名集合以 `crates/app/src/settings/mod.rs::ModelCfg` 为准。

### 1.3 mock 模式

未配置任何模型（`llm_models` 为空或激活模型 `base_url` 为空）时，对话进入 **mock 模式**：agent 不调用 LLM，直接返回一条 `[mock 模式] 未配置 LLM…` 的回复（列出会话工作目录与已注册工具），保证服务开箱可跑。

> 注意：无人值守（Autopilot）任务在 mock 模式下会直接判为失败，错误信息为「LLM 未配置，无人值守任务需要先配置模型」——请先完成 1.2 的配置再提交任务。

失败恢复：LLM 调用对可重试错误（网络/超时/429/5xx、**流式响应不完整**，以及网关在 **200 之下**内嵌返回的 `api_error` 等同类上游故障）自动按**固定阶梯重试**：
等待依次为 **3s / 5s / 10s / 60s / 120s / 300s**（共 6 次重试，即最多 7 次请求）。

- 单次等待 = `max(阶梯档位, 上游建议)`，并受 **300s 上限**封顶（`llm::MAX_RETRY_WAIT_SECS`）：
  上游说「等 1 小时」也不能把「停止」按钮卡成 1 小时。
- 上游建议取自 **`Retry-After` 家族**三个头，按**最早到期**取一个：`Retry-After`（秒数或 HTTP-date）、
  `x-ratelimit-reset-after`（相对秒，向上取整）、`x-ratelimit-reset`（epoch 秒）。
  **429 与 5xx 一视同仁**（旧实现只在 429 时保留该值，503+`Retry-After` 被静默丢掉）。
- 阶梯表本身就是次数来源（`llm::RETRY_DELAYS_SECS` 的长度），不另设常量。
- 重试期间向前端发 `retry` 事件（阶段条显示「第 n/6 次重试，Xs 后重试（原因）」），
  `runs.phase` 同期为 `retrying`。

上下文溢出走压缩恢复（见第 2 节）——它与上述瞬时故障**不共用配额**。

**响应格式兼容阶梯**（异构中转实测形态，判据在 `crates/app/src/llm/mod.rs::parse_reply` / `fallback_events_from_non_sse`）：

| 上游返回 | 处置 |
| --- | --- |
| 200 + **纯文本**（非 JSON 非 SSE） | 当作正文用（这才是「200 + 非 JSON」最可能的真相）；旧行为是 `Parse` → 直接判死 |
| 200 + **网关/代理错误页**（短文本且含 `bad gateway` / `<html` / `cloudflare` 等特征） | 归 `Server`（可重试），**不得**当正文——否则模型会把错误页当用户输入来回答 |
| 200 + **SSE 正文**（无视 `stream:false`） | 按 `data:` 行折叠出回复（流式/非流式共用 `chunk_to_events`） |
| 200 + **信封形状**（`{"data":{choices…}}` / `{"result":…}` / `{"response":…}`） | 拆一层后重解析（直接解析会「成功」得到 `choices: []`，故先看解出内容没） |
| 200 + `choices[].text`（旧版 text-completions） | 取为正文 |
| 200 + **空体** | 归 `Server`（可重试），不得当成「模型回了空消息」 |
| 200 + 乱码/二进制 | 归 `Parse`（可读率 < 0.8，重试没用） |
| 流式请求收到**完整 JSON / 纯文本**（网关无视 `stream:true`） | 拆成等价事件序列下发（正文 → tool_calls → finish_reason → usage → Done），请求侧仍照常发 `stream:true` |

所有片段在上报前脱敏（`redact_secrets`）并截断——错误文本会落库并注入后续每轮请求。

**流式「说完了没」的判据**（`llm::StreamProgress`）：连接关闭**不等于**上游说完了。
只有拿到协议层结束信号（`finish_reason` **或** `[DONE]`，两者任一即可——大量网关只发其一）才算完成；
否则先投递 `LlmError::Incomplete`（可重试）再关闭通道。旧实现无条件补一个 `Done`，
于是半截正文被当成「模型说完了」写进历史——这正是「输出一半就没有了」的根因。

中断后的补救在 `agent::stream_round`，按**已收到多少内容**分两种（两者都记 `RecoveryBudget` 的
不同计数、都有硬上限，禁止无穷重试）：

- **什么都没收到**（含首包前断开）：重发本轮流，零代价。
- **已收到部分输出**：**不重发**（前半段已逐 token 转发前端并落了事件，重发会让同一段文字
  在界面上出现第二遍——`block_delta` 是追加语义）。改为把半截内容留在上下文里、插一条续写
  提示（`STREAM_BREAK_HINT`），让模型接着写；交付与落库的正文是「半截 + 续写」**拼接后的全文**
  （否则刷新后正文从中间开始）。

**只输出思考、没有正文**（推理模型把预算花在思考上，或上游在思考阶段收尾）：不能当「空轮」——
追问文案是 `REASONING_ONLY_HINT`（明确告诉它「思考已收到，现在要正文」），
旧文案「你没有输出任何内容」与模型看到的事实不符，往往追问后仍不写正文。
追问次数用尽的三种情形（截断 / 只思考 / 未 finish）一律**以 error 收尾并写明原因**，
不得落到「按完成结束」那一支（那会把半截或空内容当交付物）。

### 1.4 系统提示词结构

**system 消息 = 该模式的完整提示词**（宿主不做分节拼接）。每个模式 = 一个独立智能体：
切模式即换 system。子代理同理——**类型指令 = 子代理的 system 全文**。

```
system 消息 =
├─ 系统指令   该模式 / 该子代理类型提示词的第一部分：角色定义（后两部分由宿主接在正文之后）
├─ AGENTS.md  工作区根，存在即全文注入
├─ 内置规则   crates/app/resources/rules/*.md（include_str! 内嵌，按各自 frontmatter 区分注入）
└─ 工作区规则 <工作区>/.coder/rules/*（按各条 frontmatter 决定注入强度）
```


- **首轮上下文段**（`ContextBuilder::build_context`，作为**首轮 user 消息**注入一次、落库
  `kind='context'`）：**可用技能清单** + **可按需加载的 MCP 服务器清单** + **spec-kit 参考快照**
  + **工作区目录不存在提示**。
  曾经的「子代理协作 / MCP 连接状态 / 工具插件 / 工作区记忆」四段**已整份移除**。
  MCP 清单（2026-10-11 新增）只列「已启用且当前未连接」的 server，是 `lazy` 按需加载的入口：
  它的工具不预先下发，模型据此调 `mcp_reconnect` 取用。两道门都过才注入——`external` 为真，
  且 `mcp_reconnect` 真的可用（只读模式把它当写类工具拒掉，判据走 `Pipeline`）。
  spec-kit 段同理有两道门：**本轮那份指令模板里出现过 `spec-kit`**（内置默认模式已不再引用它，因此默认模式拿不到这一段；只有自定义模式 / 子代理类型在自己的指令里写了引用才会命中）
  且 `read_file` 真的可用。判据读**指令模板**、不读渲染后的
  system——后者含共享的项目上下文，工作区里任何一句提到 `spec-kit` 都会误点亮这道门（实测过）。
  段文给的是快照在本机的路径与逐阶段细则清单，见 §2.9「spec-kit 快照（规范驱动开发 SDD）」。
- 工作区根目录清单**不在文字段里**：注入为一次 `list_dir` 的**工具调用 + 结果**（落库
  `kind='workspace_files'`，只在首轮注入一次），详见 §5.4。
- `CONTEXT_BUDGET_CHARS = 0` 表示首轮动态上下文不做总字符裁剪。

#### 1.4.1 内置系统指令（模板文件）

`crates/app/resources/` 下的**模板文件**是系统指令的**唯一来源**，`include_str!` 编译期内嵌：

| 文件 | 用途 |
| --- | --- |
| `prompt/mode/{default,minimal,plan}.md` | 三个内置模式的**提示词**（角色声明 + 模式专属规则；`modes::builtin` 取为 `Mode::prompt`） |
| `prompt/agent/{general,explore}.md` | 两个内置子代理类型的**提示词**（角色 + 类型专属规则） |
| `rules/working-principles.md` | 内置规则：通用行事准则（`inject: full`，所有模式共享） |
| `rules/engineering-facts.md` | 内置规则：工程事实现行值（`inject: full`，所有模式共享） |
| `rules/tool-discipline.md` | 内置规则：跨工具调用纪律（`inject: full`） |
| `rules/rule-maintenance.md` | 内置规则：规则与记忆维护纪律（`inject: full`） |
| `rules/how-to-write-mode.md` | 内置规则：如何写模式（`inject: index`——只注入介绍行，正文按需读取） |
| `rules/how-to-write-agent.md` | 内置规则：如何写子代理（`inject: index`） |
| `speckit/**` | **内置 spec-kit 快照**：规范驱动开发（SDD）流程用的模板与操作细则（不在 system 里逐字下发，由首轮上下文给出路径后按需读取，见 §2.9）；`speckit/commands/*.md` 同时是**命令机制**的内置载体（见 §5.5）。**默认模式已不再引用它**，因此只有自定义模式 / 子代理类型的指令里写了 `spec-kit` 才会注入这段 |

- **内置规则与工作区规则同一套 frontmatter**（`name` / `description` / `inject`）：标 `full` 的
  正文进系统提示词；缺省 `index` 的只出现介绍行，正文由 `rules::materialize_builtin_rules` 在
  **启动时落盘**到 `<数据目录>/builtin-rules/*.md`（幂等覆盖写），模型按提示词里给的路径
  `read_file` 取全文。落盘副本**不承接用户修改**（下次启动被覆盖回去）。

- **改文案 = 改模板文件**：`cargo` 跟踪该文件、改动自动触发重编，不存在「改了 md 忘了重建」。
- **工具专属规则下沉到工具 `description`**：`update_plan` / `finish_task` / `spawn_subagent` /
  `run_command` 等的专属纪律写在各自 `ToolDef.description`（随请求 `tools` 字段原生下发）。
- 契约由测试守（`prompt_render.rs`）：内置模板与规则**非空、无反斜杠、无时间词**；
  三个内置模式提示词都含两个占位符。跨载体重复由 `frontend/src/instructionDedup.test.mjs` 守着
  （内置提示词组内**有意不比较**——共享内容由内置规则承载）。
- **共享部分只放内置规则**：通用行事准则、工程事实、跨工具纪律、规则/记忆维护纪律都在
  `resources/rules/*.md`；模式/类型提示词只写**角色声明 + 该模式专属规则**（环境与项目上下文由宿主接在正文之后，不必手抄）。
  改所有模式共享的内容时改内置规则，不要往各模式文件里复制一份。

**身份与追加段**（向后兼容，仅默认模式）：

- `.coder/system.md`（**最高优先** → `.pi/system.md` → 全局 `<数据目录>/system.md` 兜底）作为
  默认模式提示词的**前置内容**（追加在默认提示词之前）。
- `.coder/system_append.md`（→ `.pi/system_append.md` → 全局兜底）作为默认模式提示词的**末尾追加**。
  见 `agent::mode_template`。其它模式不受影响。

---

## 1.5 监听地址与局域网访问鉴权

| 项 | 值 |
|---|---|
| 默认监听 | `127.0.0.1:7610`（仅本机；端口可用 `CODER_PORT` 改） |
| 开启局域网 | 设置 → 常规 → 启用局域网访问（`lan_enabled=1`），绑定 `0.0.0.0:7610` |
| 生效方式 | **即时**（最迟 2 秒内换监听器，无需重启）；同时自动同步 Windows 防火墙入站规则 |
| 非本机访问 | 必须出示**访问口令**（见下） |

### 工作目录**不是**沙箱

界面上让你为任务选一个工作区（`sessions.cwd`），它决定的是**相对路径的基准**与
`run_command` 的**起始目录**，不是权限边界：

- `read_file` / `write_file` / `edit_file` / `list_dir` 接受绝对路径并**原样使用**
  （`crates/app/src/tools/fs/mod.rs` 顶部就写着「不做路径沙箱限制」）；
- `run_command` 是 shell，`cd` 出去、或用绝对路径都拦不住；
- 一切读写都按**服务器进程那个账户**的权限发生。本机跑的就是管理员账户，所以
  「选一个窄一点的工作目录」约束不了 agent 能碰什么，只约束它默认在哪儿干活。

要真边界就得给进程换账户（受限本地账户 / 容器 / 单独虚拟机），这不是本服务器的能力。
因此把服务开到局域网时，**唯一的安全措施是访问口令**（见下）+ 你自己的信任判断：
拿到口令的设备等价于拿到这台机器的命令行。


### 访问口令

`lan_enabled` 打开后，同网段任何设备都能访问这套 API，而 agent 的 `run_command` 是以
服务器进程身份执行任意命令的。因此**所有非回环来源**都必须先出示口令：

- 口令在**进程启动时**生成并写入 `settings.lan_token`（32 位十六进制，系统 CSPRNG），
  重启后保持不变。
- 查看/复制/重新生成：**设置 → 常规 → 局域网访问卡片**。
- 提交方式二选一：
  - 浏览器：首次会被挡住，界面弹出口令输入框 → `POST /api/auth` → 下发
    `coder_session` 会话 Cookie（此后自动携带，`EventSource` 也生效）。
  - 脚本 / API 客户端：`Authorization: Bearer <口令>`。

```bash
# 从另一台设备调用 API
curl -H "Authorization: Bearer <口令>" http://192.168.1.5:7610/api/sessions
```

#### 手机扫码登录（免手输口令）

设置 → 常规 → 局域网访问卡片里有一张二维码，手机相机扫一下即可：链接形如
`http://192.168.1.5:7610/#t=<口令>`，前端读到后自动 `POST /api/auth` 完成登录并重载页面。

- 口令放在 **URL 哈希**里（`#t=`）而不是查询串：哈希只在浏览器本地，永不发给服务端，
  因此不会进服务端访问日志、`Referer` 或中间代理的请求行；前端读出后立刻用
  `history.replaceState` 抹掉地址栏里那一份（否则会一并写进浏览历史与书签）。
- 本机有多张网卡时卡片里可切换二维码对应的地址（`settings.lan_urls`）。
- 二维码等同于口令：轮换口令后旧码立即失效，此时扫码会落到口令门并提示重新扫码。
- 二维码由前端自己生成（`frontend/src/qr.js`，零依赖，字节模式 / 纠错等级 M / 版本 1..10），
  **不经任何第三方图床**——口令不能寄给外人。

口径与边界：

- **回环（127.0.0.1 / ::1）永不需要口令**，所以本机浏览器与桌面壳不可能被锁在外面。
- 免鉴权的只有 `/api/auth`（登录入口本身）与非 `/api/` 的静态资源（要能渲染出口令输入框）。
- 「重新生成」会立即让旧口令失效，并把其它已登录设备下线（它们的 Cookie 里是旧值）；
  本机回环不受影响。
- 取不到对端地址时按「需要口令」处理（fail-closed），不会静默放行。

## 2. 上下文压缩（Compaction）

长对话会把上下文窗口撑满。coder 参照 pi 的 compaction 机制实现自动压缩与溢出自恢复。

### 2.1 参数（`CompactionConfig`，内置默认值）

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `reserve_tokens` | 16384 | 为 LLM 响应预留的 token 数 |
| `keep_recent_tokens` | 20000 | 压缩时保留的近期消息 token 预算 |
| `enabled` | true | 是否启用自动压缩 |

> 当前版本使用内置默认值，暂未暴露到 settings API。token 数为启发式估算（字符数/2 + 每条固定开销 4），与真实 tokenizer 存在 ±30% 级别误差。

### 2.2 触发条件与流程

**触发**：每轮 LLM 调用前检查 `context_tokens > context_window - reserve_tokens`（即 `needs_compaction`）。仅当模型 `context_window > 0` 且 `enabled=true` 时可能触发；`context_window=0` 表示不限窗口，永不触发。

> **小窗口地板**（反直觉，容易配错）：当 `reserve_tokens > context_window × 15%` 时
> （典型误配：8K 窗口的模型配默认 16384 预留），朴素公式 `window - reserve` 会塌到 0，
> 于是**任何内容都触发压缩**、压完还超、每轮空转。此时触发预算改取地板值
> `context_window × 85%`（实现：`context/mod.rs::trigger_budget`，`needs_compaction` 与
> 统计共用同一口径）。也就是说**小窗口模型上 `reserve_tokens` 实际不起作用**，
> 触发点恒为窗口的 85%；想让它在更早的位置触发，得把 `reserve_tokens` 调到窗口 15% 以内。

**压缩流程**：

1. 首部 system 消息原样保留；
2. 从尾部按「消息组」回退累积，保留约 `keep_recent_tokens` 的近期完整组——assistant（带 tool_calls）与其后所有 tool 消息视为一组，**绝不在组中间切开**，最近一组无条件保留；
3. 被裁掉的早期消息序列化为标注文本，交给 LLM 按 `SUMMARY_PROMPT` 的六节结构（原始任务/已完成操作/涉及文件/错误与修复/当前状态/下一步待办）生成结构化摘要；
4. 新消息序列 = `[system, 摘要消息, 保留的近期组]`；
5. 极端情况兜底：摘要后仍超预算时，执行一次无 LLM 硬裁剪保证确定上界。

**摘要持久化**：压缩成功后，摘要以 `role="summary"` 的消息入库（`content` 为紧凑 JSON）：

```json
{"summary": "……", "tokens_before": 52000, "tokens_after": 21000, "dropped_count": 37}
```

历史重建（新开请求/刷新页面后再对话）时，`role="summary"` 的消息被解析回摘要 user 消息，置于最前、紧跟 system。

**降级**：摘要 LLM 调用失败时，自动降级为 `trim_hard` 硬裁剪（无 LLM，按窗口预算 `context_window × 3/4` 直接丢弃早期消息，同样保持消息组完整），并记录 warn 日志。

### 2.3 溢出自恢复

上游返回 `400` 且报文命中溢出关键词（"context length"、"maximum context" 等）时分类为 `LlmError::Overflow`；流式中断错误同样处理：

1. **强制压缩**（忽略阈值判断）；
2. 压缩成功 → 摘要入库、用压缩后的消息**重试本轮调用**；压缩失败 → 硬裁剪后重试；
3. 整轮对话内**仅重试一次**（配额标记 `RecoveryBudget::compact_used`），再次失败则向前端发送 error 事件并终止。

> 注意：**流式响应不完整**（`LlmError::Incomplete`）**不走压缩**（见 §1.3）。
> 它要么重发（无输出时）要么续写（有半截输出时），压缩既无助于传输层故障、还会改历史。

**恢复动作按错误分类分三档**（`LlmError::recovery()`，`agent::try_recover` 的唯一判据）：

| 档 | 触发错误 | 动作 |
| --- | --- | --- |
| `Compact` | `Overflow` | 强制压缩后重试（压缩失败降级为硬裁剪） |
| `RetryAsIs` | `Network` / `Timeout` / `RateLimit` / `Server` / `Incomplete` | **不压缩**，原样重试一次 |
| `GiveUp` | `Auth` / `Parse` / `Upstream` | 直接如实报 error 事件，不重试 |

> `Incomplete`（流式响应不完整）走 `RetryAsIs` 是在**什么都没收到**时；已收到部分输出时
> 不重发而走续写（见 §1.3 的流式判据），配额与抖动重试分开计（`RecoveryBudget::stream_continues`，
> 上限 `agent::MAX_STREAM_CONTINUES`）。

**`Server` 有两个来源，`Upstream` 只有一个**：网关既会用 HTTP 5xx 表达故障，也会
**在 200 之下**回 `{"error":{"type":"api_error",…}}`（中转网关把上游抖动包装成内嵌错误的常见做法）。
后者与 5xx 同源，因此同样归入 `Server` → 退避重试；`invalid_request_error` 这类
「请求本身不合法」仍留在 `Upstream`（重试必然还是同一个错）。判据只有一份
（`llm::classify_inband_error`），流式与非流式共用 —— 两条路径对同一个上游故障给出不同结论，
就会出现「对话会重试、摘要调用直接判死」这种没法解释的差异。
溢出关键词的优先级高于内嵌 code：部分网关把溢出也报成 `api_error`，判成 `Server` 只会原地重试。

> 同一份判据背后还有第二条硬要求：**HTTP 200 但既没有 `choices` 也没有 `error`** 的响应
> 不得被解析成「模型回了个空消息」（`choices` 是 `#[serde(default)]`，少写这一条就会静默成功，
> 任务看起来「正常结束」却什么都没有）。这类上游违约按瞬时故障报错。
> 同理：**200 + 非 JSON 正文**不一律报 `Parse`（那会让一次本可恢复的请求变成任务失败），
> 按兼容阶梯处理（纯文本当正文 / 错误页归 `Server` / SSE 正文折叠 / 拆信封，见 §1.3）。
> 护栏：`llm::tests::内嵌api_error在真实重试循环里被救回`（真 axum mock 网关 + 真 `chat_with_retry`，
> 断言的是**请求次数**：抖一次=2 次请求，请求不合法=1 次请求）；
> `llm::tests::真实重试循环里纯文本直接当正文`、`llm::tests::流式无结束信号时上报不完整`
> （后者的反向对照：把「无结束信号就报 `Incomplete`」改回「无条件补 `Done`」→ 用例即红）。

> 为什么必须有第三档：曾经 `try_recover` 对**任何**终态错误都执行第 1–2 步。而强制压缩失败
> 会降级成**落库的硬裁剪**（把历史行标记 `superseded_by`，替换语义），于是「API key 填错」
> 这种与上下文长度毫无关系的故障，会在报错之前永久改掉这个会话的活动上下文 ——
> 重试拿到的还是同一个 401，代价付了、收益为零。护栏：
> `agent::tests::非溢出错误只报错不动上下文`（把实现改回无条件压缩，该用例会红）。
>
> 流式中断后重试，中断前已实时转发给前端的 delta 会随重试重复出现，属可接受的降级表现。

### 2.4 手动压缩上下文（不提交任务也能压）

自动压缩只在**一次 LLM 调用之前**按阈值触发（§2.2），而用户完全有理由在不发任务的时刻压缩：
任务刚结束、上下文已经涨上去但这一轮不打算继续；或者明知接下来要读一大堆文件，先把旧对话收起来。
走 `run_exec` 意味着必须提交一个新任务才能触发压缩——那是把副作用（再跑一轮 agent、可能改文件）
当成「整理上下文」的代价，不成立。因此有独立的入口。

**与自动路径共用实现**：摘要调用与落库分别复用 `compact_with_llm` 与 `commit_compaction`，
所以手动压缩产生的检查点与自动的**逐字节同构**（同一信封、同一 `role="summary"` 行、
同一 `superseded_by` 标记），`load_history` 重建时无法也无需区分来源。
出现第二套压缩实现是这里最容易腐烂的方式：两条路径的信封字段会漂移，
而漂移要到「重启后重建历史」时才暴露。

**三条边界**（实现：`agent/manual_compaction.rs`，护栏：`agent::tests` 里 9 条 `手动压缩*/压不动*/空会话*/预览*/摘要不缩小*/有任务在跑*/未配置模型*/会话不存在*`）：

| 边界 | 为什么 | 被改坏会怎样 |
| --- | --- | --- |
| 会话有活跃任务时**直接拒绝**（`Err`，不是排队） | agent 手里握着一份内存 `messages`/`msg_ids`，此刻在库里标记 superseded 会让内存与 DB 分叉 | 下一轮把已取代的行又发给模型：历史凭空复活 |
| 压不动时返回 `compacted=false` + 原因，**不降级硬裁剪** | 自动路径「压不动就硬裁剪」是对的（它必须继续发请求）；手动路径照搬就成了「用户点一下按钮，早期对话被无声删掉」 | 丢数据，而且界面显示「已压缩」 |
| 摘要调用失败时**一条都不改库** | `apply_compaction` 是单事务；半途而废（历史已标记、摘要没写进去）等于直接丢历史 | 用户以为压好了，实际上下文永久变短且摘要缺失 |

判据用 `Db::session_has_active_run`（查 DB 的 `pending`/`running`），**不依赖内存注册表**：
LAN 上另一台设备提交的任务同样要挡住。

#### HTTP API

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| `GET` | `/api/sessions/:id/compact` | **预览**（只估算、不写入、不调用模型）：`{est_tokens, context_window, auto_threshold_reached, message_count, active_run}` |
| `POST` | `/api/sessions/:id/compact` | 执行压缩：`{compacted, dropped_count, tokens_before, tokens_after, summary_id, reason}` |

两个方法**同一个路径**，只差方法（预览与执行是同一件事的两种强度，拆成两个 URL 会多出两套 404/归属判据）。
`id` 必须 URL 转义——会话 id 里可能含 `/`，不转义就是 404（撤销端踩过，见 `runChanges.test.mjs`）。

错误语义刻意与全局 `server_err` 不同：会话不存在 → **404**；其他拒绝（「有任务正在执行」「未配置模型」）
→ **400 且带原文**。若统一按 500 处理，前端拿到的就是「服务器错误」，
而用户真正需要知道的「等任务结束再压缩」这句话会被抹掉。

`est_tokens` 是**估算**（与 §2.1 同一口径、同一启发式），不是账单数字，所以界面明写「估算」；
写成真实值会让人拿它跟顶栏（真实 usage）对比，然后怀疑顶栏在骗人。
`context_window=0`（未配置/不限窗口）时 `auto_threshold_reached` **恒为 false**——
窗口未知就不得宣称「已到阈值」，否则用户以为不用手动压。没到阈值也**可以**手动压，
所以它是「状态说明」而不是「按钮启用条件」。

#### 前端

输入框按钮区一个 `🗜 压缩上下文` 胶囊（与「只读」开关同款），状态机在 `frontend/src/compactContext.js`
（纯函数、可单测；`compactContext.test.mjs`）。三个并发风险都由 `owner`（发起方会话 id）这**一个**字段挡：

- **连点**：`compactBegin` 在 `phase==='running'` 时原样返回。后端没有去重，
  两次并发摘要会把同一批历史压两遍（第二次的 `superseded_range` 已不含第一次折叠掉的行 → 白烧 token 并多一条检查点）。
- **切会话**：`compactSettled`/`compactRejected` 归属不符即整个丢弃；渲染处再验一次
  （`isCompactNoteForSession`，与 `isUndoForSession` 同一手法），不靠「每个切换路径都记得清」。
- **预览过期**：开新回合时 `compactResetForTurn` 作废一次性反馈与旧估算。

脏响应（缺 `compacted` 字段 / 类型不对 / 数组 / 字符串）一律判**失败**而不是「没压成」：
「没压成」是在断言后端告诉我们它没动历史，而我们根本不知道——不能替后端说一句它没说过的话。

结果那一行（`已折叠 N 条早期消息，估算 180k → 42k` / `没有压缩：<原因>（会话历史未被改动）` /
`压缩失败：<原因>`）**不跟随任务运行状态隐藏**（与撤销说明相反）：压缩是会话级的一次性事实，
新任务开始不会让它变成假话，而失败原因更该一直留到用户看见为止。
失败信息住在 `error` 字段而渲染只有一个位置，所以两处都走 `compactNoteText` 汇成一句话——
只读 `note` 就会让「点了按钮界面毫无反应」成为常态（本项目反复踩过的静默失败形态）。

#### 后端 → 前端的两处通知

| 事件 / 行为 | 解决什么 |
| --- | --- |
| `context_injected`（`ChatEvent::ContextInjected`，带 `message_id`） | 「工作区上下文」卡运行期间不出现、只能 F5。那一行由 agent 在 `run_exec` 开头才落库，而消息列表是提交任务**之前**拿的快照——不发事件，客户端永远不知道库里多了一行 |
| 压缩成功后 `reloadSessionMessages` | 被折叠的行不再可见、多出一条检查点卡，不重拉界面会继续显示已被取代的历史（与 `compacted` 事件同理） |

前端收到 `context_injected` 后重拉并用 `mergeServerHistoryWithInflight` **合并**而不是替换：
直接替换会把正在流式输出的正文气泡抹掉（看起来像输出丢了）；一律拼到末尾会让本轮 user 消息
显示两遍（refetch 里已有一份、本地乐观气泡又算一份）。判据是「按 id 或 user 正文去重后，
只补真正未入库的在飞气泡」；assistant **只按 id 认、不按正文认**（流式中的正文每帧都在变，
按正文去重会误删在飞气泡）。护栏：`contextHistory.test.mjs`。

反直觉的一条：**被取代的上下文段仍算「已注入」**。`has_context_message` 数的是全量
（含 `superseded_by` 非空的行）而不只可见行——一个会话一辈子只注入一条上下文段，
若只数可见行，压缩把那条取代掉之后就会「再注入一次」，用户在历史里看到两遍工作区上下文。

---



## 2.5 任务管理（任务历史 / 重试 / 后台任务）

> 长期目标（Goal）**不在本分区**：它有自己的一节与设计文档（§3.4 /
> [`DESIGN-goal.md`](./DESIGN-goal.md)）。本节描述的是任务管理能力（任务历史 / 重试 / 后台任务）。

### 前端「任务」面板

「⚙ 设置 → 任务」分区，两块内容：

- **任务历史**：按创建时间倒序列出任务（状态徽标 + 单行输入摘要 + 相对时间）。
  可按状态筛选（全部 / 执行中 / 待执行 / 失败 / 已中断 / 已取消 / 已完成，**服务端过滤**）。
  每行可「查看」（切到该任务的会话）；**终态任务显示「重试」**，**非终态显示「取消」**。
- **后台任务**：`run_background` 启动的 shell 进程清单（状态 / 命令 / 耗时），可「终止」（杀整个进程树）。
  面板如实注明：**后台任务仅保存在内存中**，服务重启后列表清空，空列表不等于从未跑过任务。
  任务进终态后宿主会把结果**回注到所属会话**，在对话流里渲染成一张默认折叠的卡片
  （不是气泡，口径见 §2.13 末段）。

顶部显示全局读数「执行中 N · 排队 M」（不受筛选与 limit 影响）。

### HTTP API

> **未知路径的口径**：`/api/*` 下没有注册的路径一律 **404 + `{"error":"接口不存在：/api/…"}`**，
> 不会回前端页面。曾经它返回 **200 + `text/html`**（SPA 回退把所有未匹配路径都接了），
> 于是 `GET /api/runs/<写错的 id>` 看起来像成功，客户端只能从「JSON 解析失败」里猜原因。
> 非 `/api/` 路径仍然回 `index.html`（浏览器刷新前端路由靠它）。
> 注意区分**有意的例外**：已注册的路由按各自契约走，例如 `GET /api/runs/:id/status`
> 对不存在的 run 仍返回 200 + `terminal:true`（前端契约，见 `.coder/memory/代码质量基线.md`）。

| 端点 | 方法 | 说明 |
| --- | --- | --- |
| `/api/runs` | GET | 任务列表。query：`session_id`、`status`（逗号分隔多值）、`limit`（默认 50，夹到 1–200）、`include_subagents`（`1`/`0`/`true`/`false`/`yes`/`no` 均可，默认 false）。返回 `{ runs, limit, stats: { active, queued, active_entries } }`；每条 run 另附 `files_touched` / `undoable`（见下） |
| `/api/runs/:id/retry` | POST | 重试一个**终态**任务：复制其原始输入（正文 + 图片）建新 run。非终态 → 409；不存在 → 404；成功 → 202 `{ run }` |
| `/api/tasks` | GET | 后台任务清单。query：`status`、`limit`（默认 100，夹到 1–500）。返回 `{ tasks, stats: { total, running }, durable: false }` |
| `/api/tasks/:id/cancel` | POST | 终止后台任务（整个进程树），幂等；不存在 → 404 |

```bash
# 最近 20 条失败/被中断的任务
curl "http://127.0.0.1:7610/api/runs?status=error,interrupted&limit=20"

# 重试一个终态任务（复制原始输入新建 run）
curl -X POST http://127.0.0.1:7610/api/runs/<run_id>/retry

# 后台任务清单与终止
curl http://127.0.0.1:7610/api/tasks
curl -X POST http://127.0.0.1:7610/api/tasks/<task_id>/cancel
```

**为何值得注意**：在此之前，任务的读取入口只有「单条」与「会话最新一条」两个，于是
`interrupted` / 已取消 / 已失败的历史任务**写进去就查不到**；后台任务更是完全没有 HTTP 面，
UI 上不可见、也无法终止（点「停止」只取消了 run 的等待，后台进程仍在跑）。

**每条 run 的改动统计**（`files_touched` / `undoable`）来自 `file_snapshots` 的**一次批量查询**
（`WHERE run_id IN (...) GROUP BY run_id`），不是逐条 run 各查一次 —— 面板一页最多 200 条，
N+1 在这里会直接变成 200 次取库锁。三条口径值得写死：

- `files_touched` 数的是**登记条数**，含 `skipped_large` / `failed` 两种占位（它们同样是
  「真的动过手」的证据，只是没镜像成）。
- `undoable` 判据与 `GET /api/runs/:id/changes` **同一份**（`snapshots::is_recoverable`，
  只有 `overwrite` / `create` 算）。只留下占位登记的任务给 0 个可撤销项，但角标仍要显示
  「动过 N 个文件（未镜像）」——否则用户去会话里找不到撤销按钮，会以为功能坏了。
- 统计查失败一律 **500**，不许塌成「没有角标」：`0` 会被界面读成「这条任务没动过文件」
  这样的事实陈述，那是把故障伪装成健康。

面板**只提供统计、不提供旧任务的撤销按钮**：撤销第 N−1 条会把它之后（含第 N 条与用户手工
编辑）的成果一起覆盖掉，那比不撤销更糟。撤销入口只属于会话里「最近一次动过手且已结束」
的那条任务（见 §2.10）。

### 2.6 工具图片的保留上限（磁盘与请求体都有界）

`read_file`（读图片文件）与外部工具（如浏览器截图类 MCP）会把图片作为多模态输入附到会话里，
落库在 `messages.images`（base64 JSON 数组）。**一张全屏截图实测 2.82 MB PNG / 3.75 MB base64**
（1600x900）。这一列因此必须有上界：

- 每个会话只保留最近 **3** 张工具图片（`db::TOOL_IMAGE_KEEP_LAST`）。
- 超出的旧图**只回收 base64**，正文保留并在末尾追加一句
  「（该图片已回收：会话内只保留最近 3 张工具图片。需要这张图请重新执行对应工具。）」——
  人和模型都看得懂图片为什么没了，而不是凭空少一条消息。
- 回收同时作用于**库**与**当前任务的内存上下文**：发给模型的是后者，只清库等于没清。
- **用户上传的图片不在回收范围内**。两者共用 `images` 这一列，区别只在 `messages.kind`：
  工具图片是 `kind='tool_image'`（重拍一张就有），用户上传的没有 kind（丢了就回不来）。
  旧库里既有的工具图片在启动时按正文形状一次性归位，否则新机制碰不到它们。
- 触发时机：写入后立即按会话收敛 + 启动维护 + 每小时周期维护（三处同一判据）。

为什么值得较真：此前这一列完全没有上界，两次截图就把库从 160 KB 撑到 10.4 MB，
而 `/api/health` 的 `messages.bytes` 有意只统计正文，**这笔增长在当时不可观测**。

### 2.7 健康读数

`/api/health` 的相关读数：

| 读数 | 含义 |
| --- | --- |
| `status` | `ok` / `degraded`。**`degraded` 时端点返回 503**，但响应体仍是完整读数 |
| **`degraded_because`** | 触发降级的**判据码**数组（正常时为空数组）：`db_probe_failed` / `integrity_check_failed` / `mcp_failed` / `plugins_failed` / `resident_stalled`。只有一个 `"degraded"` 的报告会让我把性质完全不同的事混成同一条命令：DB 探针失败=数据路径坏了要立刻处理；某个外部 MCP 没连上=少一批工具，进程本身正常（配置指向一个本机不存在的可执行文件时它会**永远**停在 degraded）。**要不要重启进程只取决于这个区分** |
| **`residents.total` / `.omitted` / `.list`** | 常驻后台任务的**存活读数**（周期维护 / MCP 热重载 / 插件热重载 / 局域网监听 / spec-kit 快照自动检查）。每项：`{name, interval_secs, age_secs, panics, last_panic?, stalled}`。存在的理由：这些循环停摆时 HTTP 仍正常响应、`uptime_secs` 照样增长，磁盘却不再被回收、配置改了也不再生效——“活着但不可用”只能靠这条读数看出来。`panics > 0` = 至少有一轮没干成事（已被自愈接住，要看原因就看 `last_panic` 或日志）；`stalled` = 已连续三倍间隔没**成功完成**（阈值 `resident::STALL_TICK_MULTIPLE`，心跳取「成功完成」而非「开始执行」，否则持续 panic 的循环会显示健康）。任一 `stalled` 即降级为 `resident_stalled`。`omitted` 是超上限时的省略数（可能不为 0 时必须报出来，读数面板上“少一行”最容易骗人）。旧版服务器没这个字段时界面显 `—` 且**不**报警 |
| **`mcp.failed_detail` / `plugins.failed_detail`** | 失败条目的 `[{name, error}]`，按名称有序，最多 20 条、原因截到 200 字符（末尾带 `…`）。计数只回答「坏了几个」，**名字才回答得了「坏的是哪一个」**——没有它就得去翻启动日志，而这条读数的存在意义正是不必翻日志。设置页的「存储与运行状态」卡片把它拼进该行提示（`失败的是：xxx`）。旧版服务器没这个字段时界面退回笼统说法，**不**显示成「没有失败项」 |
| `runs.active_entries` | 内存活跃订阅数（长期上涨即 entry 未释放） |
| `runs.queued_total` | 全局待执行队列深度（队列堆积的唯一全局信号） |
| `messages.total` / `.superseded` | 消息行数 / 其中被压缩取代的行数（替换语义，只增不减） |
| `messages.bytes` | 正文与工具结果的字符数合计，**不含图片** |
| **`messages.images_bytes`** | 图片 base64 的字符数合计（见 §2.6）。必须与 `bytes` 分开看 |
| **`snapshots.count` / `.bytes`** | 仍可撤销的文件镜像条数与总字节（见 §2.10）。预算淘汰是静默的，不暴露就分不清「没改过文件」与「可撤销的镜像已被清空」 |
| **`llm.last_call` / `llm.age_secs`** | 最近一次**已结束**的 LLM 调用：`{at_unix_ms, ok, mode, model, attempts, error}`；`null` = 本次进程还没调用过（界面显示 `—`，不得显示成成功或失败）。`mode` 取 `chat`（非流式整次）或 `stream_setup`（**仅**流式建立阶段——正文失败发生在返回通道里，建立成功不等于整轮成功，所以界面写「已连通」）。`attempts` 是**实际发出的请求数**，重试过几次一眼可见。**这条读数不参与 `status` 判定**：它是历史事实，只会被下一次成功盖掉，接进降级判据会让页面在上游早已恢复之后仍长期报红。护栏：`health::tests::最近一次LLM调用进读数但不影响status`。为什么不做主动探测：实测上游 chat 连续报错时 `GET /v1/models` 仍返回 200，探测等于把红说成绿 |
| `db.main_bytes` / `.wal_bytes` / `.wal_dominant` | 物理占用；回收会让它回落，所以容量趋势要看上面两个逻辑读数 |
| **`catalog`** | models.dev 模型目录缓存（设置页自动填充的上游事实源）：`{ok, updated_at, age_secs, models, raw_total}`。`ok:false` = 还没有可用目录（首次拉取未完成），此时 `updated_at`/`age_secs` 为 `null`。**不参与 `status` 判定**：它只是一份可选的便利数据，拉不到时用户手填一样能配好模型，接进降级判据会让离线环境永远报红 |

`status: "degraded"` 的常见成因是 MCP/插件的失败连接数或常驻任务停摆，**不代表数据面故障**——
`db.ok` 与 `db.integrity_ok` 才是。逐条成因看 `degraded_because`。

⚠️ 降级时该端点返回 **HTTP 503**（给外部 watchdog 探测用），但**响应体仍是完整读数**。
消费它的代码不能按「非 2xx 即失败」处理，否则恰恰在服务器最不正常的时候什么都看不到
——设置页的读数就是这么踩到的（`api.js::getHealth` 因此刻意绕开通用封装）。

这些读数现在也在**设置 → 存储**卡片里可见（含每一行的判读，导航徽标只在有项需留意时出现）。
---



## 2.9 运行模式：多模式（模式系统）

每条任务运行在一个**模式**里。模式 = 工具 roster + 只读性 + **是否加载外部扩展** + **系统提示词（角色定义）** + 是否会话锁定。
用途：默认模式用**三层骨架 + 专属行为要求**（角色行 + 干活方式与交付纪律 + 规则注入 + 环境注入，全能力）；**极简**只用文件读写、列目录与执行命令
（且不加载 MCP / 插件 / 技能）。
实现见 `crates/app/src/modes.rs`（模式定义）与 `crates/app/src/run_mode.rs`（解析与判定）。

> **模式只约束主任务，不约束子代理**：子代理的能力边界由**它自己的类型**决定
> （`.coder/agents/<类型名>.md` 的 `tools`，见 §4）。曾有 `subagent_mode` 字段让父模式改派
> 子代理跑哪个模式，**已于 2026-10-09 整份删除**——同一个效果有两个来源时，只有一个真的生效。
> 现在语义是：**父只读时子代理仍能按自己类型里的白名单动手；父全能力也不会让一个只读类型的
> 子代理拿到写类工具**。

请求体中 `mode` 字段的取值：省略/空/`"default"` = 全能力；模式名（如 `"minimal"`）=
该模式；其他（含内部回退 `"plan"`）→ 400。可用模式清单由 **`GET /api/modes?cwd=`**
下发（前端不硬编码；`/api/presets` 保留为兼容别名）。

内置模式（`modes::builtin`）：

| 模式 | read_only | roster（`tools=null` 为全量） | 外部扩展 | 会话锁定 | 提示词要点 |
|---|---|---|---|---|---|
| `default` | false | `null`（全量） | 加载 | 否 | **三层骨架 + 专属行为要求**：角色行 + 干活方式与交付纪律 + `{{project_context}}`（规则注入）+ `{{env}}`（环境注入）；不再内置 SDD 流程（`resources/prompt/mode/default.md`） |
| `minimal` 极简 | false | `read_file` / `write_file` / `edit_file` / `list_dir` / `run_command` / `update_plan` / `finish_task` | **不加载** | **是** | 只用文件读写、列目录与执行命令、轮次尽量少 |
| `plan` 只读 | true | `null`（全量但拒写类） | 加载 | 否 | **内部模式**：宿主在工作区目录丢失时强制套用，不对外提供 |

每个内置模式的 `prompt` = 该模式提示词的**模板文件**（`crates/app/resources/prompt/mode/<名>.md`，
`include_str!` 内嵌）：模板里写了 `{{env}}` / `{{project_context}}`，自定义模式不写时同样由宿主补齐（§1.4）。

**极简的 `read_only` 是 `false`**：它的能力边界完全由 roster 白名单给出，而名单里**含写类与
执行命令**（`write_file` / `edit_file` / `run_command`）——极简能改工作区里的文件、跑本地命令，
只是不能检索、派子代理或碰外部工具。把它标成只读会让名单里的写类工具被 `deny` 掉，
变成「又一个只读模式」。

**`external = false`（极简）：不加载 MCP / 插件 / 技能。** 落地为三件事**同一判据**
（`RunMode::external_at`）：MCP 与插件工具不进下发集合、技能清单与 `use_skill` 不接入、连任务开始时的
`ensure_eager_connected` / `ensure_all_connected` 都跳过（去连一个注定不下发的 server 只会拉起外部进程）。
（原「MCP 连接状态」「工具插件」两个上下文段已随四段移除一并删除。）

**`plan` 为什么转为内部模式**：它的能力（写类全禁）是**宿主自己的回退态**，不是一种「工作方式」——
它由 `RunMode::effective` 在工作区目录不存在时强制套用。此前它在下拉里可选，用户选了它却不知道
真正的起因是目录没了，也无法通过改模式解决。现在：`GET /api/modes` 不列它、提交它 400、
选择器里没有它；只在工作区丢失时由界面常驻提示条说明（`ws-missing-flag`）。
读库路径（`parse_stored`）**仍解析得到它**，使排队 / 重试 / 重启恢复的历史只读任务保持原语义。
想把它拿回界面，在工作区放一份 `.coder/modes/plan/mode.md` 即可（工作区定义覆盖后 `internal = false`）。

**自定义模式（容器布局）**：每个模式是**一个容器目录**，定义与专属技能都住在它里面：

```text
<层>/modes/<模式名>/
  mode.md                    # 定义（frontmatter + 正文 = 角色定义）
  skills/<技能名>/SKILL.md   # （可选）该模式专属技能，格式与全局技能目录一致
```

项目级容器放 `<工作区>/.coder/modes/<模式名>/`，全局容器放 `<数据目录>/modes/<模式名>/`
（数据目录默认 `%APPDATA%/coder`）。两层同时存在同名时**项目级覆盖全局**，两者都覆盖内置：

```markdown
---
description: Rust 项目专用           # 界面下拉的说明
read_only: false                      # true = 连 roster 内的写类也拒
tools: [read_file, edit_file, run_command]   # 白名单；不写 = 全量；写 [] = 全拒
external: true                        # false = 不加载 MCP / 插件 / 技能（不写 = true）
skills: all                           # all（缺省）/ none / [名字, …]；见下
lock: true                            # true = 会话级锁定
---
本项目一律先用 cargo fmt 再提交；改完必须跑 cargo clippy。   # 正文 = 角色定义
```

- 不写 `name:` 时用**目录名**作模式名；名字只允许 `[A-Za-z0-9-_.]`。
- 一个容器写坏（缺 `mode.md`、名字非法）只跳过它，不影响其余模式。
- **两层载体**：项目级 `<工作区>/.coder/modes/<模式名>/mode.md`（只属本工作区，优先级最高）与
  全局 `<数据目录>/modes/<模式名>/mode.md`（所有工作区共用）。同名时**项目级覆盖全局**
  （方向与子代理一致：越贴近当前项目的越优先）。
- **`skills` 三态**（技能加载策略）：
  - 不写 / `all` → 全局技能目录 + 本模式的 `skills/`；
  - `none` → 一个技能都不加载（技能清单段与 `use_skill` 都不出现）；
  - `[名字, …]` → **只**加载这些名字（来源不限），名单外的技能连正文都取不到。
  - 两个目录里的**同名技能以模式专属那份为准**（模式自带一份改造过的技能由此生效）。
  - 与 `external` 的先后：`external: false` **更早**——技能连目录都不扫，`skills` 不再起作用。
  - `skills` 只是**加载策略**；专属技能的**文件**不在定义里，放不放、放什么由磁盘决定（见上容器布局）。
- **内置模式定义不可经界面 / API 修改**：`PUT /api/modes/<内置名>` 返回 **400**（内置名 = `default` /
  `minimal` / `plan`），设置页里选中内置模式只展示定义、不提供保存与删除。
  需要变体时**新建一个不重名的模式**（`default` / `minimal` 由代码声明 roster 与
  提示词，是唯一来源）。**手写** `<scope 目录>/<内置名>/mode.md` 仍按覆盖生效（见上一条），
  那条路径不由界面与 API 写入。
- **除手写容器，也可在设置页「模式」分区新建 / 编辑 / 删除自定义模式**（见下面「### 前端」）：
  在那里改的模式写的就是同一个文件，两条路等价（内置模式除外，见上一条）。
- **旧扁平布局已迁移**：升级后首次启动（以及每个工作区首次跑任务时）会把
  `<模式名>.md` / `<模式名>-skills/` 自动搬进容器，见 `crates/app/src/modes/migrate.rs`。
  目标容器已存在同名 `mode.md` 时**不动**旧文件（只在日志里点名），避免覆盖用户已按新布局写好的定义。
- **`subagent_mode` 已删除**（2026-10-09）：写它的旧文件仍能解析，**那个键被安静忽略**。
  子代理的能力边界改由**子代理类型自己的 `tools`** 决定（§4），与模式无关。
  想「本模式派出去的子代理要能动手」，做法是给子代理类型配上写类工具，而不是改模式。
- 每个模式另带 `presentation`（`ToolPresentationMode`）：目前恒为 `"native"`。
  `"ptc"` 已声明但未实现，提交即 **400**（报错明说“未实现”），**不会静默降级**。

### 会话级锁定（模式开始后不可改）

模式在**会话首次提交任务时定格**（写入 `sessions.mode`），此后该会话所有轮次都用它。
换模式需**新建会话**。带**不同**的模式提交已锁定的会话 → **409**（不静默忽略：
静默忽略会让用户以为切了、实际没切）。省略模式的后续轮次沿用锁定值。

### 与自定义身份（`.coder/system.md`）的关系：互不冲突，可同时生效

`.coder/system.md`（或 `.pi/system.md`）**不会禁用模式系统**：它只作为**默认模式**提示词的
前置内容（`agent::mode_template`），其它模式（极简 / 只读 / 自定义）不受影响——
因为每个模式都用**自己的完整提示词**做 system。因此「默认模式 + 自定义身份」= 用自己的身份干活，
「极简 + 自定义身份」= 用自己的身份、但只用极简那套工具与纪律。全局 `<数据目录>/system.md` 同理。

### 模式落在哪里

`runs.mode`（模式名）与 `sessions.mode` + `sessions.mode_locked`（会话锁定），
均由 `migrate_legacy_schema` 用 `add_column_if_missing` 补上，老库无需重建。
`runs.mode` 记的是该条任务创建时的模式；排队、重试、子代理派发**天然继承**。
判据唯一源：`RunMode::restriction_at(cwd)`，由 `tools::pipeline::Pipeline` 在**下发期与执行期共用**。

### 只读 / 白名单禁止什么

- **`plan`（内部回退）**：禁**内置**写类工具 `write_file`、`edit_file`、`run_command`、
  `run_background`、`kill_task`、`mcp_reconnect`。读类与 `update_plan` / `finish_task` /
  `spawn_subagent` / `ask_user_question` 不受影响。
- **`minimal` 的 roster 是绝对白名单**：`mcp__*` / `ex__*` 也按名字被剔除。

> **边界（如实声明）**：**`plan` 模式不约束外部 MCP 与插件工具**。宿主无从判断某个远端工具
> 是否只读（一个叫 `search` 的工具完全可能去删数据），因此声称“只读模式什么都改不了”是假的。
>
> **`minimal` 不一样**：它是绝对白名单，外部工具同样被剔除；
> 而极简更早一道：它根本不接入外部扩展（`external = false`），外部工具连装配阶段都不参与。

### 五条保证，缺一条就是假保证

1. **不下发**：被禁工具根本不出现在请求的 `tools` 数组里。
   模型视野里没有它，才不会去试，也不会为它白烧一轮。
2. **执行期兜第二道**：模型幻觉出同名调用时明确拒绝并回一段可读原因（`同轮工具执行模型`
   的两道门禁都过），绝不静默执行。
3. **子代理由自己的类型决定能力**（不经父模式）：`spawn_subagent` 派发的子任务，
   其工具边界来自 `agent` 字段所指类型的 `tools`（空 = 不限制），**与父任务的模式无关**。
   一次派发**不构成**绕过门禁：父任务的模式本来就不约束子代理（子代理不是「父任务的延伸」，
   而是一个独立的执行单元）；要限制子代理，就限制它的**类型**。
   这条保证的实现是单一判据 `subagent::child_tools` → runner 第 4 参 → `run_exec` 的
   `tool_limit` → 与模式层**求交**（同一个 `Pipeline::check`，下发与执行共用）。
4. **排队不降级**：`run_queue.mode` 与 `runs.mode` 同义列，出队时用 `create_with_mode` 原样
   落成 run。少了这一列，"排队的只读任务"在真正开始跑时会悄悄变成全能力。
5. **工作区目录不存在 ⇒ 无条件只读**：判据是 `workspaces::dir_exists`，用在**创建时**
   （`RunManager::create_with_mode`，落进 `runs.mode`，让队列 / 恢复 / 子代理 / 界面读到同一份真相）
   与**执行时**（`agent::run_exec`，覆盖「创建后目录才被删」与「重启恢复的旧 run」）两处。

   > 为什么需要这条：cwd 是相对路径的基准与命令的起始目录，目录没了之后两者同时失效，
   > 而工具层的表现各不相同——`write_file` 会 `create_dir_all(parent)`，一条相对路径写入就把
   > **被删的目录骨架静默重建出来**；`run_command` 因起始目录不存在直接失败（模型会以为是权限
   > 问题而反复换写法）；绝对路径的读写则完全不受影响。此时「工作区」已不再约束任何东西。
   >
   > `runs.mode` 仍可能因「创建后才被删」而是 `NULL`：执行期的判定**不回写**这一列。
   > 界面据此的显示来自会话级事实（`GET /api/sessions` 行的 `cwd_exists`），不依赖 `runs.mode`。
   > 提示词同时追加「工作区」段说明物理事实与人的下一步（只说「不许写」时模型会当成用户偏好，
   > 换个工具继续试）。

### 取值的三套口径（刻意不同）

| 入口 | 口径 | 理由 |
| --- | --- | --- |
| 客户端请求 `mode` | **严格**：`default` / 省略 / 已下发的模式名，其它 → **400**（含内部回退 `plan`） | 静默降级等于交付一个能力与所选不同的任务 |
| 读库 `runs.mode` | **宽松**：未知值按默认 | 那是历史数据（该列长期无人写入也无人读取），不该让任务变半残 |
| 已锁定会话的后续轮次 | **沿用锁定值**；带不同模式 → **409** | 中途切模式会让工具集、历史调用与提示词不同步 |

默认模式在库里存 `NULL`，不写没有信息量的 `"default"`。

### HTTP API

| 端点 | 字段 | 说明 |
| --- | --- | --- |
| `GET /api/modes` | `?cwd=`（可选） | 返回 `{modes, default, dir, global_dir}`；`modes` 每项含 `name`/`description`/`read_only`/`tools`/`external`/`skills`/`lock`/`builtin`/`has_prompt`，另有 `source`（`"builtin"` \| `"global"` \| `"workspace"`）与 `file`（生效层定义文件绝对路径，无则 `null`）。`skills` 三态：`"all"` / `"none"` / 名字数组。**只列对外提供的模式**（内部回退 `plan` 不在此列） |
| `GET /api/modes/:name` | `?cwd=`（可选） | 单个模式的完整定义：在上表字段外另有 `internal: bool` + `prompt: String`（正文 = 角色定义）+ `dir` + `global_dir` + `origin`。未知模式名 → **404** |
| `GET /api/modes/:name/effective` | `?cwd=` 或 `?session_id=`，另可带 `?agent=` / `?goal=true` | **生效工具预览（只读）**：该模式下**实际会下发**哪些工具、被哪一层拦下。返回 `allowed[{name,group,source}]` / `blocked[{name,layer,reason}]`（`layer` ∈ `mode`\|`agent_type`）/ `external_sources{mcp,plugins}` / `counts{candidates,allowed,blocked}`，另带 `mode`/`effective_mode`/`workspace_missing`/`read_only`/`external`/`roster`。未知模式 **404**、未知 `agent` **400**。判据与真实下发**同源**（`agent::assemble_tool_defs` + `tools::pipeline::Pipeline::check`），不另写一份判定 |
| `PUT /api/modes/:name` | 请求体 `{cwd?, scope?, description?, read_only?, external?, skills?, lock?, tools?, prompt?}` | 写入 `<scope 目录>/<模式名>/mode.md`（frontmatter + 正文=角色定义）：`scope` 缺省 `project`（`<cwd>/.coder/modes/`），`"global"` = 数据目录 `modes/`（不要求 `cwd`）。容器目录不存在则创建；先写 `mode.md.tmp` 再 rename（原子，同目录内）。`skills` 收 `"all"` / `"none"` / 名字数组（`null` 与缺字段都表示缺省的 `all`，写成不写 `skills:` 行）；`prompt` 超 **32 KiB → 400 且不截断**。成功返回 `{ok, name, file, source, modes}` |
| `DELETE /api/modes/:name` | `?cwd=`（可选）+ `?scope=`（可选，缺省 `project`） | 删除该层容器内的 `mode.md`，回落到下一层（全局→内置，或项目级→全局/内置）。**该层无文件 → 404**；成功返回 `{ok, name, file, modes}`。容器内的 `skills/` 若为空会一并移除（非空则原样保留），容器目录只在空了才移除 |
| `POST /api/chat` | `mode`（可选） | 模式名；省略/`"default"` = 全能力；其它 → 400。首个任务时锁定会话 |
| `POST /api/sessions/:id/queue` | `mode`（可选） | 同上。入队即固化，出队时原样落成 run |
| `POST /api/runs/:id/retry` | — | 复制原任务的 `mode` |

`PUT` 的 `tools` 是**三态**：**缺省或 `null`** = 不裁剪（全量）、`[]` = 全拒（只留协议工具）、
数组 = 白名单。三态与 `Mode::restriction()` 的 `None` / `Some(空集)` / `Some(集合)` 一一对应。
校验集是全部受管辖内置名 ∪ 协议工具名（`update_plan` / `finish_task`），并放行 `mcp__` / `ex__`
前缀的外部工具名（只校验前缀）。

**数组项支持一条前缀通配规则**（2026-10 新增，用于**静态配置「本模式可以用哪些 MCP」**）：

| 写法 | 含义 |
| --- | --- |
| `mcp__github__list_issues` | 精确放行这一个工具 |
| `mcp__github__*` | 放行该 server 的**全部**工具，含对端以后新增的 |
| `ex__demo__*` | 放行该插件的全部工具 |
| `mcp__*` / `ex__*` | 放行该来源的**全部** server / 插件 |

四条收紧规则（前后端同一口径，见 `crates/app/src/routes/modes_admin.rs::wildcard_prefix`）：

- **末尾只能有一个 `*`**，且 `*` 之前的段必须是 `mcp__` / `ex__` 打头（`mcp__*__get_issue` 与
  `mcp__a__*b*` 一律 400）；
- **不给内置工具开通配**（`read_*` 被拒）：内置名是封闭集合，界面逐项列出，通配不增加表达力；
- **纯 `*` 被拒**：表达「不限制」要用 `tools` 键缺失（界面上的「不限制」单选项），
  而 `ToolRestriction` 里纯 `*` **不匹配任何东西**（收敛方向是更严，不是更宽）；
- 未带 `*` 的 `mcp__github__` 是**精确名**，不当前缀用——防止漏写星号被静默容忍。

为什么需要它：MCP 工具名由外部程序决定且会随对端升级增删，白名单只能逐条精确列出时，
「本模式只许用 `github`」就得每次对端新增工具后重新配置；而 roster 是**绝对白名单**，
漏列的后果是工具**静默消失**（用户只看到「模型说它没有那个工具」）。
写一条 `mcp__github__*` 后这份限制才是**静态**的。

编辑**待执行**条目（尚未开始的任务）用 `PATCH /api/sessions/:id/queue/:qid`，请求体只有
`content`：**不接受 `mode`** —— 编辑正文不得顺带改动模式，那等于「改一次错别字即静默扩权」。
条目已被出队 / 不存在 / 不属于该会话 → 404。

```bash
# 列出本工作区可用模式（含全局与项目级自定义模式）
curl 'http://127.0.0.1:7610/api/modes?cwd=D:/proj'

# 读回单个模式的完整定义（含系统指令正文）
curl 'http://127.0.0.1:7610/api/modes/rust-strict?cwd=D:/proj'

# 新建 / 覆盖一个**项目级**自定义模式（tools 三态：缺失/null=不裁剪、[]=全拒、数组=白名单）
curl -X PUT http://127.0.0.1:7610/api/modes/rust-strict \
  -H 'Content-Type: application/json' \
  -d '{"cwd":"D:/proj","scope":"project","description":"Rust 项目专用","read_only":false,
       "tools":["read_file","edit_file","run_command"],"lock":true,
       "prompt":"本项目一律先用 cargo fmt 再提交；改完必须跑 cargo clippy。"}'

# 新建 / 覆盖一个**全局**自定义模式（所有工作区共用；不要求 cwd）
curl -X PUT http://127.0.0.1:7610/api/modes/global-strict \
  -H 'Content-Type: application/json' \
  -d '{"scope":"global","description":"全局只读复核","read_only":true}'

# 删项目级定义文件，回落到全局/内置（缺 scope 即项目级）
curl -X DELETE 'http://127.0.0.1:7610/api/modes/rust-strict?cwd=D:/proj'

# 删全局定义文件
curl -X DELETE 'http://127.0.0.1:7610/api/modes/global-strict?scope=global'

# 极简：只用文件读写与列目录，不加载 MCP / 插件 / 技能
curl -X POST http://127.0.0.1:7610/api/chat \
  -H 'Content-Type: application/json' \
  -d '{"session_id":"<sid>","content":"把 README 的错别字改掉","mode":"minimal"}'

# 生效预览：这个模式下实际会下发哪些工具、被哪一层拦下（只读，不连接任何外部服务）
curl 'http://127.0.0.1:7610/api/modes/minimal/effective?cwd=D:/proj'

# 看某个子代理类型（第二条轴）实际能拿到什么：叠上它的 tools 白名单
curl 'http://127.0.0.1:7610/api/modes/default/effective?cwd=D:/proj&agent=explore'
```

### 前端

输入框右下角有一个**模式选择器**（下拉，选项来自 `GET /api/modes`）。

- **会话开始前可选，开始后锁定**：会话一旦有消息、或后端 `session.mode` 已定格，选择器置灰，
  标题写明原因（换模式需新建会话）。
- 选项后缀直接标明两个用户能感到差别的维度：`（只读）`（不能改文件）与
  `（不加载外部）`（没有 MCP / 插件 / 技能）。
- **没有「只读」快捷胶囊**：只读回退（`plan`）不是可选模式。工作区目录被删除时后端会无条件
  把任务判成只读，界面用常驻提示条（`ws-missing-flag`）说明**为什么**，而不是给一个按不动的开关。
- 运行中的任务会额外显示常驻模式提示条（来源是 `run.mode`，刷新/重连后依然正确），
  队列条目上显示模式徽标。

**设置页「模式」分区**（键 `modes`）是模式定义的编辑入口，与手写 `*.md` 等价：

- 形态是**三层导航**：`主界面 → 设置页 → 编辑页`。列表只有**两节**：`自定义`（可编辑）与
  `内置 · 只读`；项目级 / 全局是每条自定义定义的**行内小徽标**，不再把层级做成三块空组。
  每行右边有「编辑 / 删除」，行本身不是按钮；删除须行内二次确认，内置（无文件载体）两个按钮禁用。
  顶部筛选框按名称 / 描述纯前端过滤；无命中给「清除筛选」出口。
- **编辑页是单栏紧凑布局**：顶栏只有「← 返回」与定义名；层是只读结论（保存 / 删除恒作用在该定义
  自己的层），选择项目级 / 全局只在**新建表单**里出现。正文依次是描述、行为开关、技能下拉、
  工具权限与模式系统指令正文（只写该模式的系统指令：它只替换内置模式的这段指令，规则注入与
  环境注入对所有模式完全一致、由宿主接在正文之后，见 §1.4），
  正文全宽。工具白名单默认收成「管理白名单 · 已选 N 项」摘要条，
  点开才列工具；生效预览移到页底且默认折叠。底部动作条 = 保存 / 放弃改动 /（右侧）删除。
  内置条目在没有工作区的设置页也能打开只读详情（它没有 project/global 层文件，读取时不带 scope）。
- **新建 / 保存 / 删除**：保存调 `PUT /api/modes/:name` 写入 `<作用域目录>/<模式名>/mode.md`
  （`scope=global` 时写数据目录 `modes/`）；删除调 `DELETE /api/modes/:name?scope=…`
  （删的是该层定义，所以删完这个模式会回落到下一层）；目标工作区恒为当前会话的 cwd。
  系统指令正文超过 **32 KiB 会报 400**（与手写时同样的上限）。
- **技能策略（`skills`）三态**：全部（缺省）/ 不加载任何技能 / 只要指定的几个。
  编辑器三态各一个单选；选「只要指定的几个」时逐个填技能名。
  面板里另有一行**如实写出专属技能的真实落点** `<作用域目录>/<模式名>/skills/`——
  专属技能是**磁盘上的目录**，不在定义文件里，因此「保存」不会把它写进去，也不会跟着「复制自」一起复制。
- **新建时可「复制自」一个现有模式**（含内置模式：只读但可复制，「照极简改一个」是最常见的变体需求）：
  复制工具权限（含通配项）、技能策略、`read_only` / `external` / `lock` 与系统提示词正文；
  **不复制 `description`**（它显示在模式清单里，照抄会让两个模式难以区分），
  也**不复制专属技能的目录**（见上一条）。
  正文只在详情接口里（`GET /api/modes` 清单刻意不含 `prompt`），因此新建时后端会再取一次详情；
  **取不到就如实提示并回落从零开始**，不会静默生成一份「正文是空的」副本。
- **新建时的名字判据**（与「子代理」分区共用 `frontend/src/definitionNames.js`）：
  内置名（default / minimal）→ 拦，文案说「不可改写」（后端 `PUT` 就是 400）；
  **目标作用域**已有同名 → 拦（保存会整份覆盖它）；**另一层**已有同名 → 不拦，只提示
  （那是合法的本层新建，项目级优先）。旧实现对内置名显示「会覆盖同层同名文件」，是假的。
- `tools` **三态**：不限制（键不写） / 全部拒绝（写 `[]`） / 白名单（写数组，含写类执行类工具）。
- **白名单里能列 MCP 与插件工具**（2026-10 起）：白名单是**绝对名单**，外部工具同样要在这里
  显式放行才下发。编辑器把它们**按提供方（server / 插件）分组**列出，每组两个动作：
  「整组启用」把当前清单里的工具逐条写入（看得见每一条，对端以后新增的不会自动获得权限）、
  「整组通配」写入一条 `mcp__<server>__*`（对端增删都自动覆盖，代价是清单里看不见具体有哪些）。
  通配项另有一段专门列表可增删——「看不见的权限」是最该避免的一类界面。
  通配写法与四条收紧规则见上面「HTTP API」段的表。
- **工具行有两个状态，别把它们合成一个控件**：复选框只表示「这个名字被**字面写进**白名单」；
  被通配规则覆盖的工具显示一个**只读**的「通配」标记。把复选框绑在「是否被覆盖」上会让它
  点取消后仍然可用（通配还在）——**按了没反应**，且不报错。
- **`external` 与白名单是两条轴，别混**：`external = false`（「不加载外部资源」）是**更早一道**——
  MCP / 插件 / 技能连装配阶段都不参与；白名单是「加载了，但只放行这几条」。反过来，
  勾了 `external` 却把白名单写成 `mcp__*` 就等于全放行该来源。
- **生效预览**（编辑器底部的「▾ 生效预览」块）：点开/刷新即调 `GET /api/modes/:name/effective`，
  列出该模式下**实际会下发**的工具（按分组 + 标出来源）、被拦下的项**及其原因与是哪一层拦的**，
  以及**白名单里哪些项命中不了任何工具**。后者是模式配置唯一的静默失效形态：名单里写错一项，
  那个工具只是静默消失，不报错也不提示。
  - 它**按已保存的定义**计算：有未保存的草稿时块内会明说「预览仍是已保存的那份定义」，
    不会用草稿重算一遍（否则同一份读数配上不同文案更容易误判）。
  - 未命中项的原因由后端/纯逻辑给出，并把「写错了」与「来源没接上」分开：
    `mcp__github__nope`（server 已连接、名字不存在）与 `mcp__gitlab__x`（server 未连接、
    此刻无从核对）的下一步动作完全不同。
  - 预览**只读且不连接外部服务**：未连接的 MCP server / 插件状态如实列出，但不会被它顺手拉起来
    （工具名只在握手之后存在，所以未连接时列不出具体工具名）。
  - 内置模式（default / minimal）虽然不可编辑，同样能看预览——「它到底下发什么」是配置前该知道的事。
- **项目级工具开关已删除**：`.coder/tools.json` 不再存在，工具限制只在**模式自己的 `tools` 白名单**里——
  想“只让 AI 读写文件”，就建一个 `tools` 只列文件类工具的模式，并在聊天输入框选择它。

> 运行中的会话模式是**锁定**的（见「### 会话级锁定」）：在这里改了模式定义，只影响**未开始**的会话。
> 正在跑的任务从下一轮起按新模式定义裁剪工具（定义每轮重读），但它的模式名不会变。

工作区目录已被删除时，聊天区常驻告警条说明物理事实（目录没了，相对路径基准与命令起始目录同时失效），
并把「重新指定工作区」作为人的下一步——这是会话级事实（`GET /api/sessions` 行的 `cwd_exists`），
不随回合开始/结束变化；侧栏对应会话行带 🗂 记号。
判据来自 `GET /api/sessions` 行的 `cwd_exists`（**服务器**上的路径，浏览器无从 stat）。

### 默认模式的三层骨架与专属行为要求

`default` 模式的系统指令由四段组成（`crates/app/resources/prompt/mode/default.md`，约 30 行）：

1. **角色行**：默认模式智能体的身份与「全能力但先定这一轮只做哪一件」的基调；
2. **行为要求**（`## 干活方式` / `## 交付与验证`）：默认模式**专属**的干活方式——能自己查清的不问人、
   先定位再读、该并行的别串行、不可逆的先备退路、派子代理看收益、别停在计划上；以及交付的定义、
   报「通过」前先读退出码、检查红了先定根因、未验证项如实标注、收尾调 `finish_task`；
3. **规则注入** `{{project_context}}`：AGENTS.md + 内置规则 + 全局 / 工作区规则 + 记忆库介绍（见 §1.4）；
4. **环境注入** `{{env}}`：工作目录 + 操作系统 + 当前模型事实（配置名 / 上游 id / 能否读图）。

**行为要求为什么写在这份模板里、而不写进内置规则**：内置规则是**共享面**（所有模式都 `inject: full`），
写进去会顺带改掉 `minimal` / `plan` / 子代理的行为；而这一份模板只对默认模式生效，
且**空工作区**（没有 `AGENTS.md` 与 `.coder/rules`）时也照样在场。守它的用例是
`agent/tests.rs::默认模式指令自带行为要求且不注入快照与命令段`——它在**空工作区**里断言
「`## 规则` 之前那段模板正文」含问人边界 / `search_code` / `run_background` / 回滚 / `finish_task`，
反向对照：把这几个词从模板挪走即红。行数不设硬上限，改的是内容不是篇幅。

**它不再内置规范驱动开发（SDD）流程**（2026-10-18 起）：过去 `default.md` 是一份完整的 SDD 指令，
现改为三层骨架，纪律由行为要求与共享规则层共同承载。需要 SDD 的用户可自建一个引用内置
spec-kit 快照的模式（见下节「spec-kit 快照」）。改这一份 `default.md` 即改默认模式行为。

### spec-kit 快照（规范驱动开发 SDD）

**内置 spec-kit 快照不再被默认模式引用**：它仍随版本发布、可用 `/api/spec-kit*` 管理，但只有
**指令里引用了 `spec-kit` 的模式 / 子代理类型**（例如用户自建的 SDD 模式）才会在首轮上下文拿到
「spec-kit 参考快照」段。下文描述这份快照的**内容与更新机制**本身。

规范驱动开发的产物落在**项目里**（属于项目、随版本库走）：

```text
.specify/memory/constitution.md     项目宪法：跨特性长期有效、可判定的原则
.specify/templates/*.md             五份模板（spec / plan / tasks / constitution / checklist）
specs/NNN-短名/spec.md              做什么、为什么：用户故事、验收场景、FR 需求、非目标
specs/NNN-短名/plan.md              怎么建：技术上下文、结构、数据与契约、测试策略、宪法检查
specs/NNN-短名/tasks.md             任务清单：T 编号 + [P] 并行标记 + [USx] 归属 + 验证判据
specs/NNN-短名/ 下的 research.md、data-model.md、contracts/、quickstart.md、checklists/   按需
specs/NNN-短名/bugs/<短名>.md       缺陷修复的复现 / 根因 / 修复 / 验证记录
```

**这些过程稿不必常驻**：本仓自己的 `specs/` 在收尾后已清空，能长期复用的结论（反直觉事实、
唯一判据、护栏名字、踩过的坑）已转写进 `.coder/memory/` 的对应主题文件与 `.coder/rules/`。
保留过程稿的工作区按同一口径处理：**删稿前先转写**，不留指向已删路径的引用。

**细则与模板来自内置的 spec-kit 快照**（`https://github.com/github/spec-kit`，MIT 许可）：
内置五份模板是**上游逐字快照**（上游新增的模板会被自动纳入，见下），`workflow.md` 与
`commands/<阶段>.md` 是 coder 自写的操作细则。
上游那套 `scripts/`（bash / powershell / python）与扩展钩子**有意不内置**——建目录、拷模板这些动作
由 agent 自己的工具完成，少一套要跟着上游同步的解释器。快照**不逐字进 system**：模型从首轮上下文
拿到本机路径后按需 `read_file`（`workflow.md` 是总纲，`commands/<阶段>.md` 是逐阶段清单）。

| 端点 | 方法 | 作用 |
| --- | --- | --- |
| `/api/spec-kit` | GET | 本机层目录、内置 pin、**自动跟随读数（`auto`）**、逐文件来源（`embedded` / `local` / `upstream` / `modified`）、字节数与**上游指针（`upstream_oid`）** |
| `POST /api/spec-kit/update` | POST | 立刻重新对一遍（**无条件**拉全量）；**逐项独立成败**，失败项保留旧内容（一个字节都没更新则 502）；每份带 3 次重试（本机链路间歇失败实测） |

**自动跟随上游（默认开启，无需任何操作）**：上游 spec-kit 更新频繁，快照不能长期冻结，
因此宿主自己定期探测——不必想起来去点那个 POST。

一轮做四件事（先探测、后对账、再定向下载）：

1. **探测清单**：`github.com/<repo>/tree-commit-info/<ref>/templates`（条件请求：未变只回 304）
   → 得到「上游刷新面有哪些文件」与「每份的指针 `oid`（= 最后触及它的 commit）」；
2. **探测版本号**：`HEAD /releases/latest` 不跟随重定向，`Location` 尾部即最近 release tag（零正文）；
3. **对账**：上游新增的 `*.md` → 自动纳入并下载；上游消失的 → 只记 `retired`（**不删本地**）；
   指针变了 / 本地缺失 / 指纹不符 → 下载；其余 → 跳过；
4. **记账**：写进 `<数据目录>/spec-kit/_meta.json` 的 `auto` 段。

- **周期 6 小时**（`spec_kit::AUTO_REFRESH_SECS`）；常驻任务的心跳是 **10 分钟**
  （`AUTO_TICK_SECS`）：心跳只回答「到期了没」，到期才真发请求。心跳快才能让「失败退避」在下一轮就地生效，
  同时让 `/api/health` 的停摆判据（心跳 ×3 = 30 分钟）有实际意义。
  首次运行（记账缺失）**立即到期**——新装就该拿到当时的上游快照。
- **常态成本**：一轮只有 1 个清单请求（约 18 KB，或 304）+ 1 个零正文 HEAD，**一份模板都不下载**。
  所以「频繁检查」不等于「频繁下载」。
- **失败退避**：一次失败后 10 分钟重试，失败次数越多退得越久（20 / 40…分钟），封顶一个周期；
  成功一次即清零。重启不会把退避清零（记账在磁盘上），免得反复重启变成对上游的暴力轮询。
- **人改过的文件永不被自动覆盖**：判据是内容指纹与记账对不对得上。被拦下且有上游更新的文件会在
  刷新回执的 `kept_modified` 里如实列出（否则你只会看到「我的模板为什么没跟着更新」而没有答案）。
  想**停止跟随**某份文件也不需要配置项——改它就行。
- **读数与报警**（`GET /api/spec-kit` 的 `auto` 段）：

  | 键 | 含义 |
  | --- | --- |
  | `upstream_version` | 跟到的上游 release 版本（如 `1.2.1`）；从未取到为 `null` |
  | `manifest` | 上游逐文件指针表的指纹；它变了就说明上游模板集合或某份指针变了 |
  | `adopted` | 被自动纳入的模板（上游新增、本机已下载） |
  | `retired` | 上游清单里已消失、本地仍保留的自动纳入文件（**需要你决定是否删本地那份**） |
  | `drift_unknown` | **上次探测清单失败 = 不知道有没有漂移**。与 `last_result` 分工：后者说「做了什么」，它说「知不知道」。为 `true` 时逐文件同步照旧进行，不必做操作；持续为 `true` 多半是探测端点变了 |
  | `last_result` / `consecutive_failures` / `last_error` | 上次检查的结论（`updated` / `unchanged` / `kept_modified` / `failed`）、连续失败次数、原因 |

  该常驻任务自身出现在 `/api/health` 的 `residents` 里（名 `spec_kit_refresh`，停摆即降级为 `resident_stalled`）。
  `last_result: failed` **不参与** `status` 降级判定：上游不可达时快照仍可用（内置副本全在），
  把网络问题报成服务降级会把真故障淹掉；`drift_unknown` 同理。

**两层叠放**：内置（编译期内嵌，随版本发布）→ `<数据目录>/spec-kit/`（本机层，默认
`%APPDATA%/coder/spec-kit`）。**四条更新路径**都是显式的，不存在静默覆盖：

1. **自动跟随**（默认路径，见上：6 小时探测 + 条件请求 + 失败退避 + 自动纳入）；
2. `POST /api/spec-kit/update` 立即对一遍（无条件拉全量）；
3. 手工改本机层同名文件——**改过的文件宿主不再覆盖**（按内容指纹判定：既不跟随内置升级，
   也不会被自动跟随或手动刷新顶掉）；
4. 换掉默认模式指令本身：手写 `<数据目录>/modes/default/mode.md` 或工作区
   `.coder/modes/default/mode.md`（内置模式定义不经界面与 API 改写，见上节）。

**`UPSTREAM.json` 是内置版 pin**（随 coder 版本发布，运行期不重写）：运行期「跟到哪一版」的读数
在 `auto` 段，两者分工不同。

**注入判据挂在指令文本上**：首轮上下文那段只有在本轮那份**指令模板**引用了 `spec-kit` 时才注入。
内置 `default` / `minimal` / `plan` 与内置子代理类型**都不引用它**，因此默认都拿不到这段；
用户自建（或覆盖）的指令写了引用才会命中。
判据读模板、不读渲染后的 system——后者含共享的项目上下文（AGENTS.md 与工作区规则），
其中任何一句提到 `spec-kit` 都会误点亮这道门（2026-10-13 线上 `preview` 实测）。

**交付终态与提问边界**（2026-10-13 加；2026-10-18 起只随快照细则发布）：快照 `workflow.md` 与相关
`commands/*.md` 描述「一次做到交付终态」——产物落盘 + 覆盖该行为的验证跑过（读退出码与字面输出）+
未验证项如实标注 + 提交，然后才收尾；阶段门禁（constitution → specify → plan → tasks → implement ⇄ converge）
是**质量要求**，不是人工批准门。默认模式已无这份指令，该纪律随快照一并**只对引用 spec-kit 的模式生效**
（断言：`spec_kit::tests::交付终态纪律在快照细则里可核对`；背景机制见 `DESIGN-spec-kit.md` §8）。

> **命令机制**（`/命令名` 与 `use_command`、11 条内置流程命令）见 §5.5：它是人机双入口的一套流程命令。
> 内置默认模式指令已不再引用 `use_command`，因此默认模式首轮不再拿到命令清单段；需要它的模式自行引用。

### 数据库

- `runs.mode`（`TEXT`，`NULL` = 默认）——单条任务的模式快照
- `run_queue.mode`（`TEXT`，同上）
- `sessions.mode`（`TEXT`，`NULL` = 未锁定 / 锁定为默认全能力）——会话锁定值
- `sessions.mode_locked`（`INTEGER`，`0` = 尚未锁定）——是否已锁定

四列都由 `migrate_legacy_schema` 用 `add_column_if_missing` 补上，老库无需重建。
`mode` 与 `mode_locked` **必须分两列**：`mode = NULL` 既可能是「未锁定」也可能是「锁定为默认全能力」。

---

## 2.10 任务级文件快照与撤销

AI 写文件之前先把原文件镜像一份，于是「撤销本次任务的改动」成为可能——
不必依赖 git，也不必指望模型记得自己动过哪些文件。实现见 `crates/app/src/snapshots.rs`
（碰磁盘：复制/回滚）与 `crates/app/src/db/snapshots.rs`（碰库：登记）。

### 覆盖范围（必须先看清，不得当成万能回滚）

| 改动来源 | 是否进快照 |
| --- | --- |
| `write_file`、`edit_file` | ✅ 动手前镜像 |
| `run_command`、`run_background` | ❌ 宿主无从知道一条 shell 命令会写哪些文件 |
| 外部 MCP / 插件工具 | ❌ 同上，且不受 §2.9 的只读门禁约束 |

只读（plan）任务不产生快照：它本就写不了文件。

### 语义

- 镜像目录：`<数据目录>/snapshots/<run_id>/<毫秒-序号>_<原文件名>`。
- **每个路径只留任务开始前那一份**（`UNIQUE(run_id, path) ON CONFLICT IGNORE`）：
  同一个文件被改了三遍，撤销回到的是第一次动手之前，而不是中间某一轮。
- 单文件上限 `MAX_SNAPSHOT_BYTES` = 32 MB，超限的文件**仍登记**为 `skipped_large`
  ——不登记就没法在撤销结果里如实说「这几处没恢复」。
- 总量预算 `SNAPSHOT_BUDGET_BYTES` = 512 MB，超出按登记顺序淘汰最旧的镜像。
  产生快照的条件是「有人让 AI 改文件」，与有没有人点撤销无关，所以必须是**有界**的。
- 目录/符号链接一律不镜像（撤销一个目录树的风险比不撤销更大），登记为 `failed`。

### 回收（三条路径，缺一即泄漏）

| 路径 | 收的是什么 | `enforce_budget` 够不够 |
| --- | --- | --- |
| 会话删除级联 | 该会话全部任务的登记 + 镜像（事务内删登记、提交后删文件） | 不够：那是正常释放，不该等超预算 |
| 预算淘汰 | 有登记行、但总字节超上限的最旧镜像 | — |
| 周期巡检 `prune_orphan_dirs` | **登记行已消失而镜像还在**的目录（崩溃在复制与登记之间、库被回滚/替换） | **不够**：预算只按登记行的字节数求和，没有登记的目录在它眼里是 0 字节 |

巡检用「任务是否还没结束」保护在跑的任务，而不是文件 mtime——正在执行写类工具的任务，
镜像落盘与登记之间有一个空窗，此刻目录没有任何登记行；误删它的表现是撤销时「恢复失败」，
比留一个目录严重得多。崩溃遗留的 `running` 行在开机时会被翻成终态，最晚下一轮维护收掉。

### HTTP API

| 端点 | 返回 | 说明 |
| --- | --- | --- |
| `GET /api/runs/:id/changes` | `{ run_id, changes[], undoable }` | `changes` 是 `file_snapshots` 行，每行附 `will_change`（见下）。`undoable=false`（没改过文件，或全都没镜像成）时前端**不显示**撤销按钮 |
| `GET /api/sessions/:id/last-changes` | 同上（逐字同形；无结果时 `run_id` 为 `null`） | 该会话「最近一次动过文件、且**已结束**」的任务。撤销入口靠它在刷新/重开会话后恢复；运行中的任务不会被选中（撤销端点对它一律 409） |
| `POST /api/runs/:id/undo` | `{ run_id, results[], did_something, scope }` | 仅终态（`done`/`error`/`cancelled`/`interrupted`），否则 **409**。`results[].status` ∈ `restored` / `deleted` / `untouched` / `errored`，**逐文件**报告而不是一个整体成功标志 |

```bash
curl http://127.0.0.1:7610/api/runs/<run_id>/changes
curl -X POST http://127.0.0.1:7610/api/runs/<run_id>/undo
```

### `will_change`：按下撤销之前就说出后果

登记行只说「这个文件被 AI 动过」，但真正决定该不该点撤销的是另一件事：
**这个文件现在和镜像还一样吗**。一样 → 撤销是空操作；不一样 → 任务之后有人（多半是用户自己）
又改过它，撤销会把那些改动冲掉。所以 `changes[]` 每一行多带一个三态字段：

| 值 | 含义 | 判据 |
| --- | --- | --- |
| `true` | 已偏离镜像，撤销会覆盖掉其后的改动 | 当前内容与镜像字节不同 |
| `false` | 与镜像一致，撤销对它什么都不会做 | 逐字节相同 |
| `null` | **判不了**，前端什么都不标 | 没镜像成功（`skipped_large`/`failed`）、镜像文件已不在、任一侧超过 8 MB |

`null` 不是 `false`：把「没比较」显示成「不会改动」等于用一个假保证劝人点按钮。
`create` 行走另一条判据——看目标路径此刻存不存在（不存在 → 撤销无从删除 → `false`）。

### 前端

任务进入终态后，若后端确认有可恢复项，输入框上方出现一条
`上一条任务改动的 N 个文件当前内容与任务开始前一致，撤销不会改动任何文件 …… 查看文件 / ↩ 撤销改动`；
**刷新页面或重开会话后它仍在**（走 `/api/sessions/:id/last-changes`，撤销能力不该只在「你正好盯着结束那一刻」才可用）。
标题句按 `will_change` 计数分三种说法，不会永远写成「改动了 N 个文件」：
有文件偏离镜像 → 报出**几个**被改过；全部一致 → 明说撤销是空操作；判不了（全为 `null`）→ 明说「是否又被改过判不了」，**不假装安全**。

「查看文件」展开的是 `GET /changes` 的原样清单（文件名 + 目录 + `改写`/`新建`/`未镜像（超限）`/`未镜像`），
每行按 `will_change` 追加 `被改过`（琥珀色）或 `未变`（浅色）标记，`null` 不标。
**未镜像的行仍然列出来**——「撤销对它无效」这件事必须在按下之前就看到。
点撤销必须二次确认，确认框里的风险句同样跟着 `will_change` 走：真的存在会被覆盖的文件时
点名「其中 N 个在任务之后又被改过」，全部一致时改口为「撤销不会改动任何内容」。
原来那种一律写「你手工改过的内容也会被覆盖」的说法，在文件其实没动过时是虚假警告——
虚假警告用多了，真警告就没人信了。撤销结果按状态汇总成一行常驻说明，
切会话或开新回合即清空；撤销成功后登记即删除，再刷新也不会复活。

**撤销条只出现在它自己那条会话里**：撤销绑定的是某条 run 改过的文件，把它渲染到别的会话上，
用户会当成自己当前任务的改动 —— 按下去覆盖的是别人任务动过的文件。所以归属判据由**渲染处**
自己验（`runChanges.js::isUndoForSession`），而不是靠「切换会话时记得清」：那种约定每多一条
切换路径就会漏一次（新建会话 `startSession` 就漏过，实测复现）。新建会话同样复位撤销条 /
撤销说明 / 排队面板。
投影逻辑在 `frontend/src/runChanges.js`（纯函数，`runChanges.test.mjs` 与 `undoScope.test.mjs` 守门）。

### 子集撤销：让「会被吃掉的那些」有第二条路

`will_change` 说出后果之后，如果只有「全撤」和「不撤」两个按钮，用户就被逼去手工拷文件。
所以撤销端点接受可选的 `paths` 子集：

```bash
# 只撤 a.txt（路径必须是 /changes 里原样的 path 值）
curl -X POST http://127.0.0.1:7610/api/runs/<run_id>/undo \
  -H 'Content-Type: application/json' \
  --data-binary '{"paths":["D:/proj/a.txt"]}'
```

- **省略 `paths` = 撤全部**，与加这个字段之前的行为逐字一致（旧客户端不发 body 也照常工作）。
- 点选的路径必须①属于本任务的登记、②当初镜像成功，否则一律 **400** 并点名是哪一个：
  静默忽略一个拼错的路径，等于让用户以为那个文件已经撤回去了，而它此刻还是任务之后的内容。
- `[]` 空数组同样 **400**（语义不明：撤 0 个还是撤全部？），前端 `undoRun` 更是直接拒绝发请求 ——
  把「安全子集」点成「全撤」是这条路上最危险的错法。
- 只撤销点选的行，**其余登记原样留着**（之后还能再撤）；`未镜像` 的占位行撤销后仍保留，
  因为界面上的「另有 N 处未镜像」就数它。
- 界面上「↩ 只撤未变的 N 个」只在 `drifted > 0 且 unchanged > 0` 时出现：
  全被改过 → 没有安全子集；全未变 → 全撤本身就是安全的，不必多一个按钮。
  分堆判据在 `runChanges.js::splitByDrift`（纯函数，已单测），`will_change` 为 `null` 的行
  **两堆都不进**：后果不明时不给一个看起来像安全出口的按钮。

### 数据库

`file_snapshots(id, run_id, session_id, path, kind, backup, bytes, created_at)`
+ `UNIQUE(run_id, path)` + `idx_file_snapshots_session(session_id, id)`。
`kind` 取值 `overwrite` / `create` / `skipped_large` / `failed`。

---

## 2.11 会话与工作区的命名

两套互相独立的显示名，别混为一谈：**工作区别名**按 `cwd` 共享（改一次，该工作区下所有会话都变），
**会话标题**属于单条会话。

| 端点 | 返回 | 说明 |
| --- | --- | --- |
| `GET /api/workspaces/names` | `{ names: [{cwd, name}] }` | 工作区别名列表 |
| `POST /api/workspaces/rename` | `{ names }` | body `{cwd, name}`；`name` 去空白后为空 = **清除别名**（回落目录名） |
| `POST /api/sessions/:id/rename` | `{ ok, title }` | body `{title}`。**先判归属再判内容**：会话不存在 404、DB 故障 500、归一后为空 400。`title` 是**归一化后实际入库**的值 |

### 会话标题的三个来源

1. 建会话时 = 工作目录 basename（`paths::cwd_basename`，与判定默认值共用同一实现）。
2. 首轮用户消息后由 LLM 自动生成一次（`title::generate_for_session`，后台非阻塞、失败只 warn、
   不写 messages）。闸门是 `is_default_title(标题 == basename)`，**因此手动改过名后不会被覆盖**。
   固有歧义（有意接受）：把标题改回恰好等于目录名会被视作「仍是默认值」，可能被重新生成一次。
3. 用户手动重命名：侧栏会话行的铅笔图标，或**聊天顶栏的标题**（同样带铅笔），进入内联输入框，
   Enter/失焦提交、Esc 取消。顶栏也要能改名，是因为侧栏可折叠、窄屏还会整列隐藏 ——
   「现在在哪条任务上」不该只在侧栏说得出。两处共用一份编辑态，按**发起入口**决定在哪渲染输入框
   （否则会同时出现两个 `autoFocus` 的框）。
   **不绑双击**：这里的单击是「打开会话」，会换草稿、断订阅、清撤销条，双击改名等于顺手切走视图。

手动标题走 `title::normalize_manual_title`：折叠空白（含换行）为单空格、去首尾、按 **Unicode
字符**截断到 60。它与清洗模型输出的 `clean_title` 故意不同 —— 剥引号、剥 Markdown 前缀、
去末尾句号是治模型的习惯性赘余，用户手打的字符是他的原意，不该被改。

### 改名不改变会话顺序

侧栏按 `sessions.updated_at DESC` 排（意思是「最近聊过」）。`rename_session` **只写 `title`**，
不刷新 `updated_at`：改名是改元数据，不是活动。否则「给一条三个月前的会话补个标题」会把整条
顶到列表最前 —— 用户什么也没做却看到列表重排。

---

## 2.12 提示音（任务完成 / 需要作答）

「设置 → 常规」里的**提示音**开关（`任务完成与需要作答时发出提示音`）。两个触发点：

| 时机 | 声音 | 判据 |
| --- | --- | --- |
| 任务结束（`done` / `error` / `cancelled` / `interrupted` 都算） | 上行三音（660 → 880 → 1320 Hz），明亮收束 | 终态事件到达、视图属于当前会话，**且不是「长期目标还会继续」的中间轮** |
| 模型提问（`ask_user_question` 卡片出现） | 同音反复两声（880 Hz），短促催促 | `tool_start` 且该 `call_id` 首次出现 |

**两种声音刻意不同**：任务完成是「没事了」，提问是「在等你」——语义相反，用同一个音会让用户
分不清该不该立刻过来。

几条要点：

- **长期目标（goal）只在目标进入终态时响**（2026-10-17 起）：一个 goal 轮就是一次普通任务，
  推进中的每一轮都以 `done` 收尾——50 轮的目标会响 50 次，听觉上等同于故障。
  判据是「刚结束的这条任务或目标已不在推进，或它不是目标的当前轮」（`goalCard.js::goalRoundContinues`）：
  目标 `active` 且这一轮正是它的当前轮 → **不响**；`completed`（达成）/ `failed` / `cancelled`
  （被停止）/ `blocked`（连续撞同一阻塞）→ 响一次，这四种都需要人回来看一眼。
  **拿不到目标状态时照常响**（拉取失败 / 无 run id / 切走了会话）：静音只在「已经知道目标还会跑」
  时才做，漏掉一次「任务真的结束了」比多响一次更糟。
  点开目标条看进度是主动行为，不受影响。
- **判据求值晚于一次网络往返**：后端在发出终态事件**之后**才推进目标状态
  （`finalize_run` 里 `emit(Done)` → `runs.finish` → `goal::supervise`），因此前端要等
  「刷新目标」的响应回来才能判「会不会继续」。晚几十毫秒对听觉无感；若提前求值，
  「目标达成的最后一轮」会被误判成继续而**静音**（恰好漏掉最该响的那一次）。
- **默认开，不需要任何浏览器授权**（对比桌面通知要 `Notification.requestPermission`）。
  不用 mp3/wav 素材，用 **Web Audio 合成**（`frontend/src/sound.js`）：产物经 `rust-embed`
  编进 exe，加二进制音频只会无谓撑大体积，而这里只需两个短和弦。
- **与桌面通知是两个独立开关**（`任务在后台完成时发桌面通知` 默认关）：前者不需要授权、任何终态
  都响；后者需要授权、只在没在前台时才发。把一个当成另一个的替代品会让用户失去其中一种选择。
- **音效不看前台/后台**：戴着耳机在别的窗口工作时，听觉正是最快的信号，因此终态一律响；
  「没在看」才计入标题未读徽标/桌面通知。
- **反直觉（浏览器策略，非缺陷）**：`AudioContext` 在**用户手势之前**处于 `suspended`，
  `resume()` 只有在手势调用栈里才真正生效。前端在**首次** `pointerdown` / `keydown` 时补一次
  `unlockAudio()` 把解锁提前做掉；但若用户**从未**与本页交互过（例如刚打开就切走），
  浏览器不允许任何声音——此时听不到是浏览器的策略，不是本功能的缺陷。
- **节流 250ms**：一个回合的终态信号可能连续到达（`done` 后紧跟标题刷新、重连重放），
  没有节流会连响成故障（`sound.js::MIN_GAP_MS`）。
- 开关持久化在 `localStorage` 的 `coder:sound`（只在**关闭**时写 `'0'`，开启时移除键——
  与 `coder:notifyDesktop` 的方向相反，因为两者的默认值相反）。
- 播放失败一律**静默**：它跑在事件处理链上，抛错会打断终端收尾。
- 契约与反向对照见 `frontend/src/sound.test.mjs`（含「推进中的目标轮不得响」的时序与门控断言）。

---

## 2.13 运行中插入与排队（任务跑着的时候再输入）

会话忙时输入区并行给出两个动作，**语义不同、别互为替代**：

| 动作 | 键 | 语义 | 注入时机 |
| --- | --- | --- | --- |
| **插入** | `Ctrl+Enter`（按钮 ↩） | 加入**本次任务**（纠偏 / 补充信息） | 当前一轮 LLM 请求完成后的**轮边界** |
| **排队** | `Enter`（按钮 ≡） | 当作**另一条任务**，当前任务完成后自动开始 | 当前任务终态后 |

空闲时 `Enter` = 发送（忙碌时才变成排队）。

**两档状态必须分开显示（界面上的区分就是「模型到底看到了没有」）**：

- `⏳ 已提交，等待生效`（虚线灰边）：输入已落库（`run_inputs`），但 agent 还没走到轮边界——
  模型**尚未看到它**。这段窗口可能长达一整轮 LLM 请求（工具多时是几分钟）。
- `↩ 任务执行中插入`（虚线强调边）：真的已并入上下文（后端已发 `input_inserted` 事件）。

**注入等待一整轮是**设计**，不是延迟缺陷**：注入点固定在「上一轮 assistant 完成、工具结果
全部入库之后」。插进工具轮中间会落到 assistant(tool_calls) 与其结果之间，上游以 400
「tool calls and tool results do not match」拒收。

**收尾边界也算轮边界**：模型在某一轮声明结束（`finish_task` / `finish_goal`）时，只要还有未生效
的插入，宿主就**先注入再继续**，不会直接结束任务——否则那批输入会落在「模型从未看到、也不再有
轮边界」的夹缝里（界面已说「已插入」）。若此刻你已按了停止，则以停止为准，输入留在历史里。

其他几条：

- 上限：单任务 100 条（超出 429）；会话队列 100 条（超出 429）。
- 任务已终态时插入返回 **409**：它不会入库，界面会把正文与图片**回填输入框**并提示改用发送。
- 刷新不丢：未生效的插入会以「待生效」气泡从服务端回读（`pending_inputs`）。
- 排队队列可逐条**撤销**（✕）与**编辑**（✎ → 行内 textarea：Enter 保存 / Shift+Enter 换行 /
  Esc 取消；编辑只改正文，图片与只读标记由服务端保留）。

### 后台任务结果回注：三档都是卡片，不是气泡

`run_background` 的任务进终态后，宿主把结果写进**它所属的会话**（与用户插入走同一个轮边界
注入点）。它**不是用户说的话**，所以不按上面两档渲染，而是始终一张**默认折叠的卡片**：

- 卡片头一行给出「哪个任务（id）· 什么状态（含退出码）· 跑了多久」，非零退出码标红；
- 展开后是命令 + 输出尾部（失败时另有错误尾部）；输出被截断时头部多一句「输出有截断」；
- 尚未走到轮边界时，卡片头部多一枚「等待生效」——它说的是「模型还没看到」，
  而不是换回气泡（正文在那一刻已经是终态报告，换气泡就会让实时视图与 F5 后长得不一样）。

为什么必须折叠：那条正文上限 6000 字符（命令 + 状态 + 最多 80 行输出尾部），
铺开会把真正的对话挤下去；而扫一眼只需要知道那三件事。

旧行为（已修）：同一条结果在三个时刻长三种样子——待生效档是「⏳ 已提交，等待生效」气泡、
实时注入后是「↩ 任务执行中插入」气泡（界面把宿主代写的结果说成了用户插的话）、
F5 后才是卡片。现在三档归一，且 `kind='input'`（用户自己插的纠偏）的两档气泡行为不变。

---

## 3. 无人值守（Autopilot）

「任务进入 → agent 全自动执行 → 结果输出 → 退出码」的单次执行闭环。任务状态机：`pending → running → done / failed`，`pending/running` 可 `→ cancelled`。

### 3.0 界面入口

**前端已不再提供无人值守面板**（`frontend/` 内搜不到 `autopilot`，该入口已随设置页整轮重排移除）。
提交与查看只走下面两条路：

- HTTP API（§3.1）：`POST /api/autopilot` 提交、`GET /api/autopilot/:id` 轮询；结果落盘在
  `<数据目录>/autopilot/<task_id>.json`。
- CLI（§3.2）：`coder --unattended --cwd <dir> --task <text>`。

每个无人值守任务仍会创建**专属会话**，因此可在会话列表里回看 agent 全过程——但那是从会话
维度看的，不是一个专门的「无人值守」分区。要恢复界面入口得先说清它与 `runs` 表语义的分工
（历史上面板正因重叠而被删），别只加一张卡片。

### 3.1 HTTP API

| 端点 | 方法 | 说明 |
| --- | --- | --- |
| `/api/autopilot` | POST | 创建任务并立即后台执行 |
| `/api/autopilot` | GET | 最近 100 条任务列表（created_at 倒序） |
| `/api/autopilot/:id` | GET | 单任务详情 |
| `/api/autopilot/:id/cancel` | POST | 协作式取消（执行循环在尝试间隙轮询到后终止） |

```bash
# 提交任务（cwd 必须已存在）
curl -X POST http://127.0.0.1:7610/api/autopilot \
  -H "Content-Type: application/json" \
  -d '{"cwd": "D:/proj", "input": "跑一遍 cargo test 并修复失败用例"}'
# → 返回任务 JSON：{"id":"ap-20250101-120000-0001","status":"pending",...}

# 轮询任务状态
curl http://127.0.0.1:7610/api/autopilot/ap-20250101-120000-0001

# 任务列表
curl http://127.0.0.1:7610/api/autopilot

# 取消任务（pending/running 可取消；终态返回 409）
curl -X POST http://127.0.0.1:7610/api/autopilot/ap-20250101-120000-0001/cancel
```

**结果落盘**：任务 `done` 时结果写入 `<data_dir>/autopilot/<task_id>.json`：

```json
{
  "task_id": "ap-20250101-120000-0001",
  "session_id": "1a2b3c4d-20250101-120000",
  "result": "……最终回复全文……",
  "finished_at": "2025-01-01T12:05:00+08:00"
}
```

外部脚本可直接轮询该目录消费结果；每个任务同时会创建专属会话，可在前端回看 agent 全过程。

### 3.2 CLI（headless 模式）

```bash
# 指定工作目录与任务
coder --unattended --cwd D:\proj --task "整理 docs 目录并生成索引"

# 省略 --cwd 时默认当前目录；也支持 --task=xxx 形式（--input 为别名）
cd D:\proj
coder --unattended --task "修复所有编译警告"

coder --help
```

CLI 模式跳过 HTTP 服务启动，同步等待任务执行到终态：

- 成功：最终结果 `println!` 到 stdout，**退出码 0**；
- 失败：错误输出到 stderr，**退出码 1**；参数不完整退出码 2。

适合接入 CI/计划任务：`if ($LASTEXITCODE -eq 0) { ... }`。

### 3.3 重试策略

任务执行失败时自动重试，最多 **3 次**尝试，退避间隔 **5s / 15s / 45s**（等比 3 倍指数增长）；重试时会向 agent 输入追加「上次失败原因」帮助其调整策略。等待期间可被 cancel 接口取消（每 500ms 轮询一次）。进程重启时遗留的 `running` 任务会在启动时标记为 `failed`（`recover_stale`），避免僵尸任务。

---

### 3.4 长期目标（Goal）

给一个**目标**，代理**跨多轮自动推进**，直到达成并提交报告——适合
「开启后不管、等报告」的场景（仓库级改动、迁移、审计、批量重构等）。设计见
[`DESIGN-goal.md`](./DESIGN-goal.md)。

**界面入口**：在输入框输入 `/goal`（或从斜杠命令菜单选择「Goal」）进入 Goal 输入模式，
直接写任务后发送即开启——不再弹出单独的开启面板；也支持手打 `/goal 任务内容` 直接发送。
Goal 输入模式下：

- **`@` 文件引用照常可用**（`/` 命令菜单关闭，因为它与目标描述无关）——所以
  「把 `src/a.rs` 里的 X 改成 Y」可以直接引用文件；
- **图片与文本附件随目标一起提交**（与普通消息同一条链路），不会因为换了入口而被丢掉。
目标条常显在输入区上方：靶心 +「进行中的目标」+ 目标摘要，右侧操作——
**修改目标**（编辑描述，下一轮续跑生效）、**停止目标**、**删除目标**（活跃目标会先停止）、
**展开详情**（目标全文、第 N/M 轮、token 用量/预算、最终报告或受阻报告）。

**先草稿、后开跑**（2026-10-19 新增）：`/goal` 之后的第一轮**不是执行轮**，而是**草稿轮**——
模型先探索工作区，把用户那一句话补全成一份可执行的长期目标指令，再**提交给你审批**（会话里出现
一张「提交目标草稿」卡，带倒计时）：

- 点**批准并开跑** → 目标按这份指令进入执行轮（草稿正文就是目标描述）；
- 点**给反馈** → 写清要改什么，模型修订后**再次**提交（可多轮循环）；
- **不理它** → `180 秒`后自动批准（不会永久挂着）。

草稿阶段的卡以「正在拟定目标 / 待审批」标识，同样可以**停止目标**（不想等审批就放弃）；
但**不能修改描述**——那份描述还等着被草稿替换。批准后目标条上仍显示你当初写的那句话，
展开详情看到的才是模型补全后的执行指令。

**「什么算做完」由模型按目标语义判断**：开启目标时只填目标描述（2026-10-18 起不再有
「完成标准」输入框——它从来没有前端入口，后端却因此每轮都往提示词里多塞一句固定说明，
该能力已整体移除）。模型把判断结果写进 `finish_goal` 的最终报告。

**草稿轮的硬限制**：不改文件、不调 `finish_goal`、不在正文里反问用户（要人决定的事写成草稿
里的「待确认项」，审批时自然会反馈）。草稿阶段的花费**不计入**目标的 token 预算（计量起点
在执行轮开跑时前移）；模型如果连续 **3** 轮都没提交草稿，目标直接判失败（不会无限烧 token）。

**恢复（未达成的终态）**：已停止 / 失败 / 已受阻的目标在「停止」同一位置显示**恢复**按钮，
点下即以**同一目标**开一轮新执行（不必重新输入目标描述、不必删卡片）：

- **重算口径**：轮数从 **1** 起重算、已用 tokens 清零，轮数上限与 token 预算按**恢复时刻**的设置
  重新快照——上一周期烧掉的额度不占用新周期（否则恢复一次就会立即再次判失败）。
- **接着上次继续**：新一轮的提示词带上上一周期的结局（停止 / 失败 / 受阻）与原因，
  并要求模型先核实当前实际状态、不重复已完成的劳动。
- **历史保留**：恢复只改目标自身的状态——会话消息、上一周期的结论卡与工具记录都留在原处；
  目标描述、所属会话、创建时间不变。
- **不可恢复**：进行中的目标（用「停止」）与**已达成**的目标（正常终点，想接着做别的事请开新目标）。
- 恢复失败（会话忙 / 该会话已有另一个进行中的目标 / 状态不允许）时目标保持原样并给出原因，
  可稍后重试。

**与前端的语义边界**：`finish_task` 结束的是**本轮**（goal 模式下等于结束这一轮，宿主自动
开下一轮）；`finish_goal` 声明目标的结局：`outcome=complete`（缺省）结束整个目标，
`outcome=blocked` 表示本轮受阻（`blocker` 一句话写清阻塞条件）。`report` 是结局结论
（HTML 结论卡，格式契约与 `finish_task.summary` 相同）。`finish_goal` 只在目标轮的工具集里下发
**且不受模式 `tools` 白名单裁剪**——它是目标的完成出口，不是「能力」：用极简等收窄模式开启目标时
也能正常调它收尾。实现手法是**注入而不是白名单豁免**（`tool_catalog::inject_goal_defs` 在
白名单过滤**之后**把它们放进集合），因此 `finish_goal` / `get_goal_status` / `submit_goal_draft`
**不出现在设置页的工具选择器与 `GET /api/tools` 里**——它们不是可选配置项。
同条件还下发只读的 `get_goal_status`（查轮次、阻塞 n/3、token 已用/预算/剩余，不改变状态），
同样不受白名单裁剪。

**消息流里的形态**：目标每一轮开始时，宿主会把这一轮的提示词（目标全文 + 上一轮收尾总结）
写进会话，界面上显示为一张**默认折叠的卡片**（标题「长期目标 · 第 N/M 轮」，折叠时附一行
上一轮结果摘要，点开按 `# 目标` / `# 上一轮结果` / `# 指令` 分段展开）。它不是用户说的话，
因此既不是右侧气泡也不计入「本轮用户输入」；升级前留下的历史行会在启动时一次性归位
（按正文形状识别，幂等）。

**提示音**：推进中的中间轮**不响**，只有目标进入终态（达成 / 失败 / 被停止 / 受阻）才响一次
（判据见 §2.12「长期目标只在目标进入终态时响」）。

**终止条件**：
- 模型调用 `finish_goal`（complete）→ **已达成**（报告即交付物）；
- 同一阻塞条件连续 **3 轮** finish_goal(blocked)（前两次会自动续跑并要求换做法，
  阻塞条件变化则计数重新开始）→ **已受阻**（`stop_reason` 记阻塞条件）；
- 连续 **2 轮**以 error 收尾（首轮失败会带着失败原因续跑一次）/ 达到**轮数上限** /
  **token 预算耗尽** / 续跑任务创建失败 → **失败**（`stop_reason` 说明原因）；
- 草稿轮连续 **3 轮**未提交草稿，或草稿轮以 error 收尾 → **失败**；
- 用户停止（取消当前轮 run = 停止整个目标）→ **已停止**（草稿阶段同样可停）。

**提问**：目标轮是无人值守场景，续跑提示明确要求**不要调用 `ask_user_question`**；真调了也
只用更短的超时 `goal_ask_timeout_secs`（默认 **120 秒**），避免一个提问把整个目标卡住半小时。

**设置**（设置页「提问与目标」分区；**输入框失焦即落盘，无需点保存**）：

| 设置键 | 含义 | 默认 | 范围 |
| --- | --- | --- | --- |
| `ask_timeout_secs` | 普通对话里提问工具的等待上限（秒） | 1800 | 10–86400 |
| `goal_max_turns` | 一个目标最多自动推进的轮数（**开启时快照**） | 50 | 1–500 |
| `goal_ask_timeout_secs` | 目标轮里提问工具的等待上限（秒） | 120 | 10–86400 |
| `goal_token_budget` | 一个目标允许消耗的 tokens（真实 usage 合计；**开启时快照**；0 = 不设限） | 0 | 0–10 亿 |

**HTTP API**：

```powershell
# 开启目标（后端创建 goal + 首轮 run 并立即后台执行）
curl -X POST "http://127.0.0.1:7610/api/sessions/<sessionId>/goal" -H "Content-Type: application/json" -d '{
  "objective": "把前端所有 any 替换成具体类型",
  "token_budget": 200000
}'
# 字段均可省略：token_budget 省略/null=用全局设置快照，
# 传数字=本目标单独指定（0=不设限，超 10 亿按上限钳制）。
# images（可选，数组，每项 {mime, data} base64）= 随目标一起提交的图片，
# 与 /api/chat 共用同一套体积/数量上限（同一份 validate_input）。
# 完成标准 done_when 已于 2026-10-18 移除：发这个字段会被忽略（不报错），
# 模型按目标语义自行判断「什么算做完」并写进 finish_goal 报告。
# 201 返回 goal 记录（status=drafting：首轮是草稿轮，等审批后才开跑）；
# 404 会话不存在；409 会话已有进行中的目标（含草稿阶段）/ 会话忙

# 读会话最近一条目标（任意状态；无则返回 null）
curl "http://127.0.0.1:7610/api/sessions/<sessionId>/goal"

# 停止目标（goal → cancelled + 取消当前轮 run）
curl -X POST "http://127.0.0.1:7610/api/goals/<goalId>/cancel"
# 200 返回更新后的 goal；404 目标不存在；409 目标已处终态

# 修改进行中目标的描述（当前轮不变，下一轮续跑读新描述）
curl -X PATCH "http://127.0.0.1:7610/api/goals/<goalId>" -H "Content-Type: application/json" -d '{
  "objective": "修改后的目标描述"
}'
# 200 返回更新后的 goal；400 空/超 8000 字符；404 目标不存在；409 目标已处终态

# 删除目标（活跃目标先取消当前轮 run，再删 goal 行；终态目标直接删）
curl -X DELETE "http://127.0.0.1:7610/api/goals/<goalId>"
# 200 返回被删的 goal；404 目标不存在

# 恢复未达成的终态目标（已停止/失败/已受阻 → 进行中 + 立即开新一轮；重算语义见上）
curl -X POST "http://127.0.0.1:7610/api/goals/<goalId>/resume"
# 200 返回恢复后的 goal（status=active、turns=1、tokens_used=0、current_run_id 为新轮）
# 404 目标不存在；409 目标进行中 / 已达成 / 该会话已有进行中的目标 / 会话忙

# 审批目标草稿（唤醒阻塞中的 submit_goal_draft；与 ask_user_question 的回答端点同一手法）
curl -X POST "http://127.0.0.1:7610/api/runs/<runId>/draft" -H "Content-Type: application/json" -d '{
  "call_id": "call_abc123", "approve": true, "feedback": ""
}'
# call_id = 那次工具调用的 id（工具行上有），runId = 该草稿轮的 run id。
# approve=true 即批准；给反馈则 approve=false + feedback 写清要改什么（空反馈=400，
# 与「批准」无法区分）。不调本端点也没关系：180 秒后后端自动批准。
# 200 返回 {ok, approved}；404 该草稿审批已结束（已批准/已超时自动批准/任务已结束）；
# 400 反馈为空或超 2000 字符；409 该草稿属于别的一次任务（页面已过期）
# 批准后不需要再发任何请求：目标会自动进入执行轮。
```

**重启恢复**：仍在 `pending`/`running` 的当前轮由既有 `recover_runs` 重新调度，其收尾会正常
推进目标；「当前轮已终态但进程在推进前被杀」由 `goal::recover_stale` 在启动时补齐。

---

## 4. 子代理（Sub-Agent）

主 agent 通过内置工具 `spawn_subagent` 把**可并行的独立子任务**派发给独立子代理执行：每个子代理拥有独立子会话（标题为 `[子代理] {name}`）与全部工具集，与主会话共享同一工作目录，执行结果以 JSON 回填主会话，全程无人值守。

子任务有字段 `agent`（**子代理类型**，决定「哪种子代理」）。
类型注册表见 `crates/app/src/agents.rs`：内置两类——`general`（通用，能读写与跑命令）、`explore`（只读快速定位），
并支持 `.coder/agents/<类型名>.md`（工作区优先）与 `<数据目录>/agents/`（全局）自定义。文件用 frontmatter
元数据 `name`/`description`/`when_to_use`/`tools`，正文即该类型的系统指令（规则注入与环境注入由宿主接在正文之后）。类型不存在时回落 `general` 并记 warn。
类型的 `tools` 是**真门禁**：宿主按它裁剪该子代理的下发与执行集合（与运行模式**求交**，见 §2.9）。
选型与两类分工详见 `docs/USAGE-agents.md`。

**类型定义可增删改**（设置页「子代理」分区，与手写 `*.md` 等价）：

| 端点 | 说明 |
| --- | --- |
| `GET /api/agents?cwd=\|session_id=` | 全部类型（内置 + 全局 + 项目级）。每项含 `name`/`description`/`when_to_use`/`tools`/`builtin`/`source`/`file`/`origin`/`has_instructions` **与 `instructions` 正文**。另带 `shadowed` 数组（**被忽略的定义文件**，见下） |
| `GET /api/agents/:name?cwd=` | 单个类型完整定义。未知 → **404** |
| `PUT /api/agents/:name` | `{cwd?, scope?, description?, when_to_use?, tools?, instructions?}` → 写 `<scope 目录>/<name>.md`（`scope` 缺省 `project`；`"global"` = 数据目录 `agents/`，不要求 cwd）。先写 `.md.tmp` 再 rename（原子）。正文超 **32 KiB → 400 且不截断**；**正文为空 → 400**（空正文的定义读回时会被解析侧跳过）；**内置名 → 400 且不落盘** |
| `DELETE /api/agents/:name?cwd=&scope=` | 删**该层**文件（无文件 → 404）。`scope=global` **不需要 cwd**（全局层不依赖工作区；项目级才需要 cwd 或 session_id）。子代理的内置类型**不可被文件覆盖**（`scan_dir` 先去重），因此**没有**「回落到下一层」 |
| `GET /api/agents/:name/effective?cwd=\|session_id=` | **生效工具预览（只读）**：派给它一个任务时它实际能调用哪些工具、被哪一层拦下。与模式预览**同形**（§2.9），另有 `subject:"agent"`、`declared_tools`、`unrestricted`，并如实回显前提 `mode` / `allow_subagents:false`（限深 1）/ `goal_active:false`。未知类型 → **404** |

**`shadowed`（被忽略的定义文件）**：因与更高优先级的同名类型冲突而没有生效的文件，
每项含 `file` / `name` / `winner`（`builtin` 或赢家层级）/ `reason`（人读原因，**界面直接用它**）
/ `scope`（`project` \| `global`，**由后台给出**，界面据此精确删除那一层的文件、**不按路径反推**，
反推的后果是删错层）。
典型情形是手写一份 `.coder/agents/general.md`——子代理的内置类型不可被覆盖，
那个文件会被完全忽略。**必须如实下发**：不报的话用户改了文件只看到「一点变化都没有」，
既不知道原因也不知道该删它（日志里的 warn 用户看不到）。设置页「子代理」分区把它渲染成告警块。

- `tools` **两态**：不写（不限制）与写数组。**没有 `[]` = 全拒**这一档（与模式的 `tools` 三态不同）——
  空数组与不写等价，都是「不限制」；要收回能力就在数组里只列它该有的那几个工具。
  它是**真门禁**：写在名单外的工具既不下发也不可执行（2026-10-09 起，此前只是给模型看的建议）。
  写成什么样、实际拦住了什么，用 `GET /api/agents/:name/effective` 或设置页的「生效工具预览」核对。
  - **例外：协议工具（`update_plan` / `finish_task`）不受本名单约束**（2026-10-11 修正）。
    名单回答「这个类型能对外部世界做什么」，而这两个只是本轮的协议动作（一个写库、一个声明收尾），
    不碰任何外部资源。修正前只读类型（如内置 `explore`）拿不到 `finish_task`，而它自己的指令
    又要求用 `finish_task` 交付，模型只能在正文里写「本类型白名单只有……因此把结论写在这里」。
    **运行模式的 `tools` 仍然管得住它们**（那是用户显式写的词表，极简自己就列了这两个名字）。
- `tools` 的**写法与模式白名单同口径**（含 `mcp__<server>__*` 通配，见 §2.9），
  免得同一串字符在一个分区里能存、在另一个分区里 400。
- **内置类型只读**：`PUT /api/agents/general`（`explore` 同样）→ 400。手写 `<内置名>.md` 也**不会**生效
  （内置永远排在扫描结果之前）。
- 类型名会变成文件名，因此只允许字母数字与 `-` `_` `.`（≤64 字节），且**不得以 `.` 开头**
  （`scan_dir` 跳过点开头的文件，允许保存就等于允许一次「保存成功但清单里没有」的静默失败）；
  **三个入口都校验**（`GET`/`PUT`/`DELETE` 同样会拿名字去拼路径）。
- **新建时可「复制自」一个现有类型**（含内置类型：只读但可复制）：复制指令正文与 `tools`，
  **不复制** `description` / `when_to_use`——它们是模型选型依据，照抄会让两个类型难以区分。
- **新建时的名字判据**（与「模式」分区共用 `frontend/src/definitionNames.js`）：
  内置名 → 拦（后端 400，不可改写）；**目标作用域**已有同名 → 拦（保存会整份覆盖它）；
  **另一层**已有同名 → 不拦，只提示（那是合法的本层新建：项目级优先）。
  旧实现拿全量清单查重、把跨层同名也拦了，并且对内置名给了「会覆盖同层同名文件」的错误说法。
- **与「模式」分区共用同一套编辑骨架**（`frontend/src/settingsSplit.jsx`、
  `frontend/src/settingsScope.jsx`、`frontend/src/scopeGroups.js`）：列表同样只有`自定义`与
  `内置 · 只读`两节，项目级 / 全局只作行内小徽标；点编辑进单栏编辑页（左上角返回 + 定义名）。
  子代理字段依次为 `一句话职责` / `何时选用` / `工具白名单` / `系统提示词`（同样只写角色定义）；白名单默认显示摘要，
  点开才列工具，生效预览在页底默认折叠。项目级 / 全局只在新建时选择，已有定义的保存与删除
  恒作用在它自己的层。列表有纯前端筛选与行内删除二次确认，内置条目两个按钮禁用。
  细则见上面「设置页「模式」分区」。

### 4.1 设计说明

| 项 | 值 | 说明 |
| --- | --- | --- |
| 递归深度 | 限深 1 | 子代理会话不注册 `spawn_subagent` 工具、系统提示词不含子代理段——子代理不能再派生子代理（这也是 `GET /api/agents/:name/effective` 的 `allow_subagents:false` 的由来） |
| 子会话 | 独立 | 每个子任务创建独立会话，标题 `[子代理] {name}`，可在前端回看执行全过程 |
| 并发上限 | 5 | 同次派发的多个子任务并发执行（`MAX_CONCURRENCY`），同一轮多个 `spawn_subagent` 调用也并发 |
| 重试策略 | 3 次，退避 3s/9s | 单任务失败自动重试（`MAX_ATTEMPTS`），重试时向子代理追加「上次失败原因」帮助调整策略 |
| 结果截断 | 20KB | 回填与入库的结果按 UTF-8 字符边界截断（`RESULT_TRUNCATE_BYTES`） |
| 启动恢复 | `recover_stale` | 进程重启时遗留的 `running` 记录自动标记为 `failed`，避免僵尸记录 |

触发条件：主 agent 的 system 里仅当「主会话（非子代理）」时才注册该工具（子代理限深 1，不注册 `spawn_subagent`）；mock 模式（未配置 LLM）下不涉及子代理。

### 4.2 主 agent 视角的使用示例

LLM 决策到存在可并行的独立子任务（探索目录、调研代码、批量处理等）时，调用：

```json
{
  "tool": "spawn_subagent",
  "args": {
    "tasks": [
      {
        "name": "代码调研员",
        "description": "梳理 crates/app/src 各模块职责与依赖",
        "task": "完整任务描述：目标 / 验收标准 / 工作目录相对路径说明……"
      },
      {
        "name": "文档检查员",
        "description": "核对 docs 目录与代码现状的一致性",
        "task": "……"
      }
    ]
  }
}
```

工具返回 JSON 总览（作为 tool result 回填主会话，主 agent 据此继续决策与汇总）：

```json
{
  "ok": true,
  "results": [
    {"run_id": "sa-20250101-120000-0001", "name": "代码调研员", "status": "done", "session_id": "…", "result": "……"},
    {"run_id": "sa-20250101-120000-0002", "name": "文档检查员", "status": "failed", "session_id": "…", "error": "……"}
  ]
}
```

失败项包含 `error` 字段，主 agent 可自行决定重试、换方案或向用户说明。

### 4.3 查询 API

```bash
# 最近 100 条子代理运行记录（created_at 倒序）
curl "http://127.0.0.1:7610/api/subagents"

# 按主会话过滤
curl "http://127.0.0.1:7610/api/subagents?parent_session_id=<会话id>"

# 单条详情
curl "http://127.0.0.1:7610/api/subagents/<run_id>"
```

### 4.4 与无人值守的联动链路

无人值守两条入口均复用 `agent::run_chat`（允许派发子代理），因此全自动闭环成立：

```text
CLI（coder --unattended --task …）──┐
                                    ├→ agent::run_chat（主 agent）→ spawn_subagent
autopilot 任务（POST /api/autopilot）┘         │
                                               ├→ 子代理独立子会话并发执行（限 5，重试 3 次）
                                               ├→ 结果回填主会话 → 主 agent 汇总
                                               └→ CLI 退出码落盘 / autopilot 结果写入 <data_dir>/autopilot/
```

### 4.5 前端说明

SSE 新增两种事件类型（`ChatEvent`，serde `tag="type"` snake_case）：

```json
{"type": "subagent_start", "run_id": "…", "name": "代码调研员", "task": "……"}
{"type": "subagent_done",  "run_id": "…", "name": "代码调研员", "status": "done", "summary": "……"}
```

前端已**实时渲染**子代理进度：工具轮除上面两种事件外还会并行发出
`block_start` / `block_done`（`block_type="subagent"`），卡片可点下去看子会话自己的事件流。
注意 **`cancelled` 不是 `error`**：主任务停止时子代理随父取消，卡片应显示「已取消」而不是假失败
（历史上曾统一归为 error，误导过用户）。

### 4.6 subagent_runs 表结构

自建表（不改动 `db/mod.rs`，启动时 `ensure_schema` 幂等建表）：

```sql
CREATE TABLE IF NOT EXISTS subagent_runs(
    id TEXT PRIMARY KEY,             -- 运行 id：sa-<时间戳含毫秒>-<序号>
    parent_session_id TEXT NOT NULL, -- 派发方（主）会话 id
    parent_run_id TEXT,              -- 派发方 run（旧库经 ALTER 补列，可为空）
    parent_tool_call_id TEXT,        -- 对应主会话里那次 spawn_subagent 的 call_id
    task_index INTEGER,              -- 本次派发的批次序号（重复派发判据）
    name TEXT NOT NULL,              -- 子代理名称
    task TEXT NOT NULL,              -- 完整任务描述
    status TEXT NOT NULL DEFAULT 'pending',  -- pending → running → done / failed
                                             -- 进程重启遗留的 running 由 recover_stale 置 failed，
                                             -- 它那条子会话 run 则置 interrupted
    result TEXT,                     -- 成功结果（截断上限 RESULT_TRUNCATE_BYTES = 20KB）
    error TEXT,                      -- 失败原因
    session_id TEXT,                 -- 子会话 id
    attempts INTEGER NOT NULL DEFAULT 0,     -- 实际尝试次数
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_subagent_runs_parent ON subagent_runs(parent_session_id);
-- 防同一次派发的同一子任务被重复记录（部分唯一索引，三列都非空时才生效）：
CREATE UNIQUE INDEX IF NOT EXISTS idx_subagent_runs_parent_task
    ON subagent_runs(parent_run_id, parent_tool_call_id, task_index)
    WHERE parent_run_id IS NOT NULL AND parent_tool_call_id IS NOT NULL AND task_index IS NOT NULL;
```

`retry_history`（每次重试的原因）**不落库**，只存在于进程内，供 `GET /api/subagents/:id`
当场展示——避免为此改 schema，代价是重启后该字段为空。表结构与回收策略的权威读数的确在
`.coder/memory/database-schema.md`。

---

## 5. 规则系统（Rules）

工作区规则自动载入并注入系统提示词，**无人值守全程生效**（主 agent、子代理、autopilot、`--unattended` CLI 共用同一条提示词构建路径，每次运行时即时读取，文件改动自动反映到下一轮）。

### 5.1 规则来源（按固定顺序）

| 来源 | 说明 |
| --- | --- |
| `<工作区>/AGENTS.md` | 社区通用的 agent 指令约定文件，存在即载入 |
| `<工作区>/.specify/memory/constitution.md` | **项目宪法**（spec-kit 约定位置）：存在即载入，位置排在 AGENTS.md 之后、内置规则之前 |
| `<数据目录>/rules/` | **全局层规则**（`paths::rules_dir`）：与工作区规则同一套 frontmatter，本机所有工作区共用 |
| `<工作区>/.coder/rules/` | 目录下**全部文件**按文件名排序逐条载入（子目录与 `.` 开头隐藏文件忽略） |

**层叠（同名时更具体的一层胜出，不会两份并存）**：内置 < 全局 < 工作区。<br>
实现分两处：收集期由 `rules::read_rule_dir` 用工作区那份**替换**同名全局那条（位置留在原处）；
渲染期由 `rules::render_for_prompt` 丢掉与任一自定义规则同名的内置规则。
两层同名却各说一套时模型无从判断该听谁，所以是去重而不是并列注入。

**项目宪法与其它规则的两处不同**（`rules::CONSTITUTION_REL` / `CONSTITUTION_NAME`）：

- **恒全量**：不解析 frontmatter、不支持 `inject: index`——宪法要就是每轮都在场，
  「存在但内容不进提示词」正好违背它存在的意义。作者要控长度就自己写短。
- **读在最前**（AGENTS.md 之后、`.coder/rules/` 之前）：因此永远不会被工作区规则触顶
  （`MAX_RULE_COUNT` / `TOTAL_MAX_BYTES`）而挤掉；它自身仍计入总量，避免一份超长宪法把上下文撑爆。

**只认这一个路径**，不扫整个 `.specify/memory/`：那里按 spec-kit 语义是放宪法的地方，
不是规则目录；扫全目录会让「随手往里放个文件」意外变成每轮注入。

宪法由 `GET /api/rules` 的 `rules[]` 一并返回（`inject` 恒为 `full`），无需另设端点。

### 5.2 防失控参数（rules/mod.rs 常量）

| 常量 | 默认值 | 说明 |
| --- | --- | --- |
| `PER_RULE_MAX_BYTES` | 64 KB | 单条规则截断（UTF-8 边界安全，截断后提示模型用 read_file 读取完整文件） |
| `MAX_RULE_COUNT` | 50 | 规则条数上限 |
| `TOTAL_MAX_BYTES` | 256 KB | 全部规则总体积上限 |
| `PREVIEW_CHARS` | 200 | `GET /api/rules` 每条规则的预览字符数 |

读取失败 / 二进制文件（含 NUL）自动跳过并记录 warn 日志，绝不阻塞任务执行。
记忆库的上限（条数 / 名称 / 描述）自成一表，见 §5.6。
解码与 `identity` / `agents` 同一口径（支持 BOM / UTF-16 / GBK），因此中文 Windows 上另存成
ANSI/GBK 的规则文件不会被静默丢弃。

### 5.3 查询 API

```powershell
# 直接指定工作目录，或传 session_id 反查
curl "http://127.0.0.1:7610/api/rules?cwd=D:/proj"
# → {"cwd":"...","rules":[{"name":"AGENTS.md","description":"","inject":"full","source":"...","bytes":46,"truncated":false,"preview":"..."}],
#    "builtin":[{"name":"工程事实","description":"...","inject":"full","bytes":...}]}
```

前端入口：「⚙ 设置 → 📋 工具与能力」分区的「项目规则（当前工作区）」一节（打开任务会话后可见）。

前端入口：「⚙ 设置 → 📋 工具与能力」分区的「项目规则（当前工作区）」一节（打开任务会话后可见）。

## 5.5 命令（Commands）：人机双入口的流程指引

命令 = 「当前任务按什么流程推进」的可按需加载指引（默认模式的 SDD 阶段、缺陷修复三段、你自己写的流程）。
它与**技能**是两件事，别混：

| | 技能（§5 同层的 `skills`） | 命令（本节） |
|---|---|---|
| 回答 | **怎么做**某件领域工作（frida 动态分析、PAKE 打包…） | **按什么流程推进**当前任务（specify / plan / bugfix…） |
| 来源 | **只有磁盘**（不内置任何技能） | **内置（随版本发布）+ 全局 + 项目级三层** |
| 触发 | 模型自行 `use_skill`；用户 `/技能名` | 模型按 **`when` 触发条件自行路由**；用户 `/命令名` |

**两个入口共用一份定义**，不存在「两处各写一遍」：

- **模型入口（主要）**：首轮上下文里的「可用命令」段会逐条列出**触发条件**，模型对照用户的话自行路由，
  命中就调 `use_command(name=命令名)` 把指引读进来，再按指引推进——**用户无需输入任何斜杠命令**。
  例：用户说「我想添加一个导出功能」→ 命中 `specify` 的触发条件 → 模型先读它再开工。
- **人的入口**：输入区打 `/` 会列出全部命令（分组「流程命令」），选中即插入 `/命令名 `；发送时该命令的
  完整指引随消息注入（`/命令名 后面的文字` 就是任务描述）。同名时**技能优先**（你的领域技能优先于宿主随附的命令）。

**三层叠放**（同名以后加载者为准，项目级 > 全局 > 内置）：

```text
内置          crates/app/resources/speckit/commands/*.md（随 coder 版本发布）
<数据目录>/commands/*.md          全局：这台机器上所有工作区共用
<工作区>/.coder/commands/*.md     项目级（最高优先）
```

文件格式（与技能 / 子代理同一套 frontmatter 解析）：

```markdown
---
name: specify            # 缺省用文件名去扩展名；内置命令必须与文件名一致
description: 把需求写成规范  # 一行说明（清单展示用）
when: 用户提出新功能或行为变更时…   # **触发条件**：模型据此主动路由（缺它就只能靠人打斜杠）
---
正文 = 给模型的操作指引（阅知全文后按它执行）
```

| 端点 | 方法 | 作用 |
| --- | --- | --- |
| `/api/commands` | GET | 可用命令全量（内置 + 全局 + 项目级；带 `when`、`source`）。`cwd` 决定项目级那一层 |

- **内置命令 11 条**：`triage`（先分类）、`constitution`、`specify`、`clarify`、`plan`、`tasks`、
  `analyze`、`implement`、`converge`、`checklist`、`bugfix`——即默认模式 SDD 的逐阶段细则，
  与 `<数据目录>/spec-kit/commands/` 下的磁盘副本同源（后者供模型按路径读）。
  注意 `commands/` **不随上游刷新**（上游同名文件服务另一套 harness）：只有 `templates/` 跟随。
- **要换掉某一条**：在 `.coder/commands/<同名>.md`（项目级）或 `<数据目录>/commands/<同名>.md` 写一份，
  同名覆盖内置。**内置定义本身不可经界面/API 改写**（与模式同一条理由：那是随版本发布的流程）。
- **闸门**：`external = false` 的模式（极简）一个命令都拿不到（与 MCP / 插件 / 技能同一条闸）；
  判据唯一实现在 `commands::available`，四家消费者（工具装配 / 上下文段 / `use_command` 执行 / `/命令名` 注入）共用。
- **单条正文上限 32 KiB**，超出截断并提示用 `read_file` 读完整文件；命令名只允许 `[A-Za-z0-9-_.]`。

### 5.4 规则注入强度与目录清单

规则按层叠顺序，全部经 `rules::render_for_prompt` 进 `{{project_context}}`：

| 来源 | 注入方式 |
| --- | --- |
| `AGENTS.md`（工作区根） | **恒全量**（不解析 frontmatter、不参与「介绍/全量」机制） |
| 内置规则（`crates/app/resources/rules/*.md`） | 按每条 **frontmatter** 决定（同下表）；`index` 的正文落盘在 `<数据目录>/builtin-rules/`，按需 `read_file` |
| **全局规则**（`<数据目录>/rules/*`） | 同工作区规则那一行；同名时工作区那份覆盖它 |
| 工作区规则（`.coder/rules/*`） | 按每条 **frontmatter** 决定：`inject: full` 注入正文；缺省（= `index`）只注入**一行介绍**（名称 + 描述 + 路径），模型按需 `read_file` |

规则 frontmatter（两类规则同键，可选）：`name`（缺省取文件名去扩展名）、`description`（缺省取正文首行）、
`inject`（`index` 缺省 / `full`）。`GET /api/rules` 每条返回 `description` / `inject` / **`layer`**（`内置` / `全局` / `工作区`），
并单列 `builtin` 内置规则清单（含落盘 `path`）。**本仓 `.coder/rules/*.md` 全部标了 `inject: full`**（否则正文不再进 system）。

工作区根目录清单**不进上下文文字段**：它由 `rules::collect_root_files` + `rules::render_root_files`
取到后，在首轮注入为一次 `list_dir` 的**工具调用 + 结果** —— 模型看到的与它自己调 `list_dir`
得到的结果**同形同源**。落库两行：`assistant`（带 `tool_calls`、`kind='workspace_files'`）+
`tool`（结果正文），判据即该 `kind` 标记，只在会话首轮注入一次。
工作区根**一层**条目名（目录带尾随 `/`），只给名称不给大小/时间，上限 `MAX_ROOT_ITEMS` = 200 条；
目录不存在/不可读 → 清单为空 → 不注入（该场景另有「工作区目录不存在」段说明）。

**记忆索引住在 system（§5.6），不在首轮上下文**：`rules::render_project_context` 在规则之后
追加 `## 记忆库`（只列介绍行）。原首轮上下文的「工作区记忆」段**仍不得加回**——两者载体不同，
别混（见 `.coder/rules/系统指令构建.md`）。

---

### 5.6 记忆库（三层）

记忆 = 跨会话的**事实缓存**（适用条件 + 结论），与规则（「必须怎么做」）是两回事。
三层按**目录归属**划分，同名条目只保留最具体的那一层（模式 > 工作区 > 全局）：

| 层 | 目录 | 生命周期与适用范围 |
| --- | --- | --- |
| 模式 | 模式容器内 `.coder/memory/`（全局层模式即 `<数据目录>/modes/<模式名>/.coder/memory/`；项目级模式即 `<工作区>/.coder/modes/<模式名>/.coder/memory/`） | 跨会话，只在本模式生效 |
| 工作区 | `<工作区>/.coder/memory/` | 本工作区（**会话工作区可能每会话重建**，短命草稿放这里） |
| 全局 | `<数据目录>/memory/`（默认 `%APPDATA%\coder\memory`） | 跨会话、跨工作区（这台机器的通用事实） |

**为什么必须分三层**：会话工作区是每会话重建的，写进工作区层的记忆会随工作区一起消失；
而模式容器跨会话稳定。「这份知识活多久、给谁看」由此显式化——分不清时先问这两个问题。
模式层目录由**模式定义文件的父目录**推出（与模式专属技能同一口径）：定义落在哪一层，
它的记忆就在哪一层；内置模式无落盘定义，因而没有模式层。

**注入什么**：只注入**介绍行**（名称 + 描述 + 路径），正文一律按需 `read_file`
（与规则的 `inject: index` 同一思想）。因此记忆条数增长不会线性吃掉上下文预算，
而模型仍知道「库里有什么、该读哪一个」。**装配单点**是 `rules::render_project_context`。

介绍行**按层分组**：每个在场层先给一次目录（`### 工作区（<目录>）`），条目只写
「名称: 描述（文件名）」，相对该目录解析。这样同一层的 55 条不再各重复一遍绝对路径
（实测该段 5534 → 2761 字符，省 50%）。同层目录不一致的条目回退为写完整路径，
不会让模型读错地方。

**收录范围**：只收顶层的 `*.md` / `*.txt`（跳过子目录与 `.` 开头的隐藏文件），
因此各层的 `archive/` 天然不入索引。名称取 frontmatter `name`（缺省用文件名去扩展名），
描述取 `description`（缺省用正文首行）。

**上限**（`crates/app/src/memory.rs`）：条数 `MAX_MEMORY_ITEMS` = 60（超出整条丢弃并 warn）；
名称 `MAX_MEMORY_NAME_CHARS` = 80 字符；描述 `MAX_MEMORY_DESC_CHARS` = 120 字符。
二进制与读取失败逐条跳过，非 UTF-8 编码（GBK 等）经 `encoding::decode_file_bytes` 正确转码，
绝不阻塞任务。

**生效方式**：每次组装 system 时重新读取（每个 run 一次），改完**下一个 run** 生效，不必重启。
新增一条记忆不必登记到任何清单——放一个 `*.md` 进去即出现在 `## 记忆库` 段。

---

## 6. 工具系统（Tools）

文件与命令工具为**内置工具**（fs / shell 直接编译进主程序），无外部插件进程。
「编译进来」不等于「随时可用」：**默认是全部可用的**（默认模式不裁剪），
只有任务跑在一个 `tools` 白名单的模式里（如极简，或自建的收窄模式）才会按那份清单收窄 ——
工具限制**只在模式里**，已无项目级开关（见 §2.9）。

白名单是**绝对名单**，内置与外部（MCP / 插件）工具走同一道门：名单里没写就不下发。
外部工具可以逐条精确列出，也可以写一条前缀通配（`mcp__github__*` / `ex__*`）静态覆盖整个
来源——写法与收紧规则见 §2.9 的「HTTP API」段。

### 6.1 工具清单

| 工具 | 说明 |
| --- | --- |
| `read_file` / `write_file` / `list_dir` | 文件读写与目录浏览（相对路径基于会话 cwd，绝对路径直接使用）；`read_file` 可选 `start_line` / `end_line`（1 起、双端包含）只取某几行，**读大文件的中段不需要走 shell** |
| `edit_file` | 定点编辑（增强编辑引擎）：按上下文替换/插入，失败时报出相似片段位置 |
| `search_code` | 按内容搜索工作目录（**字面子串**，非正则）：`文件:行号: 内容`；`patterns` 可给多个子串取**或**（取代 `a|b` 正则写法），`context` 可附带命中行前后各 N 行（0-20）；自动跳过 .git / target / node_modules 等噪声目录与二进制文件；结果默认 100 条、最多扫描 4000 个文件 |
| `run_command` | 同步执行命令：看门狗超时（默认 60s / 上限 300s）+ 进程树终止、stdin 支持、输出头尾截断 + 全量落盘 |
| `run_background` | 后台异步执行（默认 1h 超时，最大 24h），返回 task_id |
| `wait_task` / `get_task_output` / `kill_task` | 后台任务等待 / 读输出 / 终止 |
| `ask_user_question` | **阻塞式**向用户提 1-4 个选择题（最长等 30 分钟），回答以工具结果回填（见 §6.3） |
| `update_plan` | 维护当前任务的结构化计划（复杂任务建两步以上计划，逐步更新状态） |
| `finish_task` | 结束当前任务并给出**交付结论**。模型只吐正文不调它时会追问一次（整轮限一次）；追问后仍以正文收尾则**按完成结束**，不记 error。`summary` 是本次任务**唯一**的结论，渲染成一张**结论卡**（默认展开）显示在对话末尾；同一轮的正文会被折叠成一行「过程叙述」（可展开，库里两份都留） |
| `use_skill` | 加载技能（`SKILL.md`）完整说明，清单见上下文的「可用技能」段 |
| `spawn_subagent` | 派发子代理（并发 5、单任务重试 3 次、限深 1，见 §4） |
| `mcp_reconnect` | 主动重连某个外部 MCP server（`server="*"` 重连全部） |

以上 16 个即当前内置全集（权威读数：`GET /api/tools` 的 `tools` 数组）。`use_skill` /
`spawn_subagent` / `mcp_reconnect` / `update_plan` / `finish_task` 是**条件性内置工具**，
由 `tool_catalog::append_conditional_defs` 与其余工具走同一条装配流水线；
其中 `update_plan` / `finish_task` 是**协议工具**：不受只读门禁与 `external` 约束，但仍是
模式 `tools` 白名单的**普通成员**（roster 是绝对白名单，名单里没写就不下发，所以内置模式都把它们显式列入）。

### 6.2 查询 API

```powershell
curl "http://127.0.0.1:7610/api/tools"
# → {"builtin":true,"tools":[{"name":"read_file",...}],"mcp_tools":[...],"plugin_tools":[...]}
```

`mcp_tools` 为已连接 MCP server 的工具（`mcp__<server>__<tool>`），`plugin_tools` 为已连接 HTTP 插件的工具
（`ex__<plugin>__<tool>`）。前端入口：「⚙ 设置 → 📋 工具与能力」分区
（工具按来源分为内置 / MCP / 插件三组，与技能 / 子代理类型 / 项目规则同页，各节默认折叠）。
后台任务仅存于内存，主进程重启后丢失。

### 6.3 用户提问（`ask_user_question`）

模型可以**阻塞式**向用户提 1-4 个选择题，把用户的选择当作工具结果拿到后再继续。
与「在正文里发问」的区别是后者**不阻塞**——正文发问时模型会按自己的假设继续往下做，
用户看到问题时改动已经落地了。实现见 `crates/app/src/ask.rs`。

- **参数**：`questions`（1-4 个）；每项 `{ question, header(≤16 字符), options(2-4 个), multiSelect? }`；
  每个选项 `{ label(≤60 字符), description, preview? }`（`preview` 是选中时展示的 Markdown，仅单选有效）。
- **校验在代码里做**（不假定 provider 会执行 JSON Schema 的 `maxLength` / `minItems`）：问题数、选项数、
  各字段长度、重复问题、重复选项名，以及**保留选项名** `其他（自行输入）`——那一行由宿主自动追加，
  模型自己写同名选项会被拒，并收到一句可读的报错（含该怎么改）。
- **等待上限可配置**（默认 1800 秒 = 30 分钟）：设置页「提问与目标」分区可改，设置键
  `ask_timeout_secs`（范围 10–86400 秒）。超时后本次提问作废，模型收到一份**可执行**的说明
  （按自己的判断继续、把假设写进交付说明），不会被诱导重试同一问题。
  长期目标（goal）轮里改用另一个更短的上限 `goal_ask_timeout_secs`（默认 120 秒）——见 §3.4。
  工具描述里的时限说明由该常量插值，两处不会漂移。
- **只有有界面的执行环境能问**：主会话可以；子代理调用会**立刻**被拒并附替代做法
  （前端只订阅主会话的事件流，子代理没有独立的提问通道，给它通道只会白等到超时）。
- **挂起数上限 64**（`ask::MAX_PENDING_ASKS`）：达到上限时拒绝新提问而**不驱逐**旧提问
  （驱逐会让那条工具调用永远等不到回答）。挂起数在 `GET /api/health` 的 `ask.pending` 可观测。
- **进程重启会丢掉挂起中的提问**（注册表只在内存里，与工具调用同寿）：恢复任务时该调用以「结果缺失」占位继续，
  模型通常会重新提问。

**回答端点**（前端卡片提交用；也是唤醒阻塞中工具调用的唯一入口）：

```powershell
curl -X POST "http://127.0.0.1:7610/api/runs/<runId>/answer" -H "Content-Type: application/json" -d '{
  "call_id": "<tool_start 事件里的 call_id>",
  "cancelled": false,
  "note": "顺手把文档也更新一下",
  "answers": [{"question_index": 0, "selected": ["Bearer"], "custom": ""}]
}'
# 202 已投递；400 载荷不合法（越界索引 / 未知选项 / 单选多投）；404 任务不存在；
# 409 该 call_id 没有挂起的提问（已回答 / 已超时 / 任务已取消 / 服务重启过）
```

载荷与后端 `ask::Submission` 同形。校验失败**不投递**（一份对不上问题的答案会让模型拿到无法对应的东西），
且条目在投递成功前不会被摘掉——因此「改对之后用同一个 `call_id` 再提交」一定能送到。

前端：卡片 `frontend/src/toolCards.jsx::AskCard`，数据层 `frontend/src/askCard.js`（保留行标签与后端
`ask::CUSTOM_LABEL` 逐字一致，两侧各有测试钉住）。

### 6.4 任务结论卡（`finish_task.summary`）

**结论只应出现一次。** `finish_task` 的 `summary` 是本次任务的**唯一**交付结论，渲染成一张
默认展开的**结论卡**（`frontend/src/toolCards.jsx::FinishCard`）放在对话末尾；同一轮模型写出的
正文会被折叠成一行「过程叙述（结论见下方任务结论卡）」，点击可展开。

- 为什么这么定：实测（2026-10-08，本机 7 次结束任务）有 **6 次**同轮正文与 `summary` 都非空、
  各 1200~2500 字、**措辞不同**——界面上因此是「正文气泡 + 工具行摘要 + 工具详情」三份结论。
  收敛不改库：两份都照常落库（审计事实），只改渲染。
- 折叠对**两条渲染路径**都生效：本轮实时（UI blocks）与刷新后（`messages`）。
  只折叠一条会重演「实时看到的与刷新后不一致」。
- 成功的 `finish_task` 不再渲染工具行（结论就是那张卡）；**失败/未收尾**的调用照常渲染成
  普通工具行，让用户看见它没成功。判据是结果里的 `ok:true` **且** `finished:true`，
  与后端 `agent::last_finish_summary` 同口径。

**`summary` 的内容格式是 HTML（不是 Markdown）**，规则写在工具 description 里（模型可见的唯一说明）。
落进前端后的处理链：`marked.parse` → `DOMPurify.sanitize` → 结论卡的**样式收口**。

| 项 | 可用 | 说明 |
| --- | --- | --- |
| 内联 `style` | ✅ | 装在 `style` 属性里 |
| 主题变量 | ✅ | `var(--text)` / `--text-dim` / `--text-faint` / `--accent` / `--accent-2` / `--ok` / `--err` / `--panel` / `--panel-2` / `--panel-3` / `--border` / `--border-soft`，随主题自适应 |
| 预定义类名 | ✅ | `fcon-section`+`fcon-h`、`fcon-kpis`+`fcon-kpi`+`fcon-kpi-v`+`fcon-kpi-k`、`fcon-badge`（可加 `fcon-ok`/`fcon-warn`/`fcon-err`）、`fcon-note`、`fcon-list`+`fcon-li`、`fcon-file`、`fcon-grid`、`fcon-mono`。**清单三方一致**（后端 description / `frontend/src/finishCard.js` / `styles.css`），由 `finishCard.test.mjs` 机械钉住 |
| 标准标签 | ✅ | `<table>` 已有样式；`<details>` 可折叠 |
| `<style>` / `<script>` / `<link>` / `<iframe>` | ❌ | 被 DOMPurify 剥除（实测：`<style>` 剥掉、内联 `style` 保留） |
| `position` / `top` / `inset` / `z-index` / `float` / `transform` 等 | ❌ | 会被**样式收口**剥掉（`finishCard.js::stripUnsafeStyleProps`）：这些值能把结论卡变成全屏遮罩，且刷新后依然如此。其余声明（配色/间距/边框/圆角）原样保留 |
| `!important` | 被去掉 | 内联样式本就优先于样式表，加它只会与卡片样式打架 |
| 整段 ```html 围栏 | 自动剥 | 模型若把 HTML 包进代码围栏，`unwrapCodeFence` 会剥掉外壳（否则会渲染成一整块源码） |

- `summary` 上限 `finish.rs::MAX_SUMMARY_CHARS = 8000` 字符（**硬上限**，补出的结束标签也计入）：
  HTML 的标签与样式比纯文本多占约 30%~60%，4000 会把一张正常规模的卡片拦腰截断。
  超限时**按标签边界截断**（`finish.rs::truncate_at_boundary`）——从硬切点向前找到最近的 `>`，
  再回退到标签栈能配平的位置并补上结束标签，因此超限的卡片是一个**结构合法**的片段
  （缺的是尾部内容，不是版式）。回退上限 `TRUNCATE_BACKTRACK_CHARS = 4096`；
  实在配不平就退回硬切点，保「有界」优先。
- 若截断仍使末尾标签不闭合（或模型自己把 HTML 写坏了），结论卡渲染前会检测到并显示
  `已截断` 徽标 + 一条说明，而不是让用户对着一张少了一截的卡猜原因。
- **三方清单漂移是静默失效**：类名只在其中一方存在时，界面不报错，只是「看起来没生效」。
  改任一处务必同时改另两处，并跑 `node frontend/src/finishCard.test.mjs`。

---

## 7. MCP 与工具插件（外部工具）

coder 支持两类外部工具来源，**互相独立**：

| | MCP | HTTP 插件 |
| --- | --- | --- |
| 协议 | JSON-RPC 双工（stdio / streamable HTTP） | 纯 REST 三端点 |
| 实现 | `mcp/mod.rs` | `plugins/mod.rs` |
| 配置 | `<数据目录>/mcp.json` + `<工作区>/.coder/mcp.json` | `<数据目录>/plugins.json` |
| 工具全名 | `mcp__<server>__<tool>` | `ex__<plugin>__<tool>` |
| 语言限制 | 需 MCP SDK | **任何语言**（只要能起 HTTP 服务） |
| **能否使用** | 连接由 `mcp.json` 决定，**但还受运行模式的 `tools` 白名单约束**：白名单是**绝对名单**，外部工具要显式列出（或写 `mcp__<server>__*` 通配整个 server）才下发；默认模式不裁剪 = 全部可用；极简是绝对白名单，且更早一道 `external = false` 根本不接入外部扩展（见 §2.9） | 同上：受模式 `tools` 白名单约束（`ex__<plugin>__<tool>` 精确名或 `ex__<plugin>__*` 通配），另由 `plugins.json` 的 `enabled` 决定是否连接 |

### 7.1 MCP server 配置

MCP 配置有**两处**：全局 `<数据目录>/mcp.json` 与项目级 `<工作区>/.coder/mcp.json`。
项目级同名 server **覆盖**全局同名条目（与身份 / 规则一致的「项目优先、全局兜底」口径）；
工作区根由环境变量 `CODER_PROJECT_DIR` 指定，未设置时取进程当前工作目录。

格式兼容 pi / Claude Desktop 的 `mcp.json`：

```json
{
  "mcpServers": {
    "ahk":    { "command": "node", "args": ["server.js"], "env": { "K": "V" }, "lifecycle": "lazy",
                "whenUse": "需要写 / 检查 AutoHotkey 脚本时" },
    "github": { "url": "https://api.githubcopilot.com/mcp/", "headers": { "Authorization": "Bearer x" } }
  }
}
```

字段闭集（**只认这些，多写的键被静默忽略**）：`command` 与 `url` 二选一（stdio / streamable HTTP）、
`args`（仅 stdio）、`env`（仅 stdio，追加到子进程环境）、`headers`（仅 HTTP，每个请求发送）、
`enabled`（默认 true；false 的 server 既不连接也不暴露工具）、
`lifecycle`（`eager` 默认，启动连接 / `lazy` **按需**——不自动连接，工具也不预先下发，见下）、
`requestTimeoutMs`（**同时**作用于连接与工具调用；缺省回落 30s 连接 / 60s 调用）、
`whenUse`（可选字符串，一句话说明「什么时候该连接这个 server」；**只影响展示**——下发给模型的提示与
设置页卡片，不参与连接决策，见下）。

**`lifecycle: "lazy"` = 按需加载**（2026-10-11 改语义）。工具 schema 只有在 server **连接之后**
才可能下发（必须先握手 + `tools/list` 才知道它有什么工具），因此 lazy 的 server 在任务开始时
**也不连接**，其工具不进请求。模型从首轮上下文的「可按需加载的 MCP 服务器」段得知清单，
调用 `mcp_reconnect(server="名称")` 连接；连接成功后该 server 的工具从**下一个工具轮**起进入
可用工具列表（同一次 run 内即生效，靠 `McpManager::revision` 驱动每轮的能力边界比较）。
断开或禁用后，工具从下一个工具轮起消失。

为什么需要这一档：MCP 工具的 schema 是**每个请求固定注入**的上下文开销。实测本机 5 个 server
（IDA / 逆向工具链 / 浏览器自动化等）共 394 个工具、约 63 万字节 schema ≈ **21 万 token/请求**，
而多数任务一个都用不到。改前 `lazy` 的语义是「首个任务前连接」——与 `eager` 的实际差别只剩
晚连几秒，工具一样全量注入。`mcp_reconnect(server="*")` 只重连**当前已连接**的 server，
不会把未连接的也一并加载（那正是这条设计要避免的）。

**`whenUse` = 给模型的「选型依据」**（2026-10-13 新增）。工具 schema 不在场时，`- 名称（传输）` 说明不了
「这个任务要不要连它」——写上 `whenUse` 后，首轮上下文段的条目变成 `- 名称（传输）：<提示原文>`，
段首也点明这句话是适用场景。设置页 MCP 卡片同时显示这一行（单行省略，悬停看全文），因此
**字段名拼错时能当场发现**（多写的键被静默忽略，没有别的地方会报错）。未配置 / 空串 / 纯空白 = 未配置
（不留空尾巴）；进上下文前会折叠空白（换行不会撑坏列表）并按 200 字符截断（`mcp::MAX_WHEN_USE_CHARS`）。
它**不影响**连接、超时与生命周期；改它经 5 秒热重载生效，但只对**新会话**可见（上下文段按会话一次性注入）。

**`requestTimeoutMs: 0` = 不限时**（2026-10-11 新增）。为什么不只是「配一个大数」：有真实耗时的
MCP 工具（浏览器抓取、IDA 批量分析、跑长测试），任何有限上限都会掐断正在正常干活的调用，
而大数只是把问题推后、不表达意图。三个取值语义不同，不要混：**未配置** → 回落默认值；
**正数** → 用它；**`0`** → 全程不套超时。改动前 `0` 会被当成 0 毫秒（近乎必失败），没有「不限时」这一档；
连接超时 / 工具列表拉取 / 工具调用三处共用 `mcp::run_with_timeout`（单一实现，避免漏改一处）。

> `idleTimeout` 仅为兼容旧配置保留在结构体里，**当前实现不生效**（`#[allow(dead_code)]`），
> 不要依赖它做空闲回收。

任一 server 连接失败只标记 `failed` 并记录原因，**不阻塞启动、不影响其它 server 与内置工具**；
每轮任务开始（`ensure_eager_connected`）只对未连接的 **eager** server 重试——`lazy` 是按需的，
不自动连接也不自动重试（见 §7.1）。排查一律先看 `GET /api/mcp/servers` 的
`status` 与 `error`，不要凭日志猜。字段级契约的权威在 `.coder/rules/mcp配置字段.md`。

**热重载（文件监测）**：进程每 5 秒检查两份配置文件的指纹（存在性 + mtime + 大小），
任一变化即重读并**差量对账**（新增 / 变更 / 移除 / 不变四类分别处理，未变条目保留现有连接、不重连）。
因此外部新增、编辑或**恢复**（误删后找回）`mcp.json` 后无需重启进程即可生效；
删掉某个 server 即断其连接并从工具列表移除。手动触发用 `POST /api/mcp/reload`。

### 7.2 HTTP 插件配置

```json
{
  "plugins": [
    { "name": "github", "url": "http://127.0.0.1:1234", "vars": { "token": "ghp_xxx" } }
  ]
}
```

插件需实现三端点 REST 契约（`GET /manifest` + `POST /tools/<tool>/invoke`，`GET /health` 可选且
coder 不调用）。coder 每次调用把业务参数留在 JSON body 顶层，并追加保留字段 `_coder`
（`{session_id, cwd, vars}`）；向后兼容仍发送请求头 `X-Coder-Session-Id` / `X-Coder-Cwd`，
**旧的 `X-Coder-Var-<key>` 变量头已移除**，新插件一律从 `_coder.vars` 读变量。
**完整契约见 [`docs/PLUGIN-API.md`](./PLUGIN-API.md)**。动态工具快照、MCP/插件生命周期与缓存边界见 [`docs/DESIGN-dynamic-mcp-plugin-lifecycle.md`](./DESIGN-dynamic-mcp-plugin-lifecycle.md)。

### 7.3 管理 API

| 端点 | 方法 | 说明 |
| --- | --- | --- |
| `/api/mcp/servers` | GET | MCP server 列表与状态（含全局/项目两份配置路径）；每项带 `whenUse`（未配置为空串） |
| `/api/mcp/reload` | POST | 手动重载 MCP 配置（重读两文件并对账，返回变更摘要） |
| `/api/mcp/servers/:name/reconnect` \| `/stop` \| `/enabled` | POST | MCP 重连 / 断开 / 启停（启停写回**该条目来源文件**，项目条目写项目配置） |
| `/api/plugins/servers` | GET | 插件列表与状态（只回 vars 键名，不回值） |
| `/api/plugins/servers/:name/reconnect` \| `/stop` \| `/enabled` | POST | 插件重连 / 断开 / 启停（启停写回 plugins.json） |

前端入口：「设置 → MCP 服务器」与「设置 → 工具插件」两个分区（插件卡片可增删改、启停、重连，
写回 `plugins.json`；详见 `docs/PLUGIN-API.md` §6）。

---
## 8. 环境变量

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `CODER_PORT` | `7610` | HTTP 服务端口（`127.0.0.1`） |
| `CODER_DATA_DIR` | `%APPDATA%\coder` | 数据目录（可执行文件所在目录无关；SQLite、`mcp.json`、`plugins.json`、`skills/`、`system.md`、autopilot 结果均在此） |
| `CODER_PROJECT_DIR` | 进程当前工作目录 | 工作区根目录（解析项目级 `.coder/` 配置：MCP、身份、追加指令、规则等） |

### 8.1 数据目录布局

所有可变配置与数据统一位于**全局配置目录**（默认 `C:\Users\<用户>\AppData\Roaming\coder`）：

```text
<数据目录>/data.db      SQLite（会话 / 消息 / 任务 / 设置）
<数据目录>/mcp.json     MCP server 全局配置
<数据目录>/plugins.json HTTP 工具插件配置
<数据目录>/skills/      技能目录（每个技能一个子目录，含 SKILL.md）
<数据目录>/system.md    全局默认身份文件（无 frontmatter，整段正文即身份说明）
<数据目录>/system_append.md  全局系统指令追加段（整段正文作为「## 自定义指令」段紧跟角色段之后）
<数据目录>/agents/      全局子代理类型（每个类型一个 <类型名>.md）
<数据目录>/autopilot/   无人值守结果落盘
```

项目级配置（优先级高于同名全局配置）位于工作区根（`CODER_PROJECT_DIR` 或进程工作目录）下的 `.coder/`：

```text
<工作区>/.coder/mcp.json          项目级 MCP 配置（同名 server 覆盖全局，自动监测热重载）
<工作区>/.coder/system.md         项目级身份（优先级最高，覆盖内置身份段）
<工作区>/.pi/system.md            项目级身份（pi 兼容，.coder/system.md 缺失时兜底）
<工作区>/.coder/system_append.md  项目级系统指令追加段
<工作区>/.pi/system_append.md     项目级系统指令追加段（pi 兼容兜底）
<工作区>/.coder/rules/            项目级规则
<工作区>/.coder/agents/           项目级子代理类型
<工作区>/.coder/memory/           工作区记忆
```

解析优先级：`CODER_DATA_DIR` 环境变量（非空即用，最高优先）→ 平台默认：Windows `%APPDATA%\coder`（Roaming，`APPDATA` 缺失时回落 `~/.coder`）/ 类 Unix `$XDG_DATA_HOME/coder`（未设置则 `~/.local/share/coder`）。

> 默认身份按 `<工作区>/.coder/system.md`（优先）→ `<工作区>/.pi/system.md`（pi 兼容）→ `<数据目录>/system.md`（兜底）取首个非空，都无则内置身份。
> 系统指令追加段按 `<工作区>/.coder/system_append.md`（优先）→ `<工作区>/.pi/system_append.md`（pi 兼容）→ `<数据目录>/system_append.md`（兜底）取首个非空。
> 系统指令固定文案是 `crates/app/resources/prompt/**` 与 `crates/app/resources/rules/**` 的模板文件
> （`include_str!` 编译期内嵌，见 §1.4.1）。
> 技能（Skills）无工作区级目录，仅全局 + 可经 `skills_dir` 覆盖。

示例：

```powershell
$env:CODER_PORT = "8080"
$env:CODER_DATA_DIR = "D:\coder-data"
.\coder.exe
```

---

## 9. 构建说明

前置要求：Rust（stable，含 MSVC 工具链）、Node.js + npm（仅前端源码变更时需要）。

```powershell
# 静态门禁（构建前先跑；退出码 = 失败步骤数，0 为全绿）
pwsh ./check.ps1            # fmt / clippy(-D warnings) / Rust 测试 / 前端契约 / 前端构建
pwsh ./check.ps1 -Fast      # 只跑 fmt + clippy（边写边查）
pwsh ./check.ps1 -Backend   # 只跑 Rust 侧三项
pwsh ./check.ps1 -Frontend  # 只跑前端步骤
pwsh ./check.ps1 -E2E       # 追加「端到端（真实网关）」，需本地 LLM 网关在线，故默认不跑

# 开发期单独编译（不部署、不触发重启）
cargo build -p app            # 产物: target/debug/coder.exe
cargo build --release -p app  # 产物: target/release/coder.exe

# 发布构建与部署：前端(vite) + 后端(release --workspace) + 写产物
pwsh ./build.ps1
pwsh ./build.ps1 -SkipFrontend   # 前端源码未改动时（需已有 frontend/dist/index.html）
```

- **前端已内嵌**：`frontend/dist` 通过 rust-embed 编译进二进制，正常运行无需额外部署前端文件；只有前端源码变更后才需要重跑 `build.ps1`（或 `npm run build` + `cargo build`）。
- **`build.ps1` 不覆盖 `dist/coder/coder.exe`，也不重启任何进程**：它只把
  `target/release/coder.exe` 复制为**不被运行进程占用**的 `dist/coder/coder.exe.new`，等 5 秒后退出。
  真正的替换与重启由仓库外的 `RoboTask.exe` 看门狗完成（约 2 秒内）。因此：
  **不要手工替换/重启 `coder.exe`**（会与看门狗争抢文件造成重启竞态），也不要「先停服务再编译」。
  细节、判据与恢复链路见 `.coder/rules/build-test.md`（权威）。
- 启动方式（首次部署或看门狗不在位时）：`cd dist\coder; .\coder.exe`，访问 `http://127.0.0.1:7610`。
  数据目录为全局 `%APPDATA%\coder`，与发布目录无关。
- 前端源码改动**必须跑 `npm test`**（含四条静态检查）：JS/JSX 没有编译期标识符检查，
  「用了没导入」不会让 `vite build` 失败，只会在浏览器里抛 `ReferenceError` 并炸掉整棵 React 树。

---

## 10. 常用故障排查

| 现象 | 排查方向 |
| --- | --- |
| 回复带 `[mock 模式]` | 未配置模型，见 1.2；`llm_active` 是否指向存在的模型名 |
| 无人值守任务 failed：「LLM 未配置…」 | 先完成 LLM 配置再提交任务 |
| 日志出现「自动压缩失败，降级为硬裁剪」 | 摘要调用失败（网络/额度），已自动降级，无需处理但建议检查模型可用性 |
| 日志出现「强制压缩后重试」 | 触发溢出自恢复（2.3），上下文超窗口 |
| 任务一直 running | 先看 `GET /api/health` 的 `uptime_secs`：进程刚起说明发生过重启。**主会话任务重启后由 `recover_runs` 自动续跑**（不会停在 running）；只有**无人值守任务**重启后会被 `recover_stale` 标为 failed，子代理遗留记录同理。查日志与 `GET /api/autopilot/:id` |
| 改了 `.coder/modes/**/mode.md` / `mcp.json` / `plugins.json` 不生效 | `mcp.json` / `plugins.json` 都是热重载（指纹周期任务，约 5 秒一轮）。模式定义要**分面看**：工具面（`tools`/`read_only`/`external`/`skills`）每个工具轮重算、下一轮即生效（无监测线程、也无 reload 端点）；**提示词面（`mode.md` 正文）与技能清单段只在会话首轮注入并落库**，同一会话里改正文需**新建会话**才看得到。先确认改的是**该会话自己工作区**的那份，再确认文件是 UTF-8 无 BOM（带 BOM/UTF-16 会被丢弃）；要立即生效用 `POST /api/mcp/reload` / `POST /api/plugins/reload` |
| 子代理任务 failed：「subagent runner 未注册」 | 启动流程被绕过（正常经 main 启动必然注册）；检查启动日志 |
| 子代理运行记录查询 404 | run_id 是否正确；进程重启后遗留 running 记录会被标记 failed（非丢失） |

