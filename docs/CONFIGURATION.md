# coder 配置文档

> **时效说明**：2026-11 已按新树回写前端落点；旧树（`frontend-legacy/`）已整份删除。
> 现行前端是 `frontend/src/**`（React 19 + TypeScript）；本节其余结论（后端行为、常量、判据）仍然有效。


> 文档索引与「docs / `.coder/rules/` / `.coder/memory/` 三者分工」见 [`README.md`](./README.md)。

**章节导航**（新增小节请一并登记本表）：

| § | 主题 |
| --- | --- |
| 1 | LLM 配置（模型来源、用途绑定 §1.1.1、思考等级 §1.1.2、模型编辑界面与端点分组 §1.1.3、mock、系统提示词 §1.4、监听地址与局域网鉴权 §1.5） |
| 2 | 上下文压缩（§2.1–2.4，含手动压缩 §2.4）、任务管理（§2.5）、工具图片保留上限（§2.6）、健康读数（§2.7）、单系统提示词（§2.9）、会话与工作区命名（§2.11）、提示音与未读徽标（§2.12；桌面通知已移除）、**运行中插入与排队（§2.13）**、**输入区图片 / `/` 补全 / 会话删除（§2.14）**、**持久目标 `/goal`（§2.15）**、**定时任务（§2.16）**、**本地认证 token 与虚拟标识（§2.17）** |
| 3 | **生命周期钩子（Hooks）**：直接用 claude / codex 的 hook 脚本（`PreToolUse` 等四个事件、落点、`GET /api/hooks`） |
| 5 | 规则系统（Rules，含注入强度与目录清单口径 §5.4）、命令（§5.5）、记忆库（§5.6） |
| 6 | 工具系统（Tools，含用户提问 §6.3、任务结论卡 §6.4） |
| 7 | MCP 与工具插件（外部工具） |
| 8 | 环境变量与数据目录布局 |
| 9 | 构建说明 |
| 10 | 常用故障排查 |

> 编号有缺口（§2.8、§4 没有对应小节）：它们的 §号保留为**空号**，**不要为了连续而重编号**
> —— `.coder/memory/`、`AGENTS.md` 与源码注释都以字面 §号交叉引用本节（例如 §1.5 被
> `frontend/gates/uiCopy.test.mjs` 与 `routes/mod.rs` 的注释引用）。新增小节请**补一个未被占用的新号**
> 并登记上面的导航表。

**界面入口的统一口径**（本文各处只写分区名，不再重复描述形态）：设置是**覆盖式大弹窗**
（不是全屏页面；会话仍在背后，关掉就能立刻验证），共**八个**分区，键 → 显示名依次为
`general` 通用、`role` 角色、`models` 模型、`extensions` 扩展、`integrations` 集成、
`schedules` 定时、`runtime` 运行、`preview` 预览。权威清单在
`frontend/src/features/settings/settingsModel.ts::SETTINGS_TAB_INFO`，
布局契约与验收方法见 `.coder/memory/前端布局与可读性.md`。

**分区键**：URL 里的 `<tab>` 只认八个分区自身的 key。已删除分区的旧书签与未知 key
一律落 `general`，不白屏。

**每个改动当场落盘**：没有底部保存按钮、没有「未保存」标记（唯一写入路径是
`frontend/src/state/actions.ts::useSettingsActions().save`，只发改动的项）。
`PUT /api/settings` 带 `deny_unknown_fields`：写错字段名会**立刻 422**，而不是静默丢掉。

Windows AI 编程服务器（Rust + axum + SQLite）。本文档覆盖 LLM 配置、上下文压缩、工具系统、MCP 与 HTTP 插件、规则、环境变量与构建说明。

---

## 1. LLM 配置

### 1.1 配置来源

模型配置持久化在 SQLite（`<data_dir>/data.db`）的 `settings` 表中：

| key | 说明 |
| --- | --- |
| `llm_models` | JSON 数组，全部模型配置（`ModelCfg`） |
| `llm_active` | **默认模型**名（对应 `llm_models[].name`） |
| `llm_title_model` | **会话标题生成**专用模型名（空 = 跟随默认模型；用途见 §1.1.1） |
| `llm_polish_model` | **输入区「优化指令」**专用模型名（空 = 跟随默认模型；用途见 §1.1.1） |
| `skills_dir` | **全局**技能目录（默认 `<数据目录>/skills`，即 `%APPDATA%\coder\skills`）；工作区内的 `.coder/skills` 不受它影响且优先于它 |

- 三个辅助用途（标题 / 指令优化 / 压缩摘要）**都不自己设 token 上限**，只透传模型配置的 `max_tokens`
  （未设 = 不写该字段）。给它们小预算的后果实测是相反的：基线就思考的模型会把预算吃光，
  回来一段空正文，用户看到的是「生成失败」。长度封顶在**结果**侧（标题 24 字符、
  改写 20 000 字符；摘要不封顶，它永远比原文短）。

> 早期版本的单模型字段（`llm_base_url` / `llm_api_key` / `llm_model`）已不再合成、也不再写入：
> 模型配置只读 `llm_models`。这些键（含已废弃的 `max_iterations` 等）会在**启动时被自动删除**，不需要手工清理。

### 1.1.1 模型「用途」——谁在用哪个模型

同一个模型库被**多个用途**共用，每个用途一条**显式解析链**，全部收敛在
`settings::resolve_model`（唯一实现）：

| 用途 | 解析链（从左到右优先） |
| --- | --- |
| 主对话 | 会话级指定（`session_models`）→ **默认模型**（`llm_active`）→ 首个可用模型 |
| 会话标题 | **标题模型**（`llm_title_model`）→ **默认模型**（`llm_active`）→ 首个可用模型 |
| 指令优化 | **优化模型**（`llm_polish_model`）→ **默认模型**（`llm_active`）→ 首个可用模型 |

**为什么标题要单独一条链**：自动标题是每次新建会话都要跑一次的短输出调用，
让它跑在用户为「写代码」选的（往往是最大最贵的）模型上，既慢又贵，而它只需要「读一句话、
写一句话」的能力。设置页「模型 → 用途绑定」里有一行「会话标题」，留空就是跟随默认。
标题调用的重试与总时限也独立于主对话（2 次 / 120s，见 `title::TITLE_MAX_RETRIES`）：
它在后台跑、没人在等，抖两次不成就保留原标题。

**「优化指令」同理但更极端**：它也是短输出辅助调用（用户点一下、等几十秒），主对话模型往往是
最慢的那个；弱模型在这件事上反而常常更好（不用推理、只改写）。设置页同一张表里的
「指令优化」一行写 `llm_polish_model`，留空 = 跟随默认模型。绑定的模型被删 / 改名 / 停用时
**不会让按钮失效**：解析链跳过它、回落默认模型，并把「这条绑定没生效」记进
`model_purposes[].problems`。

- **解析不报错，失效要可见**：候选模型被删/改名/未启用（`base_url` 为空）时**跳过并继续下一层**，
  同时把「哪个绑定没生效」记进 `GET /api/settings` 的 `model_purposes[].problems`，
  设置页「模型」分区的**失效引用**一节会列出它并提供逐条清除。

### 1.1.2 思考等级（模型能力 × 发送格式）

