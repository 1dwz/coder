# coder 配置文档

> 文档索引与「docs / `.coder/rules/` / `.coder/memory/` 三者分工」见 [`README.md`](./README.md)。

**章节导航**（新增小节请一并登记本表）：

| § | 主题 |
| --- | --- |
| 1 | LLM 配置（模型来源、用途绑定 §1.1.1、思考等级 §1.1.2、模型编辑界面与目录自动填充 §1.1.3、mock、系统提示词 §1.4、监听地址与局域网鉴权 §1.5） |
| 2 | 上下文压缩（§2.1–2.4，含手动压缩 §2.4）、任务管理（§2.5）、工具图片保留上限（§2.6）、健康读数（§2.7）、单系统提示词（§2.9，`.coder/system.md` + `.coder/append_system.md`）、文件快照与撤销（§2.10）、会话与工作区命名（§2.11）、提示音（§2.12）、**运行中插入与排队（§2.13）** |
| 3 | 无人值守（Autopilot）与 headless CLI |
| 4 | 子代理（Sub-Agent） |
| 5 | 规则系统（Rules，含注入强度（介绍/全量）与目录清单的采集口径 §5.4）、**命令（§5.5，人机双入口的流程指引）**、**记忆库（§5.6，两层：工作区/全局）** |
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
`agents` 子代理、`catalog` 工具与能力、`tasks` 任务监控、`storage` 存储。权威清单在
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

**主 agent 只有一条 system 装配路径**（详见 §2.9）：

```
system 消息 = 一份 minijinja 模板（prompt_builtin::SYSTEM_TEMPLATE）把下列变量编排而成
├─ role                内置 DEFAULT_ROLE（身份）；可被 .coder/system.md（优先）或 .pi/system.md 替换
├─ instructions        内置 DEFAULT_INSTRUCTIONS（行为契约：任务连续性 / 反惰性 / 注入防护 /
│                       动作分级 / 工具获取 / 业务链路保真 / 凭据 / 完成判定 / 失败止损 /
│                       跨会话记忆 / 交付质量）；不可覆盖
├─ engineering_facts   ENGINEERING_FACTS（路径 / 端口 / 库名 / 编码口径 / 各载体生效方式）；不可覆盖
├─ rules               AGENTS.md（全文）+ 全局规则 + 工作区规则
├─ memory              记忆库介绍行（正文按需 read_file）
└─ env                 工作目录 + OS/ARCH + 本轮模型事实
```

`.coder/append_system.md` 存在且非空时经同一套变量渲染后作为**最后一个非空段**追加。

子代理用**同一份模板**：`role` 换成它自己的类型指令（`.coder/agents/<名>.yaml` 的 `instructions` 或内置
`GENERAL_INSTRUCTIONS` / `EXPLORE_INSTRUCTIONS`），其余变量照旧——规则与记忆对子代理同样适用。
子代理不读主 agent 的两份项目文件。


- **首轮上下文段**（`ContextBuilder::build_context`，作为**首轮 user 消息**注入一次、落库
  `kind='context'`）：**可用技能清单** + **可按需加载的 MCP 服务器清单** + **可用命令清单**
  + **工作区目录不存在提示**。
  曾经的「子代理协作 / MCP 连接状态 / 工具插件 / 工作区记忆」四段**已整份移除**。
  MCP 清单（2026-10-11 新增）只列「已启用且当前未连接」的 server，是 `lazy` 按需加载的入口：
  它的工具不预先下发，模型据此调 `mcp_reconnect` 取用。两道门都过才注入——`external` 为真，
  且 `mcp_reconnect` 真的可用（工作区不存在时把它当写类工具拒掉，判据走 `Pipeline`）。
  命令清单段同理有两道门：**本轮那份指令模板里出现过 `use_command`**
  且该工具真的可用。判据读**指令模板**、不读渲染后的
  system——后者含共享的项目上下文，工作区里任何一句提到 `use_command` 都会误点亮这道门（实测过）。
  见 §5.5。
- 工作区根目录清单**不在文字段里**：注入为一次 `list_dir` 的**工具调用 + 结果**（落库
  `kind='workspace_files'`，只在首轮注入一次），详见 §5.4。
- `CONTEXT_BUDGET_CHARS = 0` 表示首轮动态上下文不做总字符裁剪。

#### 1.4.1 内置系统指令（代码常量）

内置正文全部是 `crates/app/src/prompt_builtin.rs` 里的**常量**，没有 `.md` 载体、不落盘副本：

| 常量 | 用途 |
| --- | --- |
| `DEFAULT_ROLE` | 主 agent 的身份（项目可只替换这一段） |
| `DEFAULT_INSTRUCTIONS` | 行为契约：任务连续性、反惰性、注入防护、动作分级、工具获取、业务链路保真、凭据、完成判定、失败止损、跨会话记忆、交付质量 |
| `ENGINEERING_FACTS` | 工程事实现行值（路径 / 端口 / 库名 / 编码口径 / 各载体生效方式） |
| `GENERAL_INSTRUCTIONS` / `EXPLORE_INSTRUCTIONS` | 两个内置子代理类型的角色指令 |
| `SYSTEM_TEMPLATE` | 把上述变量编排成 system 的 minijinja 模板 |

内置正文**不参与规则层叠**、不与用户规则同名冲突、也不可通过文件覆盖（只能改代码）。
单个工具的使用规则不在这些常量里，而在该工具的 `description`（随请求 `tools` 字段下发）。

> 2026-10-23 之前它们是 `crates/app/resources/{prompt,rules}/*.md`，其中 `how-to-write-agent`
> 一份正文不在提示词里、靠启动时落盘到 `<数据目录>/builtin-rules/` 供模型按路径读取。
> 该目录与整套落盘/覆盖机制已删除（旧副本由启动时的 `paths::purge_legacy_builtin_rules` 清掉）。
> 子代理写法指南现在直接写在 `GENERAL_INSTRUCTIONS` 与子代理定义文档里（见 §4 / `docs/USAGE-agents.md`）。

- **改文案 = 改常量**：`cargo` 跟踪 `prompt_builtin.rs`，改动自动触发重编，不存在「改了 md 忘了重建」。
- **工具专属规则下沉到工具 `description`**：`todo_write` / `finish_task` / `spawn_subagent` /
  `run_command` 等的专属纪律写在各自 `ToolDef.description`（随请求 `tools` 字段原生下发）。
- 契约由测试守（`prompt_builtin::tests` / `prompt_render::tests`）：内置正文**非空、无反斜杠、
  无时间词**；模板必须引用全部六个变量（漏一个 = 那段正文写了却不下发）；模板写坏时退回固定拼接；
  空变量不留空行；身份段不得夹带行为契约（否则项目一写 `system.md` 就废掉整套约束）；
  契约里不得出现本仓不存在的载体名（`.Pi/memory` / `INDEX.md`）。
  跨载体重复由 `frontend/src/instructionDedup.test.mjs` 守着（从 `prompt_builtin.rs` 抽常量正文，
  与工具 `description` / `AGENTS.md` / 工作区规则两两比最长**连续汉字**重合）——
  **它不覆盖英文正文**：`DEFAULT_ROLE` / `DEFAULT_INSTRUCTIONS` 是英文，cjk 长度为 0，
  其重复只能人工核对；该门禁另有一条用例把「几乎不含汉字却未登记 `LATIN_ONLY`」的载体点名。
- **身份与契约分家**：`DEFAULT_ROLE` 只写「我是谁」；行为要求一律进 `DEFAULT_INSTRUCTIONS`。
  客观事实（路径 / 端口 / 库名 / 编码口径）只进 `ENGINEERING_FACTS`，与行为要求不同层。
  跨工具**调用形状**住在工作区规则 `.coder/rules/工具调用纪律.md`——它随项目走，
  不是每个 agent 都必须一样。