设计取舍取自 [earendil-works/pi](https://github.com/earendil-works/pi)（`packages/ai/src/models.ts`
的 `clampThinkingLevel` / `getSupportedThinkingLevels`，`packages/ai/src/api/openai-completions.ts`
的 `thinkingFormat` 分支）。`ModelCfg` 四个字段（都带 `#[serde(default)]`，老库读回即默认值）：

**两级生效**：模型条目里的 `thinking_level` 非空时它胜出，否则用**全局默认**（`PUT /api/settings`
的顶层 `thinking_level`，设置页「模型 → 思考默认值」）；两级都空 = 不发送任何思考参数。
全局默认只替换**等级**，`thinking_map` / `thinking_format` / `effort_mode` 永远逐模型取 ——
那三项是「这个上游怎么认字段」的适配事实，全局覆盖会把另一家网关的配置带过去
（发出去的字段被上游静默忽略）。生效链唯一实现 `settings::thinking_plan_for`，
主对话与手动压缩共用；标题生成与指令优化**不走**它（它们显式要求 `off`）。

| 字段 | 取值 | 行为 |
| --- | --- | --- |
| `thinking_level` | `""`（默认，不指定）/ `off` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max` | 空串→**不发任何思考参数**（跟随上游默认）；否则按能力收敛后按格式发送 |
| `thinking_map` | `""`（未声明）/ `low,high,max` / `low=low1,max` | 该模型支持哪些等级；未声明默认除 `xhigh` / `max` 外全部可用；非空即白名单（`-` 显式声明不支持） |
| `thinking_format` | `auto`（默认）/ `openai` / `openrouter` / `deepseek` / `together` / `zai` / `qwen` / `string-thinking` / `chat-template` | 思考参数字段写哪种；`auto` 按 `base_url` 与**模型 id** 探测 |
| `effort_mode` | `auto`（默认）/ `on` / `off` | 是否发送 `reasoning_effort`；`auto` 避开已知不认它的上游（z.ai / GLM / x.ai / moonshot / kimi / together） |

> `thinking_map` 的空值写法（如 `low=`）与 `low=-` **同义**（都算显式声明不支持），
> 不是「支持但用等级名本身」——空值多半是漏填映射，按「少一个等级」处理可观测，
> 而把等级名当上游值发出去多数上游不认、故障不可观测。护栏 `空值写法按显式不支持处理`。

五条硬规则：

1. **等级是单一维度**，不再是「开关 + 等级」两个字段（后者天然产生「等级有值但开关是 off」这种
   必须靠约定排除的组合，也表达不了「这个模型不支持 xhigh」）。旧字段 `thinking` / `thinking_effort`
   已不存在：serde 直接忽略，不会影响 `thinking_level`，也不会被写回。
2. **等级先按模型能力收敛**（`thinking::clamp_level`）：请求 `max` 而模型只声明到 `high` 时发
   `high`；先向上找最近的更高等级，再向下找，都没有则 `off`。
3. **关闭思考必须发关闭形态**（`thinking.type=disabled` / `reasoning.effort="none"` /
   `enable_thinking=false` / `chat_template_kwargs.enable_thinking=false`），否则等于「跟随上游默认」。
   `openai` 与 `string-thinking` 两种格式**没有**公认的关闭值，只在 `thinking_map` 显式写了
   `off=值` 时才发（凭空发 `reasoning_effort: "off"` 对多数上游是非法值）。
4. **不发任何思考预算**。`budget_tokens` / `thinking_budget` / `thinking_token_budget`
   那一套是旧玩法，已整套移除：发一个被静默忽略的字段只会让人以为它生效了。
5. **历史思考要回传给 DeepSeek 系上游**。DeepSeek 思考模式要求把此前每一轮的
   `reasoning_content` 原样送回；历史里带 `tool_calls` 却没带它的一轮会让**整份请求**
   400「The `reasoning_content` in the thinking mode must be passed back to the API」。
   判据是上游宿主或模型名含 `deepseek`（或 `thinking_format=deepseek` 的显式声明），
   见 `thinking::replays_reasoning`；其余上游一律不写这个键（别家的思考只是噪声）。
   没有思考的那一轮（本地注入的上下文工具对、或模型本来就没吐）补一个空格占位，
   因为实测「键缺失」才 400，`""` 与 `" "` 都被接受。
   **这一条与上面四条是两条独立的轴**：思考参数管「这一轮要不要想」，回传管
   「过去想过什么」——上游因回传 400 时去掉思考参数救不了，故该 400 不进
   `THINKING_REJECTED` 降级名单（否则该模型后续请求会全部静默丢掉思考参数）。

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
  "effort_mode": "auto",
  "turn_budget_limits": [24, 48, 96, 192, 384]
}
```

- `context_window`：上下文窗口（tokens），`0` = 未设置（不做历史裁剪、不触发自动压缩）
- `max_tokens`：最大输出 tokens，`0` = 未设置（不传给上游）
- `vision`：是否支持图片输入（同时决定 `read_file` 能不能读图，并随系统提示词的环境段告知模型：`- 图片输入：支持 / 不支持`）
- 四个思考字段：见上面 §1.1.2 的表
- `turn_budget_limits`（可选）：轮次预算档位表。配了它，模型在每次回答后会看到
  `You have N turns left to complete the task.`（第一次回答后先给一段 `# Turn budget`
  使用说明，与 Qoder 的 `Yfo` 同文同序），档位按这张表的下一档倒计时。**不配 = 不发**
  任何预算提醒（Qoder 原文里「服务端没给这个模型下发档位表」的效果）。缺省参考值
  `[24,48,96,192,384]`；配置了空数组时按缺省表处理。档位只按这张表倒数，**与** `/goal` 的
  轮次上限是两套东西（Qoder 的 turn budget 取 run 级「Max Turns Per Run」，Coder 没有这个上限，因此不截断档位表）。

**会话级模型选择的生效时机**：**顶栏**的模型下拉只作用**当前会话**
（`POST /api/sessions/:id/model`）。它的选项固定为两类：

- **每个已配置的模型**——只影响这一个会话；
- **跟随默认（<默认模型名>）**——提交空串，清除本会话的显式指定，回退到 `llm_active`。

为什么放在顶栏而不是输入区：输入区的每一行都在为「这条消息」服务，而模型是**整会话**的属性，
放在发送按钮旁容易被误认为「只对这一条生效」。为什么不是设置页：设置页的「模型」分区管的是
**全局**默认模型（`llm_active`），改一个影响所有会话。

> **顶栏不再有主题选择器**（2026-11）：主题、界面缩放与正文字号的唯一入口是**设置 →「通用 → 外观」**
> （`#set-theme` / `#set-zoom` / `#set-font`，都是 `localStorage` 本地偏好，不走 `PUT /api/settings`）。
> 三者分工见 `.coder/memory/前端布局与可读性.md`：`--fs-*` 是基准阶梯，`--font-scale` 只放大
> 继承链上的文字，`zoom` 才是整块界面等比放大（缺省 110%，档位 100/110/125/150%）。
> 曾经两处并存，而同一个偏好在两处各有一个受控 `<select>` 时值可以不同源。

两个**不撒谎**的细节：①「跟随默认」后面写出默认模型名——否则用户不知道现在实际在用哪个，
而改全局默认会让所有「跟随默认」的会话一起变；②指定的模型被删/改名/停用后，后端
`resolve_model` 会**静默跳过它**继续走默认层，因此那个选项会以告警色标出「已失效，实际用默认」——
不让浏览器把它静默显示成第一个选项（用户会以为它在用另一个模型）。

运行中的任务**从下一个工具轮起**改用新模型，并同步刷新系统提示词里那段自述事实；同一个工具轮内不换。
因此 `vision`（能否读图）、上下文窗口（压缩阈值）、最大输出与思考档位都随之切换——下一轮起才拿得到
图片，或反过来开始拿不到。轮内已发出的工具调用照常跑完，不被打断。模型未变时系统提示词逐字节不变
（上游前缀缓存不受影响）。

### 1.1.3 模型编辑界面：端点分组 + 一张表单（改完就落盘）

设置页「模型」分区（键 `models`）分三块：**用途绑定**（每用途一行：用途 / 绑定下拉 /
「实际生效」/ 状态徽标，按列对齐）→ **模型库**（按端点分组：组头是主机 + 协议 +
来源计数，组内一行一个模型，副标题只留上游 Model ID，再一行是能力标记）→
**失效引用**（逐条可清除）。

**来源区分（2026-12 改版）**：模型库按 `base_url` 分组，同一网关的几十个模型不再各自
重复一遍地址与协议。每条模型带一个落库的 `source` 标记：

- 空 = 手工添加；
- `local_gateway` = 由「同步本机网关」或启动自举自动导入，行上显示「自动发现」徽标，
  组头按来源计数（`自动发现 N` / `手动 N`）。

标记由**写入方**决定，界面不按地址猜：用户完全可能手填同一个网关，而「这条删了以后
还会不会被自动同步加回来」只有写入方知道。模型超过 5 条时出现筛选框（按名称 /
Model ID / 地址过滤视图，不改变保存时的全量列表）。

**新建与修改共用同一张表单**（参考 Cline 的 Edit endpoint）：

- **新增**：头部「＋ 添加模型」开「添加模型」表单。字段分三组——
  「连哪个上游」（显示名称 / Model ID / Base URL + **端点预览** / API Key）、
  「能做什么」（上下文窗口 / 最大输出 / 视觉 / 思考等级 / 思考格式 / 强度模式 /
  支持的思考等级勾选组）。
- **修改**：模型行上点「编辑」开同一张表单（标题为「编辑模型 · <名>」），
  底部多一个 `设为默认`（新建时没有：那条配置还不存在，
  `llm_active` 指向不存在的名字会让所有用途静默回落）。
- 表单里的改动**只活在表单自己的草稿里**，点「保存 / 保存修改」才写入；
  取消（或点 ✕、Esc）等于没发生。
- **校验在提交后显形**：空表单刚打开不会铺满红字；点「添加」时若有必填项缺失，
  一次把它们列出来（按钮因此不需要预先禁用，用户也不用猜为什么点不动）。
- **显示名留空时提交会兜底成 Model ID**（否则列表里是一行没有标题的卡）；
  为此「显示名称不能为空」这一条在校验里对「已填 Model ID」的草稿放行。

**端点预览**：Base URL 下方显示 `<base_url>/chat/completions`——与
`llm/http.rs::endpoint` 逐字同源（去掉全部尾斜杠再加路径）。它回答的是本仓最高频的
配置疑问「Base URL 该不该带 `/v1`」：看一眼拼出来的完整地址即可，不必解释。

**能力标记**：端点行的一排徽标来自既有字段——`未填 Base URL`（排最前，它是唯一会让
这个模型彻底不可用的项）/ `<N>k 上下文` / `最多 <max_tokens>` / `视觉` / `思考 <level>` /
`格式 <fmt>`（`auto` 不显示）/ `强度 <mode>`（`auto` 不显示）。`0` 一律不显示
（后端约定 `0` = 未设置）。

**支持的思考等级**（`thinking_map` 的勾选组）：`off` 恒勾选且不可取消——全不勾会被后端
`normalize_map_spec` 读成「未声明 = 全都支持」，正好相反。勾选结果按等级从低到高写成
逗号分隔的白名单；手写过的 `等级=上游取值` 映射在改动**其它**等级时保留，
取消勾选某等级则它的映射随之丢弃（白名单语义）。留空 = 默认支持除 `xhigh` / `max` 外的全部。

**最大输出（`max_tokens`）**：数字输入，`0` = 不发送该字段、由上游决定。

**同名 Model ID 靠端点分组区分**：判据是 `model` 字段逐字相等（`GLM-5.3` 与 `glm-5.3`
不算重名——上游 id 大小写敏感）。同名条目必然落在不同端点组里，组头写明 `host:port`；
若两者恰好在同一端点，行内会标出「与另一条配置同 ID」。

**思考降级徽标**：`thinking.degraded` 里的元素是**上游 id**（`ModelCfg.model`），
不是配置名——匹配必须用它（`name="qwen3.8-flash"` / `model="Qwen3.8-Flash"` 时拿 name 比
永远不命中，而那正是最需要看到徽标的模型）。

**设置页没有底部保存按钮**：新增/修改之外的操作（用途下拉、失效引用清除、设为默认、删除模型）
都是**操作即写**；「通用」里的技能目录、提问超时与目标预算上限在**失焦或按 Enter** 时写。
落盘时机与理由见 `.coder/memory/前端布局与可读性.md` 的「写回时机」一节。
- 三个辅助调用（标题 `title.rs`、指令优化 `polish.rs`、上下文压缩摘要 `agent/compaction.rs`）
  **都不自己设 `max_tokens`**，只透传模型配置的那个值（未设 = 不写该字段、由上游决定）。
  长度改在结果侧封顶：标题 24 字符、改写 20 000 字符；摘要不封顶（它永远比原文短）。
  给它们小预算的后果实测是相反的：基线就思考的模型会把预算吃光，回来一段空正文。

#### 从本机网关自动导入模型（`/v1/models`）

设置页「模型库」右上角的**「同步本机网关」**按钮，读 `{base_url}/models`，
只把**有真实元数据**的条目并进模型列表，并打上 `source=local_gateway` 来源标记。

| 端点 | 说明 |
| --- | --- |
| `POST /api/models/discover-local` | 请求体 `{base_url?, api_key?}`，两者缺省即本机网关 `http://127.0.0.1:3099/v1` + 内置 key。返回 `{ok, endpoint, total, usable, added, refreshed, ignored, skipped[], models[], active}` |

四条行为约定：

1. **已存在的条目「只补不覆盖」**：判重口径是 `(base_url, model)` 而不是展示名。
   `context_window` / `max_tokens` / `vision` / `name` / `api_key` 是**用户的决定**，同步只刷新
   上游读数基线（`synced`，见下一条），**一个生效字段都不改**——实测场景是把
   `deepseek-v4.1-flash` 的窗口从上游报的 1,000,000 压到 400,000 来省钱。
2. **上游读数基线（`text`→`ModelCfg.synced`）**：每条落库记录「上游上一次报的名字 / 上下文 /
   最大输出 / 图片能力」。它不参与任何执行路径，只用于界面上的「上游报 1,000,000 / 你填 400,000」
   对照与「按上游」按钮——上游把窗口提到 2M 时你能看见，想改回上游值也不用靠记忆手打。
3. **删了就不再同步回来**：设置页删掉一条自动发现条目时，它的 `(base_url, model)` 进忽略清单
   （`llm_models_ignored`），后续同步跳过它。清单的增删由**服务端**维护：前端删除行时显式传
   `model_sync_removed`（差集分不清「删了这条」与「改了这条的名字」），把一条加回列表会自动解除
   其忽略项。界面上的「全部恢复」（`model_sync_ignored: []`）是唯一一次整份替换。
4. **只收「有数据」的条目**：`id` 非空 + 上下文 > 0 + 最大输出 > 0 + 不是网关显式标记为
   `configured: false` 的占位行。上下文/输出三个位置依次看：`context_length`、
   `top_provider.context_length`、`manifold.max_context`（输出对应 `max_completion_tokens` /
   `top_provider.max_completion_tokens` / `manifold.max_output`）。本机网关实测 65 条里 43 条满足，
   其余是占位行；`skipped[]` 逐条给出跳过原因。
5. **key 不进前端**：请求由服务端发出（本机网关的 key 是后端常量）。浏览器直连会把凭据
   写进前端产物或 localStorage，且局域网访问时 `127.0.0.1` 指向手机自己。

**周期同步**：常驻任务 `model_sync` 每 60 秒醒一次，到点（间隔 `model_sync_interval_secs`，
缺省 1800 秒，`0` = 关闭，钳到 `300..=86400`）对**已经有自动发现条目的网关**重新读一次 `/models`：
新模型补进来、上游读数刷到基线，生效字段仍一个不动。用户从未点过同步的网关不会被碰，
而「今天网关上线了什么新模型」不必再手动点按钮。失败只记 `failed_rounds` / `last_failure`
（网关是外部程序，不给 `status` 加降级）。

**升级回填**：来源标记是 2026-12 才落库的。启动时跑一次 `backfill_source_marker`：只把
「无标记 + `base_url` 归一等于本机网关 + `api_key` 等于内置 key」的条目补成 `local_gateway`，
并写 `model_source_backfill_v1` 标记，之后不再执行。其它网关/其它 key 一条都不碰。

**启动自举**：`llm_models` **为空**时，启动流程会调一次同一个发现（`boot.rs::autoconfig_local_models`），
把结果落库并把第一条设为默认模型——清库/首次安装后的第一次对话因此不需要先去设置页配模型。
列表非空时一次都不碰：那是用户配置过的库。失败只记 warn，不阻止启动。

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

# 会话标题生成单独指定一个便宜的模型（否则跟随默认模型）；空串 = 清除绑定
curl -X PUT http://127.0.0.1:7610/api/settings \
  -H "Content-Type: application/json" \
  -d '{"llm_title_model": "deepseek-v3"}'

# 让某条会话重新生成标题（取它的第一条 user 正文；已手改过的也会被覆盖）
curl -X POST http://127.0.0.1:7610/api/sessions/<id>/title

# 查看当前配置
# 响应含 model_purposes（各用途的生效模型与来源）/ model_references（谁引用了哪个模型）
# / thinking（等级表与格式表，前端不硬编码）
curl http://127.0.0.1:7610/api/settings
```

兼容任意 OpenAI 格式的中转/代理：`base_url` 填到 `/v1` 为止（服务自动拼接 `/chat/completions`），支持流式（SSE）与非流式，流式请求自动附带 `stream_options.include_usage` 以获取 token 用量。

> **`PUT /api/settings` 是部分更新**：`SettingsPut` 的每个字段都是 `Option`，**没写的字段不动**。
> 因此不必先 `GET` 再整份回写（那种写法容易把 `api_key` 覆盖成空）。
> 模型字段名集合以 `crates/app/src/settings/mod.rs::ModelCfg` 为准。

### 1.3 mock 模式

未配置任何模型（`llm_models` 为空或激活模型 `base_url` 为空）时，对话进入 **mock 模式**：agent 不调用 LLM，直接返回一条 `[mock 模式] 未配置 LLM…` 的回复（列出会话工作目录与已注册工具），保证服务开箱可跑。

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

**响应格式兼容阶梯**（异构中转实测形态，判据在 `llm/reply.rs::parse_reply` / `fallback_events_from_non_sse`）：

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
system 消息 = 一份 minijinja 模板（prompt_builtin::SYSTEM_TEMPLATE）把**六个标签**装配而成
├─ <base>          内置基础规则 BaseSystemRules（rules/builtin/base/*.md）：记忆系统 /
│                  全局规则引擎 / AGENTS.md 解析 / 子代理标准 / 工具协议 / 执行纪律。
│                  **先于角色，任何角色都在场，项目与角色都不能覆盖**
├─ <role>          内置 DEFAULT_ROLE（Coder 身份，正文住 prompt_builtin/Default.md）；可被
│                  角色文件（`<数据目录>/Agents/<id>.md`）替换（**只换这一段**）
├─ <rules>         AGENTS.md（根全量 + 子树按需命中）+ 全局规则 + 工作区规则里
│                  `alwaysApply: true` 与命中 `globs` 的正文（其余只列介绍行）
│                  + 末尾的规则与记忆**机制说明**（内部变量 `{{ mechanism }}`）
├─ <memory>        记忆库介绍行（取 frontmatter 的 description；正文按需 read_file）
├─ <capabilities>  技能清单 + 可按需加载的 MCP server 清单（**只有清单**，正文按需 use_skill）
└─ <env>           工作目录 + OS/ARCH + 本轮模型
```

早先的两个变量已先后下沉，**不要再按旧名去找**：`engineering_facts`（路径 / 端口 / 库名 / 编码口径）
已回到代码与记忆（`.coder/memory/`）；`mechanism_facts`（规则与记忆怎么工作）先下沉成文档，
后并入规则系统，**2026-12 宿主规则层整层删除后搬回内部变量**：源在
`crates/app/src/prompt_builtin/mechanism.md`，经 `{{ mechanism }}` 进 `<rules>` 段末尾，不落盘、
不作为规则文件。`<index>` 标签随之删除，**不要按旧名去找那一段**。

`.coder/append_system.md` 存在且非空时经同一套变量渲染后作为**最后一个非空段**追加。



- **上下文段**分两类，生命周期不同（`crates/app/src/system_prompt.rs` 只提供 `Section` 与
  `render_sections`，具体段落由装配点 `agent::system_assembly` 给出）：
  - **每轮进 `<capabilities>`**：**可用技能清单** + **可按需加载的 MCP 服务器清单** +
    **可用命令清单**（`capabilities_text`）。它们回答「有什么可加载」，第 5 轮同样需要，
    只发一次会让模型回头翻历史。
  - **首轮 user 消息**（落库 `kind='context'`，只在首轮发一次）：**工作区目录不存在提示**
    （`build_initial_context`）。正常会话里它为空串，于是这条消息整个不发。
  曾经的「MCP 连接状态 / 工具插件 / 工作区记忆」等旧上下文段已整份移除。
  MCP 清单（2026-10-11 新增）只列「已启用且当前未连接」的 server，是 `lazy` 按需加载的入口：
  它的工具不预先下发，模型据此调 `mcp_reconnect` 取用。两道门都过才注入——`external` 为真，
  且 `mcp_reconnect` 真的可用（工作区不存在时把它当写类工具拒掉，判据走 `Pipeline`）。
  命令清单段同理有两道门：**本轮那份指令模板里出现过 `use_command`**
  且该工具真的可用。判据读**指令模板**、不读渲染后的
  system——后者含共享的项目上下文，工作区里任何一句提到 `use_command` 都会误点亮这道门（实测过）。
  见 §5.5。
- 工作区根目录清单**不在文字段里**：注入为一次 `list_dir` 的**工具调用 + 结果**（落库
  `kind='workspace_files'`，只在首轮注入一次），详见 §5.4。
- `CONTEXT_BUDGET_CHARS` / `Priority` 的超预算整段丢弃已删除：动态上下文逐段全保留，
  顺序恒为登记顺序。旧口径是「`CONTEXT_BUDGET_CHARS = 0`（默认不限）时不裁剪」，代码里
  从未设过非零值，保留它只会让「长度可以拒绝内容」这条路径继续存在。

#### 1.4.1 内置系统指令（代码常量）

内置正文是 `crates/app/src/prompt_builtin.rs` 里的**常量**；身份正文经 `include_str!` 取自同目录的
`prompt_builtin/Default.md`（2026-11-29 整份移植 Pi 指令），不落盘副本、不参与规则层叠：

| 常量 / 文件 | 用途 |
| --- | --- |
| `BASE_SYSTEM_RULES` | 内置基础规则（`rules/builtin/base/*.md`）：记忆系统 / 全局规则引擎 / `AGENTS.md` 解析 / 子代理文件标准 / 工具调用规范 / 执行纪律。进 system 的 `base` 段，**先于角色，任何角色都在场** |
| `DEFAULT_ROLE` | 主 agent 的身份：短开篇 + `Default.md`（项目/角色文件可只替换这一段） |
| `prompt_builtin/Default.md` | Coder 身份正文（人格 / 工程准则：最小修改、可维护性、改完主动验证 / 角色锚定） |
| `MECHANISM` | 规则与记忆的机制说明（`prompt_builtin/mechanism.md`）：规则四档、同名覆盖、写在哪一层、记忆 frontmatter 键 |
| `SYSTEM_TEMPLATE` | 把六个标签装配成 system 的 minijinja 模板 |

\* `DEFAULT_INSTRUCTIONS`（内置行为契约）**已于 2026-11-20 整段删除**，随 `<instructions>` 标签一起。
行为要求现在住 `AGENTS.md` / `.coder/rules/` / `rules/builtin/base/` / 工具 `description`。

**优先级**：内置基础规则 > 项目 `AGENTS.md` / `.coder/rules/` > 角色专属指令。
项目规则可以把基础规则具体化，但不能放宽安全红线与工具协议；角色只改工作方式与交付风格。

**宿主规则层已删除（`crates/common/build-in-rules/` 下的 11 份 `coder-*.md`，2026-12 整层移除）**：
行为条款搬到 `rules/builtin/base/`，机制说明搬成 `MECHANISM`；`common` 的 rust-embed 内嵌与
`rules::host` 释放模块已删除。旧版本的磁盘副本不做清理或兼容。

内置正文**不参与规则层叠**、不与用户规则同名冲突、也不可通过文件覆盖（只能改代码）。
单个工具的使用规则不在这些常量里，而在该工具的 `description`（随请求 `tools` 字段下发）。

**机制事实的载体搬了三次**（同一个东西，不是三份）：2026-11-19 它是常量 `MECHANISM_FACTS`；
随后下沉成独立说明文件、并入规则系统成为宿主规则；**2026-12 宿主规则层删除后回到内部变量
`MECHANISM`**（`prompt_builtin/mechanism.md`，经 `{{ mechanism }}` 每轮进 `<rules>`）。
当初把它从 system 里拿掉的理由是「一千多字符并不是每轮都需要」；现在它回来了，因为
**规则与记忆的用法一旦不在场，模型会反复问同一件事**（能写哪些 frontmatter 键、放哪一层），
而那比一千多字符贵。

> 2026-10-23 之前它们是 `crates/app/resources/{prompt,rules}/*.md`，其中 `how-to-write-agent`
> 一份正文不在提示词里、靠启动时落盘到 `<数据目录>/builtin-rules/` 供模型按路径读取。
> 该目录与整套落盘/覆盖机制已删除（旧副本由启动时的 `paths::purge_legacy_builtin_rules` 清掉）。

- **改文案 = 改常量**：`cargo` 跟踪 `prompt_builtin.rs` 与 `Default.md`（`include_str!`），改动自动触发重编，
  不存在「改了 md 忘了重建」；但**没重新构建部署就等于没改**（用户在跑旧二进制）。
- **工具专属规则下沉到工具 `description`**：`todo_write` / `finish_task` /
  `run_command` 等的专属纪律写在各自 `ToolDef.description`（随请求 `tools` 字段原生下发）。
- 契约由测试守（`prompt_builtin::tests` / `prompt_render::tests`）：内置正文**非空、无反斜杠、
  无时间词**；模板必须引用全部内置变量（漏一个 = 那段正文写了却不下发）；模板写坏时退回固定拼接；
  空变量不留空行；身份段不得出现 `【…】` 段头引用；`Default.md` 不得残留上游名字 `Pi`；
  拆出/并入的条款必须真的随版本下发，且不得再引用不存在的载体；
  载体说明里不得出现本仓不存在的名字（`.Pi/memory` / `INDEX.md`）。
  跨载体重复由 `frontend/gates/instructionDedup.test.mjs` 守（汉字连续重合 >16 字、英文连续词串
  ≥8 词即红）。英文与中文之间的**语义**重复仍无机械判据——所以通用行为只住
  `AGENTS.md` / `.coder/rules/`，别处不复述同一句（同一门禁守被删的中文复述不得回填）。
- 体积**不设上限**（2026-11 操作者要求整族删除）：system 全长 /
  alwaysApply 规则合计 / `AGENTS.md` / 记忆索引体量四条棘轮已连同 `frontend/gates/contextBudget.test.mjs`
  里的断言一起删掉，`rules::collect` 不再截断正文，上下文段渲染（`system_prompt::render_sections`）
  不再因超预算丢弃段。
  该门禁文件仍在，但只剩**容量**两项：记忆条数 ≤60 与每条记忆必须有 `description`
  （那两条守的是「静默丢东西」，不是字节数）。
- **身份与基础规则分家**：`DEFAULT_ROLE` 只承载 Coder 人格与工程准则；
  执行纪律、安全边界、记忆 / 规则 / 子代理 / 工具协议住在 `rules/builtin/base/`
  （`BASE_SYSTEM_RULES`，进 `base` 段，先于角色）。
  工作区级行为要求进 `AGENTS.md` / `.coder/rules/`（`DEFAULT_INSTRUCTIONS` 已于 2026-11-20 整段删除）。
  客观事实（路径 / 端口 / 库名 / 编码口径）以代码与实测为准，不写进提示词；
  其中**规则与记忆这两套机制怎么用**住 `MECHANISM`（`prompt_builtin/mechanism.md`）。
  跨工具**调用形状**的通用条款住在 `base/tools.md`，本项目的细则住
  `.coder/rules/工具调用纪律.md`。

**指令来源只有一条路径**：system = minijinja 模板把六个标签装配而成；项目能改的只有
追加段（`.coder/append_system.md`）。身份只能选角色（`Agents/<id>.md`），
`.coder/system.md` / `.pi/system.md` 两个工作区身份文件**已删除**。
项目级要求写进 `AGENTS.md` 或 `.coder/rules/` 下的 `*.md`（需要正文每轮注入就标 `alwaysApply: true`）。

---

## 1.5 监听地址与局域网访问鉴权

| 项 | 值 |
|---|---|
| 默认监听 | `127.0.0.1:7610`（仅本机；端口可用 `CODER_PORT` 改） |
| 开启局域网 | 设置 → 通用 → 允许局域网访问（`lan_enabled=1`），绑定 `0.0.0.0:7610` |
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

### 访问口令

`lan_enabled` 打开后，同网段任何设备都能访问这套 API，而 agent 的 `run_command` 是以
服务器进程身份执行任意命令的。因此**所有非回环来源**都必须先出示口令：

- 口令在**进程启动时**生成并写入 `settings.lan_token`（32 位十六进制，系统 CSPRNG），
  重启后保持不变。
- 查看/复制/重新生成：**设置 → 通用 → 局域网访问**卡片。
- 提交方式二选一：
  - 浏览器：首次会被挡住，界面弹出口令输入框 → `POST /api/auth` → 下发
    `coder_session` 会话 Cookie（此后自动携带，`EventSource` 也生效）。
  - 脚本 / API 客户端：`Authorization: Bearer <口令>`。

```bash
# 从另一台设备调用 API
curl -H "Authorization: Bearer <口令>" http://192.168.1.5:7610/api/sessions
```

#### 手机扫码登录（免手输口令）

设置 → 通用 → 局域网访问卡片里有一张二维码，手机相机扫一下即可：链接形如
`http://192.168.1.5:7610/#t=<口令>`，前端读到后自动 `POST /api/auth` 完成登录并重载页面。

- 口令放在 **URL 哈希**里（`#t=`）而不是查询串：哈希只在浏览器本地，永不发给服务端，
  因此不会进服务端访问日志、`Referer` 或中间代理的请求行；前端读出后立刻用
  `history.replaceState` 抹掉地址栏里那一份（否则会一并写进浏览历史与书签）。
- 本机有多张网卡时卡片里可切换二维码对应的地址（`settings.lan_urls`）。
- 二维码等同于口令：轮换口令后旧码立即失效，此时扫码会落到口令门并提示重新扫码。
- 二维码由前端自己生成（`frontend/src/text/qr.ts`，零依赖，字节模式 / 纠错等级 M /
  版本 1..10，上限 213 字节），**不经任何第三方图床**——口令不能寄给外人。
  正确性由独立实现钉住：基准矩阵来自 python-qrcode（`frontend/scripts/gen-qr-fixtures.py`，
  `--roundtrip` 会用 ZXing 解码回读），逐模块比对在 `frontend/src/text/qr.test.ts`。
- 口令门（`frontend/src/features/panels/TokenGate.tsx`）**覆盖整个界面**而不是在各处显示
  「加载失败」：任一 API 401 都只在 `api/client.ts` 一处广播，调用点不各自分支。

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
{"summary": "……", "checkpoint": "……（历史重建用的全文）", "tokens_before": 52000, "tokens_after": 21000, "dropped_count": 37}
```

五个字段**一个都不能少**，其中 `checkpoint` 是历史重建**唯一读取**的那个：
`agent::parse_summary_message` 只取 `content.checkpoint`，缺它就是 `None`（该行不进上下文），
`summary` 只用于 UI 展示。字段集只在 `agent::compaction::checkpoint_envelope` 一处定义，
`frontend/gates/compactContract.test.mjs` 会对齐文档与它。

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
> 不重发而走续写（见 §1.3 的流式判据），续写次数由 `run_loop` 的 `continues_used` 统一计入，
> 与抖动重试的 `retry_used` 分开。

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

**四条边界**（实现：`agent/manual_compaction.rs`，护栏：`agent::tests` 里 11 条 `手动压缩*/压不动*/空会话*/读库失败*/预览*/摘要不缩小*/摘要调用超时*/有任务在跑*/未配置模型*/会话不存在*`）：

| 边界 | 为什么 | 被改坏会怎样 |
| --- | --- | --- |
| 会话有活跃任务时**直接拒绝**（`Err`，不是排队） | agent 手里握着一份内存 `messages`/`msg_ids`，此刻在库里标记 superseded 会让内存与 DB 分叉 | 下一轮把已取代的行又发给模型：历史凭空复活 |
| 压不动时返回 `compacted=false` + 原因，**不降级硬裁剪** | 自动路径「压不动就硬裁剪」是对的（它必须继续发请求）；手动路径照搬就成了「用户点一下按钮，早期对话被无声删掉」 | 丢数据，而且界面显示「已压缩」 |
| 摘要调用失败时**一条都不改库** | `apply_compaction` 是单事务；半途而废（历史已标记、摘要没写进去）等于直接丢历史 | 用户以为压好了，实际上下文永久变短且摘要缺失 |
| **整条链路有总时限**（`COMPACT_DEADLINE_SECS = 120`，硬墙包住含重试的整笔摘要调用） | 下层只有「单请求 300s」管不住重试累计量；而这是用户在界面上等着的一次点击，必须有确定上界 | 请求吊在重试阶梯上，前端先到期 → 用户被送去重启一个正常的进程，且这次压缩整份作废 |

判据用 `Db::session_has_active_run`（查 DB 的 `pending`/`running`），**不依赖内存注册表**：
LAN 上另一台设备提交的任务同样要挡住。

#### HTTP API

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| `GET` | `/api/sessions/:id/compact` | **预览**（只估算、不写入、不调用模型）：`{est_tokens, context_window, auto_threshold_reached, message_count, active_run}` |
| `POST` | `/api/sessions/:id/compact` | 执行压缩：`{compacted, dropped_count, tokens_before, tokens_after, summary_id, reason}` |

两个方法**同一个路径**，只差方法（预览与执行是同一件事的两种强度，拆成两个 URL 会多出两套 404/归属判据）。
`id` 必须 URL 转义——会话 id 里可能含 `/`，不转义就是 404。

错误语义刻意与全局 `server_err` 不同：会话不存在 → **404**；超时（「本次压缩超时」）→ **504**；
其他拒绝（「有任务正在执行」「未配置模型」）→ **400 且带原文**。若统一按 500 处理，前端拿到的就是
「服务器错误」，而用户真正需要知道的「等任务结束再压缩」这句话会被抹掉。

504 单列的理由与「优化指令」按钮那条（§2.14 内的「优化指令」按钮）同一档：连接一直好好的，只是上游模型没在预算内回话，
正确处置是重试或换一个更快的模型，而不是「改改输入再试」。分档的唯一实现是
`routes/settings.rs::compact_error_status`（用例直接调它，避免守自己的副本），
两侧超时口径（`COMPACT_DEADLINE_SECS` ↔ 前端 `COMPACT_TIMEOUT_MS = 150s`）由
`frontend/gates/compactContract.test.mjs` 把守——**客户端必须更晚到期**，
否则先到期的是浏览器，`fetch` 被 abort 后前端只能报「服务在期限内没有响应」，
504 永远发不出去。

`est_tokens` 是**估算**（与 §2.1 同一口径、同一启发式），不是账单数字，所以界面明写「估算」；
写成真实值会让人拿它跟顶栏（真实 usage）对比，然后怀疑顶栏在骗人。
`context_window=0`（未配置/不限窗口）时 `auto_threshold_reached` **恒为 false**——
窗口未知就不得宣称「已到阈值」，否则用户以为不用手动压。没到阈值也**可以**手动压，
所以它是「状态说明」而不是「按钮启用条件」。

#### 前端

输入框按钮区一个 `🗜 压缩上下文` 胶囊（与「只读」开关同款），状态机在
`frontend/src/features/composer/compactModel.ts`（纯函数、可单测；`compactModel.test.ts`）。

- **连点**：`compactBegin` 在 `phase==='running'` 时原样返回。后端没有去重，
  两次并发摘要会把同一批历史压两遍（第二次的 `superseded_range` 已不含第一次折叠掉的行 → 白烧 token 并多一条检查点）。
- **切会话**：`compactSettled`/`compactRejected` 归属不符即整个丢弃；渲染处再验一次
  （`isCompactNoteForSession`，与 `isUndoForSession` 同一手法），不靠「每个切换路径都记得清」。
- **预览过期**：开新回合时 `compactResetForTurn` 作废一次性反馈与旧估算。
- **超时**：`api.compactNow` 显式传 `COMPACT_TIMEOUT_MS = 150s`（后端 `COMPACT_DEADLINE_SECS = 120`
  + 30s 回程余量）；`api.compactPreview` **不传**——它只读库 + 估算，用 20s 默认值，
  给它 150s 只会让一次真的卡住多等两分半才显形。两侧大小关系与「执行端点必须引用常量」
  由 `frontend/gates/compactContract.test.mjs` 把守（判据实现与「优化指令」共用
  `frontend/gates/timeoutContract.mjs`）。

脏响应（缺 `compacted` 字段 / 类型不对 / 数组 / 字符串）一律判**失败**而不是「没压成」：
「没压成」是在断言后端告诉我们它没动历史，而我们根本不知道——不能替后端说一句它没说过的话。

结果那一行（`已折叠 N 条早期消息，估算 180k → 42k` / `没有压缩：<原因>（会话历史未被改动）` /
`压缩失败：<原因>`）**不跟随任务运行状态隐藏**（与撤销说明相反）：压缩是会话级的一次性事实，
新任务开始不会让它变成假话，而失败原因更该一直留到用户看见为止。
失败信息住在 `error` 字段而渲染只有一个位置，所以两处都走 `compactNoteText` 汇成一句话——
只读 `note` 就会让「点了按钮界面毫无反应」成为常态（本项目反复踩过的静默失败形态）。

#### 回执走全局提示通道（2026-10-31 修）

结果文案经 `state/notify` 的 `notify` 写入、由 `NoticeHost` 渲染（不再是输入区上方自己画的常驻 `<p>`）：
成功 / 没压成 = `info`（`INFO_NOTICE_MS` 后自动消失），失败 = `error`（常驻到人点 ✕）。
护栏：`Composer.compact.test.tsx`（组件层，3 条）——**纯函数测得了契约、测不了接线**。

> 那个组件层用例不是锦上添花：`runCompact` 曾把**闭包里的旧 `compact`** 交给 `settle`/`reject`，
> 而两者的首句都是「不是 running 就原样返回」。首次点击时 `prev === null` → 返回 `null` →
> 提示**永远写不出来**，而压缩其实成功了（实测 220k → 56.1k）。
> 操作者原话：「运行了压缩上下文失败了？没有变化 没有反应」。
> 反向对照：把调用处改回 `compactSettle(compact, …)` → 该文件 2 条变红。

#### `include_superseded` 默认必须是 false（同一轮修）

`GET /api/sessions/:id/messages` 的 `include_superseded` **后端缺省是 `true`**
（`#[serde(default = "default_true")]`），所以「不传参数」等价于**全量拉取**。
`api.messages` 旧写法在 `includeSuperseded` 为假时传 `undefined`，前端于是又把已折叠的行全拉回来——
**压缩在界面上就只多一张卡、老消息一条不少**，看起来就是「点了没反应」。
实测该会话：库内可见 **89** 行，全量 **2101** 行，DOM 渲染出 1719 行。

现在两端都显式写出（`query: { include_superseded: opts.includeSuperseded === true }`），
默认只取可见行；审计/排查时显式传 `{ includeSuperseded: true }`。
护栏：`api.test.ts` 的「api.messages 的 include_superseded 两端都显式写出」。
（旧树 `api.js::getMessages` 修过同一个坑，新树重建时退回了旧写法。）

#### 检查点落在对话流最上面，因此需要一条「在上方」的去处

检查点行落在被折叠区间的**起点**（`surface_seq = MIN(COALESCE(surface_seq,id)) - 0.5`），
所以它是对话流的**第一行**，而用户盯着底部——中间隔着整个被折叠区间（实测 343 条）。
卡片确实渲染了（CDP 探针数出 3 张 `.f-ckpt`），但没人看得到，于是「界面没有任何反馈」。

解法与「运行中插入看不到」**同形**（`useCheckpointLanding`，与 `useInsertedLanding` 并列）：
不换位置（顺序是后端权威，改成落尾部就是两条时间线），而是给一个能点过去的去处。
检查点卡带稳定 DOM id（`ck-<messageId>`，靠 `Box` 新增的 `id` 透出）。

**但不许「贴底就直接滚过去」**（2026-11-01 修，操作者报「手动点击压缩上下文 会聚焦跳转到
🗜 上下文检查点 · 折叠 258 条 · 估算 386k → 33.4k，预期应该继续保持在底部」）：
压缩**不改流的尾部**，被折的是上方那段历史，用户正要「压完接着说」。
把人送到对话流第一行等于把这个位置整个挪走。所以现在**任何分支都只出提示条**，
`focus` 的唯一来源是人点「查看检查点」（那时才滚，并 `markDetached`）。
这与「运行中插入」故意**不同类**：插入的消息是模型要读的新内容、本就在轮边界，用户没有等价去处。

提示条上的条数取后端信封里的 `dropped`（与卡片头「折叠 N 条」同源，`collapsedCount`），
**不是**检查点卡个数——一次压缩只产生 1 张卡，写成「已折叠 1 段」而卡片头写「折叠 258 条」
就是两个数字同屏矛盾。

护栏：`useCheckpointLanding.test.ts`、`Thread.checkpointScroll.test.tsx`（接线层，钉住
「落地不发起任何滚动」与「点按钮才滚」）。反向对照已实测：在落地分支加回 `setFocus(...)`
→ 4 条变红（2 条 hook 层 + 2 条接线层）。

#### 压缩后的历史按需读取（2026-12，形态经过一次纠正）

两次操作者反馈定下了现在的形态：

1. 「这个压缩后消息完全看不到了啊」——压缩是替换语义，被折叠的行标 `superseded_by`
   但留在库里，而对话流只接可见集，界面上一个入口都没有；卡上那句「原文仍在库中，可恢复」
   因此是一句空承诺。
2. 第一版把它做成卡片下的「展开抽屉」之后，操作者纠正：
   「不进行折叠 而是默认读取的时候从指定消息开始读取 所有消息都在里面 但是按需求读取
   比如 1-200 压缩点 201-300 正在执行 就从压缩点开始读取 类似检查点
   只有用户需要查看 1-200 才进行加载」。

于是：**时间线一条不少，压缩点只是默认读取的起点**；点「加载更早的 N 条消息」把那批行取回，
**插到卡上方**（时间上更早），与正常历史行同一条渲染路径。不是两个语境（「现在的对话」与
「抽屉里的旧对话」），是同一段时间线的前半段。

| 环节 | 实现 | 失效后的症状 |
| --- | --- | --- |
| 入口 | `CheckpointCard` 的 `earlier` 一组状态（`EarlierState`：idle/loading/done/empty/error + `onLoad`），**不传就整块不渲染**——不许出现死键 | 卡上写着可恢复，无处可点 |
| 取数 | `useMessagesFull`（`queryKeys.messagesFull`，`include_superseded=true`），`enabled = 点过至少一次` | 进会话就拉上千行全量（这正是被纠正的旧形态） |
| 过滤 | `earlierMessages.ts::earlierBatch`：`m.superseded_by === 本检查点 id`（等值，不是「id 比摘要行小」的范围推断） | 多级压缩时把上一次折叠的行也串进来（那批由更早的卡代表） |
| 合并 | `earlierMessages.ts::mergeEarlier`：插在该卡**之前**，并按 id 去重 | 插在卡之后 → 时间线读起来是「压缩点 → 1-200 → 201-300」；不去重 → 嵌套压缩时同一张卡渲染两遍 |
| 渲染 | `RowView.tsx::RowList`（与对话流**同一个**渲染器、同一个 `cut()`） | 加载后与 F5 之后长得不一样（本仓记过的形态：用户以为刷新把内容弄丢了） |

- 两个查询 key 是两个集合：`messages`（可见集，对话流用）与 `messagesFull`（全量，加载更早用）。
  共用 key 会把对话流缓存顶成 2101 行——那正是 2026-10-31「压缩了没反应」的成因。
- **加载完必须让人看到**：`Thread` 在点击时记下检查点 id，在 `useLayoutEffect`
  （绘制前，不是 `useEffect`）里把**那张卡**滚到视口中部（`block: 'center'`）并 `markDetached()`。
  第一版按「距底部距离」锚定（= 什么都不动），贴底的人点完仍在底部、屏上内容一字未变，
  与「按钮坏了」无法区分；而 `block: 'start'` 会把刚加载的内容整屏推到视口之外。
  依赖 `batches` 而不是 `rows.length`：后者在普通新消息增长时也会变，会莫名其妙地滚动。
- **加载更早不算「刚落地」**：`useInsertedLanding` / `useCheckpointLanding` 各多一个
  `history` 参数（已加载批次的 id 集合），先并入 known 再 diff。否则点一次「加载更早」
  会弹「已插入 N 条」/「已折叠 N 条」——那是几个月前发生的事。
- 查不到被折叠的行时**如实说「库里查不到」**（硬裁剪降级路径不写正文，「从这里重发」会真删掉那段），
  空着不显示会让用户以为按钮没生效。
- 加载态住在 `Thread`（唯一知道「哪些批次已加载」的地方），卡片只接收状态与回调：
  放进卡片会让 `RowView → 卡片 → 取数 → RowView` 成环（`archAcyclic` 是红线）。

护栏：`earlierMessages.test.ts`（合并顺序、批边界、去重）+ `Thread.earlier.test.tsx`
（判据落在 DOM：原文出现/消失**以及它在卡片之前**，不是「函数被调用过」）。
反向对照已实测（三条，各自「改坏 → 报什么」写在文件头）。

#### 后端 → 前端的两处通知

| 事件 / 行为 | 解决什么 |
| --- | --- |
| `context_injected`（`ChatEvent::ContextInjected`，带 `message_id`） | 「工作区上下文」卡运行期间不出现、只能 F5。那一行由 agent 在 `run_exec` 开头才落库，而消息列表是提交任务**之前**拿的快照——不发事件，客户端永远不知道库里多了一行 |
| 压缩成功后 `runActions.compact` 重拉 `messages` | 被折叠的行从对话流里消失（原文可按需加载，见上一节）、多出一条检查点卡。**重拉必须带 `include_superseded=false`**（前端默认即如此，见上一节）——否则拉回全量，界面看起来「什么都没变」 |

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

### 前端「任务」面板

「设置 → 运行」分区里的任务区（两块内容）：

- **任务历史**：按创建时间倒序列出任务（状态徽标 + 单行输入摘要 + 相对时间）。
  可按状态筛选（全部 / 执行中 / 待执行 / 失败 / 已中断 / 已取消 / 已完成，**服务端过滤**）。
  每行可「查看」（切到该任务的会话）；**终态任务显示「重试」**，**非终态显示「取消」**。
- **后台任务**：`run_background` 启动的 shell 进程清单（状态 / 命令 / 耗时），可「终止」（杀整个进程树）。
  面板如实注明：**后台任务仅保存在内存中**，服务重启后列表清空，空列表不等于从未跑过任务。
  每行下方显示输出**尾部若干行**：stdout 与 **stderr 分块**（stderr 用错误色）——最常见的一类
  失败是「stdout 为空、错误全在 stderr」（`cargo build 2>&1 >/dev/null`、git 报错、
  PowerShell 的 Write-Error），只显示 stdout 时那一行就只剩一个「失败」徽标、读不出原因。
  任一条被截断时该行标「已截断」。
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
| `/api/runs` | GET | 任务列表。query：`session_id`、`status`（逗号分隔多值）、`limit`（默认 50，夹到 1–200）。返回 `{ runs, limit, stats: { active, queued, active_entries } }`；每条 run 的字段见下 |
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

**任务行不带 `files_touched` / `undoable` 角标**：任务级撤销子系统已删除，
它们的数据源 `file_snapshots` 表也不存在。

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
  工具图片与用户图片的区分依赖 `kind` 由写入侧直接写入。历史行一律按「用户上传」对待：
  旧版本里没有 `kind` 的行永远不被认领（宁可少回收，也不误删用户的东西）；
  而同版本内的历史行也不回填 `kind`。
- 触发时机：写入后立即按会话收敛 + 启动维护 + 每小时周期维护（三处同一判据）。

为什么值得较真：此前这一列完全没有上界，两次截图就把库从 160 KB 撑到 10.4 MB，
而 `/api/health` 的 `messages.bytes` 有意只统计正文，**这笔增长在当时不可观测**。

### 2.7 健康读数

`/api/health` 的相关读数：

| 读数 | 含义 |
| --- | --- |
| `status` | `ok` / `degraded`。**它回答的是「这个进程还能不能对外服务、要不要重启它」**，不是「一切是否完美」。**`degraded` 时端点返回 503**，但响应体仍是完整读数 |
| **`degraded_because`** | 触发 `degraded` 的**判据码**数组（正常时为空数组）：`db_probe_failed` / `integrity_check_failed` / `resident_stalled`。**只有「进程可用性」判据能进这里**——数据路径坏了、完整性校验没过、常驻维护循环停摆，三件的处方都是「重启 / 立刻查」。**外部能力缺失（MCP / 插件连不上）不属于这一族**：进程本身完全可用（HTTP / DB / SSE / 任务都在跑），重启既修不好外部程序、又会打断正在跑的任务。要看外部能力就读 `mcp` / `plugins` 分区的失败计数与失败清单。第一版把两族混在一起，于是本机一个 `lazy` MCP server 一次握手失败就让界面顶部一直挂着「后端降级」——它不会自愈、重启也白搭，唯一效果是让人忽略**所有**降级提示 |
| **`residents.total` / `.omitted` / `.list`** | 常驻后台任务的**存活读数**（周期维护 / 定时任务到点检查 / MCP 热重载 / 插件热重载 / 局域网监听 / 模型周期同步）。每项：`{name, interval_secs, age_secs, panics, last_panic?, failed_rounds, last_failure?, stalled, last_round_ms}`。存在的理由：这些循环停摆时 HTTP 仍正常响应、`uptime_secs` 照样增长，磁盘却不再被回收、配置改了也不再生效——「活着但不可用」只能靠这条读数看出来。`panics > 0` = 至少有一轮**崩了**（已被自愈接住，原因看 `last_panic`）；`failed_rounds > 0` = 至少有一轮**跑了但没干成**（端口被占用、这一轮库空间回收不完整……原因看 `last_failure`）。两者分开记：前者是本仓缺陷（重启可能就好），后者是外部条件（重启修不好）。`stalled` = 已连续三倍间隔没**跑完一轮**（阈值 `resident::STALL_TICK_MULTIPLE`）；心跳取「跑完」而非「开始执行」，但**panic 轮不推进心跳**（持续 panic 的循环必须显示停摆），**失败轮推进心跳**（否则一次端口占用就会让 health 永久 503 并让看门狗无限重启）。任一 `stalled` 即降级为 `resident_stalled`。`last_round_ms` 只由成功轮次刷新。`omitted` 是超上限时的省略数（可能不为 0 时必须报出来，读数面板上“少一行”最容易骗人）。设置 → 运行 的「常驻后台任务」块逐项展示它（间隔 / 距上次成功 / panic 次数 / `last_panic`，停摆项标红并计数，`omitted > 0` 时明说「另有 N 个未列出」）；旧版服务器没这个字段时界面显「后端未提供这个读数」并**不**报警，**不**显示成「共 0 个全部正常」 |
| **`mcp.failed_detail` / `plugins.failed_detail`** | 失败条目的 `[{name, error}]`（MCP 侧多一个 `kind`：`permanent` = 改配置才有用 / `transient` = 再等等），按名称有序，最多 20 条、原因截到 200 字符（末尾带 `…`）。计数只回答「坏了几个」，**名字才回答得了「坏的是哪一个」**——没有它就得去翻启动日志，而这条读数的存在意义正是不必翻日志。**外部能力连不上不再让 `status` 变 `degraded`，这里与「运行」面板的 MCP / 插件行就是它在健康读数里的唯一出口**。设置页的「存储与运行状态」卡片把它拼进该行提示（`失败的是：xxx`）。旧版服务器没这个字段时界面退回笼统说法，**不**显示成「没有失败项」 |
| `runs.active_entries` | 内存活跃订阅数（长期上涨即 entry 未释放） |
| `runs.queued_total` | 全局待执行队列深度（队列堆积的唯一全局信号） |
| `messages.total` / `.superseded` | 消息行数 / 其中被压缩取代的行数（替换语义，只增不减） |
| `messages.bytes` | 正文与工具结果的字符数合计，**不含图片** |
| **`messages.images_bytes`** | 图片 base64 的字符数合计（见 §2.6）。必须与 `bytes` 分开看 |
| **`llm.last_call` / `llm.age_secs`** | 最近一次**已结束**的 LLM 调用：`{at_unix_ms, ok, mode, model, attempts, error}`；`null` = 本次进程还没调用过（界面显示 `—`，不得显示成成功或失败）。`mode` 取 `chat`（非流式整次）或 `stream_setup`（**仅**流式建立阶段——正文失败发生在返回通道里，建立成功不等于整轮成功，所以界面写「已连通」）。`attempts` 是**实际发出的请求数**，重试过几次一眼可见。**这条读数不参与 `status` 判定**：它是历史事实，只会被下一次成功盖掉，接进降级判据会让页面在上游早已恢复之后仍长期报红。护栏：`health::tests::最近一次LLM调用进读数但不影响status`。为什么不做主动探测：实测上游 chat 连续报错时 `GET /v1/models` 仍返回 200，探测等于把红说成绿 |
| **`frontend_build`** | 后端**编译期**的构建标识（`build.rs` 写入的 `CODER_BUILD`）。前端把它与页面里的 `__BUILD__` 比对：不一致 = 页面跑的是旧 bundle，于是**自动装载新版本**（判据实现在 `frontend/src/app/autoReload.ts`）。判据只比提交号（丢 `+dirty`），`dev` / 缺字段一律不触发；有未发送草稿、页面不可见、同一构建已自动刷过一次时不刷（退回顶部那颗按钮） |
| `db.main_bytes` / `.wal_bytes` / `.wal_dominant` | 物理占用；回收会让它回落，所以容量趋势要看上面两个逻辑读数 |
| **`logging`** | 日志落盘状态：`{disk_ok, degraded_since_ms, failed_writes, reopens, retry_after_secs}`。`disk_ok: false` = 当前**没有可写的日志文件**（目录建不出来 / 文件被别的程序独占 / 目录只读 / 写失败后正在退避重试），此时日志只剩 stdout——**看门狗拉起的进程 stdout 无处可去，降级期间日志会全丢**。没有这条读数，「日志里查不到原因」与「事故根本没留下日志」就无法区分。<br>`reopens` 单调增长，是自愈真的发生过的证据（实现每 `retry_after_secs` 重开一次，跨天轮转成功同样计一次）。**不参与 `status`**：日志丢了进程仍然可用，重启也修不好一个被占用的文件 |
| **`pake`** / **`notify`** | **已移除**（2026-12 整份删除桌面通知与桌面壳联动子系统）：两者都不参与 `status` 判定，删后没有降级码变化 |

`status: "degraded"` 只意味着**进程自身不可用**（数据面故障 / 常驻维护停摆），
逐条成因看 `degraded_because`；外部工具（MCP / 插件）连不上**不影响**它。

⚠️ 降级时该端点返回 **HTTP 503**（给外部 watchdog 探测用），但**响应体仍是完整读数**。
消费它的代码不能按「非 2xx 即失败」处理，否则恰恰在服务器最不正常的时候什么都看不到
——设置页的读数就是这么踩到的（前端 `api/client.ts` 的健康读取因此刻意绕开通用封装）。

这些读数现在也在**设置 → 运行**里可见（健康读数表 + 后台任务 + 任务历史）。
---



## 2.9 单系统提示词（角色 + `.coder/append_system.md`）

主 agent **只有一条 system 装配路径**；身份可以选，内置模式池随版本发布（旧的成员子会话 / `team_*` 编排仍是删除状态；`request_teammate` 是**独立会话**的队友分发，不是旧成员子会话编排）：

1. system 由 minijinja 模板（`prompt_builtin::SYSTEM_TEMPLATE`）把**六个标签**装配而成：
   `base` / `role` / `rules` / `memory` / `capabilities` / `env`。
   `base` 是内置基础规则 `BaseSystemRules`，先于角色下发，角色文件替换不到它。
   每个变量住哪、为什么这么分，见 `docs/DESIGN-system-instruction.md`。
2. **身份来源按这条链选一个**（`identity::load`，命中即停）：

   | 优先级 | 来源 | `role_source` 显示 |
   | --- | --- | --- |
   | 1 | 会话绑定的角色（`<数据目录>/Agents/<id>.md`，按会话锁定） | `角色 <id>` |
   | 2 | 全局默认角色（同一目录，`agent_role` 设置） | `角色 <id>` |
   | 3 | 内置 Default（`prompt_builtin::DEFAULT_ROLE`，正文住 `prompt_builtin/Default.md`；id 与显示名都是 `coder` / `Coder`） | `内置 Coder` |

   **身份只有这一条来源链**：`.coder/system.md` 与 `.pi/system.md` 两个工作区身份文件
   已删除（操作者要求不再兼容其它编程工具的配置），写了也不生效。
   内置身份（`Default.md`）**只装人格与 Coder 工程准则**；执行纪律、安全边界、记忆 / 规则 /
   子代理 / 工具协议住在 `rules/builtin/base/`（`BASE_SYSTEM_RULES`，进 system 的 `base` 段，
   **先于角色，任何角色都在场**）——所以换 `role` 不会把纪律一并换掉。
3. **没有档位（tier）这一维**：没有任何内置行为契约会被无条件注入。想要「更轻」就把身份本身写轻；
   读数类事实以代码与实测为准。
4. 追加文件是**模板片段**：里面写 `{{ env }}` 会把环境段嵌到该位置，
   与内置模板用同一套变量（但片段渲染失败时按原文保留，不拖垮整个 system）。
5. `.coder/append_system.md` 存在且非空 → 渲染后作为**最后一个非空段**追加。

追加文件**只作用于主 agent**；项目级要求仍可写进
`AGENTS.md` 或 `.coder/rules/`（由 `rules` 变量注入）。

**角色 / 模式**（2026-12 升级为 Zoo-Code 模式语义）：一个角色 = `<数据目录>/Agents/` 下的
一份 `.md`（文件名即 id），或一份 `.yaml` / `.yml`（Zoo-Code `customModes` 导出格式，一个文件
可含多个模式，`slug` 即 id）。正文整份替换 `role`。放进去下一次装配即生效，没有热重载也不需要重启。

**内置模式池**（2026-12，随二进制发布，不可编辑）：

| id | 名称 | 定位 | 能力组（`groups`） | 入口（`entry`） | 可派发（`dispatchable`） |
| --- | --- | --- | --- | --- | --- |
| `coder` | Coder | 通用执行者（默认）：最小修改、改完主动验证 | read / edit / command / mcp / ask | **是** | 是 |
| `code` | Senior Software Engineer | 生产级代码实现：边界、异常、测试与验证一起交付 | read / edit / command / mcp（**禁止提问**） | **是** | 是 |
| `ask` | Ask | 只读问答：解释、比较、评审思路，不改工作区 | read / mcp / ask（**无 edit / command**） | **是** | **否**（队友会话没有提问通道） |
| `orchestrator` | 编排者 | 任务路由与调度；不亲自承担大段编码 | read / edit / command / mcp / ask | **是** | **否**（队友会话不下发队友工具） |
| `architect` | 首席架构师 | 契约、权衡、NFR、里程碑与回滚 | read / edit / command / mcp（**禁止提问**） | **是** | 是 |
| `debug` | 调试专家 | 先复现、再二分、只做最小修复 | read / edit / command / mcp（**禁止提问**） | **是** | 是 |
| `full-auto` | Full-Auto 交付智能体 | 一句话进、完美结果出，自主重试与验收 | read / edit / command / mcp（**禁止提问**） | **是** | 是 |
| `python` | Python 工程师 | Python 专项：uv + 类型 + pytest | read / edit / command / mcp（**禁止提问**） | **是** | 是 |
| `ahk` | AHK v2 工程师 | AutoHotkey v2 专项，`ahk_diagnostics` 验证 | read / edit / command / mcp（**禁止提问**） | **是** | 是 |
| `system-prompt-for-engineers` | 系统提示词工程师 | 设计 / 评审 / 评测系统提示词与行为契约 | read / edit / command / mcp（**禁止提问**） | **是** | 是 |
| `reviewer` | 审查员 | 只读审查，交付「会在哪里坏」 | read / command / mcp（**无 edit**） | 否 | 是 |
| `researcher` | 研究员 | 只读取证，结论必须带证据 | read / command / mcp（**无 edit**） | 否 | 是 |

   - `coder` 的正文就是内置 Coder（`Default.md` + Coder 开篇）；其余十一个住
     `crates/app/src/prompt_builtin/roles/`（一角色一份 `.md`，文件名即 id），
     **格式与用户角色文件完全一致**——想改就复制到 `<数据目录>/Agents/` 下改个 id。
     `code` 的正文来自你给的 Zoo-Code 参考目录里的 code.yaml（Senior Software Engineer），与默认 `coder` 并列：
     `coder` 是通用工程执行者，`code` 是专注生产级代码实现的专业模式。
   - **Zoo-Code 模式文件直接可读**：把导出的 `customModes` YAML 放进 `Agents/` 即可；
     `roleDefinition` → 身份正文，`whenToUse` → 「何时使用」，`description` → 清单短说明，
     `customInstructions` → 「工作准则」，`groups` → 能力组，`allowedMcpServers` → MCP server 白名单。
     未知键忽略；未知能力组、坏文件逐份跳过/拒绝并告警。
   - **`fileRegex` 不是展示字段**：Zoo-Code 的受限组（`- - edit` + `fileRegex` / `description`）
     会保留为 `edit` 的路径级限制。装配期仍下发 `write_file` / `edit_file`，执行期按会话 cwd
     相对路径逐条匹配；不匹配就拒绝并给出正则与说明。`read` / `command` / `mcp` 不参与路径限制。
     导入时会先编译正则，非法正则整批拒绝；手写文件里的坏正则按“不匹配”处理并告警。
     **边界**：`fileRegex` 只约束 `write_file` / `edit_file`。同一个模式如果还给了 `command`，
     模型仍可经 shell 写任意文件；需要硬隔离时不要同时给 `command`，或用独立工作区 / 系统权限
     做真正的边界。
   - **能力组只裁工作区能力与提问**：`read`（读文件 / 技能 / 命令定义）、`edit`（写 / 改文件）、
     `command`（执行命令与后台任务）、`mcp`（MCP / 插件 / `mcp_reconnect`），外加 Zoo-Code 的
     `modes`（本仓队友工具永远下发，保留该值只为无损往返）与本仓的 `ask`（允许
     `ask_user_question`）。`finish_task` / `todo_write` / 目标 / 队友这些宿主内在工具
     **永不裁剪**——只读角色仍要能结单。`architect` / `code` / `debug` / `full-auto` / `python` /
     `ahk` / `system-prompt-for-engineers` 的正文写了「绝对自包含、禁止提问」，所以没有 `ask` 组；
     `coder`、`ask` 与 `orchestrator` 保留提问。判据在 `roles::ToolPolicy`，**装配期与执行期共用**：
     不下发 + 幻觉调用也拒绝。
   - **`groups` 的空集必须区分两种含义**：键完全不写 = 旧 `.md` 角色兼容（不限制）；
     显式 `groups:` / `groups: []` = **没有工作区工具**（Zoo-Code 编排者的真实语义）。
     只靠「数组为空」判断会把后者误读成「不限制」，等于给一个本该只派活的模式放开全部工具。
     `browser` 是 Zoo-Code 已废弃组，解析层静默剔除；其它未知组直接拒绝，不静默放行。
   - **`allowedMcpServers` 按 server 精确过滤**：缺键 = 全部允许；`[]` = 一个都不允许；
     `[github, fs]` = 只放行列出的 server。它同时作用于工具下发、能力清单里的 MCP 段、
     执行期调用与 `mcp_reconnect` 的目标；插件工具不受它影响。
   - **`ask` 是本仓扩展，不是 Zoo-Code 的组**：导入的 `customModes` 默认没有它；要让导入模式
     可以提问，就在 `groups` 里显式加 `ask`。旧用户角色没有 `groups` 时仍然不限制（含提问）。
   - **与内置 id 同名的用户文件会被忽略并告警**：内置 id 是回落与派发的锚点；`code` 现在是
     真实内置模式，不是别名，所以用户文件同样不能覆盖它。
   - **解析层别名**：`prompt-engineer` → `system-prompt-for-engineers`。`code` 不再映射到
     `coder`——它是独立内置模式，否则用户整套 `code.yaml` 既不能导入，也无法按 Zoo-Code 的 id
     选中。别名只影响解析，清单里不会出现同一角色的两份。
   - **三套校验分开**：新建会话 / 全局默认只收**入口角色**（`roles::selectable_id`，
     传入非入口角色会返回 400 并说明它只能由 `request_teammate` 指定）；派发只收**可派发角色**
     （`roles::dispatchable`，判据是 frontmatter 的 `dispatchable`，只有显式 `false` 生效）；
     `roles::find` 回答「这个 id 存不存在」（含别名）。三条**互不蕴含**：`orchestrator` 与 `ask`
     能选不能派，reviewer / researcher 能派不能选。
   - 用户放的 `.md` / `.yaml` 都是入口角色（他写了它就是想能选到）；**保留别名
     `prompt-engineer` 除外**——它不能作为用户角色 id，手写文件会被跳过并告警，
     避免出现「清单里有一行、点选却落到别名目标」的分叉。

   - `GET /api/agents?session_id=` 给清单（每行带 `entry` / `selectable`）、全局默认与
     本会话的 `session_selected` / `locked`；
     `POST /api/agents/select` 带 `session_id` 改这一条会话，不带则改新会话的默认值；
     `GET /api/agents/:id/body` 取正文（含内置角色）；`POST /api/agents/import`
     吃 Zoo-Code `customModes` YAML；`GET /api/agents/:id/export` 给可迁移的单模式 YAML；
     `DELETE /api/agents/:id` 只删**外部**角色（内置 403）。
   - **导入/导出/删除的边界**：导入把每个模式写成独立的 `Agents/<slug>.yaml`，目标已存在时
     必须显式 `overwrite=true`（否则整批 409，不写半个文件）；slug 不能撞内置 id 或保留别名
     （`prompt-engineer`）；同名角色已来自 `.md` 或另一份文件时拒绝导入，宁可让用户
     先删除旧角色，也不做“写了但清单里看不见”的静默覆盖。导出会把
     `roleDefinition` / `whenToUse` / `customInstructions` 拆回三段，并保留 `description` /
     `allowedMcpServers` / 空 `groups`，导回去不会多出两层标题、也不会把「无工具」变成「不限制」。
     多模式手写 YAML 可被只读发现，但界面删除只收单模式文件，避免改写用户原文。
   - **会话级且开口即锁**：首条 user 消息落库后切换返回 409——system 是请求的第一个 token，
     历史是在另一个身份下生成的。
   - 换角色只影响 `role`；规则 / 记忆 / 能力清单 / 环境照常注入，**没有东西能压过它**
     （工作区身份文件已删除）。**旧的成员子会话 / `team_*` 编排没有恢复**；当前有的是
     `request_teammate` 队友分发（独立会话 + 六个工具 + 名册，见 §6.4），以及 `orchestrator`
     作为入口角色使用这些工具。

> 2026-11-28 的删除把「角色」与「团队编排」一起移除了；2026-11-29 只恢复角色这一半。

## 2.10 旧的成员子会话与 `team_*` 编排（已移除）

2026-11-28 已整份删除：旧成员子会话、`team_*` 工具、验收轮、团队配置表与编排端点。
**当前不是「没有多角色协作」**：`request_teammate` / `assign_task` 等队友工具与 `orchestrator`
入口角色仍在（见 §6.4），只是它们建立在**独立会话**上，不恢复旧的成员子会话树。
角色选择仍是独立身份功能（§2.9），不等于编排。
遗留的历史表与列已随 2026-12 的 schema 重置一并移除（迁移基线 v1 起不再有它们）。

## 2.11 会话与工作区的命名

两套互相独立的显示名，别混为一谈：**工作区别名**按 `cwd` 共享（改一次，该工作区下所有会话都变），
**会话标题**属于单条会话。

| 端点 | 返回 | 说明 |
| --- | --- | --- |
| `GET /api/workspaces/names` | `{ names: [{cwd, name}] }` | 工作区别名列表 |
| `POST /api/workspaces/rename` | `{ names }` | body `{cwd, name}`；`name` 去空白后为空 = **清除别名**（回落目录名） |
| `POST /api/sessions/:id/rename` | `{ ok, title }` | body `{title}`。**先判归属再判内容**：会话不存在 404、DB 故障 500、归一后为空 400。`title` 是**归一化后实际入库**的值 |
| `POST /api/sessions/:id/title` | `{ ok, title }` | **重新生成标题**（无 body）。取本会话**第一条** user 正文（从库里查），用「用途绑定 → 会话标题」那个模型重算。**不要求**会话仍是默认标题——这条就是给「已手改过但想重来」准备的。会话不存在 404；没有可概括的文字 / 上游没给出可用标题 400（原标题保留） |

### 会话标题的三个来源

1. 建会话时 = 工作目录 basename（`paths::cwd_basename`，与判定默认值共用同一实现）。
2. 首轮用户消息后由 LLM 自动生成一次（`title::generate_for_session`，后台非阻塞、失败只 warn、
   不写 messages）。**用哪个模型**由 `llm_title_model` 决定（未绑定则跟随默认模型，见 §1.1）。
   闸门是 `is_default_title(标题 == basename)`，**因此手动改过名后不会被覆盖**。
   固有歧义（有意接受）：把标题改回恰好等于目录名会被视作「仍是默认值」，可能被重新生成一次。
   **首轮正文为空的（只发了图片）不生成**：标题模型拿到的预览是空串，它只能对着自己的 system
   编一个名字（实测把一个纯图片会话命名成「会话标题生成器」），而「只生成一次」会让那个名字永久留着。
2′. **手动重新生成**：顶栏标题旁的 `↻`（`POST /api/sessions/:id/title`）。
   自动生成只有一次机会，而且失败一次就永远停在目录名；用户唯一的手动补救是手打一个，
   而那正是他想让模型替他做的事。这条**不要求**会话仍是默认标题，原文仍取**第一条** user 正文
   （不取「最近在讲什么」）——否则同一会话在不同时间点会得到题材完全不同的标题。
   写入仍走 `rename_session_if_default(新值, 发起时的旧值)`：上游调用的几秒里用户又手改了一次，
   他的字不会被换掉。
3. 用户手动重命名：侧栏会话行的铅笔图标，或**聊天顶栏的标题**（同样带铅笔），进入内联输入框，
   Enter/失焦提交、Esc 取消。顶栏也要能改名，是因为侧栏可折叠、窄屏还会整列隐藏 ——
   「现在在哪条任务上」不该只在侧栏说得出。两处共用一份编辑态，按**发起入口**决定在哪渲染输入框
   （否则会同时出现两个 `autoFocus` 的框）。
   **不绑双击**：这里的单击是「打开会话」，会换草稿、断订阅、清撤销条，双击改名等于顺手切走视图。

> **2026-11-02 补接线**：上面这段是设计意图，但新树重建时 `renameSession` 的**调用点为零**
> （侧栏与顶栏都没有铅笔）。现在由 `features/sidebar/SessionTitleEditor.tsx` 承接：
> 顶栏 `SessionTitle`（标题 + 铅笔 + 就地输入框）、侧栏 `RenameInput`（编辑态时**替掉整行按钮**，
> 不倒进按钮里——按钮内不得有交互内容）。两处共用 `state/rename.ts` 的唯一编辑态，
> 并按 `origin` 决定哪一处渲染输入框（判据在 `state/renameModel.ts::shouldEdit`）。
> 工作区别名同理走侧栏分组头的铅笔（`POST /api/workspaces/rename`，输入框替掉整个头部按钮行）。

手动标题走 `title::normalize_manual_title`：折叠空白（含换行）为单空格、去首尾、按 **Unicode
字符**截断到 60。它与清洗模型输出的 `clean_title` 故意不同 —— 剥引号、剥 Markdown 前缀、
去末尾句号是治模型的习惯性赘余，用户手打的字符是他的原意，不该被改。

### 新建会话与空白工作区

| 入口 | 行为 |
| --- | --- |
| 侧栏每个工作区分组头的 `＋` | **直接创建并切过去**，不弹对话框（目录已确定，弹窗唯一输入项恒有值）|
| 顶部 `＋ 新建会话` → 弹窗 | 选/输目录后建会话（Enter 即建）；「浏览…」走系统文件夹对话框 |
| 弹窗里的 `新建空白工作区` | **一次点击建完**：`POST /api/new-workspace` 在数据目录下建 `YYYYMMDD-xxxxxx` → 接着建会话 → 关弹窗并切到新会话（两个磁盘副作用都有忙态，防连点）|

空白工作区不再是「建个目录、把路径填进输入框、等用户再点一次创建」：那一步在界面上没有任何
信息量，而万一用户没点，磁盘上已经多了一个**不可撤销**的空目录（后端没有删除端点）。
建会话失败时目录仍会回填到输入框，用户点一下「创建会话」就能接着走。

### 改名不改变会话顺序

侧栏按 `sessions.updated_at DESC` 排（意思是「最近聊过」）。`rename_session` **只写 `title`**，
不刷新 `updated_at`：改名是改元数据，不是活动。否则「给一条三个月前的会话补个标题」会把整条
顶到列表最前 —— 用户什么也没做却看到列表重排。

---

## 2.12 提示音与「没在看」提醒（标题徽标 / 侧栏圆点；桌面通知已移除）

「设置 → 通用」里的**提示音**开关（`任务完成与需要作答时发出提示音`）。两个触发点：

| 时机 | 声音 | 判据 |
| --- | --- | --- |
| 任务结束（`done` / `error` / `cancelled` / `interrupted` 都算） | 钟声 `/cue-done.mp3`（1.4s，带衰减尾） | 终态事件到达，且视图属于当前会话；按 run 去重（同一终态可能经事件流 / 慢速自愈 / `/status` 探测三条路到达） |
| 模型提问（`ask_user_question` 卡片出现） | 极短弹响 `/cue-ask.mp3`（0.8s） | typed `block_start(block_type='tool', data.tool='ask_user_question')` 首次出现；按 `call_id` 去重 |

**两种声音刻意不同**：任务完成是「没事了」，提问是「在等你」——语义相反，用同一个音会让用户
分不清该不该立刻过来。

实现位置（现行前端 `frontend/src`）：

- `app/sound.ts`：音效常量、开关读写、`shouldPlay` 纯判据、`playCue` / `unlockAudio` 副作用。
- `app/useAudioUnlock.ts`：应用外壳挂一次，首次 `pointerdown` / `keydown` 解锁。
- `live/runCue.ts`：收尾音；在 `live/finalize.ts` 的终态分支里调用（ADR-03 唯一收尾入口）。
- `state/live.ts`：提问音，接在 typed `block_start` 归并之后（旧树的 `tool_start` 事件已删除，
  按旧事件名接线永远不会响）。
- `features/settings/sections/General.tsx`：设置里的提示音开关。

几条要点：

- **终态一律响一次**：一条 run 的终态可能经多条路径到达（事件流、慢速自愈、切回时的
  `/status` 探测），`live/runCue.ts::playDoneCue` 按 run 去重——同一条 run 只响一次。
- **默认开，不需要任何浏览器授权**。
  用内置 mp3 素材 + `HTMLAudioElement`，**不用合成音**：0.18 增益的正弦短音实测在笔记本扬声器上
  听不见（用户报「太小了」）；素材在 `frontend/public/`（合计约 19 KB），随 Vite 构建进
  `dist` 再由 rust-embed 编进 exe。
- **提示音是唯一的「主动提醒」通道**：任何终态都响，不需要任何授权。
  「没在看」只体现在标题徽标与侧栏圆点（下文），不会额外发声或弹窗。
- **音效不看前台/后台**：戴着耳机在别的窗口工作时，听觉正是最快的信号，因此终态一律响。
- **反直觉（浏览器策略，非缺陷）**：自动播放授权是**按元素**发的。`unlockAudio()` 必须在用户
  手势调用栈里对**每个** cue 的元素各静音 `play()` 一次（只解锁其中一个，另一个仍会被拦）；
  若用户**从未**与本页交互过（例如刚打开就切走），浏览器不允许任何声音——此时听不到是浏览器的
  策略，不是本功能的缺陷，`playCue` 如实返回「没响」、不重试。
- **节流 250ms，全局共用**：一个回合的终态信号可能连续到达（`done` 后紧跟标题刷新、重连重放），
  提问与完成也可能相邻出现（作答后任务立刻结束）；没有节流会连响成故障（`sound.ts::MIN_GAP_MS`）。
- **试听**（`set-sound-test`，开关开着时出现在设置页）：点击是用户手势，先 `unlockAudio()`
  给**两个** cue 各发一次解锁凭证，再播放完成音。这样用户能当场确认音量/静音键，
  不必等任务结束（自动化实测：点击前无 `cue-*` 请求，点击后两个 mp3 都被加载）。
- 开关持久化在 `localStorage` 的 `coder:sound`（只在**关闭**时写 `'0'`，开启时移除键）；
  内存值优先，存储被禁时本次会话切换仍立即生效。
- 播放失败一律**静默**：它跑在事件处理链上，抛错会打断终端收尾。
- 契约与反向对照见 `src/app/sound.test.ts`、`src/live/runCue.test.ts`、`src/state/liveCue.test.ts`
  （含「目标仍会续跑的中间轮不得响」的门控断言——判据是 `live.goalStatus === 'active'`
  且本轮 `done`，见 §2.15，以及提问卡重放不重复响）。

### 标题未读徽标与侧栏圆点（「人不在时结束了」）

用途是 7×24 跑的典型用法：**提交任务 → 切去干别的 → 回来看结果**。跑完那一刻若人没在看，
标题上留 `(n)`，侧栏那一行留一个琥珀方点。

**「没在看」的唯一判据是 `isForeground()`（页面可见 *且* 窗口有焦点）**，不是
`isPageHidden()`。两者刻意不同：轮询只用 hidden（浏览器只节流隐藏页），而提醒要在
「同屏切到别的应用窗口」时也生效——那时页面仍可见，但用户确实没看到我们。

行为细节：

- **提问也计数**：`ask_user_question` 会**阻塞**这一轮（最长等到提问超时），期间没有终态
  事件——人切走时任务会静默停住。卡片首次出现且人不在前台 → 计一次未读。
  按 `runId:callId` 去重，与收尾信号**互不挤占**（问完再跑完，两条各记一次）。
- **覆盖所有会话，不只当前打开的那条**：当前会话由 `live/finalize.ts` 直接记；其余会话
  由 `live/runWatch.ts` 在会话列表轮询里检测 `running → 终态` 跳变后补记（首帧只建基线，
  历史完成项不会在打开/刷新时补记；会话被删不记录）。两处共用 `signalRunEnd`，
  重复到达按 run 去重。
  会话列表查询必须 `refetchIntervalInBackground: true`：默认在标签页 hidden 时停表，
  而那正是「切走去干别的」的场景——停表等于此功能只在窗口可见时有效。
  **别处会话的提问也覆盖**：`/api/sessions` 的 `active_run.pending_ask` 由后端从进程内
  提问注册表补齐；同一响应还带 `pending_ask_text`（第一个问题正文，后端截到 120 字符）。
  没有 `pending_ask` 时，别的会话在等人作答在界面上完全不可见，那个 run 会静默占着活跃位到超时。
  **离开前台的那一刻再补一次**（`blur` / `visibilitychange`）：提问可能早在人还看着界面时
  就出现了（`cueAsk` 的提醒按「人在前台」静默），切走时对所有挂起提问（含当前会话）再判一次。
  这两条路径也会补**提问音**（`playCue(CUE.ASK)`，尊重提示音开关与 250ms 节流）：
  非当前会话的提问不经过 `cueAsk`，否则只有声音没有计数。
- **侧栏「?」标记**：哪条会话正在等你作答，那一行显示一个琥珀圆环里的 `?`（字母通道，
  不只靠颜色），并与运行中的绿点并存（提问是阻塞，不是结束）。读屏与悬停都写「等你作答」。
  数据来自 `/api/sessions` 的 `active_run.pending_ask`，随会话列表轮询刷新。
- **侧栏圆点**：哪条会话在「没在看」时结束过，侧栏那一行就有一个琥珀**方形**小点（`data-unseen`，
  6×6、`border-radius:1px`——用颜色之外的形状通道与运行中的绿圆点区分，色觉障碍下也可辨认）；
  悬停提示与 `aria-label` 都写明「有未查看的完成结果」。打开该会话即清。它与标题徽标**生命周期不同**：回前台只清标题计数，圆点保留——否则人一回来
  圆点全没，标题又只说总数，仍要挨个点。运行中的绿点优先（新一轮开始时不显示琥珀点）。
- **标题徽标**：`(n) 当前会话标题`（没有会话时 `coder`）；0 时**不留** `(0)`。
  基值取会话标题而不是写死的 `coder`——多标签/多窗口时能从任务栏认出是哪条会话。
  回到前台即清零——徽标表示「你不在时发生了什么」。
  清零同时听 `visibilitychange`、`focus` 与 `watchActivation`：`watchActivation` 内部只在
  focus/visibilitychange 上更新「之前是否激活」，而同屏切到别的应用**只有 blur**，
  单靠它会让状态停在「一直激活」，回来时不再算跳变——每次 `focus` 都现判 `isForeground()`
  才覆盖这一档。
- **徽标与提示音互相独立**：关掉提示音不影响徽标（后者不需要任何授权）。
- **按 run 去重**：同一条 run 的终态可能经重连重放/重新订阅到达多次，徽标不能数两次
  （`live/runEnd.ts` 的 `signaledRuns` 记最近 64 条 run id，内存有界）。
- 持久化：徽标与圆点是**进程内状态**（Zustand），不落库、不跨设备；刷新页面即归零。

实现位置（现行前端 `frontend/src`）：

- `state/unseen.ts`：标题计数 `count` + 每会话圆点 `bySession`（Zustand），以及
  `shouldCountUnseen` / `titleWithBadge` 两个纯函数。
- `features/sidebar/Sidebar.tsx`：按 `bySession` 给会话行加 `data-unseen` 圆点。
- `live/runCue.ts::playDoneCue`：提示音的**唯一**入口，按 run 去重（同一条 run 只响一次）。
- `live/runEnd.ts`：收尾/提问两条信号 + 按 run（提问按 `runId:callId`）去重（有界 Set）。
  `state/live.ts::cueAsk` 在提问卡首次出现时同时触发。
- `live/runWatch.ts`：从会话列表轮询补记**其他会话**的收尾（`endedRuns`）与新挂起提问
  （`newPendingAsks`）+ hook；数据源是 `active_run.pending_ask`（后端 `routes/sessions.rs`
  从 `AskRegistry::pending_run_ids()` 补齐）。
- `state/query.ts::useSessions`：`refetchIntervalInBackground: true`（后台轮询是上面那条的来源）。
- `live/finalize.ts`：终态分支里调用（ADR-03 唯一收尾入口；会话标题取自 sessions 缓存）。
- `app/App.tsx`：把计数写进 `document.title`，`watchActivation` 回到前台时清零。
- `features/settings/sections/General.tsx`：只有提示音开关（`set-sound`）；没有通知开关。

契约与反向对照见 `src/state/unseen.test.ts`、`src/live/runEnd.test.ts`、
`src/live/runCue.test.ts`、`src/live/runWatch.test.ts`（前台不计数、按 run 去重、
标题不残留 `(0)`、跨会话跳变检测与首帧基线，以及「收尾链 / App 真的接线」静态不变量
——纯逻辑全绿但没人调用时它们会红）。

### 桌面通知与桌面壳联动（**已移除**，2026-12）

原来由服务端用 WinRT 弹 Windows 原生 Toast，点击经 `on_activated` 回到 `coder.exe`，再由
`tools/shell_focus.rs` 把桌面壳 `pake-coder.exe`（必要时拉起）带到前台。整条链路连同它的
读数一起删掉了：

| 删掉的东西 | 原位置 |
|---|---|
| 端点 `/api/notify/{settings,test,event,focus}` | `routes/notify.rs` |
| WinRT Toast 实现与开关（settings 键 `notify_desktop`） | `toast.rs` |
| 桌面壳探测 / 拉起 / 聚焦 | `tools/shell_focus.rs` |
| 设置项 `pake_path` 与设置页「桌面通知」「桌面端」两个分区 | `PUT /api/settings`、`sections/General.tsx` |
| 健康读数 `pake` / `notify` 两个分区 | `/api/health` |
| 前端 `app/notify.ts`、`useNotifyActions` / `useShellFocus`、`api.notify*` 五个方法 | `frontend/src` |

**用户可感知的后果**：人不在电脑前时，任务结束**不再有任何外部提醒**——标签页关掉或浏览器
不在前台时就完全静默，只剩回到页面时的标题徽标与侧栏圆点。需要强提醒就自己盯 `GET /api/health`
或另装外部看门狗轮询 `/api/runs`。

**为什么不再做**：这条链路的输出是「一条系统通知」，而输入是三层平台耦合——未注册 AUMID 会让
Toast 静默消失（`Show()` 仍返回成功）、壳的默认安装路径要跟着 MSI 走、点击回调还要抢前台焦点。
维护成本落在「每次平台变化都要人肉复测」上，而它对任务本身零贡献。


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

**收尾边界也算轮边界**：模型在某一轮声明结束（`finish_task`）时，只要还有未生效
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

## 2.14 输入区图片、`/` 补全与会话删除

### 图片：三条入口，同一条链路

输入框支持三种方式把图片加入待发送列表，三者**行为完全一致**（同一份压缩、大小校验与提示）：

| 入口 | 操作 |
| --- | --- |
| 粘贴 | 在输入框里 `Ctrl+V` 粘贴截图或复制的图片文件 |
| 拖拽 | 把图片文件拖进整个输入区（拖入时边框高亮） |
| 「＋」按钮 | 输入框右下的 `＋`，打开文件选择器（**移动端唯一入口**，移动端没有粘贴/拖拽） |

- 支持 png / jpg / jpeg / gif / webp / bmp；GIF 保留动画（跳过压缩）。
- **两级上限，都在提交前拦截**，给的是可执行的提示而不是后端报错：
  单图原始文件 ≤ **5 MB**；一条消息的图片 base64 总和 ≤ **8 MB**（含 64 KB 余量，与后端
  `MAX_CHAT_IMAGE_BYTES` 同判据）。
- 其余图会被**主动压缩**（长边 ≤ 1568、目标是 1.5 MB 以内）再发送；压缩失败则发原图。
- **只有图片、不输文字也能发送**（后端接受「空正文 + 有图」）。
- 发送后图片在**对话流的气泡里**以缩略图显示（点开看原图）；纯图片的消息气泡里只有图，
  不再是一片空白。图片不进正文，所以气泡渲染必须读 `messages.images` 那一列
  （实现：`features/thread/MessageImages.tsx`；判据见该文件头部）。
- **用户说的话一律是四边方框**（2026-11 操作者要求「用方框框住」，并明确「不是输入框，
  而是消息显示」「包括任务执行中插入」）：普通提问用 `--user-bar` 灰框，运行中插入用
  `--accent` 蓝框，两者形态相同、只换语义色与角标。模型正文仍只是左侧一条 2px 语义条——
  「谁在说话」靠**形状**区分，不只靠颜色。图片、正文、插入角标都在方框**内部**
  （实现：`styles/feature/thread.css` 的 `.f-msg--user` / `.f-msg--inserted`；结构判据在
  `frontend/gates/layoutContract.test.mjs` 的 ⑧ / ⑧′ 与
  `features/thread/Thread.boxed.test.tsx`）。
  框边色有硬下限：`--user-bar` 对 `--bg` 与 `--panel-2` 都必须 ≥3:1（WCAG 1.4.11），
  判据在 `frontend/gates/contrast.test.mjs` 的 ⑥——旧值只有 1.15~1.38:1，等于没画框。
- 为避免上游把「只有一个 image_url 块」的请求当成空消息，纯图片消息的**请求体**会多一句
  宿主说明（`llm::http::IMAGE_ONLY_HINT`，只发给模型、**不落库**）：正文与历史里仍然是
  用户什么都没写的原样。
- 待发送图片**按会话分桶**：切走再切回来还在，且不会串到别的会话。
- 一条消息超限时，后端返回 413；界面按「图片」还是「正文」超限给不同提示。
- 图片随消息落库并进入后续每轮上下文；工具自己产出的图片按 §2.6 的保留上限回收，
  **用户上传的不在回收范围内**。

### 长文本粘贴：超过消息上限就落盘成文件

后端有两个**差 5 倍**的正文上限：单条消息正文 **1 MiB**（`MAX_CHAT_CONTENT_BYTES`，
`/api/chat`、`/api/runs/:id/input`、`/api/sessions/:id/queue` 共用），
而 `POST /api/paste` 是 **5 MiB**（`MAX_PASTE_BYTES`）。
两者中间那一段内容既发不出去、也没有任何入口——旧实现让用户直接撞 413，
而那条文案又写着「长文本请改用大文本粘贴」，一个界面上并不存在的功能。

现在粘文本时**先分流**（判据在 `features/composer/pasteModel.ts::decidePaste`，唯一实现）：

| 判据 | 行为 |
| --- | --- |
| 字符数 ≤ `PASTE_SPILL_CHARS`（= 1 MiB ÷ 4 = 262144） | 照常贴进输入框（**不拦**原生粘贴，光标与撤销栈保持浏览器行为） |
| 超过阈值、但 ≤ 5 MiB | 拦下 → `POST /api/paste` 落盘为 `<cwd>/.coder/tmp/paste<纳秒时间戳>.txt` → 在**光标处**插入 `@相对路径 ` |
| 超过 5 MiB | 当场拒绝（落盘也发不出去，不白写一次盘） |

- 阈值用**字符数**而后端上限是**字节数**，所以取 ÷ 4（JS 字符串按 UTF-16 码元计，
  一个码元最坏 3 字节 UTF-8、代理对两码元 4 字节）——保证「字符数 ≤ 阈值 ⇒ 字节数 < 上限」，
  结构上不会出现「前端以为能发、后端 413」。
- 插入的 `@` 引用带**尾随空格**：否则用户第一句话会粘在路径上，且 `@` 补全的判据
  `(^|\s)@` 会失效。
- 落盘文件的回收：`.coder/tmp/` 下的 `paste*.txt` 由周期维护的 `cleanup_paste_dir`
  按时间窗口删除（只删这个文件名模式，不动该目录下其它文件）。
- 落盘成功后给一条提示，**说清模型是靠读这个文件拿到内容的**——那意味着它算“引用”
  而不是“消息正文”，与直接贴进去的语义不完全一样。

### 「优化指令」按钮

输入区底部有一个「优化指令」按钮：把当前草稿交给模型改写一次，
结果**回填输入框**，发不发送仍由你决定。

- **一次调用**：非流式，不建任务、不写消息、不占用会话活跃位——所以会话正在跑的时候
  也能先把自己的下一句话改好再排队。
- **产物走一个强制工具**（`submit_optimized_instruction`，形态类似 `finish_task`）：
  模型必须把改写结果放进这个工具的参数，而不是自由发挥一段正文。这样前端拿到的
  就是纯正文，不必从「优化后的指令：」这类前言、代码围栏或思考文本里猜。
  实测同一句话：自由正文 40.6s，强制该工具 1.9s。
- **上下文按两种场景组装**（后端 `polish/context.rs`）：
  - **新开会话**：工作区路径 → `AGENTS.md` + 规则正文 → 记忆索引 → **用户原始指令**（逐字）。
    此时用户打的往往就是第一句话，多塞任何东西都是噪声。
  - **会话中**：上面四段 + **会话上下文**。会话上下文**从当前上下文裁剪**，只取最近 3 轮的
    **用户输入 / 提问决策（`ask_user_question` 的问与答）/ 上一轮结论（`finish_task`）**，
    **不整段塞入全部历史**——其他工具结果（读文件 / 跑命令）一个都不进（体积最大、信息密度最低）。
    裁剪粒度是**轮**不是条：一轮里可能夹几十条工具消息，按条取会让「最近几轮」退化成「最近半轮」。
    最近 3 轮 × 每轮最多 4 条附带事实，合计 4000 字符预算。
  - **图片也交给模型**：草稿里此刻拖进来、还没发出去的图优先级最高，其次是最近几条用户输入的图；
    合计最多 4 张（`polish::MAX_CONTEXT_IMAGES`）。**仅当该模型支持视觉时才发**——`image_url`
    对不支持视觉的上游是 400，而改写是一次点击动作。纯图无文字也能点「优化」。
  - 下面这些硬约束仍适用：上下文由服务端拼（前端只发草稿与图）；`globs` 档按**本会话**读写过的
    文件命中（与真实运行同一实现 `crate::touched`）；最近对话只查需要的行、不读整个会话的工具结果。
- **`has_context` 只统计实质内容**（规则 / 记忆 / 会话上下文），不含「工作区路径」那一行，
  也不含「用户原始指令」那一段（后者就是你自己这句话）。前两者都没有时它才是 `false`，
  界面会提示「改写只基于你这句话本身」。回执里另有 `scene`（`new` / `in_session`）落到日志，
  用于回答「它到底看不看得见前面的对话」。
- **改写口径**：忠实原意（不新增需求、不改你已经说清的取舍）、标识符（路径 / 命令 / 报错原文）
  逐字保留、语言跟随你。原文本来就清楚时只做轻微整理。
- **产物必须是「已决策」的指令**：草稿里含糊的地方由模型自己选一个最合理的做法、写成明确
  要求，**不把选择丢回给你**——不写问句 / 反问，也不写「是否需要…」「要不要…」「请你确认…」
 「待确认」「由你决定」。三道闳门依次是：提示词约束（`polish::RULES`）→ 一次追问补救
  → 确定性删除（仍把选择丢回你的句子会被删掉，条数经 `removed_pending` 回报，
  界面提示「已自动删掉 N 处」）。两条都要做：只靠提示词会在弱模型上失效，
  只靠后处理会在成品上砍句子。
- **弱模型的不合格会补救一次**：产物为空（参数被截断 / 只吐了思考）或产物里还有提问时，
  后端会带上「上一版原文 + 具体纠正要求」**追问一次**，并在同一条硬时限内完成。
  提示词里的追问不会贴回 `tool_calls`（那要求配对的 tool 结果），而是当引文接一条
  user 消息——所有上游都接受这个形状。追问也失败时如实降级：首版可用就交首版，
  否则报错（不会把追问失败变成「没有内容」这个谜）。
- **四项保护**，都在「会改动你正在写的字」这个前提下：
  结果是空串、或与原文逐字相同（上游原样回显）时**不回填**，并说明原因；
  失败只弹错误条，输入框内容一个字符都不动；调用期间按钮显示「优化中…」并禁用；
  **等待期间你继续修改草稿，结果回来时不会覆盖你新写的内容**（会提示「原文已变、未回填」）。
- **上限**：草稿 ≤ 8000 字符（与后端 `polish::MAX_INSTRUCTION_CHARS` 同值），
  超了在本地就拦下并给出实际字数。
- **时限两级**：服务端 280s（`polish::POLISH_DEADLINE_SECS`，超了回 504 并说明是上游慢），
  客户端 320s（`POLISH_TIMEOUT_MS`，只兜「后端真挂了」）。客户端必须比服务端晚到期——
  否则先超时的是浏览器，用户会把「上游慢」读成「连不上后端」，进而去重启一个正常的服务。
  这次调用最多重试 2 次（不是主对话那套 6 档阶梯：那是给要跑几分钟的后台轮设计的）。
- **上下文是全量的**（2026-12 起）：优化指令看到的规则与记忆是**正文全文**，不截断、不按
  `description` / `globs` 档退化成索引行。主对话仍是「索引 + 按需读取」——两者故意不同：
  这里点一次付一次，主对话每个 run 都要付。代价与实测见 `docs/DESIGN-system-instruction.md`。
  因为要装下十几万 token，冷启动一次约 60 秒（同前缀的第二次靠上游前缀缓存降到几秒），
  所以上面那两级时限都抬高了。
- **模型**：走「优化指令」自己的用途链（`llm_polish_model` → 默认模型 → 首个可用模型）。
  设置页「模型 → 用途绑定」里的「指令优化」一行就是它；留空 = 跟随默认模型。
  绑定失效（被删 / 改名 / 停用）时按钮**不会失效**：跳过它、回落默认模型，
  并把这条绑定记进 `model_purposes[].problems`。未配置任何可用模型时返回 400 并说明是模型问题。
- **降级**：个别上游不认强制工具（实测本机 6 个模型里有 1 个对带 `tool_choice` 的请求回 400）。
  这类会去掉该参数重发，并改从普通回复取结果；此时界面会提示「结果来自普通回复」。
  功能不受影响，只是产物可能带多余的前言或围栏，需要手动删除。

**HTTP API**：

```powershell
curl -X POST "http://127.0.0.1:7610/api/sessions/<sessionId>/polish" `
  -H "Content-Type: application/json" `
  -d '{"instruction": "把 lib.rs 拆一下"}'
# → {"instruction":"<改写后的指令>","has_context":true,"via_tool":true,
#    "repaired":false,"requests":1,"removed_pending":0}
# has_context=false 表示工作区里没有规则/记忆且会话无历史，结果仅基于这句话本身
#   （界面会明确提示这一点）。
# via_tool=false 表示该上游忽略了强制工具，结果来自普通回复（功能可用，但降级可见）。
# repaired / requests：首版不合格时后端追问过一次（requests=2）；一次点击最多 2 个请求。
# removed_pending：删掉的「把选择丢回用户」的句子数（0 = 产物本来已决策）。
# 错误分档：400（空 / 超长 / 未配置模型）、404（会话不存在）、
#           504（超过时长上限：上游慢，服务本身正常）、502（上游调用失败，带原因）。
```

> 504 与 502 刻意分开：前者是「上游慢」，后者是「上游拒绝/出错」。两者都不代表
> 「连不上后端」——那是网络层的 transport 失败，界面文案与之明确区分。

### 删除会话

侧栏每个会话行右侧有删除入口（鼠标悬停或键盘聚焦时显示；触屏设备常显）。

- **两次点击**才真删：第一次把该行置为红色的「确认删除」，再点一次才执行。
  删除是级联的（会话与它的全部消息一起没了），**不可恢复**。
- 删除**当前正在看的会话**后，界面自动回到空态（否则会停在一个已不存在的会话上）。
- 删除失败会如实显示原因，**不会**在界面上假装成功。
- 置顶按工作区（cwd）保存，**不随会话删除而变**。

### `/` 斜杠补全：流程命令 + 技能
在**行首**打 `/` 弹出候选，分两组：

| 组 | 来源 | 说明 |
| --- | --- | --- |
| 流程命令 | `<数据目录>/commands/*.md`、`<工作区>/.coder/commands/*.md` | 宿主**不内置**任何命令；没有定义文件时这一组为空 |
| 技能 | `GET /api/skills?cwd=` | 技能清单，与模型侧 `use_skill` 同一份；响应的 `dirs` 给出三层目录的**真实探测**结果 |

- 选中后插入 `/名字 `，继续写正文即可；发送时由后端按「技能优先、命令其次」分发。
- `↑`/`↓` 移动、`Enter`/`Tab` 选中、`Esc` 关闭。**补全层开着时 `Enter` 不会发送消息**。
- **行内路径不触发**：`/api/health` 这类含斜杠的内容不算命令（否则 `Enter` 会把整段路径替换掉）。
- 没有匹配时会给一句「没有匹配…」，不会静默无反应。

### `@` 文件引用：候选来源与它的两个边界

在**空白之后**打 `@` 弹出工作区文件候选（判据 `(^|\s)@`，实现 `features/composer/mention.ts`）：

| 行为 | 值 |
| --- | --- |
| 候选来源 | `GET /api/files?session_id=`，递归扫会话工作目录（相对路径、`/` 分隔、忽略大小写子串匹配） |
| 返回形状 | **裸字符串数组**（不是 `{files:[…]}`；按对象解析会让候选恒空且补全层永不出现） |
| 扫描深度 | 8 层（`routes/files.rs::FILE_WALK_DEPTH`） |
| **条数上限** | **200**（`FILE_LIST_LIMIT`，先排序再截） |

两条边界值得知道（都是故意的，但会在真实仓库里露出来）：

- **只列前 200 条**：排序后的前 200 个相对路径。工作区文件更多时，靠后的文件**搜名字也搜不到**
  ——它压根没进候选清单。无匹配时提示里会写明这个上限；此时请直接手写 `@相对路径 `
  （补全不是必需入口）。
- **候选一次只展示 8 条**（`features/composer/Composer.tsx::FILE_CANDIDATE_LIMIT`，与
  `mention.ts::buildFileCandidates` 的缺省值同值）：匹配超过 8 条时列表上方会明说「只显示前 8 条」
  并给出出口（继续输入缩小范围 / 手写路径）。不大于 8 条时不出现这句话——它说的是「被截了」。
- **工作区不可访问时说明原因**：会话的 cwd 被删 / 改名 / UNC 断开时，这个端点与
  `GET /api/file` 同口径回 **400「工作区不可访问: <路径>（<原因>）」**，界面在候选层里
  原样显示这句话（而不是一句「没有匹配」——那会让人以为文件真的没了），并给一条
  「已关闭文件清单」让提示可以手动关掉。

## 2.15 持久目标（`/goal`）

普通任务发一条消息、跑一轮、结束。**目标**给会话一个持久目标：每当一次请求要以
`finish_task`/正文收尾而目标仍 `active`，宿主**拒绝收尾并注入续跑提示，在同一轮继续**
（Qoder 的 Stop hook）；用满轮次上限自动暂停；直到完成、暂停、预算耗尽、上游额度用尽或
轮次出错。行为依据见 [`DESIGN-goal-qoder.md`](./DESIGN-goal-qoder.md)。

### 怎么用（人机双入口）

| 输入 | 行为 |
| --- | --- |
| `/goal <目标正文> [--turns N]` | 设置/替换目标并开一轮；**用户消息就是目标正文**。`--turns` 给这次目标的轮次上限（`-1` = 不限），不给就用设置里的默认轮次 |
| `/goal` | **只看当前目标**（与 `/goal view` / `/goal status` 同义）：状态、轮次、耗时。从不创建任务 |
| `/goal pause` | 暂停（停止自动续跑）；回执 `Goal paused: <目标>`（**不带** `Use /goal resume…`，原文如此） |
| `/goal resume` | 恢复（只对「已暂停 / 已阻塞」有效）；空闲时立即续跑；用满过轮次的目标会按默认轮次续轮 |
| `/goal clear` | 清除目标 |

- 输入区上方的**目标条**显示状态、正文、`已用轮次/上限 · 已用 tokens / 预算 · 耗时`，并给出
  暂停/恢复/清除按钮（只有 paused / blocked 给恢复）。
- 「点停止」= 暂停目标（Qoder 同款），并提示 `Goal paused: <目标>. Use /goal resume to continue.`。
- 目标命令**不能排队**（`POST /api/sessions/:id/queue` 返回 400）：队列条目将来只会被当作
  普通消息执行，目标根本不会设置。忙碌时直接发送——目标会生效（运行中改目标会以原文提示
  送进当前轮），当前任务结束后自动推进。
- 模型工具：`get_goal`（只读）、`create_goal`（仅显式要求时新建）、`update_goal`
  （只能标 `complete` / `blocked`）。三个工具在总开关关闭时**完全不下发**。

### 状态与自动续跑

`active` / `paused` / `blocked` / `usage_limited` / `budget_limited` / `complete` 六态。
只有 `active` 会续跑；`budget_limited` **优先于** `paused` / `blocked`（预算已烧完的事实不能被
一次暂停洗掉）。迁移规则：

| 触发 | 结果 |
| --- | --- |
| 一次请求要收尾而目标 active、轮次未用满 | **拒绝收尾**，注入续跑提示（每 5 次一次全量版、剩 3 次起转为收尾版），同一轮继续 |
| 轮次用满（`turns_used >= max_turns`，`-1` 不限） | 自动 `paused`（safety_limit），提示 `Goal auto-paused after reaching the hard turn limit (N turns). Use /goal resume to continue.` |
| 用户点停止 | `paused`，并提示 `Goal paused: <目标>. Use /goal resume to continue.` |
| 轮次出错（重试耗尽/不可重试），且这条请求就在目标下 | `blocked` |
| 同上但出错原因是上游限流/额度（`rate_limit`） | `usage_limited` |
| token 消耗达到预算 | `budget_limited`，本轮注入「收尾」提示，不再续跑 |
| 模型 `update_goal(complete)` | `complete`（终态）；下一次收尾判定时删掉目标 |
| 进程重启 | **不自动续跑**（与 Qoder 一致）：目标如实显示，用户 `/goal resume` 或再发一句话即续 |

- `blocked` 的模型侧门槛是「同一阻塞条件连续三轮」；这条写在工具描述与续跑提示里，
  宿主不做硬判（它无法替模型判断两个阻塞是不是同一个）。
- **用户排队的任务优先于续跑**：用户显式提交的东西先跑，跑完仍 active 再续目标。
- 没有可用模型（mock 分支）时以 error 收尾，目标按上表迁 `blocked`，不会无限 mock 循环。
- 目标中间轮（仍会续跑的那一轮）**不响提示音、不计未读徽标**：
  判据是「本轮 done 且目标仍 active」，收尾那轮（complete/paused/blocked）照常提醒。

### 轮次与预算

- **轮次**：每次结账 `turns_used + 1`（只算「请求开头就在目标下」的模型调用）；上限来自
  设置 `goal_max_turns` 或 `/goal <正文> --turns N`。用满后自动暂停；`/goal resume` 会按
  默认轮次续轮（`max_turns = turns_used + 默认轮次`；默认是不限则保持不限）。
- **token 预算**：`token_budget` 可省略（无上限）；`create_goal` 未显式给预算时取设置上限。
  计数口径 `输入 - 缓存读 + 输出`（缓存写仍计入——它确实被计费）；与底栏「实收」不同，后者还减掉缓存写。
- **耗时**：active 段先逐轮累进「未结算」列，暂停/恢复时结算；含等待重试。
- 设置项：
  - `goal_enabled`（布尔，**缺省开启**）：关闭后三个目标工具不下发、设置与恢复被拒（400）、
    任何续跑都不开新一轮；**暂停与清除仍然可用**（否则目标会变成关不掉的自动续跑源）。
  - `goal_max_turns`（默认轮次上限；可选 `5/10/15/20/50/100/-1`，`-1` = 不限，缺省 20）：
    新建目标、或 `/goal` 未写 `--turns` 时使用；**不重算已有目标**。
  - `goal_max_token_budget`（整数，**0 = 不设上限**）：模型自带预算的硬上限，也是新建目标的默认预算。

### HTTP API

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| `GET` | `/api/sessions/:id/goal` | `{goal: {...} \| null}`；`null` 是事实 |
| `POST` | `/api/sessions/:id/goal` | `{command, token_budget?}`；`Set` 成功开跑回 **202** + `run`，纯状态命令回 200 + `notice`（+\`replay\`） |
| `DELETE` | `/api/sessions/:id/goal` | 清除（幂等） |
| `POST` | `/api/runs/:id/cancel` | 停止按钮；请求头上有 active 目标时同时暂停目标并发提示 |

`POST` 收的是**整条命令原文**（也接受裸参数）：命令词与目标正文的边界只有解析器知道
（`/goal pause` 与 `/goal pause everything` 只差一个空格）。

### 数据与有界性

- 表 `session_goals`：主键 `session_id`，一行一个会话，规模上限 = 会话数；删会话级联删除。
- 目标正文上限 20,000 字符（Qoder 原文不限长度；这道护栏只为挡住整份日志误贴）；非法预算/轮次 400。
- 停下由六个状态与轮次上限负责：每一次续跑都是一条普通 run（或同一 run 的下一迭代），仍受
  「每会话至多一个活跃 run」约束。
- 本仓**没有会话分叉**，因此也没有「fork 复制目标」。

### 与 codex / Qoder 的差异

- Qoder 的 `credits` 只有字段没有来源；本仓同样不写 `credits_used`。
- Qoder 用附件通道注入每轮 `goal_state`；本仓用带前缀的宿主消息（详情见 `DESIGN-goal-qoder.md` §八）。
- 权限/审批、沙箱、计划模式批准入口不在本复刻范围内（见 `docs/DESIGN-codex-parity.md`）。

## 2.16 定时任务（到点自动开跑）

一条定时任务 = **工作目录 + 任务指令 + 排期**。到点时服务端为它开一条专属会话、提交一轮
**普通任务**（与手工提交走完全相同的事件、终态、恢复与交付链路）。

### 界面入口

设置弹窗 → **定时**（`schedules` 分区）：列表（启用态 / 排期的人话说法 / 下次触发 / 已跑次数 /
最近一次结果）、新建、立即运行、停用/启用、删除。**排期本身不要求写 cron**，只有两个控件：

| 排期方式 | 界面 | 落到后端 |
| --- | --- | --- |
| **间隔** | 每 `N` 分钟 / 小时 | `kind=interval`，`spec=N×60` 或 `N×3600` 秒 |
| **定时** | 一天里的哪几个时刻（`type="time"` 逐个添加）+ 星期几（周一…周日多选） | `kind=cron`，`spec=分 时 * * 周` |

生成的表达式与**实际会跑的**排列在表单下方逐项列出；「接下来三次」由服务端算
（`POST /api/schedules/preview`，与真实触发同一个 cron 实现），非法排期把服务端那句原因
直接显示出来——**写的时候就知道会不会跑、什么时候跑**，不必「保存 → 看列表 → 再改」。
手写 cron 仍留一个逃生口（定时模式里的「高级：直接写 cron」），原样可见、不被界面改写。

**多个时间点的「分」不一样时会展开**：cron 的分与时是两个独立字段，`10:30` 与 `12:00`
写出来是 `30,0 10,12 * * *`，实际跑 **10:00 / 10:30 / 12:00 / 12:30** 四个时刻。界面在这种
情况下会把展开后的每个时刻明写出来并提示「把分钟改成同一个值」。

已知缺：**编辑已有排期**（当前是停用/启用/删除 + 新建）、以及「每月某日」这类预设
（要它就得写 cron）。

### 两种排期

| `kind` | `spec` | 例 |
| --- | --- | --- |
| `cron` | 5 字段表达式 `分 时 日 月 周`（本机时区） | `0 9 * * 1-5`（工作日 9:00） |
| `interval` | 秒数（60 … 31622400） | `3600`（每小时） |

cron 支持 `*` / `n` / `a-b` / `*/n` / `a-b/n` / `a/n` / `a,b`（可混用）；周字段 `0` 与 `7`
都是周日；日与周**都限定**时取「或」（Vixie cron 语义）。解析实现在
`crates/app/src/schedule/cron.rs`，界面不自带第二份 cron 判据。

### 触发语义（五条）

1. **到点必推进排期**：无论本次成功、跳过还是失败，`next_run_at` 都算成下一次。否则同一行会
   被每一轮（20 秒）重复捡起。
2. **不叠加、不排队**：同一任务的会话里已有活跃 run → 本次**跳过**并记下原因
   （`last_skip_reason`）。定时任务的意义是「定期看一眼」，不是「补跑所有错过的」。
3. **停机期间错过的时刻不补跑**：重启后从「现在」重算下一次。
4. **排期坏掉自动停用**（手改过库等）：`enabled` 置 0 并把原因写进 `last_error`，
   不再每 20 秒撞一次。
5. **路径必须已存在**（创建时校验）：定时任务旁边没有人看着它失败，一个拼错的工作目录
   会让它每次都跑成「只读工作区」，而界面上只显示「跑过了」。

### HTTP API

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| `GET` | `/api/schedules` | `{tasks: [...], limit}`；`next_run_at` 是**纪元秒**，`last_run_status` 是 `runs` 的投影 |
| `POST` | `/api/schedules` | 新建（201 + 落库后的行）；校验失败 **400** 带可执行文案，超上限 **409** |
| `POST` | `/api/schedules/preview` | **只算不存**：`{valid, spec, next_runs[3]}`；非法排期回 **200 + `valid:false` + `message`**（用户正在打字，那不是请求失败） |
| `PATCH` | `/api/schedules/:id` | 合并式更新（只发改动字段）；服务端重算 `next_run_at`。不存在 → **404** |
| `DELETE` | `/api/schedules/:id` | 删除配置（204）；**不**删它跑出来的会话与历史 |
| `POST` | `/api/schedules/:id/run` | 立即跑一次（202 + `run_id` / `session_id`）；会话忙 → **409**；**不**推进排期 |

```bash
curl -s -X POST http://127.0.0.1:7610/api/schedules \
  -H 'content-type: application/json' \
  -d '{"title":"每日构建巡检","cwd":"D:\\work\\my-project","kind":"cron","spec":"0 9 * * 1-5",
       "prompt":"检查最近一次构建日志，列出失败的步骤与原因。","enabled":true}'
```

请求体里出现 `next_run_at` / `session_id` 之类的服务端事实会 **422**（`deny_unknown_fields`）。

### 数据与有界性

- 表 `scheduled_tasks`（schema v15）：上限 100 条，判据在插入语句里（`INSERT … SELECT … WHERE COUNT(*) < N`），
  删除即精确释放。
- 到点检查在常驻任务 `schedule` 里（`/api/health` 的 `residents[]` 可查）：间隔 20 秒、单轮最多触发 20 条。
- run 的状态**不抄进本表**：列表查询 `LEFT JOIN runs` 现取，`runs` 是唯一作者。
- 删会话时本表的 `session_id` 会被清空（悬空指针不留在库里），下次到点自动重建会话。

---

## 2.17 本地认证 token（真实值只留本机配置，模型只见虚拟标识）

本机能读到一份 `tokens.txt`，里面放**真实凭据**（GitHub PAT 这类）。真实值只出现在两处：
这份文件本身，以及它被还原之后的**实际执行**（写进文件、拼进命令、填进配置）。其余所有地方
——工具结果、消息落库、运行事件、日志、发往上游的上下文、工具卡、system 的 env 段——
一律只出现**虚拟标识**。

### 文件与格式

`<数据目录>/tokens.txt`（默认 `C:\Users\<用户>\AppData\Roaming\coder\tokens.txt`；
不进版本库，UTF-8 无 BOM）。每条一行，三段竖线分隔：

```text
github-pat|我的个人github token|ghp_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
```

| 段 | 含义 |
| --- | --- |
| 1 | 虚拟标识的**名字前缀**（如 `github-pat`） |
| 2 | **展示名**（给模型的一句说明） |
| 3 | **真实 token**（只在这里出现） |

空行与 `#` 开头的行忽略。缺段 / 空段 / 真实值不足 8 个字符 / 真实值重复的行逐条记 warn 并跳过
（坏一行不影响其余条目）。**改完即生效，不需要重启**（每次用到都重新读盘）。