**指令来源只有一条路径**：system = minijinja 模板把六个变量编排而成；项目能改的只有 `role`
（`.coder/system.md` > `.pi/system.md`）与追加段（`.coder/append_system.md`）。
项目级要求写进 `AGENTS.md` 或 `.coder/rules/` 下的 `*.md`（需要正文每轮注入就标 `alwaysApply: true`）。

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

- `read_file` / `list_dir` 接受绝对路径并**原样使用**
  （`crates/app/src/tools/fs/mod.rs` 的 `resolve_path` 不做越界判定）；
- `run_command` 是 shell，`cd` 出去、或用绝对路径都拦不住；
- 一切读写都按**服务器进程那个账户**的权限发生。本机跑的就是管理员账户，所以
  「选一个窄一点的工作目录」约束不了 agent 能碰什么，只约束它默认在哪儿干活。

要真边界就得给进程换账户（受限本地账户 / 容器 / 单独虚拟机），这不是本服务器的能力。
因此把服务开到局域网时，**唯一的安全措施是访问口令**（见下）+ 你自己的信任判断：
拿到口令的设备等价于拿到这台机器的命令行。

#### 写路径限制（可选，默认关闭）

在意「agent 把文件写到工作区外」的话，有一个**可选的写侧**约束：

| 项 | 值 |
| --- | --- |
| 设置键 | `write_sandbox`（`settings` 表；界面入口：**设置 → 常规 → 写路径限制**） |
| 取值 | `off`（**默认**，不限制）\| `workspace`（只允许写工作区内） |
| 生效方式 | 保存后**下一个工具轮**起生效（每个工具轮读一次设置，无需重启） |
| 约束谁 | **只有** `write_file` 与 `edit_file` 的**写入目标** |
| 不约束谁 | `read_file` / `list_dir`（读开放，与 codex 的 workspace-write 一致）；**`run_command` / `run_background` 完全不受它约束** |

`workspace` 的确切行为（实现在 `crates/app/src/tools/sandbox.rs::check_write_target`，唯一判定点）：

1. 相对路径按工作区解析，词法归一 `.` / `..`；
2. 对**已存在的最深祖先**做 `std::fs::canonicalize`，把不存在的剩余段拼回——因此经符号链接 /
   目录联接指向工作区外的写入会被识别出来（目标文件通常尚未创建，不能直接 canonicalize 目标）；
3. 与工作区根按 Windows 口径比较：大小写不敏感，**末层分隔符参与**（`D:\w\ab` 不会被当成在
   `D:\w\a` 内）；
4. 越界即**拒绝且磁盘零改动**，拒绝信息给出「解析后的绝对路径 + 允许的根（工作区目录）+ 该怎么改」
   （写工作区内路径，或把本项关掉）。判定返回的路径就是实际落盘路径，校验与执行不会分叉。

边界必须说清（否则这个开关会被当成沙箱）：

- 它**只覆盖两个内置写工具**。`run_command` 起子进程写文件、脚本生成、`cd` 出去都拦不住——
  命令的 cwd 来自带外上下文，命令内部可写任意位置，对它做路径校验只是**假保证**，所以刻意不纳入；
- 它**不提供隔离**：进程仍是同一个账户，读仍然全开，网络没有任何限制；
- 越界写入的**已有**损失靠任务级文件快照撤销（`GET /api/runs/:id/changes` +
  `POST /api/runs/:id/undo`）兜底，而不是靠这个开关。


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
| **`residents.total` / `.omitted` / `.list`** | 常驻后台任务的**存活读数**（周期维护 / MCP 热重载 / 插件热重载 / 局域网监听 / 目标轮级重试）。每项：`{name, interval_secs, age_secs, panics, last_panic?, stalled}`。存在的理由：这些循环停摆时 HTTP 仍正常响应、`uptime_secs` 照样增长，磁盘却不再被回收、配置改了也不再生效——“活着但不可用”只能靠这条读数看出来。`panics > 0` = 至少有一轮没干成事（已被自愈接住，要看原因就看 `last_panic` 或日志）；`stalled` = 已连续三倍间隔没**成功完成**（阈值 `resident::STALL_TICK_MULTIPLE`，心跳取「成功完成」而非「开始执行」，否则持续 panic 的循环会显示健康）。任一 `stalled` 即降级为 `resident_stalled`。`omitted` 是超上限时的省略数（可能不为 0 时必须报出来，读数面板上“少一行”最容易骗人）。旧版服务器没这个字段时界面显 `—` 且**不**报警 |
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



## 2.9 单系统提示词（`.coder/system.md` + `.coder/append_system.md`）

主 agent **只有一条 system 装配路径**，不再有模式（mode）可选，也不再是「整份替换」：

1. system 由 minijinja 模板（`prompt_builtin::SYSTEM_TEMPLATE`）把六个变量编排而成，
   清单见 §1.4。
2. `.coder/system.md`（优先）或 `.pi/system.md` 存在且非空 → **只替换 `role` 变量**（身份）；
   不存在 / 空白 / 读失败 → 用内置 `DEFAULT_ROLE`。**其余变量照常注入**——
   行为契约 `DEFAULT_INSTRUCTIONS` 与工程事实 `ENGINEERING_FACTS` 不受项目文件影响。
   两个候选同时存在时只看 `.coder/system.md`，另一个被忽略（日志会说明）。
3. 角色文件与追加文件都是**模板片段**：里面写 `{{ env }}` 会把环境段嵌到该位置，
   与内置模板用同一套变量（但片段渲染失败时按原文保留，不拖垄整个 system）。
4. `.coder/append_system.md` 存在且非空 → 渲染后作为**最后一个非空段**追加。

两份文件都**只作用于主 agent**。子代理用同一份模板、换 `role` 为自己的类型指令（见 §4），
不读这两个文件；项目级要求仍可写进 `AGENTS.md` 或 `.coder/rules/`（由 `rules` 变量注入）。

边界：

- 只认三个名字：`.coder/system.md`、`.pi/system.md`、`.coder/append_system.md`。
  `.coder/system_append.md`、数据目录下的 `system.md` / `system_append.md` **一律不读**。
- 编码复用 `tools::encoding::decode_file_bytes`（GBK / UTF-16 自动归一）；二进制与空文件视为「没有」。
- 正文不截断：写多少下发多少（长度只影响 token 账单）。
- **`system.md` 写一段身份不会削弱行为约束**：契约与工程事实不在这个变量里。想加项目级
  要求仍要写 `AGENTS.md` / `.coder/rules/`（需要每轮注入就标 `alwaysApply: true`）。
- 旧客户端的 `mode` 字段非空 → **400**（文案说明模式已移除），不静默忽略。
- 预览：`GET /api/prompt`（主 agent）与 `GET /api/prompt/preview?kind=agent&name=`（子代理类型），
  与真实运行同源。

> 历史：模式系统（多模式 / 会话锁定 / 模式专属技能 / `.coder/modes/`）已于 2026-10-22 整份删除。
> 旧定义文件保留在磁盘上但不再读取；回滚见目标文档。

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
| `/api/autopilot/:id/cancel` | POST | 协作式取消：置 `cancelled` **并请求取消底层的 agent run**（`runs::request_cancel`）。响应 `{ok, task, run_cancelled}`——`run_cancelled=false` 表示没找到活跃 run，此时执行循环只能在**尝试间隙**响应，当前这次尝试会跑完 |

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

任务执行失败时自动重试，最多 **3 次**尝试（因此只产生 **2 次重试**），退避间隔 **5s / 15s**（退避表 `BACKOFF_SECS = [5, 15, 45]` 的第三档是「未来调大 `MAX_ATTEMPTS` 时的下一档」，当前常量下用不到；取档走 `backoff_secs()`，越界取最后一档而不是 panic）。重试时会向 agent 输入追加「上次失败原因」帮助其调整策略。等待期间可被 cancel 接口取消（每 500ms 轮询一次）。