### 虚拟标识

`github-pat-<sha256(真实token) 前 12 位小写 hex>|<展示名>`

由真实值派生：同一 token 永远同一个标识（重启 / 换机器都不变，因此提示词不抖、上游前缀缓存
不被击穿），而 12 位 hex 不可逆。`GET /api/prompt` 的 env 段直接能看到这份清单与使用说明。

### 模型怎么用它

模型把虚拟标识当凭据本身用——写文件、拼命令、填配置、拼 URL 时填**虚拟标识**即可：

- 完整标识 `前缀-<hash>|<展示名>`；
- 裸标识 `前缀-<hash>`（拼进 URL / 命令 / 配置文件时更省事，两种写法都认）。

宿主在落盘 / 执行前还原成真实值，并把回来的内容里的真实值再遮蔽一次——所以**模型从命令行工具
里读到的真实值（`$env:GITHUB_PAT`、`gh auth token` 这类）回给它的也是标识**，不是原文。

### 落库闸：`messages` 表里也只存标识

`messages` 是长期留存的唯一副本（备份、导出的会话、F5 后的重拉都从它来），所以落库前还有一道
遮蔽：正文、工具参数、工具结果、思考一律先换成标识再写表，用户贴进聊天框的真实值也一样
（那条路不经过任何工具漏斗）。`images` 不碰（base64，替换只会毁图）。