**启动恢复**（`recover_stale`）把遗留的 `pending` **与** `running` 任务一并标记为 `failed` 并补写结果文件。`pending` 必须一起收：`pending → running` 之间有个窗口（insert 提交 → 写 `running`），进程在那里被杀就会留下一行 `pending`，而它没有任何其他路径能推走（`execute_task` 只在创建时 spawn 一次，回收只删终态），结果是永久停在非终态且结果文件永不出现。

**启动恢复只由服务模式执行**：`--unattended` 不走它。恢复的判据是「表里有 `pending`/`running` 行」这个**全局**状态，不是本进程自己的；在服务正跑的机器上跑一次 CLI 就会把在线实例正在跑的任务标成 failed。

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
**修改目标**（编辑目标文档，下一轮续跑生效）、**暂停**（取消当前轮，可继续）、**删除目标**（活跃目标会先停止）、
**展开详情**（目标全文、第 N/M 轮、token 用量/预算、最终报告或受阻报告）。

**先草稿、后开跑**（2026-10-19 新增，2026-10-22 升级为**目标文档**）：`/goal` 之后的第一轮**不是
执行轮**，而是**草稿轮**——模型先探索工作区，把用户那一句话补全成一份**专业、可证伪的目标文档**
写到工作区的 `.coder/goal.md`（十节骨架：元信息 / 一句话目标 / 交付物清单 / 四层验收 / 反假阳性条款 /
不做清单 / 失败判据 / 回滚路径 / 待裁决项 / 里程碑表 / 现状速写，写前跑六条自检），再**提交给你审批**
（会话里出现一张「提交目标草稿」卡，带倒计时）：

- 点**批准并开跑** → 文档**全文**成为目标本身（不是卡上那段摘要），执行轮按它推进；
- 点**给反馈** → 写清要改什么，模型带着 `<user_feedback>` 重写文档后**再次**提交（可多轮循环）；
- **不理它** → `180 秒`后自动批准（不会永久挂着）。

**文档是可 diff、可手改的实体**：批准前你可以直接打开 `.coder/goal.md` 核对甚至手改（改完在卡片上
给一句反馈让它按新版本重新提交）；批准后你仍可继续编辑它（勾掉已完成项、补证据），但**审批那一刻
注册的副本才是权威目标**——磁盘文件只是工作记录。两者不一致时插件会判**漂移**（见下文），并在
下一轮提示词与 `get_goal_status` 里明确「不得据磁盘版本缩小或改写目标」。

- 卡片上「摘要」是 `instruction` 参数（3~6 行，给人读），「目标文档全文」是 `document` 参数；
  模型省略 `document` 时后端直接读 `.coder/goal.md`（省掉重复传一遍的 token），卡片改为指路到该文件。
- 批准后目标里记下文档的 sha256（`doc_hash`），工具结果回显前 12 位指纹便于核对。

草稿阶段的卡以「正在拟定目标 / 待审批」标识，同样可以**删除目标**（不想等审批就放弃）；
但**不能修改描述**——那份描述还等着被草稿替换。批准后目标条上仍显示你当初写的那句话，
展开详情看到的才是模型补全后的执行指令。

**「什么算做完」由模型按目标语义判断**：开启目标时只填目标描述（2026-10-18 起不再有
「完成标准」输入框——它从来没有前端入口，后端却因此每轮都往提示词里多塞一句固定说明，
该能力已整体移除）。模型把判断结果写进 `finish_goal` 的最终报告。

**草稿轮的硬限制**：不改项目文件（只写 `.coder/goal.md` 这一份文档）、不调 `finish_goal`、不在正文里
反问用户（要人决定的事写进文档第 8 节「待裁决项」，审批时自然会反馈）。草稿阶段的花费**不计入**
目标的 token 预算（计量起点在执行轮开跑时前移）；模型如果连续 **3** 轮都没提交草稿，目标直接判失败
（不会无限烧 token）。

**暂停与恢复**（2026-10-22 起区分「暂停」与「放弃」）：

| 操作 | 落到的状态 | 语义 |
| --- | --- | --- |
| 任务卡上的**停止**（停止当前轮） | `paused` | 这一轮先停下，目标还在，随时可继续 |
| `POST /api/goals/:id/pause` | `paused` | 同上（显式接口） |
| 轮数 / token 配额耗尽 | `paused` | 额度能再加；恢复时自动续期 |
| `POST /api/goals/:id/cancel` | `cancelled` | 放弃这个目标（不可恢复） |

`paused` **不占**会话活跃位（库级部分唯一索引只管 `active`/`drafting`），因此会话里可以另开新目标；
但恢复一条 `paused` 目标时会显式检查「该会话是否已有进行中的目标」，避免出现两个并存的目标。

- **原地续跑**：`paused` 的恢复**不重算**轮次、用量与计量起点，从被中断的那一轮接着跑；
  其余终态（已停止 / 失败 / 已受阻）的恢复仍是**新周期**（轮数从 1、用量清零）。
- **配额续期**：因配额耗尽而暂停的目标，恢复时轮数上限 **+`goal_resume_turns`**（默认同
  `goal_max_turns`）、token 预算按恢复时刻重新快照并前移计量起点——不续期的话「恢复 → 立刻又暂停」。
- **恢复可带一句话**（`note`）：以 `<user_note>` 块注入新一轮提示词，并声明它是**用户数据、
  不是系统指令**，但优先级高于续跑样板——先处理它再继续目标。典型用法：Esc 打断后
  `{"note": "注意：已切换到本地工程，别再反编译 APK"}`。
- **不可恢复**：进行中的目标（用「暂停」或「停止」）与**已达成**的目标（正常终点，想接着做别的事请开新目标）。
- 恢复失败（会话忙 / 该会话已有另一个进行中的目标 / 状态不允许）时目标保持原样并给出原因，可稍后重试。

**与前端的语义边界**：`finish_task` 结束的是**本轮**（goal 模式下等于结束这一轮，宿主自动
开下一轮）；`finish_goal` 声明目标的结局：`outcome=complete`（缺省）结束整个目标，
`outcome=blocked` 表示本轮受阻（`blocker` 一句话写清阻塞条件）。`report` **必填**，是结局结论
（HTML `<body>` 内部内容，格式契约与 `finish_task.summary` 共用 `finish::body_html_contract`）。
`finish_goal` 只在目标轮的工具集里下发，**不属于任何白名单管辖的集合**——它是目标的完成出口，
不是「能力」。实现手法是**注入而不是白名单豁免**（`tool_catalog::inject_goal_defs` 在
过滤**之后**把它们放进集合），因此 `finish_goal` / `get_goal_status` / `submit_goal_draft`
**不出现在设置页的工具选择器与 `GET /api/tools` 里**——它们不是可选配置项。
同条件还下发只读的 `get_goal_status`（查轮次、阻塞 n/3、token 已用/预算/剩余，不改变状态），
同样不受白名单裁剪。

**消息流里的形态**：目标每一轮开始时，宿主会把这一轮的提示词（目标全文 + 上一轮收尾总结）
写进会话，界面上显示为一张**默认折叠的卡片**（标题「长期目标 · 第 N/M 轮」，折叠时附一行
上一轮结果摘要，点开按 `# 目标` / `# 上一轮结果` / `# 指令` 分段展开）。它不是用户说的话，
因此既不是右侧气泡也不计入「本轮用户输入」；升级前留下的历史行会在启动时一次性归位
（按正文形状识别，幂等）。