### 接入点（判据只有一份）

| 位置 | 做什么 | 覆盖 |
| --- | --- | --- |
| `tools::BuiltinTools::execute` | 入参还原、结果遮蔽（含落盘副本） | 全部内置工具（读 / 写 / 检索 / 命令 / 后台任务输出） |
| `agent::tool_round` | 结果再遮蔽一次 | MCP / 插件 / 队友等**不经过** execute 的工具 |
| `llm::http::build_request_with` | 整份消息再遮蔽一次 | 发往上游的最后一道闸 |
| `db::insert_message_on` / `insert_tool_row_after` | 落库前把各文本字段换成标识 | 消息表（含用户正文、工具参数 / 结果、思考） |

实现与判据只住 `crates/app/src/tokens/`；反向对照（删掉其中任一处替换，对应回归用例立刻变红）
写在该模块的用例注释里。

### 边界：这是输出侧过滤，不是隔离边界

实测结论（2026-12-09）：进程环境里的真实凭据是可用的（`$env:<名字>` 当 Bearer 打 API 得 200），
而**裸标识当 Bearer 得 401**——标识只是占位。遮蔽做的是「已知真实值的**精确串替换**」：未变形
的原文会被换掉，但切片、拼接、base64、hex、塞进 URL 发走全部绕过；它也不按「像不像 token」识别
自构的假串。

所以它买到的是三件事：手滑兜底、上下文 / 记忆 / 持久日志里不落真值、日志里只剩标识便于审计。
**它挡不住能执行任意代码的一方**——那是任何输出过滤型方案的天花板。真正的加固不在本仓：
换成只读 / 最小 scope、按用途拆成多个 fine-grained token、短期签发、把真值只配给代理进程而不
进 agent 进程环境。

## 3. 生命周期钩子（Hooks）：直接用你已有的 claude / codex 脚本

判定「要不要做一件事」的时机不止「模型说了什么」，还有**宿主自己的四个时机**：收到提示词、
每次工具调用之前 / 之后、本轮收尾。钩子让你在这些时机跑自己的脚本，并按脚本的回答改变宿主行为。

**设计判据与全部边界见 [`DESIGN-hooks.md`](./DESIGN-hooks.md)（现状描述）。本节只写怎么配。**

### 3.1 落点：不用改一个字就能用你现有的配置

| 落点 | 层 |
| --- | --- |
| `<用户主目录>/.claude/settings.json` | 本机（claude 用户层） |
| `<用户主目录>/.codex/hooks.json` | 本机（codex 用户层） |
| `$CODEX_HOME/hooks.json` | 本机（设了 `CODEX_HOME` 时，codex 的用户层就是它） |
| `%ProgramData%\OpenAI\Codex\hooks.json` | 本机系统级（Windows；管理员下发的那份） |
| `<数据目录>/hooks.json` | 本机（coder 用户层） |
| `<工作区>/.claude/settings.json` | 本工作区 |
| `<工作区>/.claude/settings.local.json` | 本工作区（不进版本库的那份） |
| `<工作区>/.codex/hooks.json` | 本工作区 |
| `<工作区>/.coder/hooks.json` | 本工作区 |

四处**同一个形状**（claude 与 codex 的 hooks 语法一致），各层钩子都跑，同一条命令在多份
文件里重复出现只跑一次：

```json
{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [ { "type": "command", "command": "jq -r '.tool_input.command' | grep -q 'rm -rf' && exit 2 || exit 0" } ] }
    ],
    "Stop": [
      { "hooks": [ { "type": "command", "command": "npm test --silent", "timeout": 120, "onFailure": "block" } ] }
    ]
  }
}
```

**插件的钩子也会装载**——不用把插件里的 hook 抄出来。三条来源：`<插件根>/hooks/hooks.json`、
插件 manifest 的 `hooks` 字段（指向插件根内的 JSON 文件，或内联事件表）。装没生效看 settings 的
`enabledPlugins`：三层（`~/.claude/settings.json` < `<工作区>/.claude/settings.json` <
`<工作区>/.claude/settings.local.json`）**按插件 id 逐键合并**；已安装（`installed_plugins.json`）
但三层都没提 → 启用；显式 `false` 才停用。插件脚本里的 `${CLAUDE_PLUGIN_ROOT}` /
`${CLAUDE_PLUGIN_DATA}` 会被内联展开并注入环境变量。插件不能写 `disableAllHooks` 关掉全局。

装上插件却在 `/api/hooks` 里看不到 handler 时，先看 §3.5 的 `plugins` 那一段。

### 3.2 四个事件在本仓的含义

| 事件 | 时机 | 能做什么 |
| --- | --- | --- |
| `UserPromptSubmit` | 提示词已入库、请求还没发出 | 拒绝（本轮不跑模型）、追加上下文 |
| `PreToolUse` | 工具执行之前 | 拒绝（该调用不执行，理由回给模型）、`updatedInput` 改参数、追加上下文 |
| `PostToolUse` / `PostToolUseFailure` | 工具结果出来之后 | 反馈（拼进工具结果），不能撤销 |
| `Stop` | 本轮即将收尾 | 拒绝 = 「现在还不能停」，理由作为下一条消息继续本轮（最多 8 次） |

其余 claude 事件（`SessionStart` / `PreCompact` / `Notification` / `SubagentStop` …）本仓没有
对应时机，配了会被跳过并点名（见 §3.5）。

### 3.3 脚本怎么拿到上下文、怎么回答

stdin 是 JSON，公共字段与 claude 一致：`session_id`、`cwd`、`hook_event_name`、`permission_mode`、
`tool_name`、`tool_input`、`tool_use_id`、`tool_response`（工具事件）、`prompt`（提示词事件）、
`stop_hook_active` 与 `last_assistant_message`（`Stop`）。另有一个 `coder` 子对象给出本仓的
真实标识：`run_id`、`call_id`，以及 `tool_name` 的本仓规范名与 `tool_raw_name`（顶层
`tool_name` 是 claude 视角的名字，见 §3.4）。

**`transcript_path` 恒为空串**：本仓的对话在 SQLite 里，没有 claude 那种 JSONL 转写文件。
依赖它读历史的钩子拿不到内容——这里选择给空值而不是编一个路径（编出来会让脚本以为
「文件是空的」而不是「我拿不到」）。环境变量 `CLAUDE_PROJECT_DIR` 是工作区根。

回答有两条路，**选一条**：

- **退出码**：`0` 放行、`2` 阻塞（阻塞理由取 stderr）、其它算非阻塞错误（不拦，但要留痕）；
- **stdout JSON**（`exit 0`）：`{"decision":"block","reason":"…"}`、
  `{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"…"}}`、
  `{"hookSpecificOutput":{"additionalContext":"…"}}`、
  `{"hookSpecificOutput":{"updatedInput":{…}}}`、`{"systemMessage":"…"}`、`{"continue":false}`。

`permissionDecision` 只认 `allow` / `deny`：`ask` 与 `defer`（要求人工确认）在本仓**按拒绝处理**
并在理由里点名——这里没有权限询问通道，静默放行会让守卫型 hook 以为自己拦住了。

守卫型 hook 建议加 `"onFailure": "block"`：脚本路径写错、超时、非 0/2 退出码时**按拒绝处理**，
而不是「命令没跑成 → 放行」。缺省是放行（与 claude 一致）。

### 3.4 工具名与参数：按 claude 写就行

`matcher` 与本仓工具名互认：`Bash`（= `run_command` / `run_background`）、`Write` / `apply_patch`
（= `write_file`）、`Edit` / `apply_patch`（= `edit_file`）、`Read`（= `read_file`）、`Grep`
（= `search_code`）、`TodoWrite` / `update_plan`（= `todo_write`）、`AskUserQuestion`、`Skill`、
`Task` / `Agent`（= `request_teammate`）。MCP 工具两边同名（`mcp__server__tool`）。

codex 的写法也能直接搬：它的文档里 `PreToolUse` 的 matcher 写的就是 `apply_patch`，计划工具叫
`update_plan`——两个都认，不是只认 claude 名。

`tool_input` 按 claude 的形状给：文件类工具用 `file_path`（绝对路径），读文件的行范围是
`offset` / `limit`。`updatedInput` 里写 `file_path` 也会被正确换回本仓的参数。

`matcher` 支持 `*`、`A|B`、`A,B` 与正则（`Edit.*`、`^Edit$`、`mcp__.*__write.*`），大小写敏感；
含正则元字符按正则解释，否则按精确名比较。

### 3.5 核对：现在到底装了哪些钩子

```bash
curl "http://127.0.0.1:7610/api/hooks?cwd=D:/your/workspace"
```

返回每个事件实际装配到的条目（命令、来源文件、层、超时、`async`、`onFailure`），以及
**配了但没生效的项**：JSON 坏掉的文件、本仓不支持的事件与 handler 类型、`disableAllHooks`
关掉的整层。这一条是排障入口——钩子的失败形态几乎全是静默的。

插件单独一段 `plugins`：每个插件的 `id` / 根目录 / 是否启用 / 判定理由 / 解出的 handler 数。
**停用的插件也在里面**（`enabled: false` + `reason` 说清哪一层关的）——「装上了为什么没生效」
的答案就在这里，让它从读数里消失只会让人以为没装上。

### 3.6 开关与有界性

- 整层关闭：任一配置文件写 `"disableAllHooks": true`（更具体的层写 `false` 可推翻），
  或进程环境变量 `CODER_DISABLE_HOOKS=1`。
- 单条超时缺省 `UserPromptSubmit` 30 秒、其余 600 秒，上限 600 秒；一个事件的总预算 60 秒，
  用尽后其余钩子不执行并留痕。`async: true` 的钩子只起进程、不读答案。
- 配置**每个任务读一次**：改完钩子配置，下一个任务生效（正在跑的任务仍用旧的）。
- 钩子命令跑在 **POSIX shell**：先找 `PATH` 上非 WSL 的 `bash.exe`，找不到再去 Git for Windows
  的标准安装位置（`%ProgramFiles%\Git\bin` 等）找——**不要求 Git Bash 在 `PATH` 上**。
  都没有才退回本机 shell（pwsh），并在日志里 `warn` 点名（那时 POSIX 写法的脚本会失败，
  守卫型 hook 看起来就像「没生效」）。`GET /api/hooks` 的 `shell` 字段就是这个选择的结果。
  `shell` 配置字段被忽略。

## 5. 规则系统（Rules）

工作区规则自动载入并注入系统提示词，**每次运行时即时读取**，文件改动自动反映到下一轮。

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
**读在最前**（恒全量注入，不受四档与条数策略影响）、
**不进四档判定**（没有 `alwaysApply` 也不影响它全文在场）。

### 5.2 防失控参数（rules/mod.rs 常量）

| 常量 | 默认值 | 说明 |
| --- | --- | --- |
| `MAX_RULE_DEPTH` | 4 | 规则目录递归深度上限 |
| `MAX_RULE_DESC_CHARS` | 120 | 规则介绍（`description` / 正文首行）字符上限 |
| `PREVIEW_CHARS` | 200 | `GET /api/rules` 每条规则的预览字符数 |
| `db::MAX_TOUCHED_ARGS` | 50 | `globs` 判定回溯的工具消息条数上限 |

**条数与正文长度都不设上限**：作者放多少份、每份写多少，就注入多少，两者只影响 token 账单。
旧实现有两道截断——条数闸（`MAX_RULE_COUNT` = 50，超了 `break` 掉整层剩余文件）与
字节闸（单条 `PER_RULE_MAX_BYTES` = 64 KiB 截断、全部规则合计 `TOTAL_MAX_BYTES` = 256 KiB 后
忽略后续文件）——均已按要求整族删除，因此 `/api/rules` 也不再返回 `truncated` 字段。
两道截断的症状相同：「写了却不生效」，而日志里只有一行 `warn`。

读取失败 / 二进制文件（含 NUL）自动跳过并记录 warn 日志，绝不阻塞任务执行。
记忆库的上限（条数 / 名称 / 描述）自成一表，见 §5.6。
解码与 `agents` / 规则同一口径（支持 BOM / UTF-16 / GBK），因此中文 Windows 上另存成
ANSI/GBK 的规则文件不会被静默丢弃。

### 5.3 查询 API

```powershell
# 直接指定工作目录，或传 session_id 反查
curl "http://127.0.0.1:7610/api/rules?cwd=D:/proj"
# → {"cwd":"...","rules":[{"name":"AGENTS.md","description":"","apply":"always",
#      "alwaysApply":true,"globs":[],"layer":"工作区","source":"...","bytes":46,"preview":"..."}],
#    "builtin":[{"name":"工程事实","description":"...","apply":"always","alwaysApply":true,"globs":[],"bytes":...}]}
```

`apply` 是**生效档位**的机读值（`always` / `glob` / `description` / `manual`），
与前端徽标文案一一对应（见 §5.4）。`globs` 是已拆好的模式数组，`layer` 是 `内置` / `全局` / `工作区`。

前端入口：「⚙ 设置 → 📋 工具与能力」分区的「项目规则（当前工作区）」一节（打开任务会话后可见）。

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
`files[].path` 也收），归一为相对工作区、正斜杠后逐个与模式比（`glob::matches`）。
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
（否则正文不再每轮送达）。其中 `长期维护规程.md` 是**无人评审场景**的行为门槛：改动闭环、
架构稳定性（层间依赖方向由 `frontend/gates/archEdges.test.mjs` 守）、质量与文档同步、
发版与数据安全。规则正文里点名的门禁都必须真实存在——`schemaVersion` / `archEdges` /
`moduleDocs` 三道就是为「没有第二双眼睛」补的机械判据。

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

### 5.6 记忆库（两层）

记忆 = 跨会话的**事实缓存**（适用条件 + 结论），与规则（「必须怎么做」）是两回事。
两层按**目录归属**划分，同名条目只保留更具体的工作区层：

| 层 | 目录 | 生命周期与适用范围 |
| --- | --- | --- |
| 工作区 | `<工作区>/.coder/memory/` | 本工作区（**项目事实的默认层**；宿主自建的一次性工作区会随目录失效） |
| 全局 | `<数据目录>/memory/`（默认 `%APPDATA%\coder\memory`） | 跨工作区（换到别的项目仍成立的机器事实） |

模式容器层已随模式系统删除。**分层的判据是事实归属，不是目录寿命**：某个项目的代码、命令、契约、
设备读数与踩过的坑都写工作区层（那里还没有 `.coder/memory/` 就建一个）；只有这台机器的通用事实
（工具装在哪、端口、平台陷阱、权限模型）才写全局层——全局层的每一条都会被所有无关工作区读到。

**注入什么**：只注入**介绍行**（文件名 + 体积 + 描述 + 正文开头一段），正文一律按需 `read_file`
（与规则里无 `globs` 且非 `alwaysApply` 的那两档同一思想）。因此记忆条数增长不会线性吃掉上下文预算，
而模型仍知道「库里有什么、该读哪一个」。**装配单点**是 `rules::render_memory`。

**行形态与规则清单同构**：一句导语 + 一行一份 `- 文件名（体积）：什么时候读`。
记忆与规则在 system 里并排出现，读法必须一致——尤其**行首必须是文件名**，它是 `read_file` 的入参，
可直接照抄。旧形态 `- 名称: 简介 — 摘要` 要求模型自己把名称推成文件名，推错就读不到且无提示。

介绍行带**正文首段摘要**（`MAX_MEMORY_SUMMARY_CHARS` = 80 字；frontmatter `summary` 可手控）：
只有「名称 + 一句话」时，模型为了确认内容会一次 `read_file` 五六条，读回来的大部分无关；
80 字开头把选择成本降一个量级，同时不至于让索引自己长成正文。

介绍行**按层分组**：两层并存时每组先给一次组头（`工作区记忆` / `全局记忆（<目录>）`），条目写
「文件名（体积, 层）：描述 — 摘要」。只有一层时组头与层标签都省掉（目录在 `<memory path>` 属性里）。
绝对路径不逐条重复（同一层的 55 条各重复一遍前缀实测占记忆段 3.5K 字符，省掉后
5534 → 2761 字符，省 50%）；行内的文件名也不再靠「名称 + `.md`」推导（2026-10-26 实测 60 条全满足，
但推导本身是模型侧的猜测，直接写出来零成本）。

**收录范围**：只收顶层的 `*.md` / `*.txt`（跳过子目录与 `.` 开头的隐藏文件）。
名称取 frontmatter `name`（缺省用文件名去扩展名），
描述取 `description`（缺省用正文首行），摘要取 `summary`（缺省取正文首段，跳过 markdown 标题行）。

**frontmatter 只有这三个键有天接收方**（`memory.rs::read_item` 是唯一解析点）：
`name` / `description` / `summary`。**其余键一律被静默忽略**——想加字段必须先改解析器，
否则写进去等于进黑洞。这条事实同时写进了 `prompt_builtin/mechanism.md`（机制说明，每轮进 `<rules>`），
并由 `prompt_builtin::tests::记忆元数据事实与解析器一致` 双向核对（事实里点名的键必须真被读、
解析器真读的键必须在事实里点名）。

**上限**（`crates/app/src/memory.rs`）：**条数无上限**（`MAX_MEMORY_ITEMS` 已于 2026-12 删除）；
单条仍有字符上限——名称 `MAX_MEMORY_NAME_CHARS` = 80、描述 `MAX_MEMORY_DESC_CHARS` = 120、
摘要 `MAX_MEMORY_SUMMARY_CHARS` = 80。
目录里有几份就进几条索引，输出顺序由「层顺序 + 目录内文件名排序」完全决定
（输出必须逐字节稳定，否则每次跑都抖一下上游前缀缓存）。

**没有驱逐，就没有「写进去却不在索引里」这回事**；代价是索引随条目数增长，每轮都买一次 token，
所以收拾旧条目只能靠写者主动做：合并同主题、删过程叙述、过期的就地改（见
`rules/builtin/base/memory.md` 的 `Write triggers` 与 `Update and maintenance`）。
`frontend/gates/contextBudget.test.mjs` 盯的是剩下那件事：每条都有 `description`
（缺 description 时索引行回退到正文首行且**不剥 markdown**，`# 标题` 会连井号一起进提示词）。
索引体量阀值与条数阀值均已按要求删除。
行为口径是内置基础规则 `rules/builtin/base/memory.md`（短期 / 长期记忆、检索与写入触发、
负结果怎么记、什么时候做成技能）与 `mechanism.md`（路径速查、元数据 frontmatter）。

二进制与读取失败逐条跳过，非 UTF-8 编码（GBK 等）经 `encoding::decode_file_bytes` 正确转码，
绝不阻塞任务。

**生效方式**：每次组装 system 时重新读取（每个 run 一次），改完**下一个 run** 生效，不必重启。
新增一条记忆不必登记到任何清单——放一个 `*.md` 进去即出现在 `<memory path="…">` 段（正文一行一条，目录在 `path` 属性里）。
写不写 frontmatter 都能用：不写就看正文首行当描述、首段当摘要。

---

## 6. 工具系统（Tools）

文件与命令工具为**内置工具**（fs / shell 直接编译进主程序），无外部插件进程。
「编译进来」不等于「随时可用」：工作区目录不存在时，宿主会强制禁用写类与命令执行
（`pipeline.rs::Pipeline` 的**唯一**判据）。工具集不再按类型收窄。

### 6.1 工具清单

| 工具 | 说明 |
| --- | --- |
| `read_file` / `write_file` / `list_dir` | 文件读写与目录浏览（相对路径基于会话 cwd，绝对路径直接使用）；`read_file` 可选 `start_line` / `end_line`（1 起、双端包含）只取某几行，**读大文件的中段不需要走 shell**。无行范围时按字节上限（256 KiB）截断并给出续读的 `start_line`：截断点落在行中间时，续读从**那一行**重新开始并声明该行不完整（否则余下半行永久丢失）。**能力边界**：`start_line`/`end_line` 是行号，**切不动超长单行**——一行本身超过 256 KiB 时给出该行开头并标明「已达本次字节上限、后面还有未读出的部分」（列范围不受这个上限约束，见 `search_code`）；不会把「装不下」说成「这一行是空的」 |
| `edit_file` | 定点编辑（增强编辑引擎）：按上下文替换/插入，失败时报出相似片段位置。**歧义一律拒改**：`old_string` 命中多处而未给 `replace_all` / `occurrence` 时返回失败并报出「出现 N 次」；`replace_all=true` 替换**全部**命中（不是只改第一处）；`occurrence` 从 1 起，**`0` 与负数报错**（不静默读成「要求唯一」） |
| `search_code` | 按内容搜索工作目录（**字面子串**，非正则）：`文件:行号: 内容`；`patterns` 可给多个子串取**或**（取代 `a|b` 正则写法），`context` 可附带命中行前后各 N 行（0-20；**负数报错**，不静默当 0——那会把「要上下文」反转成「不要」）；自动跳过 .git / target / node_modules 等噪声目录与二进制文件；结果默认 100 条、最多扫描 4000 个文件 |
| `ahk_diagnostics` | **AutoHotkey v2 静态诊断**（内置语言服务，不需要真的执行脚本）：返回 `行:列 严重级 消息`——语法错误、未赋值变量、参数个数不符、缺失的 `#Include`。`path` **必填**（`.ahk` / `.ah2` / `.ahk2` 文件或目录；目录扫两层、缺省诊断 20 个、最多 50 个）；`min_severity` 缺省 2（只报错误与警告，hint 默认隐藏并报出隐藏条数）。**写完 `.ahk` 之后宿主已经自动跑过一次**并把结果接在写入结果后面，故通常无需手动调用。需要 Node ≥ 18（`CODER_NODE` 见 §8）；「超时未判定」与「无诊断」是两种结论，不会混作一谈。设计取舍见 `DESIGN-ahk-lsp.md` |
| `run_command` | 同步执行命令：看门狗超时（默认 60s / 上限 300s）+ 进程树终止、stdin 支持、输出头尾截断 + 全量落盘、**剥除 ANSI 颜色转义**（命令输出里的控制序列不会进结果、不会落库）、可选 **`description`**（一句话说明，显示在命令卡折叠态替代命令原文；完整命令点开仍逐字可见）。`run_background` 同样支持 `description` |
| `run_background` | 后台异步执行（默认 1h 超时，最大 24h），返回 task_id |
| `wait_task` / `get_task_output` / `kill_task` | 后台任务等待 / 读输出 / 终止。`get_task_output` 的 `read_mode` 只认 `head` / `tail`（省略 = `tail`）；**其他值报错并点名两个合法取值**，不静默按 `tail` 处理——否则拼错一次就会拿到**另一端**的输出，而回执里没有任何线索 |
| `ask_user_question` | **阻塞式**向用户提 1-4 个选择题（最长等 30 分钟），回答以工具结果回填（见 §6.3） |
| `todo_write` | 维护本任务的待办清单（**覆盖式**：`todos: [{id, content, status}]` 整份替换上一份；`status` 取 `pending` / `in_progress` / `completed` / `cancelled`，同刻只允许一个 `in_progress`）。多步任务先建清单再动手，每完成一项就更新；一步就能办完的事不建 |
| `finish_task` | 结束当前任务并给出**交付结论**。模型只吐正文不调它时会追问一次（整轮限一次）；追问后仍以正文收尾则**按完成结束**，不记 error。参数只有 `{status, blocks[]}` 两项（见 §6.4.1），渲染成一张**结论卡**显示在对话末尾（见 §6.4）；本轮正文原样留在对话流里，不折叠 |
| `use_skill` / `use_command` | `use_skill` 加载技能（`SKILL.md`）完整说明，清单见上下文的「可用技能」段；`use_command` 加载命令指引，清单见上下文的「可用命令」段 |
| `mcp_reconnect` | 主动重连某个外部 MCP server（`server="*"` 重连全部） |
| `get_goal` / `create_goal` / `update_goal` | 持久目标的读写（见 §2.15）：`get_goal` 只读；`create_goal` 只在用户/系统**显式要求**时新建，已有未完成目标时失败；`update_goal` 只能标记 `complete` / `blocked` / `paused`（`paused` 必须来自用户明确要求），恢复与预算状态由用户或宿主控制。三个工具在 `goal_enabled` 关闭时**完全不下发** |
| `request_teammate` / `assign_task` / `wait_teammate` / `list_teammates` / `dismiss_teammate` | **队友**（取舍见 `docs/DESIGN-subagent.md`）：`request_teammate(role?, task?)` 申请一个常驻队友并自动分配 `coder-0001` 这样的短名字；`assign_task(teammate, task, insert?)` 给已有队友派活或续接同一个子会话（它看得到自己的历史，看不到本对话）；`insert=true` 改成**插话**——不新建一轮，把那句话并进它**正在跑的那一轮**、在下一个轮次边界生效（用于补一句约束或补一个它现在就需要确定的值；它没在跑时会被拒并提示去掉 insert）；`wait_teammate` 有界等待最新一轮（缺省 120s、上限 900s——超时返回 `running:true` 的**进展读数**，不是失败）；`list_teammates` 给名册与上限；`dismiss_teammate` 删除队友与全部历史（运行中要 `force`）。结论每轮只交付一次：本任务里等到，或者跑完自动回注一条「队友交付」消息。上限：并发 8、名册 16、不能再带队、任务正文 ≤ 8000 字节。队友**看不到本对话、也看不到别的队友**，且**不能向你提问**。它跑在自己的会话里，进度与结论在右栏「队友」块（可停止、可删除、可点开看完整过程）；那个会话不进侧栏 |
| `get_teammate_transcript` | 只读地看队友**做过什么**（与上面「收结论」不同）：`teammate` 必填（名字或子会话 id），`run_id` 可指定某一轮（缺省最新），`max_lines` 限长。回执给渲染好的逐行过程（它收到的指令、它调过的工具与各自结果、它写过的正文）连同 `lines`（本次给出的行数）与 `truncated`（被限长时为真）。不改任何状态，也不占交付认领，所以随时可以重看 |