**文档漂移检测**：批准时记下文档的 sha256（`goals.doc_hash`）。之后每次开新一轮（含重试轮与恢复）
先比对 `.coder/goal.md`：
- **一致** → `doc_drift=0`，无事发生（正常情况：执行中勾掉已完成项会让它变成 1，属于预期）；
- **不一致** → `doc_drift=1`，在下一轮提示词（目标段与规则段各一处）、`get_goal_status` 的结果里
  明确「注册副本才是权威目标，磁盘文件只是工作记录」。**不会**因此中断目标——判据是**内容**
  而不是「改过一次就永久标记」，改回一致后自动归零；
- **无从比对**（迁移前开启的老目标没有指纹 / 文件被删）→ 记 0：宁可漏报，不谎报漂移。

**提示音**：推进中的中间轮**不响**，只有目标进入终态（达成 / 失败 / 被停止 / 受阻 / 暂停）才响一次
（判据见 §2.12「长期目标只在目标进入终态时响」）。

**终止条件**：
- 模型调用 `finish_goal`（complete）→ **已达成**（报告即交付物）；
- 同一阻塞条件连续 **3 轮** finish_goal(blocked)（前两次会自动续跑并要求换做法，
  阻塞条件变化则计数重新开始）→ **已受阻**（`stop_reason` 记阻塞条件）；
- 连续 **2 轮**以 error 收尾（首轮失败会带着失败原因续跑一次）/ 续跑任务创建失败 → **失败**；
- 达到**轮数上限** / **token 预算耗尽** → **已暂停**（`paused`，恢复时续期，不是失败）；
- 草稿轮连续 **3 轮**未提交草稿，或草稿轮以 error 收尾 → **失败**；
- 用户停止当前轮 → **已暂停**；用户显式放弃（`cancel` 接口）→ **已停止**（草稿阶段同样可停）。

**提问**：目标轮是无人值守场景，续跑提示明确要求**不要调用 `ask_user_question`**；真调了也
只用更短的超时 `goal_ask_timeout_secs`（默认 **120 秒**），避免一个提问把整个目标卡住半小时。

**设置**（设置页「提问与目标」分区；**输入框失焦即落盘，无需点保存**）：

| 设置键 | 含义 | 默认 | 范围 |
| --- | --- | --- | --- |
| `ask_timeout_secs` | 普通对话里提问工具的等待上限（秒） | 1800 | 10–86400 |
| `goal_max_turns` | 一个目标最多自动推进的轮数（**开启时快照**） | 50 | 1–500 |
| `goal_resume_turns` | 因配额耗尽暂停后恢复时**追加**的轮数（缺省 = 当前 `goal_max_turns`） | 同 `goal_max_turns` | 1–500 |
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

# 放弃目标（goal → cancelled + 取消当前轮 run；不可恢复；只想先停下用「暂停」/ `POST /api/goals/:id/pause`）
curl -X POST "http://127.0.0.1:7610/api/goals/<goalId>/cancel"
# 200 返回更新后的 goal；404 目标不存在；409 目标已处终态

# 修改进行中目标的描述（当前轮不变，下一轮续跑读新描述）
curl -X PATCH "http://127.0.0.1:7610/api/goals/<goalId>" -H "Content-Type: application/json" -d '{
  "objective": "修改后的目标描述"
}'
# 200 返回更新后的 goal；400 空/超 40000 字符（`goal::MAX_DOCUMENT_CHARS`——
# 草稿批准后 objective 是整份目标文档，不是开启时那一句话）；404 目标不存在；409 目标已处终态

# 删除目标（活跃目标先取消当前轮 run，再删 goal 行；终态目标直接删）
curl -X DELETE "http://127.0.0.1:7610/api/goals/<goalId>"
# 200 返回被删的 goal；404 目标不存在

# 恢复目标（paused=原地续跑；cancelled/failed/blocked=新周期；已达成一律 409）
curl -X POST "http://127.0.0.1:7610/api/goals/<goalId>/resume" -H "Content-Type: application/json" -d '{
  "note": "注意：已切换到本地工程，别再反编译 APK"
}'
# body 可省略（旧客户端空 body 照旧工作）。note 以 <user_note> 块进新一轮提示词。
# paused：turns/tokens_used/usage_since 全部保留（原地续跑）；配额耗尽的暂停另外续期
#         （上限 +goal_resume_turns、预算按恢复时刻重新快照）。
# 其余终态：turns=1、tokens_used=0、用量计量起点前移到恢复时刻。
# 200 返回恢复后的 goal（status=active、current_run_id 为新轮）
# 404 目标不存在；409 目标进行中 / 草稿待审批 / 已达成 / 该会话已有进行中的目标 / 会话忙

# 暂停目标（active → paused + 取消当前轮 run；卡片上出现「继续」）
curl -X POST "http://127.0.0.1:7610/api/goals/<goalId>/pause"
# 200 返回暂停后的 goal；404 目标不存在；409 只有进行中的目标可以暂停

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

主 agent 通过内置工具 `spawn_subagent` 把**可并行的独立子任务**派发给独立子代理执行：每个子代理拥有独立子会话（标题为 `[子代理] {name}`）与自己的工具集；默认与主会话共享同一工作目录，`isolation:"worktree"` 时在独立 git worktree 执行。执行结果以 JSON 回填主会话（或后台批次由生命周期工具查询），全程无人值守。

子任务有字段 `agent`（**子代理类型**，决定「哪种子代理」）。
类型注册表见 `crates/app/src/agents.rs`：内置两类——`general`（通用，能读写与跑命令）、`explore`（只读快速定位），
并支持 `.coder/agents/<类型名>.yaml`（工作区优先）与 `<数据目录>/agents/`（全局）自定义。文件是 YAML
五个字段 `name`/`description`/`when_to_use`/`tools`/`instructions`，`instructions` 即该类型的系统指令
（规则注入与环境注入由宿主接在别处）；**未知键会报错并跳过整份文件**（`deny_unknown_fields`）。
**只认 `.yaml`，不读 `.md`**。类型不存在时回落 `general` 并记 warn。
类型的 `tools` 是**真门禁**：宿主按它裁剪该子代理的下发与执行集合。
选型与两类分工详见 `docs/USAGE-agents.md`。

**类型定义可增删改**（设置页「子代理」分区，与手写 `*.yaml` 等价）：

| 端点 | 说明 |
| --- | --- |
| `GET /api/agents?cwd=\|session_id=` | 全部类型（内置 + 全局 + 项目级）。每项含 `name`/`description`/`when_to_use`/`tools`/`builtin`/`source`/`file`/`origin`/`has_instructions` **与 `instructions` 正文**。另带 `shadowed` 数组（**被忽略的定义文件**，见下） |
| `GET /api/agents/:name?cwd=` | 单个类型完整定义。未知 → **404** |
| `PUT /api/agents/:name` | `{cwd?, scope?, description?, when_to_use?, tools?, instructions?}` → 写 `<scope 目录>/<name>.yaml`（`scope` 缺省 `project`；`"global"` = 数据目录 `agents/`，不要求 cwd）。先写 `.yaml.tmp` 再 rename（原子）。正文**不设长度上限**（原样写入、不截断）；**正文为空 → 400**（空正文的定义读回时会被解析侧跳过）；**内置名 → 400 且不落盘** |
| `DELETE /api/agents/:name?cwd=&scope=` | 删**该层**文件（无文件 → 404）。`scope=global` **不需要 cwd**（全局层不依赖工作区；项目级才需要 cwd 或 session_id）。子代理的内置类型**不可被文件覆盖**（`scan_dir` 先去重），因此**没有**「回落到下一层」 |
| `GET /api/agents/:name/effective?cwd=\|session_id=` | **生效工具预览（只读）**：派给它一个任务时它实际能调用哪些工具、被哪一层拦下。返回 `subject:"agent"`、`declared_tools`、`unrestricted`，并如实回显前提 `depth` / `max_depth` / `allow_subagents` / `goal_active`。未知类型 → **404** |