以上即当前内置全集（权威读数：`GET /api/tools` 的 `tools` 数组）。`use_skill` /
`use_command` / `mcp_reconnect` / `todo_write` / `finish_task` 是**条件性内置工具**，
由 `tool_assembly::append_conditional_defs` 与其余工具走同一条装配流水线；
其中 `todo_write` / `finish_task` 是**协议工具**。目标工具同样条件性追加，
判据是 `goal::enabled`（`tool_assembly::append_goal_defs`）；子代理工具也一样，
判据是「**本会话不是子代理会话**」（`subagent::can_dispatch`，`append_subagent_defs`）——
队友不得再带队，所以它自己看不到这六个工具。

### 6.2 查询 API

```powershell
curl "http://127.0.0.1:7610/api/tools"
# → {"builtin":true,"tools":[{"name":"read_file",...}],"mcp_tools":[...],"plugin_tools":[...]}
```

`mcp_tools` 为已连接 MCP server 的工具（`mcp__<server>__<tool>`），`plugin_tools` 为已连接 HTTP 插件的工具
（`ex__<plugin>__<tool>`）。前端入口：「⚙ 设置 → 📋 工具与能力」分区
（工具按来源分为内置 / MCP / 插件三组，与技能 / 项目规则同页，各节默认折叠）。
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
- **等待上限可配置**（默认 1800 秒 = 30 分钟）：设置页「通用」分区可改，设置键
  `ask_timeout_secs`（范围 10–86400 秒）。超时后本次提问作废，模型收到一份**可执行**的说明
  （按自己的判断继续、把假设写进交付说明），不会被诱导重试同一问题。
  （跨会话唤醒轮曾用更短的 120 秒上限；该子系统已移除，现在只有这一个上限。）
- **挂起数上限 64**（`ask::MAX_PENDING_ASKS`）：达到上限时拒绝新提问而**不驱逐**旧提问
  （驱逐会让那条工具调用永远等不到回答）。挂起数在 `GET /api/health` 的 `ask.pending` 可观测。
- **进程重启会丢掉挂起中的提问**（注册表只在内存里，与工具调用同寿）：恢复任务时该调用以「结果缺失」占位继续，
  模型通常会重新提问。

**回答端点**（前端卡片提交用；也是唤醒阻塞中工具调用的唯一入口）：

```powershell
curl -X POST "http://127.0.0.1:7610/api/runs/<runId>/answer" -H "Content-Type: application/json" -d '{
  "call_id": "<工具行事件里的 call_id>",
  "cancelled": false,
  "note": "顺手把文档也更新一下",
  "answers": [{"question_index": 0, "selected": ["Bearer"], "custom": ""}]
}'
# 202 已投递；400 载荷不合法（越界索引 / 未知选项 / 单选多投）；404 任务不存在；
# 409 该 call_id 没有挂起的提问（已回答 / 已超时 / 任务已取消 / 服务重启过）
```

载荷与后端 `ask::Submission` 同形。校验失败**不投递**（一份对不上问题的答案会让模型拿到无法对应的东西），
且条目在投递成功前不会被摘掉——因此「改对之后用同一个 `call_id` 再提交」一定能送到。

前端：卡片 `frontend/src/features/thread/AskCard.tsx`，数据层 `frontend/src/features/thread/askModel.ts`（保留行标签与后端
`ask::CUSTOM_LABEL` 逐字一致，两侧各有测试钉住）。

### 6.4 任务结论卡（`finish_task`）

**结论只出现一次，就是块列表。** `blocks` 是**按顺序渲染的块列表**，渲染成一张**结论卡**
（`frontend/src/features/thread/FinishCard.tsx`）放在对话末尾；同一轮模型写出的正文
**原样留在对话流里**，不折叠、不藏（2026-11 操作者要求「完全不需要任何折叠」）。

- 为什么这么定：实测（2026-10-08，本机 7 次结束任务）有 **6 次**同轮正文与一句话摘要都非空、
  各 1200~2500 字、**措辞不同**——界面上因此是「正文气泡 + 工具行摘要 + 工具详情」三份结论。
  收敛不改库：正文照常落库（审计事实），只删掉摘要、只改渲染。
- 「不折叠」对**两条渲染路径**都生效：本轮实时（UI blocks）与刷新后（`messages`）。
  只改一条会重演「实时看到的与刷新后不一致」。
- **同一段话不得交付两次**：模型先把完整答案写成正文、被收尾追问后又把同一段答案写进 `blocks`，
  界面上就是「一遍完整正文 + 一张内容相同的结论卡」（操作者 2026-11 报的「输出重复」）。
  两处模型侧指令同口径挡住它：`finish.rs` 的写作规则要求交付走 `blocks`、正文只写过程与下一步；
  收尾追问 `agent/round_support.rs::FINISH_NUDGE_HINT` 明说那段正文已经交付、不要在 `blocks` 里重复它
  （旧文案写「调用 finish_task 交付结论」，等于要求它重新产出）。
  两句都是**软约束**（模型可以不听），机械判据只到「两处都写着」：
  `crates/app/src/tools/desc_tests.rs` 的「交付不得在正文与结论块里各写一遍」。
- **进度汇报不是交付**：模型写到「已完成 A，还剩 B，要不要继续？」就停时，收尾追问只拉回一次
  （`agent/round_support.rs::FINISH_NUDGE_HINT`），拉不回来那段正文就是最终结果——所以「一次做完」
  必须落在模型侧：内置身份正文（`Default.md` 的「No Mid-Process Requests for Approval」与自查闸）
  与追问文案点名同一批句式，并把「允许停下来问人」收窄到不可逆删除 / 凭据 / 对外发布三件事；
  `Default.md` 的「三个状态的门槛不一样」同时把 `partial` 限死为「被外部挡住」，「还剩几步」不算。
  两处同在场由 `crates/app/src/tools/desc_tests.rs` 的「进度汇报不得当交付」守着
  （反向对照：删掉任一侧的标记即红）。
- 成功的 `finish_task` 不再渲染工具行（结论就是那张卡）；**失败/未收尾**的调用照常渲染成
  普通工具行，让用户看见它没成功。判据是结果里的 `ok:true` **且** `finished:true`，
  与后端 `agent::last_finish_result` 同口径。

#### 6.4.1 块列表（v4，2026-11）

报告形状**只有一种**：`{status, blocks[]}`——两项都在**外层**，没有 `summary`，也没有
`report` 包装层（2026-11 操作者要求删除）。`status` 取 `done` / `partial` / `blocked`，
`blocks` 是非空数组，**第一块就是用户读到的开头**。

`blocks` 里的块**整体都没内容**（正文、条目、表头、行全空）时同样会被拒：空块本身保留
（带 `title` 的空分组是有意的分组标题），但一份渲染出来一个像素都没有的卡不算交付。

> 旧字段不解析：`report` / `summary` 传进来会被忽略，只有外层 `status` 与 `blocks` 生效。
> `SHAPE_HINT` 只用于报错文案。
>
> 模型侧指令（`finish::report_contract` 加 `PURPOSE` / 两个可照抄示例 / 写作规则）是
> **九行块词汇表加示例**，不写否定句——描述里连 `summary` 这个词都不出现，
> 免得模型照着它写。

`blocks` **顺序即渲染顺序**（前后端都不排序），块数不设上限。每块的 `t` 是渲染器名：

| `t` | 字段 | 渲染成 |
| --- | --- | --- |
| `text` | `v` | 一段正文（行内 `code` 与**粗体**生效） |
| `list` | `title?`, `items[]`（字符串） | 条目列表 |
| `checks` | `title?`, `items[]`（`{label, value?, ok?}`） | 带 ✓ / ✗ / · 标记的检查项 |
| `files` | `title?`, `items[]`（`{path, line?, add?, del?}`） | 改动文件 + 增删行数；`path:line` 可点，点开是该行的**预览窗口**（`FilePeek`）。**条目与数字由宿主生成**（见下） |
| `kv` | `title?`, `items[]`（`{k, v}` 或两元素数组） | 键值两列（读数/指标） |
| `table` | `title?`, `head[]`, `rows[][]` | 表格（列数按 `head` 对齐） |
| `code` | `title?`, `lang?`, `v` | 命令输出/代码块（保留换行，限高滚动） |
| `md` | `title?`, `v` | Markdown **正文**（不折叠；`title` 渲成小节标题，省略则直接是正文） |
| `note` | `tone?`（`info`/`ok`/`warn`/`err`）, `v` | 左侧色条的提示条 |

行内 Markdown（`**粗体**` / `` `code` ``）在**所有「一句话」位置**生效：段落、`list` 条目、
`checks` 的 `value`、`kv` 的值、`table` 的单元格。早先只有 list 条目走渲染，于是同一份报告里
`kv` 露星号、表格露反引号——看着像坏了。块级 Markdown（`note` / `md`）走完整 `renderMarkdown`。

**`path:line` 点开的是预览窗口**：`GET /api/file?session_id=&path=&line=`
（`crates/app/src/routes/files.rs::preview_file`，前端 `features/thread/FilePeek.tsx`）。
只读**三类位置**：会话工作区、数据目录（`skills/` / `memory/` / `Agents/` / `logs/`——技能与记忆
由 agent 直接改，天然在工作区外）、以及本会话内工具真正读写过的路径（`Db::tool_touched_paths`）。
判据是 canonicalize 后的**真实路径**：其余位置与 `..` / 软链逃逸一律 400，且文案点名这三类。
只返回目标行前后各 40/120 行的窗口，行号是原文**绝对行号**（不是数组下标）；打开即把目标行
滚到中间；标题先给**文件名**再给目录（长绝对路径不会把文件名挤掉）；工具栏给位置读数（第 a–b 行 /
共 N 行 · 编码）与「复制路径 / 复制内容」；读不到时给原因与「重试」而不是一句失败。
二进制 / 不存在 / 会话失效分别报错，不返回空内容冒充「文件是空的」。

**`files` 块的数字由宿主算，模型不写**：模型看不到真实的行数变化，它写的 `add` / `del`
只能是估算（实测常差一个量级）。`write_file` / `edit_file` 每次调用**前后**由宿主重读文件
做行级对比，把增删行数记进 `run_file_edits`（同一 run 同一路径**累加**——先加 5 行再删 5 行
读数是 `+5 −5`，不是 `0`），交付时装配成 `files` 块。

- 模型**写了的**那一份会被**整块替换**（不并存、不忽略）；没写就追加到末尾；
  本次任务没有文件改动时一块都不留。
- **范围只认本 run**：交付包含本次 run 这一条执行链产生的改动；历史 run 或其它会话的记账
  不并入。
- **只有这两个工具算数**：`run_command` 里跑脚本写出的文件不在账上（宿主看不到其它进程的
  每一次写）；`dryRun` / 编辑未命中 / 写入被拒不产生记录。宁可少算，也不猜。

**内容不截断（2026-11）**：结论卡的任何内容（块标题、条目、单元格、
`text`/`note`/`md`/`code` 正文）**一律原样落地**——宿主不设字数、条数、块数或列数上限，
也不在体积超限时丢块。字节层面的上限（`crates/app/src/agent/tool_names.rs` 的
`cap_tool_result_text`）同样对 `finish_task` 放行。

- **为什么连字节上限也要豁免**：它切的是结果 JSON 字符串，被切一半的 JSON 前端解析不出结论形状，
  卡片会**静默消失**、退回一行普通工具结果——用户看到的是「模型没交付结论」，而它其实交付了。
- **为什么取消旧的体积上限**：那套上限（summary 120 字、块 12、条目 20、条 200 字、
  `text`/`note` 2000 字、`md`/`code` 4000 字、表 8 列、整份 6000 字）曾把一段 314 字的完整说明
  切在句子中间，而那份 report 序列化后才 2567 字——**没换来任何体积保护，只丢了内容**，
  用户看到的是「结论说到一半没了」。体积改由模型自己的 `max_tokens` 与上下文压缩兜底。
- **历史卡片不篡改**：库里已存的旧结果仍带 `truncated` 字段，前端读到 `true` 会给**那张旧卡**
  挂「已截断」徽标——那是它的真实历史。新卡不再输出这个键。

**为什么是块列表而不是固定分节**（v2 的五个抽屉 `did/check/files/gap/next`）：实测本机
5 张真实卡片里，同一张出现了两个 `k:"did"`（模型想分两组，只能靠 `title` 硬凑）、
`files` 撑到 18/20 条、表格与命令输出只能塞进 `check.value` 当字符串。
块列表把「组合哪些块、按什么顺序」交给模型，把「每种块长什么样」留给前端。

**模型写错时的三种容错**（都不会让任务卡住）：

| 情形 | 处理 |
| --- | --- |
| 未知 `t`（如 `chart`） | 不报错，原样保留 `v`/`items`，前端降级渲染并标「未识别的块」 |
| 条目写成了近似形态（`{v:"…"}` 当 list 条目、字符串当 checks 项、两元素数组当 kv） | 归一成目标形状（比整条丢掉更接近模型本意） |
| 空块（`items: []` / 空 `v`） | **保留**：它在屏幕上只是一行空，而静默丢掉会让模型以为自己写对了、用户看到少了一段 |

**旧形状是明确拒绝，不是静默忽略**：`report.sections`、旧版 `report.md` 与 `summary`
会返回 `ok:false` 并给出「把内容写进 `blocks`」的改写指引。静默忽略最糟——模型以为写对了，
用户看到一张空的结论卡。

#### 6.4.2 不做旧格式兼容（2026-10-28 操作者要求）

结论卡**只认一种块列表**：v4 的顶层 `blocks`，或 v3 历史结果的 `report.blocks`（`blocksOf` 兜底）。

- 数组 → 按块渲染；
- 否则（v2 的 `sections`、v1 的 HTML 串、完全没有块）→ 显示「（本轮没有分块内容）」，
  不编造一句「旧格式」的解释。

历史数据**不迁移**：迁移脚本要改写线上 `messages.tool_result`，
风险高于收益，而旧卡原本也只显示纯文本。因此 `frontend-legacy/` 里那套
HTML 结论卡渲染器（旧树，已删除——现行结论卡是结构化 JSON 渲染）
**只服务于已废弃的旧树**，新树不再引用。

#### 6.4.3 前后端清单必须一致（静默失效点）

`finish::BLOCK_TYPES`（模型能写哪些 `t`）与 `FinishCard.tsx::BLOCK_RENDERERS`
（哪些 `t` 有渲染器）由 `frontend/gates/finishBlockContract.test.mjs` 逐字比对。
漂移的症状是**静默的**：后端多一种 → 界面上出现「未识别的块」；前端多一种 →
那个渲染器永远用不上。同一门禁还核对工具 description 里列全了所有块类型
（模型只读 description，漏一种就永远收不到那一种）。

## 7. MCP 与工具插件（外部工具）

coder 支持两类外部工具来源，**互相独立**：

| | MCP | HTTP 插件 |
| --- | --- | --- |
| 协议 | JSON-RPC 双工（stdio / streamable HTTP） | 纯 REST 三端点 |
| 实现 | `mcp/mod.rs` | `plugins/mod.rs` |
| 配置 | `<数据目录>/mcp.json` + `<工作区>/.coder/mcp.json` | `<数据目录>/plugins.json` |
| 工具全名 | `mcp__<server>__<tool>` | `ex__<plugin>__<tool>` |
| 语言限制 | 需 MCP SDK | **任何语言**（只要能起 HTTP 服务） |
| **能否使用** | 连接由 `mcp.json` 决定；连接成功后主 agent 可直接使用 | 连接由 `plugins.json` 的 `enabled` 决定 |

### 7.1 MCP server 配置

MCP 配置有**两处**：全局 `<数据目录>/mcp.json` 与项目级 `<会话 cwd>/.coder/mcp.json`。
项目级同名 server **覆盖**全局同名条目（与规则一致的「项目优先、全局兜底」口径）。

**项目级按会话 cwd 解析**（与规则 / 记忆 / 技能同一口径）：两个不同目录的会话在同一进程里
各自读自己的 `.coder/mcp.json`，互不干扰。`CODER_PROJECT_DIR` 已不参与任何解析。
两个根不要混用：会话 cwd 与「工具子进程 CWD」（由调用方指定）不是一回事。

内存里的项目层是一张**根注册表**：某个会话的工作区第一次被用到时登记，之后全局文件 + 每个
已登记根的项目文件各自做指纹热重载；不再被引用的根（不在「有活跃任务的会话 cwd ∪ 置顶工作区」
里且空闲超过 10 分钟）会被回收，总数据另有 `MAX_PROJECT_ROOTS`(8) 上限——**不随历史会话数增长**。
全局条目只有一条连接，跨会话共享（不按会话复制）。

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

字段闭集（**本仓认识的字段都在下面；其余键不再被静默丢弃**）：`command` 与 `url` 二选一（stdio / streamable HTTP）、
`args`（仅 stdio）、`env`（仅 stdio，追加到子进程环境）、`headers`（仅 HTTP，每个请求发送）、
`enabled`（默认 true；false 的 server 既不连接也不暴露工具）、
`lifecycle`（`eager` 默认，启动连接 / `lazy` **按需**——不自动连接，工具也不预先下发，见下）、
`requestTimeoutMs`（**同时**作用于连接与工具调用；缺省回落 30s 连接 / 60s 调用）、
`whenUse`（可选字符串，一句话说明「什么时候该连接这个 server」；**只影响展示**——下发给模型的提示与
设置页卡片，不参与连接决策，见下）、
`extra`（**内部实现名，不是要你写的键**：本仓不认识的那些键都收在这里，`#[serde(flatten)]` 原样保留，
写回时一并带回去）。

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

**热重载（文件监测）**：进程每 5 秒检查全局文件与**每个已登记工作区根**的项目文件指纹
（存在性 + mtime + 大小），任一变化即重读并**差量对账**（新增 / 变更 / 移除 / 不变四类分别处理，
未变条目保留现有连接、不重连；未变化的根一个连接都不动）。
因此外部新增、编辑或**恢复**（误删后找回）`mcp.json` 后无需重启进程即可生效；
删掉某个 server 即断其连接并从工具列表移除；删掉项目文件则**回落全局同名条目**。
手动触发用 `POST /api/mcp/reload`（可带 `cwd`，不带时重载全局层 + 全部已登记根）。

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
| `/api/mcp/servers` | GET | MCP server 列表与状态（含全局配置路径 + **当前工作区**的项目配置路径）；每项带 `whenUse`（未配置为空串）与 `configRoot`（项目条目归属的工作区，全局条目为 `null`）。带 `?cwd=` / `?session_id=` 时只看该工作区的视图，不带时只列全局层 |
| `/api/mcp/reload` | POST | 手动重载 MCP 配置（重读全局与该工作区的项目文件并对账，返回变更摘要）；不带 `cwd` 时重载全局 + 全部已登记根 |
| `/api/mcp/servers/:name/reconnect` \| `/stop` \| `/enabled` | POST | MCP 重连 / 断开 / 启停（启停写回**该条目自己那份文件**：全局条目写全局，项目条目写**它所属工作区**的项目配置）；三个端点都接受 `?cwd=` |
| `/api/plugins/servers` | GET | 插件列表与状态（只回 vars 键名，不回值） |
| `/api/plugins/servers/:name/reconnect` \| `/stop` \| `/enabled` | POST | 插件重连 / 断开 / 启停（启停写回 plugins.json） |

前端入口：「设置 → MCP 服务器」与「设置 → 工具插件」两个分区（插件卡片可增删改、启停、重连，
写回 `plugins.json`；详见 `docs/PLUGIN-API.md` §6）。

---
## 8. 环境变量

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `CODER_PORT` | `7610` | HTTP 服务端口（`127.0.0.1`） |
| `CODER_DATA_DIR` | `%APPDATA%\coder` | 数据目录（可执行文件所在目录无关；SQLite、`mcp.json`、`plugins.json`、`skills/` 均在此） |
| `CODER_TOOL_OUTPUT_DIR` | `<系统临时目录>/coder-tool-output` | 工具结果全文的落盘目录。**仅供测试隔离**：`cargo test` 并行时回收用例需要一个「只有自己文件」的目录，否则会互相删掉对方的落盘文件。生产环境不需要设置 |
| `CODER_NODE` | `node`（按 `PATH` 解析） | `ahk_diagnostics` 与「写完 `.ahk` 自动诊断」用的 Node 可执行文件。**只在 Node 不在 `PATH` 上时才需要设置**（nvm / 非标准安装路径）；只写可执行文件路径，不带参数 |
| `CODER_DISABLE_HOOKS` | 未设置 | 置 `1` 时**整层关闭生命周期钩子**（等价于所有配置文件写 `disableAllHooks: true`）。用于「怀疑是某个 hook 脚本在捣乱」时二分——排查期间不必删用户自己的配置 |

代码里读的其余环境变量是**平台约定**而非本仓配置（`APPDATA` / `USERPROFILE` / `HOME` / `XDG_DATA_HOME`）
与进程继承的 `PATH` / `COMSPEC`，不属于本节。

`CODER_PROJECT_DIR` **已移除**：项目级配置（含 `mcp.json`）一律按会话 cwd 解析。
「一个按项目的配置在启动时加载成单例，它实际上就是全局级」——正是这条修掉的缺陷。

### 8.1 数据目录布局

所有可变配置与数据统一位于**全局配置目录**（默认 `C:\Users\<用户>\AppData\Roaming\coder`）：

```text
<数据目录>/data.db      SQLite（会话 / 消息 / 任务 / 设置）
<数据目录>/mcp.json     MCP server 全局配置
<数据目录>/plugins.json HTTP 工具插件配置
<数据目录>/skills/      全局技能目录（每个技能一个子目录，含 SKILL.md）
<数据目录>/tokens.txt   本地认证 token（三段一行；真实值只住这里，见 §2.17）
```