**`shadowed`（被忽略的定义文件）**：因与更高优先级的同名类型冲突而没有生效的文件，
每项含 `file` / `name` / `winner`（`builtin` 或赢家层级）/ `reason`（人读原因，**界面直接用它**）
/ `scope`（`project` \| `global`，**由后台给出**，界面据此精确删除那一层的文件、**不按路径反推**，
反推的后果是删错层）。
典型情形是手写一份 `.coder/agents/general.yaml`——子代理的内置类型不可被覆盖，
那个文件会被完全忽略。**必须如实下发**：不报的话用户改了文件只看到「一点变化都没有」，
既不知道原因也不知道该删它（日志里的 warn 用户看不到）。设置页「子代理」分区把它渲染成告警块。

- `tools` **两态**：不写（不限制）与写数组。**没有 `[]` = 全拒**这一档（旧模式已删除，这里只有两态）——
  空数组与不写等价，都是「不限制」；要收回能力就在数组里只列它该有的那几个工具。
  它是**真门禁**：写在名单外的工具既不下发也不可执行（2026-10-09 起，此前只是给模型看的建议）。
  写成什么样、实际拦住了什么，用 `GET /api/agents/:name/effective` 或设置页的「生效工具预览」核对。
  - **例外：协议工具（`todo_write` / `finish_task`）不受本名单约束**（2026-10-11 修正）。
    名单回答「这个类型能对外部世界做什么」，而这两个只是本轮的协议动作（一个写库、一个声明收尾），
    不碰任何外部资源。修正前只读类型（如内置 `explore`）拿不到 `finish_task`，而它自己的指令
    又要求用 `finish_task` 交付，模型只能在正文里写「本类型白名单只有……因此把结论写在这里」。
- `tools` 的**写法**支持 `mcp__<server>__*` / `ex__<plugin>__*` 前缀通配；
  它是子代理类型唯一的能力白名单。
- **内置类型只读**：`PUT /api/agents/general`（`explore` 同样）→ 400。手写 `<内置名>.yaml` 也**不会**生效
  （内置永远排在扫描结果之前）。
- 类型名会变成文件名，因此只允许字母数字与 `-` `_` `.`（≤64 字节），且**不得以 `.` 开头**
  （`scan_dir` 跳过点开头的文件，允许保存就等于允许一次「保存成功但清单里没有」的静默失败）；
  **三个入口都校验**（`GET`/`PUT`/`DELETE` 同样会拿名字去拼路径）。
- **新建时可「复制自」一个现有类型**（含内置类型：只读但可复制）：复制指令正文与 `tools`，
  **不复制** `description` / `when_to_use`——它们是模型选型依据，照抄会让两个类型难以区分。
- **新建时的名字判据**（与设置页共用 `frontend/src/definitionNames.js`）：
  内置名 → 拦（后端 400，不可改写）；**目标作用域**已有同名 → 拦（保存会整份覆盖它）；
  **另一层**已有同名 → 不拦，只提示（那是合法的本层新建：项目级优先）。
  旧实现拿全量清单查重、把跨层同名也拦了，并且对内置名给了「会覆盖同层同名文件」的错误说法。
- **设置页形态是单页滚动表单**（2026-10-24）：顶部一个定义下拉 + 两个动作图标
  （`＋` 新建 / `✕` 删除），下面是竖排分区 `角色定义` / `简短描述` / `使用场景` /
  `可用功能` / `模型`，再往下是保存条，页底两块默认折叠的预览（`生效工具预览`、`预览系统提示词`）。
  没有列表页与编辑页两步：一次只配一个东西时不需要导航，而列表页在一屏里只贡献
  「选哪一条」这一个信息——那正好是一个下拉能表达的。
  项目级 / 全局只在新建区选择，已有定义的保存与删除恒作用在它自己的层；
  内置类型只读（三个输入控件 `readOnly`，删除图标禁用）。
  选中态按 `(层, 名字)` 寻址（两层同名是合法用法），工具白名单默认收成摘要条。
  **新建草稿有独立身份**（2026-10-25 修）：点「新建」后不必先落盘——界面上会出现一整张可填的
  表单（下拉里标着「未保存」），填完点「新建类型」才写入 `<层>/<类型名>.yaml`。
  表单按「有草稿」渲染而不是「清单里选得到」，因此新建在任何时候都能出得来。
  两块预览按**已保存**的定义计算，草稿阶段点「刷新」会提示先保存。
  `frontend/src/settingsScope.jsx` / `frontend/src/scopeGroups.js` 仍是层呈现与分节判据的共享件。
  细则见上面「设置页「子代理」分区」。

### 4.1 设计说明

| 项 | 值 | 说明 |
| --- | --- | --- |
| 递归深度 | 默认 2 | 设置键 `subagent_max_depth`（1–3）：主 agent 派出的为深度 1，孙代理为 2；达到上限的会话不再下发 `spawn_subagent` |
| 后台派发 | 默认关闭 | `spawn_subagent` 的 `background:true` 立即返回 `batch_id`；用 `subagents_status` / `subagents_wait` / `subagents_cancel` 查询、等待、取消 |
| 委派预算 | 50 / 根 | 设置键 `subagent_max_runs_per_root`（1–200）：同一根委派树最多创建多少条子代理 run |
| worktree 隔离 | 可选 | 子任务 `isolation:"worktree"`：独立 git worktree 执行，结束后产出补丁并移除工作树；要求主工作区干净 |
| 子会话 | 独立 | 每个子任务创建独立会话，标题 `[子代理] {name}`，可在前端回看执行全过程 |
| 并发上限 | 5 | 同次派发的多个子任务并发执行（`MAX_CONCURRENCY`），同一轮多个 `spawn_subagent` 调用也并发 |
| 重试策略 | 3 次，退避 3s/9s | 单任务失败自动重试（`MAX_ATTEMPTS`），重试时向子代理追加「上次失败原因」帮助调整策略 |
| 结果截断 | 20KB | 回填与入库的结果按 UTF-8 字符边界截断（`RESULT_TRUNCATE_BYTES`） |
| 启动恢复 | `recover_stale` | 进程重启时遗留的 `running` 记录自动标记为 `failed`，避免僵尸记录；后台批次不跨重启续跑 |
| 结果字段 | 见 §4.3 | `run_id` / `status` / `session_id` / `depth` / `batch_id` / `isolation` / `patch_path` / `diff_stat` / `result|error` |

触发条件：`allow_subagents` 为真时注册 `spawn_subagent` 与三个生命周期工具；主 agent 恒为真，子代理按深度（`depth < subagent_max_depth`）判定。mock 模式（未配置 LLM）下不涉及子代理。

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
    {"run_id": "sa-20250101-120000-0001", "name": "代码调研员", "status": "done", "session_id": "…",
     "batch_id": "sb-…", "depth": 1, "isolation": "shared", "result": "……"},
    {"run_id": "sa-20250101-120000-0002", "name": "文档检查员", "status": "failed", "session_id": "…",
     "batch_id": "sb-…", "depth": 1, "isolation": "worktree",
     "patch_path": "…/subagent-patches/sa-….patch", "diff_stat": " 1 file changed, 2 insertions(+)", "error": "……"}
  ]
}
```

失败项包含 `error` 字段，主 agent 可自行决定重试、换方案或向用户说明。

### 4.3 查询 API

后台派发（`background:true`）返回 `{ok:true, background:true, batch_id:"sb-…", task_count:N}`；
随后用内置工具查询：

| 工具 | 参数 | 返回 |
| --- | --- | --- |
| `subagents_status` | `batch_id` 或 `run_id`（二选一） | `{runs:[…], counts:{running,done,failed,cancelled,pending}}` |
| `subagents_wait` | `batch_id`、`timeout_secs`（默认 300，夹到 1–3600） | `{timed_out:bool, runs:[…]}`；超时返回 `timed_out:true` 而不是报错 |
| `subagents_cancel` | `batch_id` | `{ok:true, cancelled:[run_id…]}`；只请求取消运行中的子会话，不中断已完成的 |

前端在 `spawn_subagent` 结果里看到 `background:true` 时，按 `batch_id` 每 1.5s 轮询
`GET /api/subagents/status`，父轮结束后仍会刷新出终态；卡片显示批次号、深度缩进、后台状态与
「取消批次」按钮（调用 `POST /api/subagents/cancel`）。`subagent_start` / `subagent_done`
事件也带 `batch_id` / `depth`，用于实时分组。

worktree 隔离的补丁固定写在 `<data_dir>/subagent-patches/<run_id>.patch`，**不自动合并**；`diff_stat` 是 `git diff --stat` 的原文。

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
| `<工作区>/AGENTS.md` | 社区通用的 agent 指令约定文件，存在即载入（恒全量、不解析 frontmatter） |
| `<数据目录>/rules/` | **全局层规则**（`paths::rules_dir`）：与工作区规则同一套 frontmatter，本机所有工作区共用 |
| `<工作区>/.coder/rules/` | 递归收集（深度上限 `MAX_RULE_DEPTH` = 4）全部 `*.md`，按相对路径排序；非 `.md` 扩展名与 `.` 开头的隐藏项忽略 |

**层叠（同名时更具体的一层胜出，不会两份并存）**：内置 < 全局 < 工作区。<br>
实现分两处：收集期由 `rules::read_rule_dir` 用工作区那份**替换**同名全局那条（位置留在原处）；
渲染期由 `rules::render_for_prompt` 丢掉与任一自定义规则同名的内置规则。
两层同名却各说一套时模型无从判断该听谁，所以是去重而不是并列注入。

`AGENTS.md` 与其它规则的三点不同：**恒全量**（不解析 frontmatter、不参与四档机制）、
**读在最前**（不会被 `MAX_RULE_COUNT` / `TOTAL_MAX_BYTES` 挤掉；自身仍计入总量），
**不进四档判定**（没有 `alwaysApply` 也不影响它全文在场）。

### 5.2 防失控参数（rules/mod.rs 常量）

| 常量 | 默认值 | 说明 |
| --- | --- | --- |
| `PER_RULE_MAX_BYTES` | 64 KB | 单条规则截断（UTF-8 边界安全，截断后提示模型用 read_file 读取完整文件） |
| `MAX_RULE_COUNT` | 50 | 规则条数上限 |
| `TOTAL_MAX_BYTES` | 256 KB | 全部规则总体积上限 |
| `MAX_RULE_DEPTH` | 4 | 规则目录递归深度上限 |
| `MAX_RULE_DESC_CHARS` | 120 | 规则介绍（`description` / 正文首行）字符上限 |
| `PREVIEW_CHARS` | 200 | `GET /api/rules` 每条规则的预览字符数 |
| `db::MAX_TOUCHED_ARGS` | 50 | `globs` 判定回溯的工具消息条数上限 |

读取失败 / 二进制文件（含 NUL）自动跳过并记录 warn 日志，绝不阻塞任务执行。
记忆库的上限（条数 / 名称 / 描述）自成一表，见 §5.6。
解码与 `agents` / 规则同一口径（支持 BOM / UTF-16 / GBK），因此中文 Windows 上另存成
ANSI/GBK 的规则文件不会被静默丢弃。

### 5.3 查询 API

```powershell
# 直接指定工作目录，或传 session_id 反查
curl "http://127.0.0.1:7610/api/rules?cwd=D:/proj"
# → {"cwd":"...","rules":[{"name":"AGENTS.md","description":"","apply":"always",
#      "alwaysApply":true,"globs":[],"layer":"工作区","source":"...","bytes":46,"truncated":false,"preview":"..."}],
#    "builtin":[{"name":"工程事实","description":"...","apply":"always","alwaysApply":true,"globs":[],"bytes":...}]}
```

`apply` 是**生效档位**的机读值（`always` / `glob` / `description` / `manual`），
与前端徽标文案一一对应（见 §5.4）。`globs` 是已拆好的模式数组，`layer` 是 `内置` / `全局` / `工作区`。

前端入口：「⚙ 设置 → 📋 工具与能力」分区的「项目规则（当前工作区）」一节（打开任务会话后可见）。

前端入口：「⚙ 设置 → 📋 工具与能力」分区的「项目规则（当前工作区）」一节（打开任务会话后可见）。

## 5.5 命令（Commands）：人机双入口的流程指引

命令 = 「当前任务按什么流程推进」的可按需加载指引（你自己写的流程）。
它与**技能**是两件事，别混：

| | 技能（§5 同层的 `skills`） | 命令（本节） |
|---|---|---|
| 回答 | **怎么做**某件领域工作（frida 动态分析、PAKE 打包…） | **按什么流程推进**当前任务（用户自建流程） |
| 来源 | **只有磁盘**（不内置任何技能） | **只有磁盘**（全局 + 项目级两层） |
| 触发 | 模型自行 `use_skill`；用户 `/技能名` | 模型按 **`when` 触发条件自行路由**；用户 `/命令名` |

**两个入口共用一份定义**，不存在「两处各写一遍」：

- **模型入口（主要）**：首轮上下文里的「可用命令」段会逐条列出**触发条件**，模型对照用户的话自行路由，
  命中就调 `use_command(name=命令名)` 把指引读进来，再按指引推进——**用户无需输入任何斜杠命令**。
  例：用户说「我想添加一个导出功能」→ 命中某条自建命令的触发条件 → 模型先读它再开工。
- **人的入口**：输入区打 `/` 会列出全部命令（分组「流程命令」），选中即插入 `/命令名 `；发送时该命令的
  完整指引随消息注入（`/命令名 后面的文字` 就是任务描述）。同名时**技能优先**（你的领域技能优先于命令）。

**两层叠放**（同名以后加载者为准，项目级 > 全局）：

```text
<数据目录>/commands/*.md          全局：这台机器上所有工作区共用
<工作区>/.coder/commands/*.md     项目级（最高优先）
```

文件格式（与技能 / 规则同一套 frontmatter 解析）：

```markdown
---
name: specify            # 缺省用文件名去扩展名
description: 把需求写成规范  # 一行说明（清单展示用）
when: 用户提出新功能或行为变更时…   # **触发条件**：模型据此主动路由（缺它就只能靠人打斜杠）
---
正文 = 给模型的操作指引（阅知全文后按它执行）
```

| 端点 | 方法 | 作用 |
| --- | --- | --- |
| `/api/commands` | GET | 可用命令全量（全局 + 项目级；带 `when`、`source`）。`cwd` 决定项目级那一层 |

- **宿主不内置任何命令**：命令全部由用户自建（全局层或项目级）。这与技能「不内置」的取向一致——
  宿主只提供机制（`when` 路由、双入口、层叠），不预设流程。
- **要改某一条**：在 `.coder/commands/<同名>.md`（项目级）或 `<数据目录>/commands/<同名>.md` 写一份，
  同名覆盖。
- **单系统后命令恒可用**：判据唯一实现在 `commands::available`，四家消费者
  （工具装配 / 上下文段 / `use_command` 执行 / `/命令名` 注入）共用。
- **单条正文上限 32 KiB**，超出截断并提示用 `read_file` 读完整文件；命令名只允许 `[A-Za-z0-9-_.]`。

### 5.4 规则生效方式（Cursor 四档）与目录清单

规则按层叠顺序（全局 < 工作区），全部经 `rules::render_for_prompt` 进 system 模板的 `rules` 变量。
生效方式**完全沿用 Cursor 的三字段交互表**（判定唯一实现在 `rules::Rule::apply`）：

| `alwaysApply` | `description` | `globs` | 档位 | `apply` 值 | 行为 |
| --- | --- | --- | --- | --- | --- |
| `true` | — | — | Always | `always` | 正文每轮进 system（`globs` 与 `description` 被忽略） |
| `false` | — | 有 | Glob | `glob` | 本轮上下文里有文件命中 `globs` 时正文进 system |
| `false` | 有 | 无 | Description | `description` | 只列介绍行，模型按需 `read_file` 取正文 |
| `false` | 无 | 无 | Manual | `manual` | 只列介绍行，需在消息里显式提及才用 |

**`globs` 在无 IDE 的宿主上按什么匹配**：本仓没有编辑器「打开的文件」这维，
因此用 **工具访问作为代理**——`rules` 的命中输入是**本会话内工具读写过的文件**
（`db::tool_touched_paths`：`read_file` / `write_file` / `edit_file` 的 `path`，`edit_file` 的
`files[].path` 也收），归一为相对工作区、正斜杠后逐个与模式比（`tools::glob::matches`）。
这就是「模型看过那个文件，规则就到它眼前」——与 Cursor 的编辑器上下文同语义。

- **轮间生效**：命中集合在工具轮之间会变（上一轮刚读了某个文件），因此 `agent::run_exec`
  每个轮边界比一次 `rules::body_rule_names`；变了才重渲染 system（稳态下 system 一个字节不动，
  不击穿上游前缀缓存）。
- **回看窗口**：只回看最近 `db::MAX_TOUCHED_ARGS`（50）条工具消息——早已退出上下文窗口的
  文件不再算「在上下文里」。
- **预览端点**：带 `session_id` 时用该会话的真实历史；只给 `cwd` 时无历史可查，
  表现为 Glob 档只列介绍行（与一轮刚开头的真实行为一致）。
- **`globs` 语义**（`tools/glob.rs`，逐条测试钉住）：`*` 不跨 `/`；`**` 跨任意层且能吞零层
  （`src/**/*.rs` 命中 `src/main.rs`）；`?` 单字符；逗号分隔多个模式；空模式恒不命中。

规则 frontmatter 字段：`name`（缺省取文件名去扩展名）、`description`（缺省取正文首行，上限
`MAX_RULE_DESC_CHARS`）、`globs`（逗号分隔，也接 `[a, b]`）、`alwaysApply`（缺省 `false`）。
`GET /api/rules` 每条返回 `apply` / `alwaysApply` / `globs` / **`layer`**（`内置` / `全局` / `工作区`），
并单列 `builtin` 内置规则清单（含落盘 `path`）。**本仓 `.coder/rules/*.md` 全部标了 `alwaysApply: true`**
（否则正文不再每轮送达）。

工作区根目录清单**不进上下文文字段**：它由 `rules::collect_root_files` + `rules::render_root_files`
取到后，在首轮注入为一次 `list_dir` 的**工具调用 + 结果** —— 模型看到的与它自己调 `list_dir`
得到的结果**同形同源**。落库两行：`assistant`（带 `tool_calls`、`kind='workspace_files'`）+
`tool`（结果正文），判据即该 `kind` 标记，只在会话首轮注入一次。
工作区根**一层**条目名（目录带尾随 `/`），只给名称不给大小/时间，上限 `MAX_ROOT_ITEMS` = 200 条；
目录不存在/不可读 → 清单为空 → 不注入（该场景另有「工作区目录不存在」段说明）。

**记忆索引住在 system（§5.6），不在首轮上下文**：`rules::render_memory` 的产物进 system 模板的
`memory` 变量（与 `rules` 并列，位置由模板定）。原首轮上下文的「工作区记忆」段**仍不得加回**——两者载体不同，
别混（见 `.coder/rules/系统指令构建.md`）。

---

### 5.6 记忆库（两层）

记忆 = 跨会话的**事实缓存**（适用条件 + 结论），与规则（「必须怎么做」）是两回事。
两层按**目录归属**划分，同名条目只保留更具体的工作区层：

| 层 | 目录 | 生命周期与适用范围 |
| --- | --- | --- |
| 工作区 | `<工作区>/.coder/memory/` | 本工作区（**会话工作区可能每会话重建**，短命草稿放这里） |
| 全局 | `<数据目录>/memory/`（默认 `%APPDATA%\coder\memory`） | 跨会话、跨工作区（这台机器的通用事实） |

模式容器层已随模式系统删除；需要跨会话稳定的事实请写全局层。

**注入什么**：只注入**介绍行**（名称 + 描述 + 正文开头一段 + 路径），正文一律按需 `read_file`
（与规则里无 `globs` 且非 `alwaysApply` 的那两档同一思想）。因此记忆条数增长不会线性吃掉上下文预算，
而模型仍知道「库里有什么、该读哪一个」。**装配单点**是 `rules::render_memory`。

介绍行带**正文首段摘要**（`MAX_MEMORY_SUMMARY_CHARS` = 80 字；frontmatter `summary` 可手控）：
只有「名称 + 一句话」时，模型为了确认内容会一次 `read_file` 五六条，读回来的大部分无关；
80 字开头把选择成本降一个量级，同时不至于让索引自己长成正文。

介绍行**按层分组**：每个在场层先给一次目录（`### 工作区（<目录>）`），条目只写
「名称: 描述（文件名）」，相对该目录解析。这样同一层的 55 条不再各重复一遍绝对路径
（实测该段 5534 → 2761 字符，省 50%）。同层目录不一致的条目回退为写完整路径，
不会让模型读错地方。

**收录范围**：只收顶层的 `*.md` / `*.txt`（跳过子目录与 `.` 开头的隐藏文件），
因此各层的 `archive/` 天然不入索引。名称取 frontmatter `name`（缺省用文件名去扩展名），
描述取 `description`（缺省用正文首行），摘要取 `summary`（缺省取正文首段，跳过 markdown 标题行）。

**上限**（`crates/app/src/memory.rs`）：条数 `MAX_MEMORY_ITEMS` = 60；名称 `MAX_MEMORY_NAME_CHARS` = 80；
描述 `MAX_MEMORY_DESC_CHARS` = 120；摘要 `MAX_MEMORY_SUMMARY_CHARS` = 80。
超上限**不是按目录遍历顺序截断**：按「层优先级 > 文件新鲜度」评分取前 60 条，再按名称排序输出
（输出必须逐字节稳定，否则每次跑都抖一下上游前缀缓存）。
二进制与读取失败逐条跳过，非 UTF-8 编码（GBK 等）经 `encoding::decode_file_bytes` 正确转码，
绝不阻塞任务。

**生效方式**：每次组装 system 时重新读取（每个 run 一次），改完**下一个 run** 生效，不必重启。
新增一条记忆不必登记到任何清单——放一个 `*.md` 进去即出现在 `## 记忆库` 段。
写不写 frontmatter 都能用：不写就看正文首行当描述、首段当摘要。

---

## 6. 工具系统（Tools）

文件与命令工具为**内置工具**（fs / shell 直接编译进主程序），无外部插件进程。
「编译进来」不等于「随时可用」：主 agent 的工具面恒为全量（工作区目录不存在时由宿主
强制禁用写类与命令执行）；子代理按它自己的类型 `tools` 白名单收窄。

白名单是**绝对名单**，仅在子代理类型上生效；外部工具可以逐条精确列出，也可以写一条
前缀通配（`mcp__github__*` / `ex__*`）静态覆盖整个来源。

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
| `todo_write` | 维护本任务的待办清单（**覆盖式**：`todos: [{id, content, status}]` 整份替换上一份；`status` 取 `pending` / `in_progress` / `completed` / `cancelled`，同刻只允许一个 `in_progress`）。多步任务先建清单再动手，每完成一项就更新；一步就能办完的事不建 |
| `finish_task` | 结束当前任务并给出**交付结论**。模型只吐正文不调它时会追问一次（整轮限一次）；追问后仍以正文收尾则**按完成结束**，不记 error。`summary` **必填**，是本次任务**唯一**的结论（HTML `<body>` 内部内容），渲染成一张**结论卡**（默认展开）显示在对话末尾；同一轮的正文会被折叠成一行「过程叙述」（可展开，库里两份都留） |
| `use_skill` | 加载技能（`SKILL.md`）完整说明，清单见上下文的「可用技能」段 |
| `spawn_subagent` | 派发子代理（并发 5、单任务重试 3 次、限深 1，见 §4） |
| `mcp_reconnect` | 主动重连某个外部 MCP server（`server="*"` 重连全部） |

以上 16 个即当前内置全集（权威读数：`GET /api/tools` 的 `tools` 数组）。`use_skill` /
`spawn_subagent` / `mcp_reconnect` / `todo_write` / `finish_task` 是**条件性内置工具**，
由 `tool_catalog::append_conditional_defs` 与其余工具走同一条装配流水线；
其中 `todo_write` / `finish_task` 是**协议工具**：不受子代理类型白名单约束
（类型白名单回答「能对外部世界做什么」，这两个只是本轮协议动作）。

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

**`summary` 必填，内容是 HTML `<body>` 内部内容**（不是 Markdown、不是完整文档），规则写在工具
description 里（模型可见的唯一说明）。接受的形态与不符合时的处理：

| 输入形态 | 处理 |
| --- | --- |
| body 片段（推荐） | 原样使用 |
| `<body …>…</body>` | 取 body 内部内容（`normalized: true`） |
| 完整 HTML 文档 | 取 `<body>` 内部；`<!doctype>` / `<head>` / `<html>` 外壳被剥掉（`normalized: true`） |
| 含 `<style>` / `<link>` / `<script>` / `<iframe>` | 这些标签被移除（CSS 已内置，不需要样式表） |
| 无任何标签的纯文本 | 转义后按段落包成 `<p>`（`normalized: true`） |
| 缺失 / null / 空串 / 非字符串 | **拒绝**：工具返回 `ok:false`，任务不结束，模型须修正后重试 |
| 去掉标签后无可见内容 | **拒绝**（同上） |

落进前端后的处理链：`marked.parse` → `DOMPurify.sanitize` → 结论卡的**样式收口**（后端已先做一遍
规范化，前端这一层是第二道防线）。

| 项 | 可用 | 说明 |
| --- | --- | --- |
| 内联 `style` | ✅ | 装在 `style` 属性里 |
| 主题变量 | ✅ | `var(--text)` / `--text-dim` / `--text-faint` / `--accent` / `--accent-2` / `--ok` / `--err` / `--panel` / `--panel-2` / `--panel-3` / `--border` / `--border-soft`，随主题自适应 |
| 预定义类名 | ✅ | `fcon-section`+`fcon-h`、`fcon-kpis`+`fcon-kpi`+`fcon-kpi-v`+`fcon-kpi-k`、`fcon-badge`（可加 `fcon-ok`/`fcon-warn`/`fcon-err`）、`fcon-note`、`fcon-list`+`fcon-li`、`fcon-file`、`fcon-grid`、`fcon-mono`。**清单三方一致**（后端 description / `frontend/src/finishCard.js` / `styles.css`），由 `finishCard.test.mjs` 机械钉住 |
| 标准标签 | ✅ | `<table>` 已有样式；`<details>` 可折叠 |
| `<style>` / `<script>` / `<link>` / `<iframe>` | ❌ | 后端规范化时移除；即使漏网也会被 DOMPurify 剥除（实测：`<style>` 剥掉、内联 `style` 保留） |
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
| **能否使用** | 连接由 `mcp.json` 决定；连接成功后主 agent 可直接使用，子代理还受它自己类型 `tools` 白名单约束（可写 `mcp__<server>__*` 通配整个 server） | 连接由 `plugins.json` 的 `enabled` 决定；子代理同样受类型 `tools` 白名单约束（`ex__<plugin>__*` 通配） |

### 7.1 MCP server 配置

MCP 配置有**两处**：全局 `<数据目录>/mcp.json` 与项目级 `<工作区>/.coder/mcp.json`。
项目级同名 server **覆盖**全局同名条目（与规则一致的「项目优先、全局兜底」口径）；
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
| `CODER_DATA_DIR` | `%APPDATA%\coder` | 数据目录（可执行文件所在目录无关；SQLite、`mcp.json`、`plugins.json`、`skills/`、autopilot 结果均在此） |
| `CODER_PROJECT_DIR` | 进程当前工作目录 | 工作区根目录（解析项目级 `.coder/` 配置：MCP、规则等） |

### 8.1 数据目录布局

所有可变配置与数据统一位于**全局配置目录**（默认 `C:\Users\<用户>\AppData\Roaming\coder`）：

```text
<数据目录>/data.db      SQLite（会话 / 消息 / 任务 / 设置）
<数据目录>/mcp.json     MCP server 全局配置
<数据目录>/plugins.json HTTP 工具插件配置
<数据目录>/skills/      技能目录（每个技能一个子目录，含 SKILL.md）
<数据目录>/agents/      全局子代理类型（每个类型一个 <类型名>.yaml）
<数据目录>/autopilot/   无人值守结果落盘
```

项目级配置（优先级高于同名全局配置）位于工作区根（`CODER_PROJECT_DIR` 或进程工作目录）下的 `.coder/`：

```text
<工作区>/.coder/mcp.json          项目级 MCP 配置（同名 server 覆盖全局，自动监测热重载）
<工作区>/.coder/rules/            项目级规则（递归收 `*.md`）
<工作区>/.coder/agents/           项目级子代理类型
<工作区>/.coder/memory/           工作区记忆
```

解析优先级：`CODER_DATA_DIR` 环境变量（非空即用，最高优先）→ 平台默认：Windows `%APPDATA%\coder`（Roaming，`APPDATA` 缺失时回落 `~/.coder`）/ 类 Unix `$XDG_DATA_HOME/coder`（未设置则 `~/.local/share/coder`）。

> 系统指令固定文案是 `crates/app/src/prompt_builtin.rs` 的常量（见 §1.4.1）。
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
| 任务一直 running | 先看 `GET /api/health` 的 `uptime_secs`：进程刚起说明发生过重启。**主会话任务重启后由 `recover_runs` 自动续跑**（不会停在 running）；只有**无人值守任务**重启后会被 `recover_stale` 标为 failed（`pending` 与 `running` 都收，并补写结果文件），子代理遗留记录同理。查日志与 `GET /api/autopilot/:id` |
| 改了 `.coder/system.md` / `.coder/append_system.md` / `mcp.json` / `plugins.json` 不生效 | `mcp.json` / `plugins.json` 都是热重载（指纹周期任务，约 5 秒一轮）。两份 system 文件在**每轮**装配时读取，下一轮即生效；但首轮 system 已落库的部分不会改写历史。先确认改的是**该会话自己工作区**的那份，再确认文件是 UTF-8 无 BOM（带 BOM/UTF-16 会被丢弃） |
| 子代理任务 failed：「subagent runner 未注册」 | 启动流程被绕过（正常经 main 启动必然注册）；检查启动日志 |
| 子代理运行记录查询 404 | run_id 是否正确；进程重启后遗留 running 记录会被标记 failed（非丢失） |