#### 数据库版本：逐级迁移（`v1 → v2 → … → LATEST`）

`data.db` 里带 `PRAGMA user_version`，进程启动时**在启动服务之前**与代码里的
`SCHEMA_VERSION` 比较，由 `crates/app/src/db/migrations.rs` 的 `preflight` / `prepare` 分流：

| 打开时的状态 | 动作 |
| --- | --- |
| 版本相同 | 直接用（DDL 仍跑一遍 `IF NOT EXISTS` 兜底） |
| 全新安装（版本 0 且一张用户表都没有） | 建表，不落快照 |
| 版本较低 | **先落 `data.db.premigrate-<时间戳>` 快照，再逐级迁移**：每级一个事务，成功即推进 `user_version` |
| 版本比程序新 | **拒绝启动并保留原文件**（exe 被换回了旧版） |
| 文件不是 SQLite | **拒绝启动并保留原文件**（绝不当成「旧版本」去迁移或重建） |

**旧编号世代不识别**：旧计数的 v16 / v17 大于 `LATEST`，按「库比程序新」拒绝启动。
从旧世代进入本世代只允许**一次性人工归档重置**（旧文件改名保留，不删除），代码里不为
旧世代留任何分支；本世代内的升级一律走迁移链。

**迁移不丢数据**：每一级只做增量（`ALTER TABLE` / `CREATE INDEX` / 「建新表 → 搬交集列 →
删旧表 → 改名」），失败时该级事务整体回滚，库停在**上一步**的版本，结构与其版本号仍然自洽，
下次启动可重试同一步。唯一会改原库的前提是快照已经落盘（`VACUUM INTO` 失败会直接报错）。

快照**按数量不回收**——它是回滚点，不是可丢弃的缓存。`/api/health` 的 `db.schema_version`
报当前库版本，`db.last_snapshot_stamp` 报最近一份快照的时间戳（迁移过就会更新）；
迁移成功时日志有一行 `数据库已升级到当前版本`（含 `from` / `to` / `snapshot`）。

新增 schema 变更的做法（缺一不可）：

1. `SCHEMA_VERSION += 1`；
2. 在 `MIGRATIONS` 里补一条 `to = 新版本号` 的步骤（**链必须连续**，否则老库升到一半报「链断了」）；
3. 若改的是约束（CHECK / 主键 / 列类型），必须用 `rebuild_table` 走「建新表 → 搬交集列 →
   删旧表 → 改名」——SQLite 不支持用 `ALTER TABLE` 改约束。

`frontend/gates/schemaVersion.test.mjs` 守三条：改了 DDL 必须升版本；升了版本必须有对应步骤；
迁移层必须被 `Db::open` 真正调用。

**当前版本 v2（2026-12-09）**：v1 = 重设前最后一版的形状（13 张表；`runs.status` 已有
六态 CHECK，其余五个封闭集合没有），v2 给那五个封闭集合补 CHECK——都是「拼错一个值就
静默失效」的列：

| 列 | 拼错的后果 |
| --- | --- |
| `messages.role` | 多一个值 ⇒ 发一份上游不认的请求（role 同时是 LLM 协议字段） |
| `scheduled_tasks.kind` | 拼错 ⇒ 那条定时任务永不触发，且 `last_error` 没有机会写 |
| `scheduled_tasks.enabled` | 写成字符串 ⇒ 读侧按 `!= 0` 判，语义反转 |
| `run_inputs.consumed` | 同上 ⇒ 待补注入的输入被读成「已消费」，静默消失 |
| `run_execs.ok` | 同上 ⇒ 交付门禁的两条判据都不认这一行 |

同时明确三条**不改**的结构决定（详见 `crates/app/src/db/schema.rs` 模块文档）：不开
`PRAGMA foreign_keys`（删会话后执行器仍在写，开了会**报错并终止任务**，孤儿行改由周期维护收）、
小表不用 `WITHOUT ROWID`（主键列会被内联进每条二级索引）、`messages.kind` 不加 `CHECK`
（它是开放式标记，新增一种注入段不该要求一次迁移）。

#### 从回滚点恢复：怎么把副本变回可用的库

快照是**普通 SQLite 文件**（`VACUUM INTO` 的产物）。**不要删它、也不要直接改它**——它是唯一
那份还没被改写的旧状态。步骤：

1. **停服**（不要在看门狗盯着时动库：它会把进程再拉起来并抢着打开 `data.db`）。
2. 把当前的三个文件**改名**（不是删除，留作现场证据）：
   `data.db` → `data.db.broken-<时间戳>`，`data.db-wal`、`data.db-shm` 同样改名。
   `-wal` / `-shm` 属于旧库，与换上的副本不匹配，必须一并挪开。
3. 把 `data.db.premigrate-<时间戳>`（或旧口径留下的 `data.db.rebuild-<时间戳>`）**复制**成
   `data.db`。复制而不是改名：副本本身要留着，失败时还能再来一次。
4. 启动。**不需要**装回旧版 exe：迁移链会把这份快照升到当前版本（这正是它存在的意义）。
5. 核对 `GET /api/health`：`db.schema_version` 等于 `SCHEMA_VERSION`、`db.ok=true`。

判据：副本的 `PRAGMA quick_check` 为 `ok`、行数与正文逐字保留——「存在」不等于「可用」。

项目级配置（优先级高于同名全局配置）位于**会话 cwd** 下的 `.coder/`——`mcp.json` / `rules/` /
`memory/` / `skills/` 全部同一口径（不再有「项目根」这个独立概念）：

```text
<工作区>/.coder/mcp.json          项目级 MCP 配置（同名 server 覆盖全局，自动监测热重载）
<工作区>/.coder/rules/            项目级规则（递归收 `*.md`）
<工作区>/.coder/memory/           工作区记忆
<工作区>/.coder/skills/           项目级技能（同名覆盖全局那份）
```

解析优先级：`CODER_DATA_DIR` 环境变量（非空即用，最高优先）→ 平台默认：Windows `%APPDATA%\coder`（Roaming，`APPDATA` 缺失时回落 `~/.coder`）/ 类 Unix `$XDG_DATA_HOME/coder`（未设置则 `~/.local/share/coder`）。

> 系统指令固定文案是 `crates/app/src/prompt_builtin.rs` 的常量（见 §1.4.1）。
> 技能（Skills）分两层，顺序即优先级：`<工作区>/.coder/skills` →
> 全局（`<数据目录>/skills`，或 `skills_dir` 覆盖），同名技能以更具体那一层为准。
> `.pi/skills` 兼容层已删除（不再兼容其它编程工具的配置）。

**一个技能 = 一个子目录 + `SKILL.md`**。frontmatter 只认三个键（其余键静默忽略，与记忆同口径）：

| 键 | 作用 |
| --- | --- |
| `name` | 技能名（缺省用目录名）。`use_skill(name=…)` 与 `/技能名` 都按它寻址 |
| `description` | 一行适用场景，进首轮上下文的「可用技能」清单（缺省为空，清单里只显示名字） |
| `globs` | **可选**。逗号分隔的 glob（与规则**同一套语法、同一个拆分实现**）。本会话内工具读写过的文件命中它时，宿主替模型补一条**真实的 `use_skill` 调用对**（`assistant(tool_calls)` + 工具结果），正文由此进入上下文——就像模型自己调了 `use_skill` 一样，前端也渲染成普通工具卡 |

`globs` 的命中依据与规则完全同一份（见 §5.4）：`read_file` / `write_file` / `edit_file` 的 `path`，
归一为相对工作区后逐条比对。**每轮最多补 `skills::MAX_INJECTED_SKILLS`（3）条**——宽模式
（`globs: **/*`）会让十来个技能的正文一次性进上下文，那不会报错、只会让每轮请求翻几倍；
超出的技能仍列在「可用技能」清单里，模型照常能 `use_skill` 取。

**判重按「整条调用对是否还在会话里」**：声明与结果两条都在 → 跳过（不重复塞正文）；
被压缩或硬裁剪吞掉后，下次碰到同类文件会再补一次。判据在 `agent::skill_inject::already_loaded`
——只看「调用声明还在」是不够的：压缩会成对吞消息，那会造成「模型手里没正文、宿主却认定已加载」。

```markdown
---
name: autohotkey-v2
description: 写 / 改 AutoHotkey v2 脚本时先读这份
globs: **/*.ahk,**/*.ahk2
---

# 正文……
```

上例的效果：模型一旦 `read_file` 读了任何 `.ahk`，**下一轮请求里就多出一条 `use_skill`
调用与它的结果**（轮边界会比对命中集合，整条已在上下文里就跳过）。
`globs` 只由技能自己声明，宿主里没有「某扩展名 → 某技能」的硬编码表。

它跟着「上下文里的文件」走：那份文件的取法是本会话**最近 50 条**工具消息
（`db::MAX_TOUCHED_ARGS`），所以更早的访问掉出窗口后，技能也不会再被补——
不想一直背着几千 token 的话，这正是它不该被无限期保留的理由。

示例：

```powershell
$env:CODER_PORT = "8080"
$env:CODER_DATA_DIR = "D:\coder-data"
.\coder.exe
```

---

## 9. 构建说明

前置要求：Rust（stable，含 MSVC 工具链）、Node.js + npm（仅前端源码变更时需要）。
**默认路径（云端编译）只额外需要 `gh` CLI 已登录**（`gh auth token` 能取到 token）。

```powershell
# 静态门禁（退出码 = 失败步骤数，0 为全绿）
pwsh ./check.ps1            # 见下方「门禁步骤」（gates.ps1 是唯一实现）
pwsh ./check.ps1 -Fast      # 只跑 fmt + clippy（边写边查）
pwsh ./check.ps1 -Backend   # 只跑 Rust 侧步骤
pwsh ./check.ps1 -Frontend  # 只跑前端步骤
pwsh ./check.ps1 -E2E       # 追加「端到端（真实网关）」，需本地 LLM 网关在线，故默认不跑

# 改动面裁剪与分片（内层循环 / CI 用；详见下方「按改动面裁剪」）
pwsh ./check.ps1 -Changed             # 只跑本轮改动影响到的那几步
pwsh ./check.ps1 -Changed -Plan       # 只打印计划，不执行
pwsh ./check.ps1 -Plan -Shard 2/3     # 分片：只跑第 2 片（共 3 片）

# 开发期单独编译（不部署、不触发重启）
#   `release` 已开增量编译（见 Cargo.toml 的 [profile.release]）：改一行后重建约 43s（原 97s），
#   稳态空转 0.3s。注意 `lto = "thin"` 不可增量，剩下的时间基本就是它。
cargo build -p app            # 产物: target/debug/coder.exe
cargo build --release -p app  # 产物: target/release/coder.exe

# 内层循环（最快反馈，不做全量优化）
cargo check -p app --lib            # 类型检查，改一行约 3～6s
cargo test  -p app --lib <filter>   # 跑筛选用例（带增量，全量约 1100 个用例约 13s）

# 发布构建与部署
pwsh ./build.ps1                 # **默认云端编译**：推送 → Actions 编 → 下载 → 校验 → 写 dist/coder/coder.exe.new
pwsh ./build.ps1 -WithGates      # 同上 + 云端并行门禁（gates.yml，3 分片）
pwsh ./build.ps1 -NoDeploy       # 只编并下载（产物在 ..\cloudbuild-downloads\coder\<短 sha>\）
pwsh ./build.ps1 -Local          # 本机编译（诊断 / 云端不可用；原门禁 → vite → cargo → 部署链路）
pwsh ./build.ps1 -Local -SkipFrontend   # 本机编译且前端源码未改动时（需已有 frontend/dist/index.html）
```

### 云端编译（默认路径：`build.ps1` → `tools/cloud-build.ps1`）

本机 release 全量编译会在 40~100 秒内吃满 12 核，桌面明显卡；`cpu-guard.ps1` 的钉核限流
只是把痛苦摊长（构建慢 20%）。所以**编译默认在 GitHub Actions**，本机只付推送 + 下载的几 MB 流量。

| 路径 | 命令 | 作用 |
| --- | --- | --- |
| 云端编译（默认） | `pwsh ./build.ps1` | 推送 → frontend(ubuntu) + build(windows) → 下载 → 校验 → 写 `dist\coder\coder.exe.new` |
| 云端编译 + 门禁 | `pwsh ./build.ps1 -WithGates` | 再加 `gates.yml`：`check.ps1 -Shard` 3 分片并行，与编译**同时**跑 |
| 只下载不部署 | `pwsh ./build.ps1 -NoDeploy` | 产物落在 `..\cloudbuild-downloads\coder\<短 sha>\` |
| 本机编译 | `pwsh ./build.ps1 -Local` | 原路径（门禁 → vite → cargo → 部署），诊断 / 云端不可用时用 |

三条约束（都是踩过的坑）：

1. **云端编的是 HEAD，不是工作树**：未提交改动不在产物里，脚本遇到脏工作树直接拒绝（`-AllowDirty` 放行并告警）。
2. **`frontend/dist` 必须先于任何 cargo 步骤存在**：`crates/app/src/routes/mod.rs` 用
   `#[folder = "../../frontend/dist"]` 把 dist 编进 exe（rust-embed），dist 缺失时 clippy / test / build
   **全部**编译失败。所以 frontend 是独立 job，两个 Windows job 都 `needs` 它。
3. **产物校验三层**：`build-info.json` 的 sha == 本地 HEAD、云端未标记 dirty、二进制里含短 sha
   （`CODER_BUILD` 是 `option_env!` 编进去的字符串）。只比对文件名不叫验证。

缓存（验收标准是「第二次跑明显快于第一次」，不是「编出产物」）：

- Rust：`Swatinem/rust-cache`（key 含 `Cargo.lock` 哈希与 rustc 版本；`cache-on-failure: true`
  让编译失败也留下已下载的依赖——单步 `actions/cache` 只在 job 成功时 post-save，那正是
  「连错 5 次 = 重下 5 次」的机制）。
- 前端：`actions/setup-node` 自带的 npm 缓存（`frontend/package-lock.json`）。
- **`CODER_CPU_PERCENT=100` 必须设**：`cpu-guard.ps1` 默认只给 67% 的核（那是为本机桌面留的），
  CI 上照用等于把 4 核 runner 砍成 2 核，编译时间翻倍。
- 缓存属于**仓库 + ref**：迭代期不要改仓库名或换分支，换了 = 缓存清零，下一轮又是冷跑
  （冷跑是热跑的十几倍）。产物下载到本地后云端只留 2 天（artifact 池是账户级 500MB）。
- **纯文档 / 规则 / 记忆的提交不触发编译**（`paths-ignore: **.md / .coder/** / docs/**`）：
  它们不进二进制，编一遍只是白烧额度。这种情况要重编就显式 `pwsh ./build.ps1 -Rerun`。

### 门禁步骤（`gates.ps1` 是唯一实现）

> `check.ps1` 与 `build.ps1` 都 dot-source 同一个 `gates.ps1`，两边覆盖的步骤因此不会漂移：

| 步骤 | 命令 | 守什么 |
| --- | --- | --- |
| rustfmt | `cargo fmt --all -- --check` | 全仓格式 |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | 零告警 |
| Rust 测试（app lib） | `cargo test -p app --lib` | 单测；另钉用例数下限（`--bins` 静默跑 0 个会红） |
| Rust 测试（mdtable） | `cargo test -p mdtable` | workspace 成员，`-p app` 覆盖不到 |
| 前端类型检查 | `npm run typecheck`（`tsc --noEmit`） | **用了没导入 / 未声明标识符**——`vite build` 只转译不查类型，这条缺了坏代码能直接上线 |
| 前端契约 + 单测 | `npm test` | 7 道门禁（`tokens` / `contrast` / `layout` / `routes` / `contract` / `code` / `schedule`；地图见 `.coder/memory/前端总览.md`） |
| 前端构建 | `npm run build` | vite 产物（rust-embed 在编译期内嵌） |
| 供应链漏洞 | `cargo audit` | 漏洞直接失败；未安装/离线按「跳过并告警」 |
| 供应链分流判据 | `pwsh tools/audit-branch-check.ps1` | 上面那条的分档判据本身（七条真实输出） |
| 供应链漏洞（前端） | `npm run test:audit`（在 `frontend`，实现在 `gates/audit.mjs`） | 扫 high/critical；需官方 registry（本机镜像不实现 audit 端点），拿不到报告时打印 `SKIP:` 并让这一步记作 ⊘ skip（退出码 0 不算 ✓）。允许显式登记「上游无修复版本」的 GHSA，按 advisory id 而不是包名豁免 |

`check.ps1 -E2E` 会再追加一步「端到端（真实网关）」（`cargo test -p app --lib -- --ignored`），
默认不跑：它要打本地 LLM 网关，离线必红。

### 按改动面裁剪与分片（`-Changed` / `-Shard` / `-Plan`）

全量步骤表是一条固定顺序的链路：改一行 CSS 也要跑 clippy 与全量 Rust 测试。`-Changed` 按**本轮改动**
裁出「真正会影响到」的那几步，让「边写边验」这件事重新变得便宜。

判据只从步骤表里已有的字段来 —— 每个步骤的 `Globs`（见 `gates.ps1` 的 `$GateSteps`），
不另立一张「改动 → 步骤」映射表：两处映射必然漂移，而漂移的症状是「改了 A 却漏跑那一步」。

| 改动 | 会跑的步骤 |
| --- | --- |
| `crates/**`、`Cargo.toml`、`Cargo.lock` | rustfmt / clippy / Rust 测试（app lib + mdtable）/ cargo audit / 供应链分流判据 |
| `frontend/**` | tsc / 前端契约 + 单测 / 前端 e2e / vite 构建 |
| `docs/**`、`.coder/**`、`AGENTS.md` | 前端契约 + 单测（`refIntegrity` / `instructionDedup` / `architectureDoc` 读这些） |
| `frontend/package*.json` | 上述前端步骤 + `npm run test:audit` |
| `tools/**` | 供应链分流判据 |

**三条安全阀**（缺一条这个功能就会变成假绿的制造机）：

1. 步骤没有 `Globs` → **永远跑**（不知道它读什么，就别裁）；
2. 任一改动文件不命中任何步骤 → **退回全量**，并点名那些文件。改 `gates.ps1` / `check.ps1` /
   `build.ps1` 这类「门禁自己的实现」必然落到这一档 —— 改门禁就该重跑全部门禁；
3. 工作区没有改动 → 什么也不跑，并**明确打印「这不等于门禁全绿」**（空表不是通过）。

`-Plan` 只打印计划与一行 JSON，不执行。计划会追加到 CI 的输出文件（环境变量 `$env:GITHUB_OUTPUT`，
键 `gate_plan` / `gate_count`），CI 用它分片。`-Shard N/M` 按**每步的 `Weight`（估算耗时）
贪心均衡**（LPT：长的先排，放进当前最轻的片），而不是下标轮转。

为什么换掉轮转：它隐含「慢步骤在表里散开」，而真实耗时差可达 100 倍。云端实测（2026-12，
`windows-latest`）：轮转下片3 独得 `cargo test -p app --lib`（470s）+ `npm test`（130s）+
`cargo audit`（60s）共 **698s**（整轮 13m51s），片1/2 只有 200~300s。按权重均衡后实测
**593 / 356 / 197s**（墙钟 593s，整轮 11m03s）；593 是 app lib 测试自身（debug 编译 + 运行）
的下限，再往下要换 nextest 做用例级分片。权重只是分片平衡用的相对秒数，**不参与任何判据**。

**三片合起来必须等于一次全量** —— 这个等式有探针钉住（`.tmp` 里的临时脚本，见记忆）；
`-Plan -Shard N/M` 会打印每片的项数与估算耗时，均衡不均一眼就能看出来。
分片只切「执行」，不改变「该不该跑」；实现上前者（`Split-GateShard`）在后者（`Get-GatePlan`）之后。

**`-Changed` / `-Plan` 一律不落门禁收据**：收据是「这份工作区全量绿过」的凭据，
子集通过不能冒充它。`build.ps1` 仍走全量（它不带 `-Changed`）。

**`build.ps1 -Local` 第一步就跑这份表（只是排除「前端构建」——它随后自己会跑一次）；任一失败即中止，
不继续编译**。所以 `check.ps1; build.ps1 -Local` 不会把测试跑两遍。仅诊断时 `build.ps1 -Local -NoGates` 可绕过。

**云端门禁（`gates.yml`）不另写一套命令**：它直接调 `check.ps1 -Shard N/M`（`matrix` 3 片并行），
与本地共用 `gates.ps1` 的步骤表与判据。在 workflow 里重写一遍 `cargo test` / `clippy` 就是
第二处实现，两处必然漂移，而漂移的症状是「CI 绿、本地红」这类假绿。

**`build.ps1` 在编译成功后、部署之前还跑一步「真实端到端」**（`tools/e2e/coder-e2e.mjs`）：
用**刚落盘的这个产物** + 内置 `tools/llm-mock/` 的确定性 mock 跑完整任务链路——普通一轮、
思考内容落库、错误注入后收尾成终态、编辑重发、重启后数据保留。放在部署**之前**是因为
这里要验的是新产物（等看门狗替换完再验，验到的可能是另一个二进制）。
mock 缺失时该步**跳过并告警**（环境没准备好 ≠ 代码坏了），`CODER_E2E_MOCK` 可指向别处。

- **前端已内嵌**：`frontend/dist` 通过 rust-embed 编译进二进制，正常运行无需额外部署前端文件；只有前端源码变更后才需要重跑 `build.ps1`（云端）或 `build.ps1 -Local`（本机）。
- **`build.ps1` 不覆盖 `dist/coder/coder.exe`，也不重启任何进程**：它只把新产物复制为**不被运行进程占用**的
  `dist/coder/coder.exe.new`，然后验证看门狗消费产物且新进程已服务 `/api/health`（双判据；看门狗不在位或新进程起不来时如实报错，不再假装完成）。
  云端路径会额外核对 `/api/health` 的 `build` 字段等于刚下载的那个 commit。
  真正的替换与重启由仓库外的 AutoHotkey 看门狗（`hotkey.ahk`，跑在 `AutoHotkey64.exe` 里）完成（约 2 秒内）。因此：
  **不要手工替换/重启 `coder.exe`**（会与看门狗争抢文件造成重启竞态），也不要「先停服务再编译」。
  细节、判据与恢复链路见 `.coder/rules/build-test.md`（权威）。
- 启动方式（首次部署或看门狗不在位时）：`cd dist\coder; .\coder.exe`，访问 `http://127.0.0.1:7610`。
  数据目录为全局 `%APPDATA%\coder`，与发布目录无关。
- 前端源码改动**必须跑 `npm run typecheck`**：`vite build` 只做转译、**不做类型检查**，
  「用了没导入」不会让它失败，只会在浏览器里抛 `ReferenceError` 并炸掉整棵 React 树。
  这条已进 `gates.ps1`（2026-10-31 补入；此前它只是文档里的一句话，没有任何门禁在执行）。

---

## 10. 常用故障排查

| 现象 | 排查方向 |
| --- | --- |
| 回复带 `[mock 模式]` | 未配置模型，见 1.2；`llm_active` 是否指向存在的模型名 |
| 日志出现「自动压缩失败，降级为硬裁剪」 | 摘要调用失败（网络/额度），已自动降级，无需处理但建议检查模型可用性 |
| 日志出现「强制压缩后重试」 | 触发溢出自恢复（2.3），上下文超窗口 |
| 任务一直 running | 先看 `GET /api/health` 的 `uptime_secs`：进程刚起说明发生过重启。**任务重启后由 `recover_runs` 自动续跑**（不会停在 running）。查日志与 `GET /api/runs/:id/status` |
| 改了 `.coder/append_system.md` / 角色文件 / `mcp.json` / `plugins.json` 不生效 | `mcp.json` / `plugins.json` 都是热重载（指纹周期任务，约 5 秒一轮）。追加段在**每轮**装配时读取，下一轮即生效；但首轮 system 已落库的部分不会改写历史。先确认改的是**该会话自己工作区**的那份，再确认文件是 UTF-8 无 BOM（带 BOM/UTF-16 会被丢弃） |
| 写了 `.coder/system.md` / `.pi/system.md` 不生效 | 这两条身份覆盖通道**已删除**（不再兼容其它编程工具的配置）。换身份只能写角色文件 `<数据目录>/Agents/<id>.md` 再选它（见 §2.9） |
| 接口回「请求格式不合法（JSON 语法错误，或查询参数/路径参数缺失/类型不对）」 | 抽取器的原话在同一个响应体的 `detail` 字段里（形如 `missing field session_id`）——那一句才说得清是缺字段、类型错还是 JSON 写坏了。`error` 是人读文案，前端只读它 |

