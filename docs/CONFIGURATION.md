# coder 配置文档

> **时效说明**：2026-11 已按新树回写前端落点；旧树（`frontend-legacy/`）已整份删除。
> 现行前端是 `frontend/src/**`（React 19 + TypeScript）；本节其余结论（后端行为、常量、判据）仍然有效。


> 文档索引与「docs / `.coder/rules/` / `.coder/memory/` 三者分工」见 [`README.md`](./README.md)。

**章节导航**（新增小节请一并登记本表）：

| § | 主题 |
| --- | --- |
| 1 | LLM 配置（模型来源、用途绑定 §1.1.1、思考等级 §1.1.2、模型编辑界面与端点分组 §1.1.3、mock、系统提示词 §1.4、监听地址与局域网鉴权 §1.5） |
| 2 | 上下文压缩（§2.1–2.4，含手动压缩 §2.4）、任务管理（§2.5）、工具图片保留上限（§2.6）、健康读数（§2.7）、单系统提示词（§2.9）、会话与工作区命名（§2.11）、提示音与未读徽标（§2.12；2026-12 前端重写后已移除）、**运行中插入与排队（§2.13）**、**输入区图片 / `/` 补全 / 会话删除（§2.14）**、**持久目标 `/goal`（§2.15）**、**定时任务（§2.16）**、**本地认证 token 与虚拟标识（§2.17）** |
| 3 | **生命周期钩子（Hooks）**：在固定时机跑自己的命令型 hook（`PreToolUse` 等五个事件、两处落点、`GET /api/hooks`） |
| 5 | 规则系统（Rules，含注入强度与目录清单口径 §5.4）、命令（§5.5）、记忆库（§5.6） |
| 6 | 工具系统（Tools，含用户提问 §6.3、任务结论卡 §6.4、**Tavily 网络能力 §6.5**） |
| 7 | MCP 与工具插件（外部工具） |
| 8 | 环境变量与数据目录布局 |
| 9 | 构建说明 |
| 10 | 常用故障排查 |

> 编号有缺口（§2.8、§4 没有对应小节）：它们的 §号保留为**空号**，**不要为了连续而重编号**
> —— `.coder/memory/`、`AGENTS.md` 与源码注释都以字面 §号交叉引用本节（例如 §1.5 被
> `crates/app/src/api/routes/mod.rs` 的注释引用）。新增小节请**补一个未被占用的新号**
> 并登记上面的导航表。

**界面入口的统一口径**（本文各处只写分区名，不再重复描述形态）：设置是**覆盖式大弹窗**
（不是全屏页面；会话仍在背后，关掉就能立刻验证），共**七个**分区，键 → 显示名依次为
`general` 通用、`models` 模型、`agents` 角色、`inventory` 能力、`ext` 扩展、
`schedules` 定时、`runtime` 运行。权威清单在
`frontend/src/features/settings/Settings.tsx::TABS`，
布局契约与验收方法见 `.coder/memory/前端实现要点.md` 与 `.coder/memory/前端总览.md`。

**分区键**：URL 只带会话（`/settings?s=<id>`），分区是组件本地状态；未知 key 一律落 `general`，不白屏。

**写回时机（2026-12 前端重写后）**：带「保存」按钮的表单有 `Models.tsx`（模型编辑）与设置 → 扩展的 `TavilyKeys.tsx`
（Tavily 密钥）——改动先留在组件 state，点保存后一次性 `PUT /api/settings`；其余分区各走自己的端点。
旧树「没有底部保存按钮、每个改动当场落盘」已随重写删除。`PUT /api/settings` 带 `deny_unknown_fields`：
写错字段名会**立刻 422**，而不是静默丢掉。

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
| `tavily_api_keys` | **Tavily 多 API 密钥**（JSON 字符串数组；设置 → 扩展 → Tavily 密钥编辑，`PUT /api/settings` 保存后立即重建密钥池；见 §6.5） |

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
| 主对话 | 会话级指定（`session_models`；队友会话无条目时读时回落父会话的 `session_models`）→ **默认模型**（`llm_active`）→ 首个可用模型 |
| 会话标题 | **标题模型**（`llm_title_model`）→ **默认模型**（`llm_active`）→ 首个可用模型 |
| 指令优化 | **优化模型**（`llm_polish_model`）→ **默认模型**（`llm_active`）→ 首个可用模型 |

**为什么标题要单独一条链**：自动标题是每次新建会话都要跑一次的短输出调用，
让它跑在用户为「写代码」选的（往往是最大最贵的）模型上，既慢又贵，而它只需要「读一句话、
写一句话」的能力。用途由设置键 `llm_title_model` 决定（留空 = 跟随默认模型）；设置页「模型 → 用途绑定」有「会话标题」下拉（写 `llm_title_model`，留空 = 跟随默认模型）。
标题调用的重试与总时限也独立于主对话（2 次 / 120s，见 `title::TITLE_MAX_RETRIES`）：
它在后台跑、没人在等，抖两次不成就保留原标题。

**「优化指令」同理但更极端**：它也是短输出辅助调用（用户点一下、等几十秒），主对话模型往往是
最慢的那个；弱模型在这件事上反而常常更好（不用推理、只改写）。用途由设置键 `llm_polish_model` 决定
（留空 = 跟随默认模型；设置页「模型 → 用途绑定」有「指令优化」下拉）。绑定的模型被删 / 改名 / 停用时
**不会让按钮失效**：解析链跳过它、回落默认模型，并把「这条绑定没生效」记进
`model_purposes[].problems`。

- **解析不报错，失效要可见**：候选模型被删/改名/未启用（`base_url` 为空）时**跳过并继续下一层**，
  同时把「哪个绑定没生效」记进 `GET /api/settings` 的 `model_purposes[].problems`（设置页「模型」的用途绑定行显示每个用途的实际生效模型、来源与 `problems`，将失效用途改回「跟随默认模型」即可清除；每个模型行也列出「被引用」用途）。

### 1.1.2 思考等级（模型能力 × 发送格式）

设计取舍取自 [earendil-works/pi](https://github.com/earendil-works/pi)（`packages/ai/src/models.ts`
的 `clampThinkingLevel` / `getSupportedThinkingLevels`，`packages/ai/src/api/openai-completions.ts`
的 `thinkingFormat` 分支）。`ModelCfg` 四个字段（都带 `#[serde(default)]`，老库读回即默认值）：

**两级生效**：模型条目里的 `thinking_level` 非空时它胜出，否则用**全局默认**（`PUT /api/settings`
的顶层 `thinking_level`；设置 → 模型顶部有「全局默认思考等级」下拉）；两级都空 = 不发送任何思考参数。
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
降级状态随 `GET /api/settings` 的 `thinking.degraded` 下发；设置 → 模型列表行与输入区模型弹窗
均显示「思考降级」徽标（旧树只有设置页有，当前前端已补齐；**静默降级必须可见**这条要求仍应保留）。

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
- **已移除**：旧版 `turn_budget_limits` 字段（每轮 `You have N turns left to complete the task.`
  提醒）已随 Goal 重写整份删除；模型不再收到剩余轮数提醒，`/goal` 的轮次预算改由设置键
  `goal_max_turns` 控制（见 §2.15）。`ModelCfg` 不再有该字段（写了也被 serde 忽略）。

**会话级模型选择的生效时机**：当前前端在**输入区**的模型 chip（`frontend/src/features/chat/ModelMenu.tsx`）
打开弹窗，只作用**当前会话**（`POST /api/sessions/:id/model`）。选项为「跟随默认」与每个已配置的模型；
选「跟随默认」提交空串，清除本会话的显式指定，回退到 `llm_active`。

**会话级思考等级（2026-12-27 加，同一个弹窗内的「思考等级」滑轨）**：生效链为
**会话级覆盖 → 模型级 `thinking_level` → 全局默认 `thinking_level` → 不发送**（唯一实现
`settings::thinking_plan_for`）。会话级覆盖存 settings 键 `session_thinking`（JSON 对象，
与 `session_models` 同形式）。**队友会话没条目时读时回落父会话**（`session_models` 与
`session_thinking` 同一回落，只回落一层、不写快照：父会话换了模型 / 等级，队友下一次调用
跟着变；`request_teammate` 写入的角色 `model` 属于子会话自己的显式绑定）。端点：

| 端点 | 说明 |
| --- | --- |
| `POST /api/sessions/:id/thinking` | 请求体 `{level}`：`off`…`max` 的标准名（带空白也归一）；空串 = 清除覆盖；未知值 400。返回 `{ok, level}` |

会话 DTO（`GET /api/sessions`）带 `thinking_level` 字段（null = 未覆盖）。chip 显示
`⚡ 模型名 · 思考 <等级> ▾`；弹窗里点圆点即写会话覆盖，有覆盖时出现「跟随默认」按钮清除。
会话删除（连同随它级联删掉的子会话）/ 队友回收 / 启动维护兜底回收都会清理 `session_thinking`
与 `session_models` 的残留条目（删父会话时子会话的条目由 `delete_session` 即时剔除）。

> **2026-12 前端重写后**：旧树的顶栏模型下拉、「跟随默认（<默认模型名>）」后缀、失效模型的告警色标记
> 均已随重写删除（当前 `ModelMenu.tsx` 只列模型名与上游 id；后端 `resolve_model` 静默跳过失效模型的口径仍成立）。
> 模型是**整会话**属性，当前放在输入区 chip 而非设置页（设置 → 模型的全局默认 `llm_active` 影响所有会话）。

> **外观入口**（2026-12 前端重写后）：设置 → 通用 → 「外观」提供主题（深色 / 浅色 / 夜间 / VS Code 深 / VS Code 浅 / Darcula / Solarized 浅）、工具行密度
> 与正文字号滑块（90%–125%），全部存本机 `localStorage`（键 `coder.theme` / `coder.density` / `coder.fontScale`，
> 见 `frontend/src/app/prefs.ts`），不走 `PUT /api/settings`；没有旧树的独立「界面缩放」控件与 URL 锚点。

运行中的任务**从下一个工具轮起**改用新模型，并同步刷新系统提示词里那段自述事实；同一个工具轮内不换。
因此 `vision`（能否读图）、上下文窗口（压缩阈值）、最大输出与思考档位都随之切换——下一轮起才拿得到
图片，或反过来开始拿不到。轮内已发出的工具调用照常跑完，不被打断。模型未变时系统提示词逐字节不变
（上游前缀缓存不受影响）。

### 1.1.3 模型编辑界面：端点分组 + 一张表单（改完就落盘）

> **当前前端（2026-12 重写后，2026-12-27 补全）的实际界面**：`frontend/src/features/settings/sections/Models.tsx` 是模型列表视图：顶部「当前默认模型」摘要 + 「全局默认思考等级」下拉 + **用途绑定**（主对话 / 会话标题 / 指令优化：显示实际生效、来源与失效 problems，后两项可下拉绑定 `llm_title_model` / `llm_polish_model`），接着是**自动同步**（`ModelSync.tsx`：同步间隔、已同步/已忽略计数、与上游不一致的字段对照与「按上游 / 全部按上游」、「同步本机网关」、`全部恢复` 忽略项），再往下是模型行（名称 / 徽标（默认、视觉、思考 <等级>、思考降级、自动同步）/ 元信息 / 「被引用」用途 / 行内操作：设为默认、编辑、删除）与「＋ 添加模型」；编辑在弹窗 `ModelForm.tsx`（名称 / 上游 Model ID / Base URL / API key / 上下文窗口 / 输出上限 / 视觉，以及「思考配置（可选）」：思考等级、思考参数格式、reasoning_effort 发送策略、支持的思考等级 `thinking_map`，模型在降级名单里时给出提示）。
> 下文关于端点分组 / 勾选组 / 失效引用等段落是设计背景说明；当前界面提供等价的列表视图与下拉/行内操作（见上），后端设置键与端点按下文/代码。
> 会话级模型切换在输入区右侧的 chip（`frontend/src/features/chat/ModelMenu.tsx`，`⚡ 模型名 思考 <等级> ▾`）打开的弹层：
> 分段标签「默认（自动同步）/ 自定义（手工添加）」→ 紧凑单行列表（「跟随默认」在默认标签首行，当前项高亮，行尾显示默认/✓）
> → 悬停/聚焦一行在左侧弹出详情卡（名称、提供商 `OpenAI Compatible · host`、思考等级徽章 + 圆点滑轨）→ 底栏「⚙ 模型管理」（直接打开设置→模型）。
> 思考等级写会话级覆盖（`POST /api/sessions/:id/thinking`，带「跟随默认」清除）；Esc 或点外部关闭，只作用当前会话。
> 参考图里的「错峰折扣倒计时」条后端无对应数据，未实现（不做假）。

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

**当前前端（2026-12-27 补全后）**：`Models.tsx` 的设为默认、删除、用途绑定、同步间隔、按上游等行内操作逐项 `PUT /api/settings` 后重拉；模型编辑弹窗（`ModelForm`）有显式「保存」一次性写回。设置 → 通用包含外观（本地浏览器偏好）与行为参数：提问超时、持久目标开关 / 默认轮次 / token 预算、全局技能目录（带系统文件夹浏览 `POST /api/pick-workspace`）以及局域网开关 / 口令复制 / 重新生成。
落盘时机与理由见 `.coder/memory/前端总览.md` 与 `.coder/memory/前端实现要点.md`。
- 三个辅助调用（标题 `title.rs`、指令优化 `polish.rs`、上下文压缩摘要 `engine/agent/compaction.rs`）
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
   `configured: false` 的占位行。上下文 / 输出多个位置依次看（取第一个 > 0）：
   上下文 = `context_length` / `top_provider.context_length` / `max_input_tokens`（LiteLLM 别名）/
   `manifold.max_context`；输出 = `max_completion_tokens` / `top_provider.max_completion_tokens` /
   `max_output_tokens`（LiteLLM 别名）/ `manifold.max_output`。图片能力优先看顶层
   `supports_vision`，缺失时退回 `architecture.input_modalities` 含 `image`。本机网关实测
   75 条里 53 条满足（2026-12-27），其余是占位行；`skipped[]` 逐条给出跳过原因。
5. **思考等级映射（`thinking_levels` / `thinking_level_map`，2026-12-27 起顶层给）**：
   新发现的条目把自己的 `thinking_map` 拷成白名单与取值（如 `off=none,low,high,max`）：
   `thinking_levels` 定可选等级，`thinking_level_map` 给「等级 → 上游 effort 值」
   （`null` = 隐藏该等级）；与等级名相同的值省略 `=值`。两处都没有 → 留空（= 未声明 =
   coder 默认集合），上游没给思考元数据不等于不支持思考。它属于**生效字段**：只在新增条目时
   采用上游值，已有条目由「只补不覆盖」保留用户改过的设置，也不进 `synced` 基线。
6. **key 不进前端**：请求由服务端发出（本机网关的 key 是后端常量）。浏览器直连会把凭据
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
> 模型字段名集合以 `crates/app/src/config/settings/mod.rs::ModelCfg` 为准。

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

中断后的补救在 `engine::agent::stream_round`，按**已收到多少内容**分两种（两者都记 `RecoveryBudget` 的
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
system 消息 = 六个 minijinja 模板片段（prompt::builtin::SYSTEM_PARTS；生产逐段渲染 render_with_sections，
               SYSTEM_TEMPLATE 是同一批字面量的整份拼法、测试对拍用）把**六个标签**装配而成
├─ <base>          内置基础规则 BaseSystemRules（rules/builtin/base/*.md）：记忆系统 /
│                  全局规则引擎 / AGENTS.md 解析 / 子代理标准 / 工具协议 / 执行纪律。
│                  **先于角色，任何角色都在场，项目与角色都不能覆盖**
├─ <role>          内置 DEFAULT_ROLE（Coder 身份，正文住 prompt/builtin/Default.md）；可被
│                  角色文件（`<数据目录>/Agents/<id>.md`）替换（**只换这一段**）
├─ <rules>         AGENTS.md（根全量 + 子树按需命中）+ 全局规则（`<数据目录>/rules/*.md`，
│                  本机所有工作区共用；工作区同名整体覆盖它）+ 工作区规则里
│                  `alwaysApply: true` 与命中 `globs` 的正文（其余只列介绍行）
│                  + 末尾的规则与记忆**机制说明**（内部变量 `{{ mechanism }}`）
├─ <memory>        记忆库介绍行（取 frontmatter 的 description；正文按需 read_file）
├─ <capabilities>  可用知识库清单 + 可按需加载的 MCP server 清单 + 可派发角色清单 +
│                  可用命令清单（**只有清单**，正文按需 use_skill / mcp_reconnect）
└─ <env>           工作目录 + OS/ARCH + 本轮模型
```

早先的两个变量已先后下沉，**不要再按旧名去找**：`engineering_facts`（路径 / 端口 / 库名 / 编码口径）
已回到代码与记忆（`.coder/memory/`）；`mechanism_facts`（规则与记忆怎么工作）先下沉成文档，
后并入规则系统，**2026-12 宿主规则层整层删除后搬回内部变量**：源在
`crates/app/src/prompt/builtin/mechanism.md`，经 `{{ mechanism }}` 进 `<rules>` 段末尾，不落盘、
不作为规则文件。`<index>` 标签随之删除，**不要按旧名去找那一段**。

`.coder/append_system.md` 存在且非空时经同一套变量渲染后作为**最后一个非空段**追加。



- **上下文段**分两类，生命周期不同（`crates/app/src/prompt/system.rs` 只提供 `Section` 与
  `render_sections`，具体段落由装配点 `engine::agent::system_assembly` 给出）：
  - **每轮进 `<capabilities>`**：**可用知识库清单** + **可按需加载的 MCP 服务器清单** +
    **可派发角色清单** + **可用命令清单**（`capabilities_text`）。它们回答「有什么可加载 /
    可派」，第 5 轮同样需要，只发一次会让模型回头翻历史。
  - **首轮 user 消息**（落库 `kind='context'`，只在首轮发一次）：**工作区目录不存在提示**
    （`build_initial_context`）。正常会话里它为空串，于是这条消息整个不发。
  曾经的「MCP 连接状态 / 工具插件 / 工作区记忆」等旧上下文段已整份移除。
  MCP 清单（2026-10-11 新增）只列「已启用且当前未连接」的 server，是 `lazy` 按需加载的入口：
  它的工具不预先下发，模型据此调 `mcp_reconnect` 取用。`mcp_reconnect` 真的可用
  （工作区不存在时把它当写类工具拒掉，判据走 `Pipeline`）且角色的 `ToolPolicy` 允许它，
  两处都过才注入。
  命令清单段同理有两道门：**本轮那份指令模板里出现过 `use_command`**
  （指令模板 = 角色正文 + `.coder/append_system.md` 追加段，两段都是未渲染的原文）
  且该工具真的可用。判据读**指令模板**、不读渲染后的
  system——后者含共享的项目上下文，工作区里任何一句提到 `use_command` 都会误点亮这道门（实测过）。
  见 §5.5。
- 工作区根目录清单**不在文字段里**：注入为一次 `list_dir` 的**工具调用 + 结果**（落库
  `kind='workspace_files'`，只在首轮注入一次），详见 §5.4。
- `CONTEXT_BUDGET_CHARS` / `Priority` 的超预算整段丢弃已删除：动态上下文逐段全保留，
  顺序恒为登记顺序。旧口径是「`CONTEXT_BUDGET_CHARS = 0`（默认不限）时不裁剪」，代码里
  从未设过非零值，保留它只会让「长度可以拒绝内容」这条路径继续存在。

#### 1.4.1 内置系统指令（代码常量）

内置正文主要是 `crates/app/src/prompt/builtin.rs` 里的**常量**（`DEFAULT_ROLE` / `MECHANISM` / `SYSTEM_PARTS` /
`SYSTEM_TEMPLATE`）与 `crates/app/src/prompt/rules/builtin.rs` 的 `BASE_SYSTEM_RULES`；身份正文经 `include_str!` 取自同目录的
`prompt/builtin/Default.md`（2026-11-29 整份移植 Pi 指令），不落盘副本、不参与规则层叠：

| 常量 / 文件 | 用途 |
| --- | --- |
| `BASE_SYSTEM_RULES` | 内置基础规则（`rules/builtin/base/*.md`）：记忆系统 / 全局规则引擎 / `AGENTS.md` 解析 / 子代理文件标准 / 工具调用规范 / 执行纪律。进 system 的 `base` 段，**先于角色，任何角色都在场**；只留跨工作区恒成立的红线与协议，人群/仓库专属细则住全局规则（`<数据目录>/rules/*.md`） |
| `DEFAULT_ROLE` | 主 agent 的身份：短开篇 + `Default.md`（项目/角色文件可只替换这一段） |
| `prompt/builtin/Default.md` | Coder 身份正文（人格 / 工程准则：最小修改、可维护性、改完主动验证 / 角色锚定） |
| `MECHANISM` | 规则与记忆的机制说明（`prompt/builtin/mechanism.md`）：规则四档、同名覆盖、写在哪一层、记忆 / 知识库 / 命令 frontmatter 键、追加段 |
| `SYSTEM_PARTS` / `SYSTEM_TEMPLATE` | 六个标签的模板片段（生产逐段渲染 `render_with_sections` 并报各段字符数）；`SYSTEM_TEMPLATE` 是同一批字面量的整份拼法（测试对拍） |

\* `DEFAULT_INSTRUCTIONS`（内置行为契约）**已于 2026-11-20 整段删除**，随 `<instructions>` 标签一起。
行为要求现在住 `AGENTS.md` / `.coder/rules/` / `rules/builtin/base/` / 工具 `description`。

**优先级**：内置基础规则 > 项目 `AGENTS.md` / `.coder/rules/` > 角色专属指令。
项目规则可以把基础规则具体化，但不能放宽安全红线与工具协议；角色只改工作方式与交付风格。

**宿主规则层已删除（`crates/common/build-in-rules/` 下的 11 份 `coder-*.md`，2026-12 整层移除）**：
行为条款搬到 `rules/builtin/base/`，机制说明搬成 `MECHANISM`；`common` 的 rust-embed 内嵌与
`prompt::rules::host` 释放模块已删除。旧版本的磁盘副本不做清理或兼容。

内置正文**不参与规则层叠**、不与用户规则同名冲突、也不可通过文件覆盖（只能改代码）。
单个工具的使用规则不在这些常量里，而在该工具的 `description`（随请求 `tools` 字段下发）。

**机制事实的载体搬了三次**（同一个东西，不是三份）：2026-11-19 它是常量 `MECHANISM_FACTS`；
随后下沉成独立说明文件、并入规则系统成为宿主规则；**2026-12 宿主规则层删除后回到内部变量
`MECHANISM`**（`prompt/builtin/mechanism.md`，经 `{{ mechanism }}` 每轮进 `<rules>`）。
当初把它从 system 里拿掉的理由是「一千多字符并不是每轮都需要」；现在它回来了，因为
**规则与记忆的用法一旦不在场，模型会反复问同一件事**（能写哪些 frontmatter 键、放哪一层），
而那比一千多字符贵。

> 2026-10-23 之前它们是 `crates/app/resources/{prompt,rules}/*.md`，其中 `how-to-write-agent`
> 一份正文不在提示词里、靠启动时落盘到 `<数据目录>/builtin-rules/` 供模型按路径读取。
> 该目录与整套落盘/覆盖机制已删除（旧副本清理动作 `purge_legacy_builtin_rules` 也已删除，不再兼容旧副本）。

- **改文案 = 改常量**：`cargo` 跟踪 `prompt/builtin.rs` 与 `Default.md`（`include_str!`），改动自动触发重编，
  不存在「改了 md 忘了重建」；但**没重新构建部署就等于没改**（用户在跑旧二进制）。
- **工具专属规则下沉到工具 `description`**：`todo_write` / `finish_task` /
  `run_command` 等的专属纪律写在各自 `ToolDef.description`（随请求 `tools` 字段原生下发）。
- 契约由测试守（`prompt::builtin::tests` / `prompt::render::tests`）：内置正文**非空、无反斜杠、
  无时间词**；模板必须引用全部内置变量（漏一个 = 那段正文写了却不下发）；模板写坏时退回固定拼接；
  空变量不留空行；身份段不得出现 `【…】` 段头引用；`Default.md` 不得残留上游名字 `Pi`；
  拆出/并入的条款必须真的随版本下发，且不得再引用不存在的载体；
  载体说明里不得出现本仓不存在的名字（`.Pi/memory` / `INDEX.md`）。
  跨载体重复当前无机械门禁（原 `frontend/gates/instructionDedup.test.mjs` 已随旧树删除）；
  通用行为只住 `AGENTS.md` / `.coder/rules/`，别处不复述同一句。
- 体积**不设上限**（2026-11 操作者要求整族删除）：system 全长 /
  alwaysApply 规则合计 / `AGENTS.md` / 记忆索引体量四条棘轮已删除（原 `contextBudget.test.mjs`
  随旧树删除），`prompt::rules::collect` 不再截断正文，上下文段渲染（`prompt::system::render_sections`）
  不再因超预算丢弃段。
  记忆**条数无上限**（`MAX_MEMORY_ITEMS` 已删）；每条写 `description` 是索引行的检索键
  （缺了回退正文首行，空正文才显式标「（无 description，按需自行判断）」；没有强制门禁）；
  名称 / 描述 / 摘要按字符截断只是单条索引槽宽。
- **身份与基础规则分家**：`DEFAULT_ROLE` 只承载 Coder 人格与工程准则；
  执行纪律、安全边界、记忆 / 规则 / 子代理 / 工具协议住在 `prompt/rules/builtin/base/`
  （`BASE_SYSTEM_RULES`，进 `base` 段，先于角色）。
  工作区级行为要求进 `AGENTS.md` / `.coder/rules/`（`DEFAULT_INSTRUCTIONS` 已于 2026-11-20 整段删除）。
  客观事实（路径 / 端口 / 库名 / 编码口径）以代码与实测为准，不写进提示词；
  其中**规则与记忆这两套机制怎么用**住 `MECHANISM`（`prompt/builtin/mechanism.md`）。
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
| 开启局域网 | 服务端设置 `lan_enabled=1`（`PUT /api/settings`；设置 → 通用「允许局域网访问」开关），绑定 `0.0.0.0:7610` |
| 生效方式 | **即时**（最迟 2 秒内换监听器，无需重启）；同时自动同步 Windows 防火墙入站规则 |
| 非本机访问 | 默认必须出示**访问口令**（见下）；显式关闭 `lan_auth_enabled` 后免口令（见下行） |
| 关闭访问口令（显式） | 设置 → 通用「要求访问口令」开关 / `PUT /api/settings` 的 `lan_auth_enabled: false`（settings 键 `lan_auth_enabled="0"`）。**缺省为 true（要求口令）**，仅显式关闭才放行；即时生效（鉴权门每请求读该键），读库失败仍按需要口令处理（fail-closed）。关闭后同网段任何设备无需凭据即可调用全部 API 并执行命令 |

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
服务器进程身份执行任意命令的。因此默认**所有非回环来源**都必须先出示口令（除非显式关闭
`lan_auth_enabled`，见上表：仅操作者明确要求「局域网无鉴权」时才关，缺省保持口令）：

- 口令在**进程启动时**生成并写入 `settings.lan_token`（32 位十六进制，系统 CSPRNG），
  重启后保持不变。
- 查看/复制/重新生成：设置 → 通用 的「局域网访问」块展示 `lan_urls` 与 `lan_token`（含开关 `lan_enabled`、口令开关 `lan_auth_enabled`、复制口令、重新生成按钮 → `POST /api/auth/rotate`；重新生成会提示其它设备下线）。复制走 Clipboard API，非安全上下文回落 `execCommand`。
- 提交方式二选一：
  - 浏览器：首次会被挡住，界面弹出口令输入框 → `POST /api/auth` → 下发
    `coder_session` 会话 Cookie（此后自动携带，`EventSource` 也生效）。
  - 脚本 / API 客户端：`Authorization: Bearer <口令>`。

```bash
# 从另一台设备调用 API
curl -H "Authorization: Bearer <口令>" http://192.168.1.5:7610/api/sessions
```

#### 局域网地址

设置 → 通用 的「局域网访问」块列出 `settings.lan_urls` 里的地址与口令，供手机 / 其它设备手输。
当前前端**没有二维码**，也不支持 URL 哈希（`#t=`）自动登录；口令只能手输，或脚本用
`Authorization: Bearer <口令>`。

- 口令门（`frontend/src/app/Gate.tsx`）**覆盖整个界面**而不是在各处显示「加载失败」：
  任一 API 401 都只在 `api/client.ts` 一处广播，调用点不各自分支。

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
3. 被裁掉的早期消息**原样回放**（`SummarizationInput::new`：`[原 system, 被压缩区域消息, 末尾带 SUMMARY_PROMPT 的 user 消息]`——不序列化成标注文本，为的是共享上游前缀缓存），由 LLM 按 `SUMMARY_PROMPT` 的 **8 节**结构（Primary Request and Intent / Key Technical Concepts / Files and Code / Errors and Fixes / Pending Jobs / Current Work / Next Step / Critical Context）生成检查点；
4. 新消息序列 = `[system, 摘要消息, 保留的近期组]`；
5. 极端情况兜底：摘要后仍超预算时，执行一次无 LLM 硬裁剪保证确定上界。

**摘要持久化**：压缩成功后，摘要以 `role="summary"` 的消息入库（`content` 为紧凑 JSON）：

```json
{"summary": "……", "checkpoint": "……（历史重建用的全文）", "tokens_before": 52000, "tokens_after": 21000, "dropped_count": 37}
```

五个字段**一个都不能少**，其中 `checkpoint` 是历史重建**唯一读取**的那个：
`engine::agent::parse_summary_message` 只取 `content.checkpoint`，缺它就是 `None`（该行不进上下文），
`summary` 只用于 UI 展示。字段集只在 `engine::agent::compaction::checkpoint_envelope` 一处定义，
当前无独立门禁（原 `compactContract.test.mjs` 已删），改字段时同步 `parse_summary_message`。

历史重建（新开请求/刷新页面后再对话）时，`role="summary"` 的消息被解析回摘要 user 消息，置于最前、紧跟 system。

**降级**：摘要 LLM 调用失败时，自动降级为 `trim_hard` 硬裁剪（无 LLM，按窗口预算 `context_window × 3/4` 直接丢弃早期消息，同样保持消息组完整），并记录 warn 日志。

### 2.3 溢出自恢复

上游返回 `400` 且报文命中溢出关键词（"context length"、"maximum context" 等）时分类为 `LlmError::Overflow`；流式中断错误同样处理。
**溢出/限流判据用未加 `"{status}: "` 前缀的脱敏正文**：`Throttling Error:` / `Service Unavailable:`
这类带前缀的 400 必须落 `RateLimit`，前缀会破坏 `says_rate_limit` 的 `starts_with` 排除而误触发压缩/硬裁剪。

1. **强制压缩**（忽略阈值判断）；
2. 压缩成功 → 摘要入库、用压缩后的消息**重试本轮调用**；压缩失败 → 硬裁剪后重试；
3. 整轮对话内**仅重试一次**（配额标记 `RecoveryBudget::compact_used`），再次失败则向前端发送 error 事件并终止。

> 注意：**流式响应不完整**（`LlmError::Incomplete`）**不走压缩**（见 §1.3）。
> 它要么重发（无输出时）要么续写（有半截输出时），压缩既无助于传输层故障、还会改历史。

**恢复动作按错误分类分三档**（`LlmError::recovery()`，`engine::agent::try_recover` 的唯一判据）：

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
> `engine::agent::tests::非溢出错误只报错不动上下文`（把实现改回无条件压缩，该用例会红）。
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

**五条边界**（实现：`engine/agent/manual_compaction.rs`，护栏：`engine::agent::tests` 里 14 条 `手动压缩*/压不动*/空会话*/读库失败*/预览*/摘要不缩小*/摘要调用超时*/有任务在跑*/未配置模型*/会话不存在*/同一会话不会同时压两份*/压缩进行中不推进排队任务*/压缩进行中发送消息*/`）：

| 边界 | 为什么 | 被改坏会怎样 |
| --- | --- | --- |
| 会话有活跃任务时**直接拒绝**（`Err`，不是排队） | agent 手里握着一份内存 `messages`/`msg_ids`，此刻在库里标记 superseded 会让内存与 DB 分叉 | 下一轮把已取代的行又发给模型：历史凭空复活 |
| 压不动时返回 `compacted=false` + 原因，**不降级硬裁剪** | 自动路径「压不动就硬裁剪」是对的（它必须继续发请求）；手动路径照搬就成了「用户点一下按钮，早期对话被无声删掉」 | 丢数据，而且界面显示「已压缩」 |
| 摘要调用失败时**一条都不改库** | `apply_compaction` 是单事务；半途而废（历史已标记、摘要没写进去）等于直接丢历史 | 用户以为压好了，实际上下文永久变短且摘要缺失 |
| **整条链路有总时限**（`COMPACT_DEADLINE_SECS = 120`，硬墙包住含重试的整笔摘要调用） | 下层只有「单请求 300s」管不住重试累计量；而这是用户在界面上等着的一次点击，必须有确定上界 | 请求吊在重试阶梯上，前端先到期 → 用户被送去重启一个正常的进程，且这次压缩整份作废 |
| 压缩进行中**会话持闸门**（`state.compacting`，`platform::compaction_gate`）：新消息（`/api/chat`）**等压完再建 run**，排队任务（`promote_queued_run`）延后到压完再出队；同一会话不并发压两份 | 压缩落库前的活跃复检要求会话里没有别的 run（否则内存与库分叉）；若放行，用户在压缩途中发一句话就把这次压缩放弃掉（「本次压缩已放弃（历史未被改动）」） | 用户看到「我点了压缩，随手发一条，压缩就没了」；消息也不在压缩后的上下文上跑 |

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
`api/routes/settings.rs::compact_error_status`（用例直接调它，避免守自己的副本），
后端总时限是 `COMPACT_DEADLINE_SECS = 120`。当前前端（2026-12 重写后）`api.compactNow` 未设显式超时
（旧树的 `COMPACT_TIMEOUT_MS = 150s` 与 `compactContract.test.mjs` 均已随重写删除）；
以后若重新给客户端超时，仍需遵守「客户端必须更晚到期」——否则先到期的是浏览器，
`fetch` 被 abort 后前端只能报「服务在期限内没有响应」，504 永远发不出去。

`est_tokens` 是**估算**（与 §2.1 同一口径、同一启发式），不是账单数字，所以界面明写「估算」；
写成真实值会让人拿它跟顶栏（真实 usage）对比，然后怀疑顶栏在骗人。
`context_window=0`（未配置/不限窗口）时 `auto_threshold_reached` **恒为 false**——
窗口未知就不得宣称「已到阈值」，否则用户以为不用手动压。没到阈值也**可以**手动压，
所以它是「状态说明」而不是「按钮启用条件」。

#### 前端（2026-12 前端重写后）

输入区工具栏上平铺的 `压缩上下文` chip（`frontend/src/features/chat/Composer.tsx` 的 `compact()`）；
`busy` 或任务运行中时禁用。点击先调用 `api.compactPreview`（`GET /api/sessions/:id/compact`）：
`active_run=true` 时直接提示有任务在运行并停止；否则在输入区上方显示估算读数（`est_tokens` /
`context_window` / `message_count`），再调用 `api.compactNow`（`POST /api/sessions/:id/compact`，未设显式超时）。
返回 `compacted=true` 时显示「已压缩 N 条」并重拉消息（`onRefetch`），`compacted=false` 时显示
「未压缩：<reason>」且不重拉；HTTP 失败显示错误原文。回执只是 `Composer` 组件本地状态。

**压缩期间发消息**：`提交` 仍可发（Enter 不因 `busy` 被拦），提交时若前端知道本次压缩在飞就在输入区上方写
「上下文压缩中：压缩完成后自动发送这条消息…」；真正让它等的是**服务端**（`/api/chat` 在
`agent::wait_compaction_idle` 上等，最长 `COMPACT_WAIT_LIMIT_SECS = 130s`）——跨标签页/另一台设备发来的
消息同样等，不靠前端自觉。等满仍在压 → 409 + 人话（`消息未发送`，前端不清空草稿）。

已补全的旧能力：

- **手动压缩预览**：`compact()` 里的 `compactPreview` 调用（见上）。
- **压缩后的历史按需读取（加载更早）**：`CheckpointRow`（`frontend/src/features/chat/Message.tsx`）带
  「加载更早的 N 条消息」按钮；`Chat.tsx` 维护 `loadedIds`，点击后才挂载 `useMessagesFull`
  （`api.messages(id, true)`，全量），由 `earlier.ts::earlierBatch` 按 `superseded_by === 检查点 id` 分批、
  `mergeEarlier` 插到所属检查点卡之前（去重并递归展开嵌套检查点），加载到位后把卡片滚到视口中央；
  读取失败显示原因与「重试」。
- **仍没有**：旧树的连点状态机 / 切会话归属（当前靠 `disabled={busy || running}` 与组件本地 `notice`）、
  检查点落地提示条与自动聚焦（当前只在加载更早后滚动到分界检查点）。

**`include_superseded` 口径**：`GET /api/sessions/:id/messages` 后端缺省为 `true`；前端
`api.messages(id, includeSuperseded = false)` **恒显式**传 `include_superseded`（默认 `false` 只看压缩点后的
可见集；点「加载更早」才以 `true` 取全量），不再依赖「省略参数」表达 false。

#### 后端 → 前端的两处通知

| 事件 / 行为 | 解决什么 |
| --- | --- |
| `context_injected`（`ChatEvent::ContextInjected`，带 `message_id`） | 「工作区上下文」卡运行期间不出现、只能 F5。那一行由 agent 在 `run_exec` 开头才落库，而消息列表是提交任务**之前**拿的快照——不发事件，客户端永远不知道库里多了一行 |
| 压缩成功后 `compacted` 事件（`api/sse.ts` 归约） | 触发重拉 `messages` 与 `sessions`；当前前端没有旧树的 `runActions.compact` 状态机，也没有 `mergeServerHistoryWithInflight`（`contextHistory.test.mjs` 已随旧树删除） |

当前前端收到 `context_injected` / `compacted` / `input_inserted` 都只在 `api/sse.ts` 里
`effects.push('refetch', 'sessions')`，由 `App.tsx` 的 `reloadToken` 直接重拉 `useMessages`；
不再有旧树的 `mergeServerHistoryWithInflight` 合并步骤。

反直觉的一条：**被取代的上下文段仍算「已注入」**。`has_context_message` 数的是全量
（含 `superseded_by` 非空的行）而不只可见行——一个会话一辈子只注入一条上下文段，
若只数可见行，压缩把那条取代掉之后就会「再注入一次」，用户在历史里看到两遍工作区上下文。

---



## 2.5 任务管理（任务历史 / 重试 / 后台任务）

### 前端入口（2026-12 前端重写后）

- **后台任务**：右栏（`frontend/src/features/panels/Aside.tsx` 的「后台任务（本会话）」块）轮询
  `GET /api/tasks?status=running&limit=10&session_id=<当前会话>`，只列出**当前会话名下**的运行中任务
  的首行命令、耗时与「终止」按钮（调 `POST /api/tasks/:id/cancel`）；`stats` 同口径。
  不传 `session_id` 的全局清单只住在设置 → 运行的「后台任务」面板。
- **任务历史 / 失败详情**：设置 → 运行（`frontend/src/features/settings/sections/Runtime.tsx`）新增「任务历史」
  面板：`GET /api/runs`（可按当前会话 / 全部会话与状态过滤，最多 50 条），显示 active / queued / active_entries
  计数与每条 run 的状态、正文摘要、时间、错误，活跃项可「取消」、终态项可「重试」，点正文打开对应会话。
  同页新增「后台任务」面板：`GET /api/tasks`（不带 `session_id` = 全局）列出全部状态后台任务（含 stdout/stderr 尾部与「已截断」、
  退出码、耗时、输出查看与「终止」）。
- **重试当前失败任务**：当前只在对话区 `Chat.tsx` 的任务错误提示上提供「重试」按钮
  （`POST /api/runs/:id/retry`，针对当前会话当前失败的 run）。
- 后台任务终态回注所属会话、在对话流里渲染成默认折叠卡片的**后端行为仍然存在**（口径见 §2.13 末段）。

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
| `/api/tasks` | GET | 后台任务清单。query：`status`、`limit`（默认 100，夹到 1–500）、`session_id`（只返回该会话名下任务，`stats` 同口径；不传 = 全局）。返回 `{ tasks, stats: { total, running }, durable: false, session_id }`（`session_id` 是过滤回显，未传为 null） |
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

- 每个会话只保留最近 **3** 张工具图片（`platform::db::TOOL_IMAGE_KEEP_LAST`）。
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
| **`residents.total` / `.omitted` / `.list`** | 常驻后台任务的**存活读数**（周期维护 / 定时任务到点检查 / MCP 热重载 / 插件热重载 / 局域网监听 / 模型周期同步）。每项：`{name, interval_secs, age_secs, panics, last_panic?, failed_rounds, last_failure?, stalled, last_round_ms}`。存在的理由：这些循环停摆时 HTTP 仍正常响应、`uptime_secs` 照样增长，磁盘却不再被回收、配置改了也不再生效——「活着但不可用」只能靠这条读数看出来。`panics > 0` = 至少有一轮**崩了**（已被自愈接住，原因看 `last_panic`）；`failed_rounds > 0` = 至少有一轮**跑了但没干成**（端口被占用、这一轮库空间回收不完整……原因看 `last_failure`）。两者分开记：前者是本仓缺陷（重启可能就好），后者是外部条件（重启修不好）。`stalled` = 已连续三倍间隔没**跑完一轮**（阈值 `resident::STALL_TICK_MULTIPLE`）；心跳取「跑完」而非「开始执行」，但**panic 轮不推进心跳**（持续 panic 的循环必须显示停摆），**失败轮推进心跳**（否则一次端口占用就会让 health 永久 503 并让看门狗无限重启）。任一 `stalled` 即降级为 `resident_stalled`。`last_round_ms` 只由成功轮次刷新。`omitted` 是超上限时的省略数（可能不为 0 时必须报出来，读数面板上“少一行”最容易骗人）。当前设置 → 运行 的「常驻任务」块展示 `residents.total` / `omitted`（「共 N 个，另有 M 个未列出」）与 `residents.list` 每行的 `name` / `age_secs` / `stalled`（标「正常」或「卡住」）、`failed_rounds`（>0 时显示「N 轮失败」）、`panics`（>0 时显示「N 次 panic」）；行的 `title` 与停摆告警条展示 `last_failure` / `last_panic`（`interval_secs` 与 `last_round_ms` 仍不展示）；旧树的完整读数面板已随 2026-12 重写删除 |
| **`mcp.failed_detail` / `plugins.failed_detail`** | 失败条目的 `[{name, error}]`（MCP 侧多一个 `kind`：`permanent` = 改配置才有用 / `transient` = 再等等），按名称有序，最多 20 条、原因截到 200 字符（末尾带 `…`）。计数只回答「坏了几个」，**名字才回答得了「坏的是哪一个」**——没有它就得去翻启动日志，而这条读数的存在意义正是不必翻日志。**外部能力连不上不再让 `status` 变 `degraded`，这里与「运行」面板的 MCP / 插件行就是它在健康读数里的唯一出口**。当前前端两处都展示 `failed_detail`：设置 → 运行（`frontend/src/features/settings/sections/Runtime.tsx`）在任一失败明细非空时列出「失败明细」区块（MCP 条带 `kind`（若有）与 `error`，插件条带 `name` 与 `error`）；右栏「运行」块（`frontend/src/features/panels/Aside.tsx`）的 MCP / 插件行显示 `connected/total` 与失败数，并在读数下方逐条列出两边的失败明细；旧树「存储与运行状态」卡片已随 2026-12 重写删除 |
| `runs.active_entries` | 内存活跃订阅数（长期上涨即 entry 未释放） |
| `runs.queued_total` | 全局待执行队列深度（队列堆积的唯一全局信号） |
| `messages.total` / `.superseded` | 消息行数 / 其中被压缩取代的行数（替换语义，只增不减） |
| `messages.bytes` | 正文与工具结果的字符数合计，**不含图片** |
| **`messages.images_bytes`** | 图片 base64 的字符数合计（见 §2.6）。必须与 `bytes` 分开看 |
| **`llm.last_call` / `llm.age_secs`** | 最近一次**已结束**的 LLM 调用：`{at_unix_ms, ok, mode, model, attempts, error}`；`null` = 本次进程还没调用过（界面显示 `—`，不得显示成成功或失败）。`mode` 取 `chat`（非流式整次）或 `stream_setup`（**仅**流式建立阶段——正文失败发生在返回通道里，建立成功不等于整轮成功，所以界面写「已连通」）。`attempts` 是**实际发出的请求数**，重试过几次一眼可见。**这条读数不参与 `status` 判定**：它是历史事实，只会被下一次成功盖掉，接进降级判据会让页面在上游早已恢复之后仍长期报红。护栏：`health::tests::最近一次LLM调用进读数但不影响status`。为什么不做主动探测：实测上游 chat 连续报错时 `GET /v1/models` 仍返回 200，探测等于把红说成绿 |
| **`frontend_build`** | 后端**编译期**的构建标识（`build.rs` 写入的 `CODER_BUILD`）。当前前端只是原样显示：顶栏徽标显示页面里的 `__BUILD__`（`frontend/src/app/App.tsx`），设置 → 运行 的「前端构建」显示后端 `frontend_build`（`Runtime.tsx`）；没有旧树的「与 `__BUILD__` 比对 / 不一致才提示」逻辑 |
| `db.main_bytes` / `.wal_bytes` / `.wal_dominant` | 物理占用；回收会让它回落，所以容量趋势要看上面两个逻辑读数 |
| **`logging`** | 日志落盘状态：`{disk_ok, degraded_since_ms, failed_writes, reopens, retry_after_secs}`。`disk_ok: false` = 当前**没有可写的日志文件**（目录建不出来 / 文件被别的程序独占 / 目录只读 / 写失败或跨天轮转打开新文件失败后正在退避重试），此时日志只剩 stdout——**看门狗拉起的进程 stdout 无处可去，降级期间日志会全丢**。没有这条读数，「日志里查不到原因」与「事故根本没留下日志」就无法区分。<br>`reopens` 单调增长，是自愈真的发生过的证据（实现每 `retry_after_secs` 重开一次，跨天轮转成功同样计一次）。**不参与 `status`**：日志丢了进程仍然可用，重启也修不好一个被占用的文件 |
| **`pake`** / **`notify`** | **已移除**（2026-12 整份删除桌面通知与桌面壳联动子系统）：两者都不参与 `status` 判定，删后没有降级码变化 |

`status: "degraded"` 只意味着**进程自身不可用**（数据面故障 / 常驻维护停摆），
逐条成因看 `degraded_because`；外部工具（MCP / 插件）连不上**不影响**它。

⚠️ 降级时该端点返回 **HTTP 503**（给外部 watchdog 探测用），但**响应体仍是完整读数**。
消费它的代码不能按「非 2xx 即失败」处理，否则恰恰在服务器最不正常的时候什么都看不到
——当前前端 `api/client.ts` 用通用的 `okStatuses` 放行这一档：`api.health()` 调 `get<Health>('/api/health', { okStatuses: [503] })`，503 的响应体按成功读数解析；500/504 等未放行状态码与非 health 端点的 503 仍抛 `ApiError`（401 照常派发口令事件）。门禁 `frontend/gates/health.test.mjs` 直接 import 真实 `client.ts` + `fetch` 桩钉住这四条。

当前前端：设置 → 运行（`Runtime.tsx`）展示 `status` 与降级原因码（`degraded_because` 翻成中文标签、未知码原样显示）、版本 / 前端构建 / 运行时长 / 内存 / 数据库（main_bytes、schema 版本、完整性校验）/ 消息（条数、图片字节）/ 任务（活跃 / 排队 / 后台运行数），`mcp.failed_detail` / `plugins.failed_detail` 的「失败明细」，以及「常驻任务」（total / omitted 与列表的 name / age_secs / stalled / failed_rounds / panics，停摆项附 last_failure / last_panic）；右栏「运行」块（`Aside.tsx`）展示 `status` 降级条与原因码、连接 / 运行中 / 排队 / MCP / 插件（connected/total 与失败数，并逐条列出 failed_detail）/ 库 / 内存 / 构建 / 启动，`health.error` 存在时标题与正文都走错误态（优先于上一次成功的旧读数）；旧树的完整健康读数表、任务历史与后台任务面板已随 2026-12 重写删除（后台任务现只在右栏列出运行中项，见 §2.5）。
---



## 2.9 单系统提示词（角色 + `.coder/append_system.md`）

主 agent **只有一条 system 装配路径**；身份可以选，内置模式池随版本发布（旧的成员子会话 / `team_*` 编排仍是删除状态；`request_teammate` 是**独立会话**的队友分发，不是旧成员子会话编排）：

1. system 由 minijinja 模板片段（`prompt::builtin::SYSTEM_PARTS`，生产走 `render_with_sections`；
   `SYSTEM_TEMPLATE` 是同一批字面量的整份拼法）把**六个标签**装配而成：
   `base` / `role` / `rules` / `memory` / `capabilities` / `env`。
   `base` 是内置基础规则 `BaseSystemRules`，先于角色下发，角色文件替换不到它。
   每个变量住哪、为什么这么分，见 `docs/DESIGN-system-instruction.md`。
2. **身份来源按这条链选一个**（`identity::load`，命中即停）：

   | 优先级 | 来源 | `role_source` 显示 |
   | --- | --- | --- |
   | 1 | 会话绑定的角色（`<数据目录>/Agents/<id>.md`，按会话锁定） | `角色 <id>` |
   | 2 | 全局默认角色（同一目录，`agent_role` 设置） | `角色 <id>` |
   | 3 | 内置 Default（`prompt::builtin::DEFAULT_ROLE`，正文住 `prompt/builtin/Default.md`；id 与显示名都是 `coder` / `Coder`） | `内置 Coder` |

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

**角色 / 模式**：一个角色 = `<数据目录>/Agents/` 下的一份 `.md`（文件名即 id）。
正文整份替换 `role`。放进去下一次装配即生效，没有热重载也不需要重启。
Zoo-Code `customModes` YAML 载体与导入/导出/删除端点已整份删除（2026-12 操作者要求）：
`.yaml` / `.yml` 不再被装载；角色的增删改直接编辑该目录下的 `.md` 文件。

**`<数据目录>/Agents/example.md` 只作示例参考，不是角色**：不作为角色装载（`list()` / `find("example")` / `selectable_id("example")` / `/api/agents` 都不认它，stem 为 `example` 且大小写不敏感一律跳过），每次进程启动用内置 `EXAMPLE` 常量无条件覆盖为最新骨架。要新建角色时让模型先读它、复制为其他 `<id>.md` 再改，不要直接改 `example.md`。

**角色文件顶部元数据（frontmatter）**：`name` / `description` / `when_to_use` / `id` /
`tools` / `dispatchable` / `team_tools` / `model` / `allowed_mcp_servers`（最小 YAML 骨架见基础规则
`base/subagents.md`）。

- **`tools`**：能力组清单，取代旧键 `groups`（`groups` 不再解析，**不保留旧键兼容**）。
  取值 `read` / `edit` / `command` / `mcp` / `ask`；键缺省 = 不限制；显式 `tools:` / `tools: []` =
  **没有工作区工具**。未知能力组告警后忽略，不静默放行。
- **`dispatchable`**：缺省 **false**；只有显式 `true` 才可被 `request_teammate` 派成队友。
- **`team_tools`**：缺省 **false**；只有显式 `true` 才下发队友六工具（`request_teammate` /
  `assign_task` / `wait_teammate` / `get_teammate_transcript` / `list_teammates` /
  `dismiss_teammate`）。
- **`model`**（可选，队友专用）：模型列表里的名字，精确匹配（大小写敏感）且须可用（Base URL
  非空）。`request_teammate` 建子会话前校验，非法 / 停用直接失败并列出可用模型名；合法写进该
  子会话的 `session_models`。入口角色选模型的链路不读它。省略时队友会话读时回落父会话的
  `session_models`（父会话改了模型，队友下一次调用跟着变），再回落全局默认。
- **`id`**：可选；写了必须与文件名一致（不一致告警并跳过该文件）。
- **`allowed_mcp_servers` 按 server 精确过滤**（camelCase 别名 `allowedMcpServers` 也认）：
  缺键 = 全部允许；`[]` = 一个都不允许；
  `[github, fs]` = 只放行列出的 server。它同时作用于工具下发、能力清单里的 MCP 段、
  执行期调用与 `mcp_reconnect` 的目标；插件工具不受它影响。

**内置模式池**（随二进制发布，不可编辑，只剩 2 个）：

| id | 定位 | tools（能力组） | 入口（`entry`） | 可派发（`dispatchable`） | 队友工具（`team_tools`） |
| --- | --- | --- | --- | --- | --- |
| `coder` | 通用执行者（默认）：最小修改、改完主动验证 | read / edit / command / mcp / ask | **是**（唯一入口） | **否** | **是** |
| `general-purpose` | 子代理专用（缺省派发）：自包含工程任务按最小改动做完并自验 | read / edit / command / mcp | 否 | **是** | 否 |

   - `coder` 的正文就是内置 Coder（`Default.md` + Coder 开篇）；`general-purpose` 住
     `crates/app/src/prompt/builtin/roles/`（一角色一份 `.md`，文件名即 id），
     **格式与用户角色文件完全一致**——想改就复制到 `<数据目录>/Agents/` 下改个 id。
   - **领域专用角色不内置**：语言专项（AHK / Python）、提示词工程等角色不内置，
     用户可在 `<数据目录>/Agents/` 下按需添加（旧 id `ahk` / `python` / `code` / `full-auto` /
     `system-prompt-for-engineers` 不再是保留名额，同名 `.md` 可直接被装载）。
     内置池只保留 2 个通用角色（`coder` + `general-purpose`），与主流 agent 产品的精简内置池对齐。
   - **能力组只裁工作区能力与提问**：`read`（读文件 / 技能 / 命令定义）、`edit`（写 / 改文件）、
     `command`（执行命令与后台任务）、`mcp`（MCP / 插件 / `mcp_reconnect`），外加本仓的 `ask`（允许
     `ask_user_question`）。`finish_task` / `todo_write` / 目标这些宿主内在工具**永不裁剪**——
     只读角色仍要能结单；队友六工具由 `team_tools` 单独控制（不看 `tools`）。
     判据在 `roles::ToolPolicy`，**装配期与执行期共用**：不下发 + 幻觉调用也拒绝。
   - **`tools` 的空集必须区分两种含义**：键完全不写 = 不限制；显式 `tools:` / `tools: []` =
     **没有工作区工具**。只靠「数组为空」判断会把后者误读成「不限制」，
     `ToolPolicy` 靠 `tools_declared` 区分两者（API 字段 `tools_declared`）。旧键 `groups` 不再被解析。
   - **`ask` 是本仓扩展组**：要让角色可以提问，就在 `tools` 里显式加 `ask`；没有 `tools` 键时仍然
     不限制（含提问）。
   - **与内置 id 同名的用户文件会被忽略并告警**：内置 id 是回落与派发的锚点
     （`coder` / `general-purpose`）；已删除的 6 个旧内置 id（`ask` / `orchestrator` / `architect` /
     `debug` / `reviewer` / `researcher`）不再是保留名额，用户可用同名文件在 `Agents/` 下自行添加。
   - **没有解析层别名**：`prompt-engineer` 随领域角色一并删除；已删除角色需由用户
     在 `Agents/` 下按需重建。
   - **三套校验分开**：新建会话 / 全局默认只收**入口角色**（`roles::selectable_id`，
     传入非入口角色会返回 400 并说明它只能由 `request_teammate` 指定）；派发只收**可派发角色**
     （`roles::dispatchable`，判据是 frontmatter 的 `dispatchable`，缺省 false、只有显式 `true` 生效）；
     `roles::find` 回答「这个 id 存不存在」。三条**互不蕴含**：内置 `coder` 能选不能派，
     `general-purpose` 能派不能选；`request_teammate` 省略 `role` 时缺省派 `general-purpose`。
   - 用户放的 `.md` 都是入口角色（他写了它就是想能选到）。

   - `GET /api/agents?session_id=` 给清单（每行带 `entry` / `selectable` / `tools` / `tools_declared` /
     `team_tools`）、全局默认与本会话的 `session_selected` / `locked`；
     **带不存在的 `session_id` 回 404，读库失败回 500**
     （不得 200 默认角色）；
     `POST /api/agents/select` 带 `session_id` 改这一条会话，不带则改新会话的默认值；
     `GET /api/agents/:id/body` 取正文（含内置角色）。
     导入 / 导出 / 删除三端点（`POST /api/agents/import`、`GET /api/agents/:id/export`、
     `DELETE /api/agents/:id`）已随 YAML 载体一并删除：角色的增删改直接编辑
     `<数据目录>/Agents/` 下的 `.md` 文件，下一次读取即生效。
   - **前端入口（两处，判据共用 `frontend/src/features/chat/role-menu.ts` 一份）**：
     ① **输入区「◈ 角色：<名称>」chip**（`frontend/src/features/chat/RoleMenu.tsx`，与「会话模型」chip 同形态）
     打开向上展开的弹层：只列**入口角色**（`general-purpose` 这类非入口角色不出现），当前项高亮标「当前」，
     行尾显示受限徽标（无工作区工具 / 无 MCP）或「外部」；点一行即 `POST /api/agents/select`（带 `session_id`，
     只改这一条会话）。已锁定的会话里所有行不可点、头部写明「本会话已开始，角色已锁定」，chip 读数带「· 已锁定」；
     底栏「⚙ 角色管理」跳设置 → 角色。清单只在弹层打开时拉（`GET /api/agents?session_id=`），不做常驻轮询。
     ② **设置 → 角色**（`frontend/src/features/settings/sections/Agents.tsx`）：角色行提供
     「看正文」（`GET /api/agents/:id/body`）、「选用」（带会话）/ 已锁提示、
     **「设为默认」**（不带 `session_id`，改新会话的起步身份，与「选用」是两条互不影响的写入）；
     非入口角色标「仅派发」且不给「选用」按钮。导入 YAML / 导出 / 外部角色删除入口已删除。
     API 字段 `tools` / `tools_declared` 取代旧名 `groups` / `groups_declared`，另新增 `team_tools`。
   - **会话级且开口即锁**：首条 user 消息落库后切换返回 409——system 是请求的第一个 token，
     历史是在另一个身份下生成的。
   - 换角色只影响 `role`；规则 / 记忆 / 能力清单 / 环境照常注入，**没有东西能压过它**
     （工作区身份文件已删除）。**旧的成员子会话 / `team_*` 编排没有恢复**；当前有的是
     `request_teammate` 队友分发（独立会话 + 六个工具 + 名册，见 §6.1），由 `team_tools: true` 的
     角色使用（内置只有 `coder`）；`request_teammate` 省略 `role` 时缺省派 `general-purpose`。

> 2026-11-28 的删除把「角色」与「团队编排」一起移除了；2026-11-29 只恢复角色这一半。
> 2026-12-31 内置池收缩为 `coder` + `general-purpose` 两个（旧六个内置角色全删）。

## 2.10 旧的成员子会话与 `team_*` 编排（已移除）

2026-11-28 已整份删除：旧成员子会话、`team_*` 工具、验收轮、团队配置表与编排端点。
**当前不是「没有多角色协作」**：`request_teammate` / `assign_task` 等队友工具仍在（见 §6.1），
由角色 frontmatter 的 `team_tools: true` 决定谁能用（内置只有 `coder`）；
`request_teammate` 省略 `role` 时缺省派 `general-purpose`。它们建立在**独立会话**上，
不恢复旧的成员子会话树。角色选择仍是独立身份功能（§2.9），不等于编排。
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
2′. **手动重新生成**：后端 `POST /api/sessions/:id/title`（重算标题，不要求仍是默认标题）；
   当前前端顶栏会话标题旁有 `↻` 按钮（`frontend/src/app/App.tsx::regenerateTitle`），调用后重拉会话列表，
   失败在顶栏下方提示。原文仍取**第一条** user 正文（不取「最近在讲什么」）——否则同一会话在不同时间点
   会得到题材完全不同的标题。
   写入仍走 `rename_session_if_default(新值, 发起时的旧值)`：上游调用的几秒里用户又手改了一次，
   他的字不会被换掉。
3. 用户手动重命名：顶栏标题按钮点击弹出 `window.prompt('会话标题', …)` 调 `api.renameSession` 并重拉列表；
   侧栏会话行悬停六点菜单里的「重命名」同样走 `api.renameSession`（`frontend/src/features/sidebar/Sidebar.tsx`）。
   工作区别名：侧栏工作区分组头的 ✎ 打开行内输入框，写 `POST /api/workspaces/rename`，返回的权威 `names`
   直接覆盖分组标题（留空 = 清除别名回落目录名）；`GET /api/workspaces/names` 在侧栏加载。

手动标题走 `title::normalize_manual_title`：折叠空白（含换行）为单空格、去首尾、按 **Unicode
字符**截断到 60。它与清洗模型输出的 `clean_title` 故意不同 —— 剥引号、剥 Markdown 前缀、
去末尾句号是治模型的习惯性赘余，用户手打的字符是他的原意，不该被改。

### 新建会话与空白工作区

侧栏导航的 `＋ 新的任务` 打开**网页内**工作区选择弹窗（`frontend/src/features/sidebar/WorkspacePicker.tsx`），
不再调用 `POST /api/pick-workspace` 打开系统文件夹对话框：

- 「已知工作区」快捷列表 = 置顶工作区 ∪ 会话列表里的 distinct `cwd`（按 `normCwd` 归一去重，与后端
  `normalize_workspace_path` 同口径：统一斜杠、去尾斜杠、忽略大小写）。
- 「浏览目录」走 `GET /api/dirs?path=` 逐层浏览：`↑ 上级`（`is_root` 时禁用）、「默认目录」、盘符快捷跳转、
  点击子目录进入（后端跳过隐藏目录与 `node_modules` / `target` / `dist` / `build` 等）。
- 「在此工作区新建会话」→ `POST /api/session` 创建并切过去；「新建空工作区」→ `POST /api/new-workspace`
  （在数据目录下建 `YYYYMMDD-xxxxxx` 目录）后直接建会话。失败原因在弹窗内联显示（不用 `window.alert`）。

侧栏各工作区分组头（文件夹图标 + 工作区名，悬停显示）提供置顶开关（`GET /api/pins` 读取、
`POST /api/pins/toggle` 切换并回填返回的 `pins`）与 `＋`（直接在该工作区新建会话，不必经过弹窗）；
所有工作区统一列在「工作区」标题下，置顶的排在最前，即使没有任何会话也常驻并显示「暂无会话」。
会话行悬停/聚焦显示六点菜单（重命名直接走 `/api/sessions/:id/rename`，永久删除两次点确认）。

侧栏顶栏提供侧栏收起/展开、浏览器历史后退/前进与菜单（设置）；「自动化」直接打开设置弹窗的定时分区，
「搜索」展开会话/工作区过滤框。宽屏侧栏收起后由主栏顶栏的同一面板图标展开，窄屏仍是覆盖抽屉。后端 `POST /api/pick-workspace` 路由保留但界面不再调用——`gates/routes.test.mjs` 的 EXEMPT
已登记该条（并在接上真实调用后移除了 `dirs` / `pins` / `pins/toggle` / `new-workspace` 四条豁免）。

### 改名不改变会话顺序

侧栏按 `sessions.updated_at DESC` 排（意思是「最近聊过」）。`rename_session` **只写 `title`**，
不刷新 `updated_at`：改名是改元数据，不是活动。否则「给一条三个月前的会话补个标题」会把整条
顶到列表最前 —— 用户什么也没做却看到列表重排。

---

## 2.12 提示音与「没在看」提醒（**已移除**，2026-12 前端重写）

> **现状**：2026-12 前端从零重写后，**提示音、标题未读徽标、侧栏未读完成圆点均已移除**；
> 当前 `frontend/src` 没有 `sound` / `unseen` / `Audio` / `data-unseen` / `coder:sound`
> 等实现，也没有 `frontend/public/` 静态素材，设置 → 通用里没有提示音开关或试听按钮。
> 不要按本节排查「为什么没响 / 为什么标题没徽标」——它们现在不会发生。

### 2026-12 前端重写后已移除

| 已移除的能力 | 原位置（均不在当前树） | 用户可感知后果 |
|---|---|---|
| 任务完成 / 提问提示音（`/cue-done.mp3`、`/cue-ask.mp3`） | `app/sound.ts`、`app/useAudioUnlock.ts`、`live/runCue.ts`、`state/live.ts` | 任务结束或模型提问时**不再发声**；设置 → 通用没有提示音开关、试听按钮，`localStorage` 的 `coder:sound` 不再读写 |
| 标题未读徽标 `(n)` | `state/unseen.ts`、`app/App.tsx` 的计数接线 | 页面标题现在是 `当前会话标题 · coder`（无会话时为 `coder`，见 `frontend/src/app/App.tsx`），**不判断人是否在看、不出现 `(n)`、不自动清零** |
| 侧栏「未查看完成结果」圆点（`data-unseen`） | `state/unseen.ts`、`features/sidebar/Sidebar.tsx` 的 `bySession` 接线 | 任务在后台结束不会再在侧栏留方点；打开会话也不会清任何未读计数 |
| 前台判定与后台轮询门控（`isForeground`、`watchActivation`、`refetchIntervalInBackground` 等） | `live/runWatch.ts`、`live/runEnd.ts`、`live/finalize.ts`、`state/query.ts` | 会话列表按固定 3s 轮询（`frontend/src/state/hooks.ts::useSessions`），没有基于「页面可见且窗口有焦点」的提醒判据 |
| 旧树测试（均不在当前树，当前 `npm test` 只跑 `frontend/gates/*.test.mjs`） | `src/app/sound.test.ts`、`src/live/runCue.test.ts`、`src/state/liveCue.test.ts`、`src/state/unseen.test.ts`、`src/live/runEnd.test.ts`、`src/live/runWatch.test.ts` | 无对应前端单测；重新实现时要连带重建契约测试 |

**当前前端仍保留的相关行为**（与上述提醒能力不是一回事）：

- 侧栏会话行的**运行状态 / 等待作答小圆点**仍在（`frontend/src/features/sidebar/Sidebar.tsx` 的 `rail__dot`）：
  `active_run.status` 为 `running` / `connecting` 时显示绿点（`.rail__dot--run`），
  `active_run.pending_ask` 为 `true` 时显示琥珀点（`.rail__dot--ask`，带光晕）。这是**当前状态标记**，
  不是未读计数，也不依赖人是否在看。
- 标题只反映当前会话标题（页面标题为 `当前会话标题 · coder`，无会话时为 `coder`，见 `frontend/src/app/App.tsx`），
  没有未读徽标，也没有 `(0)` 残留问题（因为不再有计数）。

### 后端仍然存在的支撑字段

提示音与未读提醒的后端支撑**没有跟着删掉**，仍可被其它客户端或将来前端使用：

- `GET /api/sessions` 的每个会话仍带 `active_run`；挂起中的提问由 `api/routes/sessions.rs`
  从进程内 `AskRegistry::pending_run_ids()` / `pending_ask_texts()` 补齐：
  `active_run.pending_ask: boolean`，以及挂起时的 `active_run.pending_ask_text`
  （第一个问题的正文，截到 120 字符）。当前前端只使用布尔字段画侧栏琥珀点，
  **不展示** `pending_ask_text`（类型在 `frontend/src/api/types.ts` 声明）。
- 后端没有通知端点（见下）；当前前端 `useSessions` 等也不再基于「前台/后台」做提醒轮询。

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

**用户可感知的后果**：人不在电脑前时，任务结束或模型提问**不再有任何主动提醒**——
没有提示音、没有系统通知、没有标题未读徽标、没有侧栏未读方点；只剩回到页面后自己看到的
当前界面状态（等待作答的会话仍有侧栏琥珀点，但那不会主动提醒你）。需要强提醒就自己盯
`GET /api/health` 或另装外部看门狗轮询 `/api/runs`。

**为什么不再做**：这条链路的输出是「一条系统通知」，而输入是三层平台耦合——未注册 AUMID 会让
Toast 静默消失（`Show()` 仍返回成功）、壳的默认安装路径要跟着 MSI 走、点击回调还要抢前台焦点。
维护成本落在「每次平台变化都要人肉复测」上，而它对任务本身零贡献。


---

## 2.13 运行中插入与排队（任务跑着的时候再输入）

会话忙时输入区并行给出两个动作，**语义不同、别互为替代**：

| 动作 | 键 | 语义 | 注入时机 |
| --- | --- | --- | --- |
| **插入** | `Ctrl+Enter`（按钮「插入」） | 加入**本次任务**（纠偏 / 补充信息） | 当前一轮 LLM 请求完成后的**轮边界**；模型正阻塞在等待类工具（`background_wait` / `wait_teammate`）时**立即打断该等待**，随即在轮边界注入 |
| **排队** | `Enter`（按钮「排队」） | 当作**另一条任务**，当前任务完成后自动开始 | 当前任务终态后 |

空闲时 `Enter` = 发送（忙碌时才变成排队）。

**两档状态（后端口径与当前前端呈现）**：

- 输入已落库（`run_inputs`）但 agent 还没走到轮边界：模型**尚未看到它**，这段窗口可能长达一整轮
  LLM 请求（工具多时是几分钟）。当前前端从 `GET /api/sessions/:id/messages` 的 `pending_inputs`
  读取这类条目（后端带 `pending:true` 与负 id），在历史末尾渲染为带「待生效」角标的虚线气泡；
  它不可编辑（尚未成为真实消息行，不能 rewind）。
- 真的已并入上下文（后端已发 `input_inserted` 事件）并落库后，该行以 `kind='input'` 出现在消息里，
  当前 `Message.tsx` 渲染为带「运行中插入」角标的气泡（旧树 `↩ 任务执行中插入` 虚线强调样式不再区分）。

**注入只在轮边界是设计，不是延迟缺陷**：注入点固定在「上一轮 assistant 完成、工具结果
全部入库之后」。插进工具轮中间会落到 assistant(tool_calls) 与其结果之间，上游以 400
「tool calls and tool results do not match」拒收。但**等待类工具可被插入提前结束**：

- 模型正阻塞在 `background_wait`（等后台任务）或 `wait_teammate`（等队友，含省略 `teammate`
  的「等任意一个」）里时，插入**立即打断这次等待**：等待工具提前返回一条「被打断（不是失败）」
  回执（`wait_teammate` 回执带 `interrupted: true`、`ok: true`）；主循环随即回到轮边界
  （`inject_pending_inputs`）把插入的消息注入上下文，模型马上处理。三个入口都算：`Ctrl+Enter` /
  「插入」按钮 / 队列条「立刻插入」（父代理的 `assign_task(insert=true)` 插话同理）。
- 后台任务 / 队友**继续运行**（未终止）：打断的只是这次等待，不是任务本身。若恰在打断瞬间完成，
  结果不丢——`background_wait` 照常走 settle 交终态；队友结论仍按库内认领 exactly-once 交付。
- **后台任务结束 / 队友结论的自动回注（`kind=background_task` / `subagent_result`）不打断等待**：
  只有 kind 为 None 的待消费插入（`request_input`）才发信号（`RunManager`/`RunSink` 的
  `InsertWatch`，经 `ToolContext` 的 `has_pending_insert` / `insert_arrived` 带外下发给工具）。
- 不在范围：`run_command`（打断 = 杀子进程）、`ask_user_question`、MCP / 插件调用**不打断**；
  「排队」语义不变；注入点仍只在轮边界，绝不插进 assistant(tool_calls) 与 tool 结果之间。

**收尾边界也算轮边界**：模型在某一轮声明结束（`finish_task`）时，只要还有未生效
的插入，宿主就**先注入再继续**，不会直接结束任务——否则那批输入会落在「模型从未看到、也不再有
轮边界」的夹缝里（界面已说「已插入」）。若此刻你已按了停止，则以停止为准，输入留在历史里。

其他几条：

- 上限：单任务 100 条（超出 429）；会话队列 100 条（超出 429）。
- 任务已终态时插入返回 **409**：它不会入库，界面会把正文与图片**回填输入框**并提示改用发送。
- 刷新不丢（后端口径）：未生效的插入仍可由 `GET /api/sessions/:id/messages` 的 `pending_inputs`
  回读，当前前端按上一条渲染为「待生效」气泡。
- 排队队列可逐条**撤销**（✕，`DELETE /api/sessions/:id/queue/:qid`）、**编辑**（✎ → 行内输入框，
  Enter/失焦 `PATCH /api/sessions/:id/queue/:qid` 只改正文、Esc 取消）与**立刻插入当前任务**
  （↑：先 `POST /api/runs/:id/input` 再撤销队列条目；无活跃 run 时禁用）。见
  `frontend/src/features/chat/QueueBar.tsx`。

### 后台任务结果回注：当前前端用通用折叠卡（旧树为三档专用卡片）

`background_run` 的任务进终态后，宿主把结果写进**它所属的会话**（与用户插入走同一个轮边界
注入点）。它**不是用户说的话**。**当前前端（2026-12 重写后）** 把 `kind='background_task'` 渲染为
通用折叠 `NoticeRow`（标签「后台回注」，`frontend/src/features/chat/rows.ts`），下文旧树专用卡片
的头部读数/截断标记等呈现已随重写删除；后端回注内容与下面的折叠理由不变。旧树形态：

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

### 图片：当前前端的两条入口

当前前端（2026-12 重写后）把图片加入待发送列表有两种方式（`frontend/src/features/chat/Composer.tsx`）：

| 入口 | 操作 |
| --- | --- |
| 粘贴 | 输入框 `Ctrl+V` 粘贴剪贴板里的图片文件（`onPaste`：只有剪贴板含 `image/*` 时才拦截） |
| 「＋」按钮 | 输入框下方 `＋` 打开文件选择器（`accept="image/*"`） |

- **没有拖拽入口**，也没有旧树的客户端压缩（长边 1568 / 1.5 MB）与「单图 ≤ 5 MB、base64 总和 ≤ 8 MB」预检；
  当前唯一的本地校验是单个文件 > **8 MB** 时跳过并提示 `图片 <名> 超过 8MB，已跳过`。
- 只有图片、不输文字也能发送；待发送图片存在 `Composer` 组件本地 state，**不按会话分桶**（切换会话时
  `Chat` 以 `session.id` 为 key 重新挂载，未发送的图片会丢失；草稿正文另存模块级 `DRAFTS` Map）。
- 发送后图片在**对话流的气泡里**以缩略图显示（点开新窗口看原图）；纯图片的消息气泡里只有图。
  图片不进正文，气泡渲染读 `messages.images` 列（实现：`features/chat/Message.tsx` 的 `imagesOf`；重构后无独立单测）。
- **用户消息是右侧气泡**：普通提问 `.msg--user`，运行中插入 `.msg--inserted` 同形状并带顶部「运行中插入」角标；
  模型正文是左侧一条 2px 语义条——「谁在说话」靠**形状与左右**区分（实现：`styles/chat.css`；
结构判据 `frontend/gates/layout.test.mjs` ⑧，气泡底色与页底可分辨由 `frontend/gates/contrast.test.mjs` ③ 守）。
- 为避免上游把「只有一个 image_url 块」的请求当成空消息，纯图片消息的**请求体**会多一句
  宿主说明（`llm::http::IMAGE_ONLY_HINT`，只发给模型、**不落库**）：正文与历史里仍然是
  用户什么都没写的原样。
- 后端仍执行 `MAX_CHAT_IMAGE_BYTES`（8 MB）等上限；一条消息超限时后端返回 413，当前前端把错误原文
  显示在输入区的本地回执里。
- 图片随消息落库并进入后续每轮上下文；工具自己产出的图片按 §2.6 的保留上限回收，
  **用户上传的不在回收范围内**。

### 长文本粘贴（前后端已接入）

后端有两个**差 5 倍**的正文上限：单条消息正文 **1 MiB**（`MAX_CHAT_CONTENT_BYTES`，
`/api/chat`、`/api/runs/:id/input`、`/api/sessions/:id/queue` 共用），
而 `POST /api/paste` 是 **5 MiB**（`MAX_PASTE_BYTES`）。
两者中间那一段内容既发不出去、也没有任何入口——旧实现让用户直接撞 413，
而那条文案又写着「长文本请改用大文本粘贴」，一个界面上并不存在的功能。

前端 `Composer` 的 `onPaste` 只拦截超阈值文本并调用 `api.paste`（`frontend/src/features/chat/paste.ts`
的 `decidePaste` 是唯一判据，落盘后在光标处插入 `@相对路径 ` 并显示落盘提示）：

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

输入区工具栏上平铺的「优化指令」chip：把当前草稿交给模型改写一次，
结果**回填输入框**，发不发送仍由你决定。

> **当前前端（2026-12 重写后）**：`Composer.tsx::polish()` 只把返回的 `r.instruction` 回填并显示
> 「已改写，确认后再发送」；后端回执里的 `has_context` / `repaired` / `removed_pending` / `via_tool`
> 与「原文已变、未回填」等旧树界面提示当前**均未展示**，也**没有**本地 8000 字符预检与客户端显式超时
> （`POLISH_TIMEOUT_MS` 已随重写删除）。下面除前端提示/预检/客户端超时外的后端口径仍适用。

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
  - **图片也交给模型**：草稿里此刻已选、还没发出去的图优先级最高，其次是最近几条用户输入的图；
    合计最多 4 张（`polish::MAX_CONTEXT_IMAGES`）。**仅当该模型支持视觉时才发**——`image_url`
    对不支持视觉的上游是 400，而改写是一次点击动作。纯图无文字也能点「优化」。
  - 下面这些硬约束仍适用：上下文由服务端拼（前端只发草稿与图）；`globs` 档按**本会话**读写过的
    文件命中（与真实运行同一实现 `crate::prompt::touched`）；最近对话只查需要的行、不读整个会话的工具结果。
- **`has_context` 只统计实质内容**（规则 / 记忆 / 会话上下文），不含「工作区路径」那一行，
  也不含「用户原始指令」那一段（后者就是你自己这句话）。前两者都没有时它才是 `false`，
  （旧树界面会提示「改写只基于你这句话本身」；当前前端不展示该标志）。回执里另有 `scene`（`new` / `in_session`）落到日志，
  用于回答「它到底看不看得见前面的对话」。
- **改写口径**：底线是忠实原意（不新增需求、不改你已经说清的取舍）、已决策（不把选择丢回你）、
  标识符（路径 / 命令 / 报错原文）逐字保留、语言跟随你。2026-12-28 起在此之上加了四条
  「把水位写高」的要求（四条都在 `polish::RULES`；`polish::POLISH_SYSTEM` 里点出改写者的高目标身份）：
  - **把标准写高**（取其上者得乎中）：把「做完」写成「做到什么程度才算好」——可核对的质量水位
    与验收判据（要跑通哪些命令 / 测试、达到什么数值或效果、覆盖哪些场景），把标准抬高不算新增需求；
  - **必要时给执行者身份与情境**：设计 / 文案 / 交互 / 体验这类主观质量，要写明按什么水准、按谁的标准；
  - **点名禁止项**：写明防敷衍的禁止做法（占位实现、TODO 留白、示例数据冒充结果、只测顺利路径…）；
  - **要求做完自查并迭代**：完成后对照标准逐项自查、有差距继续改，直到全部达标。
  原文已经把目标、标准与验收写清时只补缺的项，不整段重写。system 拼装收敛在
  `polish::system_prompt` 一处，任何分支都带 `polish::RULES`（防御性统一：正常会话的上下文里
  必有「## 工作区」段，行为不变）。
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
- **上限**：草稿 ≤ 8000 字符（与后端 `polish::MAX_INSTRUCTION_CHARS` 同值），当前由后端校验并返回 400
  （当前前端没有本地预检与字数提示；旧树的本地拦截至 2026-12 重写删除）。
- **时限**：服务端 280s（`polish::POLISH_DEADLINE_SECS`，超了回 504 并说明是上游慢）。
  当前前端 `api.polish` 未设显式超时（旧树客户端 `POLISH_TIMEOUT_MS = 320s` 已随 2026-12 重写删除）；
  若重新加客户端超时，仍必须比服务端晚到期——否则先超时的是浏览器，用户会把「上游慢」读成
  「连不上后端」，进而去重启一个正常的服务。
  这次调用最多重试 2 次（不是主对话那套 6 档阶梯：那是给要跑几分钟的后台轮设计的）。
- **上下文是全量的**（2026-12 起）：优化指令看到的规则与记忆是**正文全文**，不截断、不按
  `description` / `globs` 档退化成索引行。主对话仍是「索引 + 按需读取」——两者故意不同：
  这里点一次付一次，主对话每个 run 都要付。代价与实测见 `docs/DESIGN-system-instruction.md`。
  因为要装下十几万 token，冷启动一次约 60 秒（同前缀的第二次靠上游前缀缓存降到几秒），
  所以上面那两级时限都抬高了。
- **会话粘性头**（2026-12 起）：请求头 `X-Session-Id` 发**工作区派生的稳定值**
  `polish-<sha256(规范化 cwd) 前 32 hex>`（`polish::cache_session_id`；去首尾空白、反斜杠
  转正斜杠、去尾斜杠（根路径保留）、Windows 下小写，同一工作区不同写法同值），让同一工作区的
  优化调用固定落在同一上游渠道、上游前缀缓存不因换渠道逐次落空；**不复用 DB 会话 id**，避免与
  主对话的渠道粘性串线。`LLM 调用完成` 与 `指令优化完成` 日志带 `cache_read_tokens` /
  `cache_write_tokens` 读数（验收缓存命中用它，别用耗时判断）。
- **模型**：走「优化指令」自己的用途链（`llm_polish_model` → 默认模型 → 首个可用模型）。
 设置键 `llm_polish_model` 就是它（设置页「模型 → 用途绑定」有「指令优化」下拉）；留空 = 跟随默认模型。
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

### `/` 斜杠补全：流程命令

当前前端在**行首**打 `/` 弹出候选，合并 `GET /api/commands?cwd=`（命令）与 `GET /api/skills?session_id=`
（技能）两份清单（`frontend/src/features/chat/Composer.tsx`）：技能在前、同名时按技能优先去重，最多 12 条。
命令来自 `<数据目录>/commands/*.md` 与 `<工作区>/.coder/commands/*.md`；技能来自 `<工作区>/.coder/skills`
与全局技能目录。

- 选中后插入 `/名字 `，继续写正文即可；发送时由后端按「技能优先、命令其次」分发。
- `↑`/`↓` 移动、`Enter`/`Tab` 选中、`Esc` 关闭。**补全层开着时 `Enter` 不会发送消息**。
- **行内路径不触发**：`/` 只在行首或换行后触发（`/(?:^|\n)\/([^\s/]*)$/`），`/api/health` 这类路径不算命令。
- 没有匹配时候选层不渲染，没有「没有匹配…」提示（旧树行为已删除）。

### `@` 文件引用：候选来源与它的两个边界

在输入里打 `@` 弹出工作区文件候选（判据 `@([^\s@]*)$`，实现 `features/chat/Composer.tsx::detect`）：

| 行为 | 值 |
| --- | --- |
| 候选来源 | `GET /api/files?session_id=`，递归扫会话工作目录（相对路径、`/` 分隔、忽略大小写子串匹配） |
| 返回形状 | **裸字符串数组**（不是 `{files:[…]}`；按对象解析会让候选恒空且补全层永不出现） |
| 扫描深度 | 8 层（`api/routes/files.rs::FILE_WALK_DEPTH`） |
| **条数上限** | **200**（`FILE_LIST_LIMIT`，先排序再截） |

两条边界值得知道（都是故意的，但会在真实仓库里露出来）：

- **只列前 200 条**：排序后的前 200 个相对路径。工作区文件更多时，靠后的文件**搜名字也搜不到**
  ——它压根没进候选清单。当前前端不提示这个上限；此时请直接手写 `@相对路径 `
  （补全不是必需入口）。
- **候选最多 12 条**（`features/chat/Composer.tsx` 的 `.slice(0, 12)`）：没有「只显示前 N 条」的提示；
  匹配更多时继续输入缩小范围。
- **工作区不可访问时**：会话的 cwd 被删 / 改名 / UNC 断开时，这个端点与
  `GET /api/file` 同口径回 **400「工作区不可访问: <路径>（<原因>）」**。
  当前前端 `refreshCandidates` 捕获后把原因显示在输入区上方回执「读取文件候选失败：<后端原文>」
  并清空候选（旧树的「已关闭文件清单」提示不再单独存在）。

## 2.15 持久目标（`/goal`）

语义与落点见 [`DESIGN-goal.md`](./DESIGN-goal.md)；权威语义以 `crates/app/src/engine/goal/*` 为准。

**目标**给会话一个持久 Goal：每个 Goal 轮是一个普通 run；run 结束时宿主结算（`finish_turn`）——
记一轮与 token、预算耗尽时先给一次交接轮（wind-down），模型提出 `complete` / `blocked` 时由
**独立 verifier** 按证据窗裁决，仍 active 就自动再开一个新 run 续跑。这是 QwenLM/qwen-code Goal
系统的**整体替换**：旧 Qoder 版的 Stop hook 同 run 折返、`budget_limited`、`create_goal`、
`goal_max_token_budget`、`session_goals` 表均已删除。

### 命令

| 输入 | 行为 |
| --- | --- |
| `/goal <目标正文>` | 新建或替换目标（无目标 → `create`；已有目标 → `replace`，新目标重新计数并武装预算）；整段原文作目标正文（保留大小写） |
| `/goal set <正文>` | 同 `/goal <正文>`；缺正文回 `` `/goal set` requires an objective. `` |
| `/goal edit <正文>` | 修改当前目标正文（revision +1；`complete` 目标不可编辑）；缺正文回错误 |
| `/goal`（无参数） | **只看当前状态**：`Goal <status>: <正文>`、可选 `Usage: …` 与 `Reason: …`；无目标回 `No Goal is set.` |
| `/goal pause` | 暂停（只对 active 有效；理由 `Paused with /goal pause.`） |
| `/goal resume` | 恢复（`paused` / `blocked` / `usage_limited`；预算耗尽项续额而不重置计量） |
| `/goal clear`（也可写 `stop` / `off` / `reset` / `none` / `cancel`） | 清除目标；无目标时回执 `Goal cleared.`（不发控制请求） |
| 其它任意文本 | 当作 `set <原文>` |

- 回执是 `notice`（`format_goal_state`）：无目标时 `No Goal is set.` / `Goal cleared.`；有目标时
  `Goal <status>: <objective>`（`usage_limited` 显示成 `usage limited`），可选
  `Usage: X of Y turns · A of B active · N of M tokens`（只显示有值的项；活跃时间仅在同时有预算时
  显示）与非 active 时的 `Reason: <lastReason>`（净化 ANSI / 控制字符 / bidi 覆盖字符）。
- 解析规则：`/goal` 后必须是空白或结束（`/goalpause` 不是命令）；子命令关键词大小写不敏感且只认
  **整词**（`/goal pause everything` 整段原文当目标 → 等价于 `set`）。
- **输入区上方的目标条**（`frontend/src/features/chat/GoalBar.tsx`）：徽标 `目标 · <中文状态>`
  （active 按 activity 显示 运行中 / 检查中 / 进行中，另有 已暂停 / 已阻塞 / 额度用尽 / 已完成）、
  正文、用量（轮次、token、活跃时长；有预算时带 `/budget`）、**暂停**（active）、**恢复**
  （paused / blocked）、**清除**（3 秒内二次确认）与可折叠的「目标历史（N）」卡片列表；操作失败
  行内提示。没有目标时隐藏目标条；读取失败显示「读取目标失败」+ 重新读取。
- 模型工具：`get_goal`（只读）、`update_goal`（`complete` / `blocked` 提案 或 `waiting`）、
  `propose_goal`（向用户提议设目标）。三工具在 `goal_enabled` 关闭或子代理 / 队友会话**完全不下发**；
  `goal_model_proposed=disabled` 时 `propose_goal` 不下发且硬调被拒。`propose_goal` 的批准通道是
  `engine::ask` 提问：`tool_round` 弹一张「批准 / 拒绝」两选项确认卡（objective 全文放 preview），
  批准后记 pending（不立即 dispatch），在**提出它的那一轮正常收尾**时应用（`apply_pending_goal_proposal`）；
  拒绝 / 取消 / 超时或该轮非 `done` 终态 → 提案作废。
- 目标命令**不能排队**（`POST /api/sessions/:id/queue` 返回 **400**）；忙碌时直接发送，命令立即
  生效，自动续跑在当前 run 收尾后重排（排队的用户消息优先于自动续跑）。
- 用户点停止（`POST /api/runs/:id/cancel`）只发取消信号；run 收尾结算时 active 目标被**暂停**
  （理由 `Interrupted by the user. Run /goal resume to continue.`）。

### 状态与迁移

`active` / `paused` / `blocked` / `usage_limited` / `complete` 五态（另有展示态 `activity`：
`idle` / `running` / `verifying`）。只有 `active` 会续跑。

| 触发 | 结果 |
| --- | --- |
| run 正常结束（`done`）且目标 active | `finish_turn`：轮次 +1、token 计入、处理提案 / 无进展计数；仍 active 且未触预算 → 自动开下一轮续跑 |
| run 被取消（`cancelled`）且目标 active | 暂停（用户中断理由） |
| run 出错（`error`，含 panic 兜底）且目标 active | 暂停（`The Goal turn could not finish: <原因>. Run /goal resume to continue.`） |
| 模型 `update_goal(complete)` | 仅登记提案；run 结束时由 verifier 裁决——接受 → `complete`，拒绝 → 继续续跑并带回反馈 |
| 模型 `update_goal(blocked)` | 仅登记提案；`authority` / `external` / `infeasible` 首次即送验；其它（省略或 `repeated`）须**同一措辞连续三轮**才送验；接受 → `blocked`，拒绝 → 续跑 |
| 模型 `update_goal(waiting, task_id)` | 本轮结束时若该后台任务仍在跑，则把 `wait_for_shell_id` 带给下一轮续跑（本轮不计无进展） |
| 三档预算任一花光 | 先给**一次** wind-down 交接轮（提示词切换成交接文案）；该轮交付收尾后 → `usage_limited`（带 `limitKind`: `token_budget` / `turn_budget` / `time_budget`） |
| 连续 3 轮无进展（已交付的自主续跑轮、零证据型工具结果、无提案、无 shell wait、非用户打断） | 暂停（`Three Goal turns in a row recorded nothing to judge and no proposal. …`）；此时有排队的用户 turn 则不暂停 |
| verifier 失败 / 超时 / 输出不是严格 `{decision, reason}` / 没有可用模型 | 暂停（`The Goal verifier could not judge the proposal: <原因>. Run /goal resume to continue.`） |
| verifier 调用前证据窗不可锚定（游标未设 / 记录找不到 / 窗口过小等） | `usage_limited`（`limitKind` 为空） |
| `/goal resume` 从 `usage_limited` 恢复 | 已花光的预算项按设置续额（上限抬到「当前用量 + 授予额度」，已用量不重置）；遗留证据限额换新证据窗 |
| 进程重启 | 自动恢复：`recover_after_restart` 对「有 `goal_state` 记录且没有活跃 run」的会话恢复快照并重排续跑；active 目标自动复活 |

**暂停原因**（`engine::goal::protocol` 的 `GOAL_PAUSE_REASON_*` / `goal_pause_reason_for_*`）：用户中断
`Interrupted by the user. Run /goal resume to continue.`；命令 `Paused with /goal pause.`；run 失败
`The Goal turn could not finish: <原因>. Run /goal resume to continue.`；verifier 失败
`The Goal verifier could not judge the proposal: <原因>. Run /goal resume to continue.`；无进展
`Three Goal turns in a row recorded nothing to judge and no proposal. …`（超长截断到 500 码点并加 `…`）。
协议里另有几条上游共享常量（Stop hook 连拦上限 / session token limit / session disposed / managed session
blocked / headless 结束），coder 目前没有对应写入路径，仅作协议对齐。

### 三档预算与设置

| 设置键（`PUT/GET /api/settings` 同名字段） | 缺省 | 归一化（`engine::goal::settings`） | 上限 |
| --- | --- | --- | --- |
| `goal_token_budget` | `30_000_000` | 未设 → 30M；`0` / `-1` / 负数 / 非法串 → 无上限；正数夹到 cap | `300_000_000` |
| `goal_max_turns` | 无上限 | 未设 / `0` / `-1` / 负数 / 非法 → 无上限；正数夹到 cap | `10_000` |
| `goal_max_active_minutes` | 无上限 | 同上（分钟；落库为毫秒） | `10_080`（7 天） |
| `goal_model_proposed` | `alwaysAsk` | 只有 `disabled` 关闭 `propose_goal`（大小写不敏感）；其余值等同 `alwaysAsk` | — |
| `goal_enabled` | 开（`1`） | `0` / `false` / `off` 关闭；其余按开。关闭后：目标三工具不下发、`/goal` 的 set/edit/resume 被 400 拒绝、不自动续跑（active 目标停住）；status / pause / clear 始终可用 | — |

- 计费口径：每轮 tokens = 该 `goal_turn_id` 的 assistant 行 `SUM(total_tokens)`（含 verifier 用量，
  verifier 的 `total_tokens` 也记在 Goal 账上）；`turnCount` 每个正常结束的 Goal 轮 +1；活跃时间按
  `active` 状态的流逝累计（重启停机时间不计）。
- 读库失败（不是「没设」）的安全回落：token 给有限 30M（保住消费刹车）；轮次 / 活跃时间无上限；
  `goal_enabled` **关闭**；`goal_model_proposed` 允许提案（仍须用户批准）。
- `GET /api/settings` 回显归一化后的读数（`0` = 无上限）；`PUT` 的负数按 `-1` 落库，归一化在读取侧做。
- 旧键 `goal_max_token_budget` 在 v4 迁移删行，不再读取。

### verifier 与证据窗

- 模型提出 `complete` / `blocked` 后，run 收尾时由一个**独立的一次性 side query** 裁决：输入是有界
  JSON（`goalId` / `revision` / `objective` / `currentTurnId` / `recheckAfterSteer` / `proposal` /
  `evidence`（newest first）/ `evidenceTurnIds`（oldest first）/ `omitted?` / `blockedPolicy?`），
  输出必须严格是 `{decision: "accept"|"reject", reason: string}`（reason ≤ 2000 码点）；带 markdown
  围栏 / 多余键 / 非 JSON 判失败。
- 时限 120 秒、单次尝试；模型走 `Chat` 用途解析链（会话指定 → 默认 → 首个可用），无可用模型报错；
  不落 `messages` / `run_events`。
- 请求体上限 256,000 字节；证据预算 = 256,000 − 信封字节数；不足 **16,512 字节**（最小可用窗）→
  暂停并提示缩小 objective。
- 证据窗 = 证据游标（`evidenceCursor.recordId` 指向的 `goal_state` 记录的 `after_message_id`）之后、
  属于当前 Goal revision 的 `messages` 行：只收用户发言（无 kind 或 `kind='input'`）、assistant 输出、
  工具结果；**排除**宿主续跑提示（`goal_continuation`）、context / tool_image / summary / 未知 kind、
  目标三工具的结果；`background_task` / `subagent_result` 与队友六工具的结果归 `execution_output`
  （可读但不算外部事实证据）；其它工具结果为 `external_fact`。从最新往旧填，单条内容截到 8,000 字节
  （头 3,000 + `\n…[middle truncated]\n` + 尾），放不下的更旧记录只计 `omitted`（连续尾部）；
  `blocked` 提案另带 `blockedPolicy` 原文。
- 结果处置：accept → 先写 `verifier_accept` 记录再写终态记录（`complete` / `blocked`）；若验证期间
  用户插话，不终结、延后到下一个用户 turn 以 `recheckAfterSteer` 重检。reject → 写 `verifier_reject`
  记录并把理由作为 verifier feedback 交给下一轮续跑。verifier 调用失败 → 暂停；调用前证据窗不可用
  → `usage_limited`。

### 模型工具

| 工具 | 参数 | 语义 |
| --- | --- | --- |
| `get_goal` | 无（废弃参数 `view` 接受并忽略；其它未知键拒） | 持许可时回 `{active:true, snapshot, verifierFeedback?}`；无许可回 `{active:false}`（有历史 Goal 时附 `lastGoal` 摘要，不含 objective） |
| `update_goal` | `status: complete\|blocked\|waiting`、`reason`（必填，1..8000 码点且 ≤16000 UTF-8 字节）、`task_id`（仅 waiting 必填）、`blockerKind: authority\|external\|repeated\|infeasible`（可选） | `complete` / `blocked` 只登记提案（不改状态）；回执 `{proposalRecorded, readyForVerification, goalLifecycleChanged:false, nextAction}`，ready 时 `terminateTurn:true`。`waiting` 要求该后台任务在本会话运行中（且非 wind-down、本轮尚无提案），成功 `terminateTurn:true` |
| `propose_goal` | `objective`（1..1500 码点、单行、非空） | 只能在无 active Goal 时提议；拒绝顺序：`disabled` → 无 turn → 已有 pending → 运行时不可用 → 仍 active。批准后记 pending（不立即 dispatch），在提出它的 turn 正常结束时应用；审批走 `engine::ask` 确认卡（见上） |

### HTTP 契约

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| `GET` | `/api/sessions/:id/goal` | `{snapshot: GoalSnapshotV2, cards: GoalCard[]}`；没有目标时 `snapshot.goal = null`（事实） |
| `POST` | `/api/sessions/:id/goal` | 请求体 `{command: string}`（整条命令原文或裸目标）；返回 `{snapshot, cards, notice}`（`notice` = `format_goal_state` 回执） |
| `DELETE` | `/api/sessions/:id/goal` | 清除（幂等：本来没有目标也 200）；返回 `{snapshot, cards}` |
| `POST` | `/api/chat` | 正文命中 `/goal` 整词时走同一命令入口（兜底；前端正常直接 POST goal 端点） |
| `POST` | `/api/sessions/:id/queue` | `/goal` 行回 **400**（目标命令不能排队） |

- `snapshot` 形状：`{ v: 2, goal: GoalRecord | null, activity: "idle"|"running"|"verifying", clearedGoal?: {...} }`；
  `GoalRecord` 的线键：`goalId` / `revision` / `objective` / `status` / `evidenceCursor{recordId}` /
  `turnCount` / `activeTimeMs` / `tokensUsed` / 可选 `tokenBudget` / `turnBudget` / `activeTimeBudgetMs` /
  `windDownTurnId` / `createdAt` / `updatedAt` / `noProgressTurns` / `lastReason` / `limitKind`。
- `cards` 是历史卡片投影（来自 `goal_state_records` 逐条投影，检查点记账重复项压下；`kind` ∈
  `set` / `achieved` / `cleared` / `failed` / `aborted` / `paused` / `checking`，字段 `condition` /
  `iterations` / `setAt` / `durationMs` / `lastReason`）。
- SSE：`ChatEvent::GoalState { snapshot, cause }`（serde 标签 `goal_state`）；`cause` 是迁移原因线值
  （`create` / `replace` / `edit` / `pause` / `resume` / `turn_finished` / `verifier_accept` /
  `verifier_reject` / `complete` / `blocked` / `usage_limited` / `clear` / `migrated`），空串表示
  无迁移原因的姿态广播。前端 `sse.ts` 把 `goal_state` 归约为 effect `goal` → 重新拉取目标视图。
- 错误码：会话不存在 → **404**；版本冲突（`Conflict`）/ 非法迁移（`InvalidTransition`）/ 命令解析或
  计划错误 → **400**（`error` 文案可读）；持久化不可用 / 内部错误 → **500**（不得把服务端故障说成
  「改改输入」）。

### 数据与有界性

- 表 `goal_state_records`（只追加 transcript journal）：`seq` 自增、`uuid UNIQUE`（= 证据游标锚点）、
  `session_id`、`run_id`（可空）、`payload`（`GoalStateRecordPayloadV2` JSON，`activity` 恒 `idle`）、
  `after_message_id`（写这条时该会话 messages 最大 id，证据窗 = `id > after_message_id`）、`created_at`；
  索引 `idx_goal_state_records_session(session_id, seq)`。当前状态由 journal 归约 / 恢复得出，
  **没有会话级快照表**；旧 `session_goals` 已在 v4 删表。
- `messages` 追加三列 `goal_id` / `goal_revision` / `goal_turn_id`（NULL = 非目标轮；`goal_turn_id`
  是 `permit.turn_id`，运行时生成的 UUID）。
- 恢复：从后往前找最新可解析的 `goal_state` 记录；新记录坏掉回退更旧并 warn；全不可解析 → 粘性
  「持久化不可用」；无记录 → 空快照。
- 清理：删会话（`delete_session_rows`）与回退历史（`truncate_from_message`）都按会话删
  `goal_state_records`；`append_goal_state_record` 对已删会话静默丢弃（防孤儿行）。
- 有界：`GoalService` 会话表按会话数有界；续跑是普通 run，受每会话 1 活跃 run 与三档预算约束；
  无进展 3 轮暂停；mock 模式（未配置模型）遇目标轮暂停目标，防零 token 自激循环。

### 差异与未移植

- 不移植：OTel / usage 遥测（用 `tracing`）、实验性 Goal Stages、`/goal-draft` bundled skill、
  `packages/harness` 变体、sidecar `<sid>.goal.json`、ACP / headless / stream-json / web-shell 宿主、
  `goal-legacy-cards`、`goal-turn-context` 的 `AsyncLocalStorage`（改用显式 permit，`turn_key` = run_id）、
  continuation 的 `tool_search` / Code Mode 发现行、`output-language.md` 语言指令。
- coder 改写：verifier 不能设 `temperature:0` / `responseMimeType` / `responseJsonSchema`（`LlmConfig`
  无这些字段）、思考发送用默认计划（不保证对基线就思考的模型关闭）；JSON 键按字典序；命令不移植
  workspace trust 门禁、`Reason` 净化删除 ANSI 序列；设置值按字符串解析（`0` / `-1` / 非法 = 无上限），
  读库失败各自安全回落；`goal_enabled` 是 coder 特有总开关（关闭时不下发工具、拒 set/edit/resume、不自动续跑）。
- 接线：`propose_goal` 审批走 `engine::ask` 确认卡（`tool_round`），批准提案在提出它的那一轮 `done`
  收尾时由 `apply_pending_goal_proposal` 应用；`GoalService::forget_session` 在删会话与回退历史路由调用；
  `goal_enabled=false` 同时拦 `/goal` set/edit/resume 与自动续跑。
- `todo_write` 恒开（qwen 的 opt-in 默认关不移植），其余见 §6 工具表。

## 2.16 定时任务（到点自动开跑）

一条定时任务 = **工作目录 + 任务指令 + 排期**。到点时服务端为它**新建一条会话**（每次触发
都新建，不续写旧会话）、提交一轮**普通任务**（与手工提交走完全相同的事件、终态、恢复与交付链路）。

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
`crates/app/src/engine/schedule/cron.rs`，界面不自带第二份 cron 判据。

### 触发语义（五条）

1. **到点必推进排期**：无论本次成功、跳过还是失败，`next_run_at` 都算成下一次。否则同一行会
   被每一轮（20 秒）重复捡起。
2. **不叠加、不排队**：该任务上一次触发创建的 run 仍是 `pending` / `running` → 本次**跳过**并
   记下原因（`last_skip_reason`）。定时任务的意义是「定期看一眼」，不是「补跑所有错过的」。
   判据在 `trigger` 的进程内锁内重读最新 `last_run_id` 后检查（与建会话 / 建 run / 记账同处一个
   临界区），因此 20 秒 tick 与立即运行并发也不会双跑。
3. **停机期间错过的时刻不补跑**：重启后从「现在」重算下一次。
4. **排期坏掉自动停用**（手改过库等）：`enabled` 置 0 并把原因写进 `last_error`，
   不再每 20 秒撞一次。
5. **路径必须已存在**（创建时校验）：定时任务旁边没有人看着它失败，一个拼错的工作目录
   会让它每次都跑成「只读工作区」，而界面上只显示「跑过了」。
6. **每次触发都新建会话**：新会话的 `cwd` 取任务当前值（改 `cwd` 后下一次触发自然落在新目录）；
   旧会话保留为历史、不再被续写。`scheduled_tasks.session_id` 只记最近一次触发新建的会话。

### HTTP API

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| `GET` | `/api/schedules` | `{tasks: [...], limit}`；`next_run_at` 是**纪元秒**，`last_run_status` 是 `runs` 的投影 |
| `POST` | `/api/schedules` | 新建（201 + 落库后的行）；校验失败 **400** 带可执行文案，超上限 **409** |
| `POST` | `/api/schedules/preview` | **只算不存**：`{valid, spec, next_runs[3]}`；非法排期回 **200 + `valid:false` + `message`**（用户正在打字，那不是请求失败） |
| `PATCH` | `/api/schedules/:id` | 合并式更新（只发改动字段）；服务端重算 `next_run_at`。不存在 → **404** |
| `DELETE` | `/api/schedules/:id` | 删除配置（204）；**不**删它跑出来的会话与历史 |
| `POST` | `/api/schedules/:id/run` | 立即跑一次（202 + `run_id` / `session_id`，每次触发新建会话）；上一次的同一任务还在跑 → **409**；**不**推进排期 |

```bash
curl -s -X POST http://127.0.0.1:7610/api/schedules \
  -H 'content-type: application/json' \
  -d '{"title":"每日构建巡检","cwd":"D:\\work\\my-project","kind":"cron","spec":"0 9 * * 1-5",
       "prompt":"检查最近一次构建日志，列出失败的步骤与原因。","enabled":true}'
```

请求体里出现 `next_run_at` / `session_id` 之类的服务端事实会 **422**（`deny_unknown_fields`）。

### 数据与有界性

- 表 `scheduled_tasks`（属于当前 schema 世代，版本号以 `platform/db/sessions.rs::SCHEMA_VERSION` 为准）：上限 100 条，判据在插入语句里（`INSERT … SELECT … WHERE COUNT(*) < N`），
  删除即精确释放。
- 到点检查在常驻任务 `schedule` 里（`/api/health` 的 `residents[]` 可查）：间隔 20 秒、单轮最多触发 20 条。
- run 的状态**不抄进本表**：列表查询 `LEFT JOIN runs` 现取，`runs` 是唯一作者。
- 每次触发都新建一条会话并把它记进 `session_id`（旧会话保留为历史，不再续写）；删会话时
  该列被清空（悬空指针不留在库里）。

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
| `engine::agent::tool_round` | 结果再遮蔽一次 | MCP / 插件 / 队友等**不经过** execute 的工具 |
| `llm::http::build_request_with` | 整份消息再遮蔽一次 | 发往上游的最后一道闸 |
| `platform::db::insert_message_on` / `insert_tool_row_after` | 落库前把各文本字段换成标识 | 消息表（含用户正文、工具参数 / 结果、思考） |

实现与判据只住 `crates/app/src/security/tokens/`；反向对照（删掉其中任一处替换，对应回归用例立刻变红）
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

## 3. 生命周期钩子（Hooks）：在固定时机跑你自己的命令型 hook

判定「要不要做一件事」的时机不止「模型说了什么」，还有**宿主自己的四个时机**：收到提示词、
每次工具调用之前 / 之后、本轮收尾。钩子让你在这些时机跑自己的命令，并按它的回答改变宿主行为。

**设计判据与全部边界见 [`DESIGN-hooks.md`](./DESIGN-hooks.md)（现状描述）。本节只写怎么配。**

### 3.1 落点：只有本仓自己的两处

| 落点 | 层 |
| --- | --- |
| `<数据目录>/hooks.json` | 本机（coder 用户层） |
| `<工作区>/.coder/hooks.json` | 本工作区（coder 项目层） |

**不读** `.claude` / `.codex` 的 hook 配置，也不读插件（plugin）里的 hook。

两处**同一个形状**（沿用 claude hooks 语法），两层钩子都跑，同一条命令在两份文件里重复出现
只跑一次：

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

**`args` 数组（直接执行形态）**：handler 也可以写成
`{ "type": "command", "command": "C:\\path\\tool.exe", "args": ["--flag", "value"] }`
（orca 等外部工具生成的配置就是这种形状）。`args` 非空时**直接执行、不经 shell**：
`command` 是程序路径，参数逐个作为独立 argv 传入，Windows 反斜杠路径不会被 bash 吃掉，
也没有转义/注入面；stdin JSON 与环境变量注入照常。`args` 形状坏了（非数组 / 元素非字符串 /
超过 64 个）整条拒绝并在 `GET /api/hooks` 点名。没有 `args` 的旧写法仍走 shell 命令行。

### 3.2 七个事件在本仓的含义

| 事件 | 时机 | 能做什么 |
| --- | --- | --- |
| `UserPromptSubmit` | 提示词已入库、请求还没发出 | 拒绝（本轮不跑模型）、追加上下文 |
| `PreToolUse` | 工具执行之前 | 拒绝（该调用不执行，理由回给模型）、`updatedInput` 改参数、追加上下文 |
| `PostToolUse` / `PostToolUseFailure` | 工具结果出来之后 | 反馈（拼进工具结果），不能撤销 |
| `Stop` | 本轮即将收尾 | 拒绝 = 「现在还不能停」，理由作为下一条消息继续本轮（最多 8 次） |
| `TodoCreated` / `TodoCompleted` | `todo_write` 落库前（`Validation`）与落库后（`PostWrite`）各跑一次；payload 带 `todo_id` / `todo_content` / `all_todos` / `phase`（`TodoCreated` 带 `todo_status`，`TodoCompleted` 带 `previous_status`） | `Validation` 阶段 `decision:"block"` / 退出码 2 阻断本次写入；`PostWrite` 失败只 warn 并在结果里附提醒，不使写入失败。无 matcher 语义 |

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
而不是「命令没跑成 → 放行」；**`Stop` 事件同样适用**（拒绝续跑仍受 `MAX_STOP_CONTINUATIONS` 封顶）。
缺省是放行（与 claude 一致）。

### 3.4 工具名与参数：按 claude 写就行

`matcher` 与本仓工具名互认：`Bash`（= `run_command` / `background_run`）、`Write` / `apply_patch`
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

也可以在 设置 → 扩展 的 hooks 区块查看同一份读数（`frontend/src/features/settings/sections/Hooks.tsx`，与 `GET /api/hooks` 同源）。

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

**层叠（同名时更具体的一层胜出，不会两份并存）**：全局 < 工作区。<br>
实现在收集期：`prompt::rules::read_rule_dir` 用工作区那份**替换**同名全局那条（位置留在原处）；
规则名与根 `AGENTS.md` 重名的被跳过并告警（`AGENTS.md` 恒全量，不得被顶掉）。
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
| `platform::db::MAX_TOUCHED_ARGS` | 50 | `globs` 判定回溯的工具消息条数上限 |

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
#      "alwaysApply":true,"globs":[],"layer":"工作区","source":"...","bytes":46,"preview":"..."}]}
```

`apply` 是**生效档位**的机读值（`always` / `glob` / `description` / `manual`），
与前端徽标文案一一对应（见 §5.4）。`globs` 是已拆好的模式数组，`layer` 是 `全局` / `工作区`。

前端入口：设置 → 能力（`inventory` 分区，`frontend/src/features/settings/sections/Inventory.tsx`）的「规则」一节（打开会话后才列出当前工作区规则，只读）。

### 5.4 规则生效方式（Cursor 四档）与目录清单

规则按层叠顺序（全局 < 工作区），全部经 `prompt::rules::render_for_prompt` 进 system 模板的 `rules` 变量。
生效方式**完全沿用 Cursor 的三字段交互表**（判定唯一实现在 `prompt::rules::Rule::apply`）：

| `alwaysApply` | `description` | `globs` | 档位 | `apply` 值 | 行为 |
| --- | --- | --- | --- | --- | --- |
| `true` | — | — | Always | `always` | 正文每轮进 system（`globs` 与 `description` 被忽略） |
| `false` | — | 有 | Glob | `glob` | 本轮上下文里有文件命中 `globs` 时正文进 system |
| `false` | 有 | 无 | Description | `description` | 只列介绍行，模型按需 `read_file` 取正文 |
| `false` | 无 | 无 | Manual | `manual` | 只列介绍行，需在消息里显式提及才用 |

**`globs` 在无 IDE 的宿主上按什么匹配**：本仓没有编辑器「打开的文件」这维，
因此用 **工具访问作为代理**——`rules` 的命中输入是**本会话内工具读写过的文件**
（`platform::db::tool_touched_paths`：`read_file` / `write_file` / `edit_file` 的 `path`，`edit_file` 的
`files[].path` 也收），归一为相对工作区、正斜杠后逐个与模式比（`glob::matches`）。
这就是「模型看过那个文件，规则就到它眼前」——与 Cursor 的编辑器上下文同语义。

- **轮间生效**：命中集合在工具轮之间会变（上一轮刚读了某个文件），因此 `engine::agent::run_exec`
  每个轮边界比一次 `prompt::rules::body_rule_names`；变了才重渲染 system（稳态下 system 一个字节不动，
  不击穿上游前缀缓存）。
- **回看窗口**：只回看最近 `platform::db::MAX_TOUCHED_ARGS`（50）条工具消息——早已退出上下文窗口的
  文件不再算「在上下文里」。
- **预览端点**：带 `session_id` 时用该会话的真实历史；只给 `cwd` 时无历史可查，
  表现为 Glob 档只列介绍行（与一轮刚开头的真实行为一致）。
- **`globs` 语义**（`platform/glob.rs`，逐条测试钉住）：`*` 不跨 `/`；`**` 跨任意层且能吞零层
  （`src/**/*.rs` 命中 `src/main.rs`）；`?` 单字符；逗号分隔多个模式；空模式恒不命中。

规则 frontmatter 字段：`name`（缺省取文件名去扩展名）、`description`（缺省取正文首行，上限
`MAX_RULE_DESC_CHARS`）、`globs`（逗号分隔，也接 `[a, b]`）、`alwaysApply`（缺省 `false`）。
`GET /api/rules` 每条返回 `apply` / `alwaysApply` / `globs` / **`layer`**（`内置` / `全局` / `工作区`），
并单列 `builtin` 内置规则清单（含落盘 `path`）。**本仓 `.coder/rules/*.md` 全部标了 `alwaysApply: true`**
（否则正文不再每轮送达）。其中 `长期维护规程.md` 是**无人评审场景**的行为门槛：改动闭环、
架构稳定性（叶子模块依赖方向人工审；原 `archEdges` 已随旧门禁删除）、质量与文档同步、
发版与数据安全。规则正文里点名的门禁必须真实存在——当前实际门禁见
`.coder/rules/规则与记忆时效性.md` 的表。

工作区根目录清单**不进上下文文字段**：它由 `prompt::rules::collect_root_files` + `prompt::rules::render_root_files`
取到后，在首轮注入为一次 `list_dir` 的**工具调用 + 结果** —— 模型看到的与它自己调 `list_dir`
得到的结果**同形同源**。落库两行：`assistant`（带 `tool_calls`、`kind='workspace_files'`）+
`tool`（结果正文），判据即该 `kind` 标记，只在会话首轮注入一次。
工作区根**一层**条目名（目录带尾随 `/`），只给名称不给大小/时间，上限 `MAX_ROOT_ITEMS` = 200 条；
目录不存在/不可读 → 清单为空 → 不注入（该场景另有「工作区目录不存在」段说明）。

**记忆索引住在 system（§5.6），不在首轮上下文**：`prompt::rules::render_memory` 的产物进 system 模板的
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

- **模型入口（主要）**：每轮 `<capabilities>` 段里的「可用命令」段会逐条列出**触发条件**，模型对照用户的话自行路由，
  命中就调 `use_command(name=命令名)` 把指引读进来，再按指引推进——**用户无需输入任何斜杠命令**。
  例：用户说「我想添加一个导出功能」→ 命中某条自建命令的触发条件 → 模型先读它再开工。
  段注入判据：指令模板（角色正文 + `.coder/append_system.md` 追加段）里出现过 `use_command`。
- **人的入口**：输入区打 `/` 同时列出**技能与命令**（当前前端 `Composer.tsx` 合并 `GET /api/skills` 与
  `GET /api/commands`，技能在前、同名按技能优先去重，最多 12 条；无分组标题），选中即插入 `/名字 `；
  发送时该命令 / 技能的完整指引随消息注入（`/名字 后面的文字` 就是任务描述）。同名时**后端分发技能优先**。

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
| `/api/commands` | GET | 可用命令全量（全局 + 项目级；带 `when`、`source`）。`cwd` 或 `session_id`（反查会话 cwd，不存在 404）决定项目级那一层 |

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
而模型仍知道「库里有什么、该读哪一个」。**装配单点**是 `prompt::rules::render_memory`。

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
否则写进去等于进黑洞。这条事实同时写进了 `prompt/builtin/mechanism.md`（机制说明，每轮进 `<rules>`），
并由 `prompt::builtin::tests::记忆元数据事实与解析器一致` 双向核对（事实里点名的键必须真被读、
解析器真读的键必须在事实里点名）。

**上限**（`crates/app/src/prompt/memory.rs`）：**条数无上限**（`MAX_MEMORY_ITEMS` 已于 2026-12 删除）；
单条仍有字符上限——名称 `MAX_MEMORY_NAME_CHARS` = 80、描述 `MAX_MEMORY_DESC_CHARS` = 120、
摘要 `MAX_MEMORY_SUMMARY_CHARS` = 80。
目录里有几份就进几条索引，输出顺序由「层顺序 + 目录内文件名排序」完全决定
（输出必须逐字节稳定，否则每次跑都抖一下上游前缀缓存）。

**没有驱逐，就没有「写进去却不在索引里」这回事**；代价是索引随条目数增长，每轮都买一次 token，
所以收拾旧条目只能靠写者主动做：合并同主题、删过程叙述、过期的就地改（见
`prompt/rules/builtin/base/memory.md` 的 `Write triggers` 与 `Update and maintenance`）。
`cargo test -p app --lib prompt::memory` 盯的是索引行的取值与容错：缺 `description` 时回退到
正文首行且**不剥 markdown**（`# 标题` 会连井号一起进提示词），正文也为空时才显式写
「（无 description，按需自行判断）」。没有「每条必须写 description」的机械门禁。
索引体量阀值与条数阀值均已按要求删除。
行为口径是内置基础规则 `prompt/rules/builtin/base/memory.md`（短期 / 长期记忆、检索与写入触发、
犯错即自升级、负结果怎么记、什么时候做成知识库条目）与 `prompt/builtin/mechanism.md`（路径速查、
元数据 frontmatter、犯错即自升级的分流落点）。规则遵循与违规处理住
`prompt/rules/builtin/base/rules.md` 的 `### Rule adherence`（规则是硬约束；只列介绍行的规则先读正文；
被抓包违规先按规则重做并同轮写进规则）。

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
| `edit_file` | 定点编辑（增强编辑引擎）：按上下文替换/插入，失败时报出相似片段位置。**歧义一律拒改**：`old_string` 命中多处而未给 `replace_all` / `occurrence` 时返回失败并报出「出现 N 次」；`replace_all=true` 替换**全部**命中（不是只改第一处）；`occurrence` 从 1 起，**`0` 与负数报错**（不静默读成「要求唯一」）。**缺 `newText`/`new_string` 报错**（要删除请显式传空串）；`files[]` 同一路径写两次拒绝（含 `./` 变体）；UTF-16/32 文件按解码文本识别行尾并原样保留；写入符号链接时写最终目标不替换链接 |
| `search_code` | 按内容搜索工作目录（**字面子串**，非正则）：`文件:行号: 内容`；`patterns` 可给多个子串取**或**（取代 `a|b` 正则写法；`case_sensitive=true` 时按原串去重，不合并 `Error`/`error`），`context` 可附带命中行前后各 N 行（0-20；**负数报错**，不静默当 0——那会把「要上下文」反转成「不要」）；自动跳过 .git / target / node_modules 等噪声目录与二进制文件；结果默认 100 条、最多扫描 4000 个文件 |
| `ahk_diagnostics` | **AutoHotkey v2 静态诊断**（内置语言服务，不需要真的执行脚本）：返回 `行:列 严重级 消息`——语法错误、未赋值变量、参数个数不符、缺失的 `#Include`。`path` **必填**（`.ahk` / `.ah2` / `.ahk2` 文件或目录；目录扫两层、缺省诊断 20 个、最多 50 个）；`min_severity` 缺省 2（只报错误与警告，hint 默认隐藏并报出隐藏条数）。**写完 `.ahk` 之后宿主已经自动跑过一次**并把结果接在写入结果后面，故通常无需手动调用。需要 Node ≥ 18（`CODER_NODE` 见 §8）；「超时未判定」与「无诊断」是两种结论，不会混作一谈。设计取舍见 `DESIGN-ahk-lsp.md` |
| `tavily_search` / `tavily_extract` / `tavily_crawl` / `tavily_map` / `tavily_research` / `tavily_usage` / `tavily_feedback` / `tavily_keys_status` | **Tavily 网络能力**（8 个内置工具，2026-12 从 pi 扩展整份移植；密钥与配置见 §6.5）：实时搜索 / 批量正文提取 / 整站爬取 / 站点地图 / 异步深度研究 / 用量额度 / 结果反馈 / 密钥池状态。多密钥轮询 + 可重试错误换密钥 + 冷却；输出有字符上限（search 原文 2 万、crawl 单页 6 千、research 报告 20 万） |
| `run_command` | 同步执行命令：看门狗超时（默认 60s / 上限 300s）+ 进程树终止（Windows Job Object / Unix 进程组；取消/超时/drop 都回收整棵树，超时清理失败会在回执里注明）、stdin 支持、输出头尾截断 + 全量落盘、**剥除 ANSI 颜色转义**（命令输出里的控制序列不会进结果、不会落库）、可选 **`description`**（一句话说明，显示在命令卡折叠态替代命令原文；完整命令点开仍逐字可见）。`background_run` 同样支持 `description` |
| `background_run` | 后台异步执行（默认 1h 超时，最大 24h），返回 task_id。**启动后不要求模型空等**：没人在等时任务进入终态会自动把结果回注所属会话（`kind='background_task'`，会话空闲自动开新轮）；只有后续步骤确实依赖它的输出时才 `background_wait`。**长任务（构建/测试/下载）一次等到终态**：`background_wait` 传 `timeout_secs=0`（等到任务结束，上限为任务剩余执行时限）或显式预计秒数 600–900，不要用默认 120s 对同一 `task_id` 反复轮询（每轮重等 = 一轮完整 LLM 请求）；等待超时返回的是进展读数而不是失败 |
| `background_wait` / `background_output` / `background_kill` | 后台任务等待 / 读输出 / 终止。`background_wait` 默认等 120s、上限 86400s，**`timeout_secs=0` = 等到任务终态**（上限为任务剩余执行时限）；自己处理取消并先注销 waiter 再 settle（终态交付不因竞态丢失）；`background_output` 的 `read_mode` 只认 `head` / `tail`（省略 = `tail`）；**其他值报错并点名两个合法取值**，不静默按 `tail` 处理——否则拼错一次就会拿到**另一端**的输出，而回执里没有任何线索 |
| `ask_user_question` | **阻塞式**向用户提 1-4 个选择题（等待上限由设置 `ask_timeout_secs` 决定，默认 30 分钟、范围 10 秒–24 小时），回答以工具结果回填（见 §6.3） |
| `todo_write` | 维护本任务的待办清单（**覆盖式**：`todos: [{id, content, status, blockedBy?}]` 整份替换上一份，空数组 `[]` 清空）。单项 `id` 必填、数组内唯一、≤500 字符；`status` 三态 `pending` / `in_progress` / `completed`（「最多一个 in_progress」是给模型的规范，不硬拒；`cancelled` 已删除）；`blockedBy` = 本项依赖的待办 id 列表——只能引用本清单 id、不得重复 / 自引 / 引用未知 id / 成环（Kahn 拓扑排序），坏输入整份拒绝（未知字段也拒）。旧清单仍有未完成项时，省略 `blockedBy` 会继承同 id 旧项的依赖（只保留新列表仍存在的 id；显式 `[]` 清除；继承后成环则回退调用方原始入参）。新旧清单按值深度相等 → no-op（不写库、回 already up to date）；`planId` 在新计划（旧空 / 旧全 completed 且有变化）生成 UUID，其余沿用。回执含 `todos` / `changes{created,completed}` / `planId` / `unchanged` 与模型可见 `output`（qwen `llmContent` 语义）。语义对照 `QwenLM/qwen-code` 的 `todoWrite.ts` |
| `finish_task` | 结束当前任务并给出**交付结论**。模型只吐正文不调它时会追问一次（整轮限一次）；追问后仍以正文收尾则**按完成结束**，不记 error。支持结构化 `{status?, blocks[]}` 与自然语言回退 `{status?, result}`（`status` 缺省 done），渲染成一张**结论卡**显示在对话末尾（见 §6.4）；本轮正文原样留在对话流里，不折叠 |
| `use_skill` / `use_command` | `use_skill` 加载知识库条目（`SKILL.md`）说明（超长会截断），清单见系统提示 `<capabilities>` 段的「可用知识库」；`use_command` 加载命令指引，清单见 `<capabilities>` 段的「可用命令」（指令模板提到 `use_command` 才注入） |
| `mcp_reconnect` | 主动重连某个外部 MCP server（`server="*"` 重连全部） |
| `get_goal` / `update_goal` / `propose_goal` | 持久目标（见 §2.15；qwen Goal 移植）：`get_goal` 只读（持轮次许可时回快照，无许可回 `{active:false}`）；`update_goal` 提交 `complete` / `blocked` **提案**（由独立 verifier 按证据窗裁决，模型不能直接改状态；`blockerKind` + blocked 三轮审计）或 `waiting`（等待本会话后台任务）；`propose_goal` 向用户提议设目标（审批走 `engine::ask` 确认卡，批准后于本轮收尾时应用）。三工具在 `goal_enabled` 关闭或子代理 / 队友会话**完全不下发**；`goal_model_proposed=disabled` 时 `propose_goal` 不下发 |
| `request_teammate` / `assign_task` / `wait_teammate` / `list_teammates` / `dismiss_teammate` | **队友**（取舍见 `docs/DESIGN-subagent.md`）：`request_teammate(role?, task?)` 申请一个常驻队友并自动分配 `general-purpose-0001` 这样的短名字（缺省角色 `general-purpose`，自定义角色按其 id 前缀编号）；`assign_task(teammate, task, insert?)` 给已有队友派活或续接同一个子会话（**只用于同一件事的续接**：先判断新任务与该队友做过的任务是否同源；无关的新任务改用 `request_teammate` 新建队友，不要续接到旧队友会话）（它看得到自己的历史，看不到本对话）；`insert=true` 改成**插话**——不新建一轮，把那句话并进它**正在跑的那一轮**、在下一个轮次边界生效（用于补一句约束或补一个它现在就需要确定的值；它没在跑时会被拒并提示去掉 insert）；`wait_teammate(teammate?, timeout_secs?, full?)` 有界等待最新一轮（缺省 600s、上限 1800s——超时返回 `running:true` 的**进展读数**，不是失败；省略 `teammate` / `any` / `*`（且无同名队友）= 等**任意一个**队友：只认**本次等待开始之后完成**的终态，谁先到终态就立即返回谁（等待期间完成、已被回注认领的也返回），调用前早已结束的不重复返回，不等全部完成）；`list_teammates` 给名册（每行含该轮失败原因 `error`，摘要缺省折成一行、`include_summary=true` 给 ≤4000 字）与上限；`dismiss_teammate` 删除队友与全部历史（运行中要 `force`；无论是否活跃都先终止该会话的后台任务），回执带删前最后一份结论 `last_result`（全文）。结论每轮只交付一次：本任务里等到，或者跑完自动回注一条「队友交付」消息。**首次交付给全文、不截断**，正文超 4000 字另落盘并在末尾附路径（落盘失败如实说）；`already_delivered` 默认只回一行摘要 + 总字数 + 取全文形状，`full=true` 是显式重读全文。结论只认本轮 run 窗口（续接的第 2 轮若无产出，不得拿上一轮结论当本轮交付）。上限：并发 8、名册 16、不能再带队、任务正文 ≤ 8000 字节。队友**看不到本对话、也看不到别的队友**，且**不能向你提问**。角色 frontmatter 可选 `model` 指定队友模型（建会话前校验，非法 / 停用直接拒并列可用模型）；没写时队友会话读时回落父会话的模型与思考等级（不写快照）。它跑在自己的会话里，进度与结论在右栏「队友」块（名字点开子会话看完整过程；中文状态徽标、停止 / 删除（3 秒二次确认）、终态可展开结论、失败行显示原因）；那个会话不进侧栏，打开它时顶栏显示「队友会话」+「返回父会话」 |
| `get_teammate_transcript` | 只读地看队友**做过什么**（与上面「收结论」不同）：`teammate` 必填（名字或子会话 id），`run_id` 可指定某一轮（缺省最新），`max_lines` 限长。回执给渲染好的逐行过程（它收到的指令、它调过的工具与各自结果、它写过的正文）连同 `lines`（本次给出的行数）与 `truncated`（被限长时为真）。不改任何状态，也不占交付认领，所以随时可以重看 |

以上即当前内置全集（权威读数：`GET /api/tools` 的 `tools` 数组）。`use_skill` /
`use_command` / `mcp_reconnect` / `todo_write` / `finish_task` 是**条件性内置工具**，
由 `tools::assembly::append_conditional_defs` 与其余工具走同一条装配流水线；
其中 `todo_write` / `finish_task` 是**协议工具**。目标工具同样条件性追加，
判据是 `engine::goal::settings::goal_enabled` 且本会话不是子代理（`tools::assembly::append_goal_defs`；
`propose_goal` 另看 `model_proposed_allowed`）；子代理 / 队友工具同样条件性追加，下发有两道门：会话闸门是「**本会话不是子代理会话**」（`engine::subagent::can_dispatch`，`append_subagent_defs`）——队友不得再带队，所以它自己看不到这六个工具；角色闸门是 `team_tools`（缺省 false，`prompt::roles::ToolPolicy::allows`；`apply_role_policy` 会 retain 掉未开启角色的队友六工具，内置只有 `coder` 开启）。`<capabilities>` 的「可派发的角色」段同样看 `can_dispatch` + `policy.allows(REQUEST_TOOL)` + `roles::dispatchable()`（与 §2.9 口径一致）。

### 6.2 查询 API

```powershell
curl "http://127.0.0.1:7610/api/tools"
# → {"builtin":true,"tools":[{"name":"read_file",...}],"mcp_tools":[...],"plugin_tools":[...]}
```

`mcp_tools` 为已连接 MCP server 的工具（`mcp__<server>__<tool>`），`plugin_tools` 为已连接 HTTP 插件的工具
（`ex__<plugin>__<tool>`）。前端入口：设置 → 能力（`inventory` 分区，`Inventory.tsx`）的「工具」一节
（按来源分为内置 / MCP / 插件三组，各条默认折叠；同页另有只读的「规则」清单）。
设置 → 能力 → **技能**一节列出生效技能与两层技能目录（`GET /api/skills?session_id=`，标出每个目录是否存在）；
同页还有**动态工具**一节（`GET /api/tools` 的 `dynamic_tools`：注册 `POST /api/tools`（名称 / 说明 / 可选
type=object 的 JSON Schema）与二次确认注销 `DELETE /api/tools?name=`）；设置 → 提示词列出 system 全文、
首段上下文与身份 / 模型来源（`GET /api/prompt`）。后台任务仅存于内存，主进程重启后丢失。

### 6.3 用户提问（`ask_user_question`）

模型可以**阻塞式**向用户提 1-4 个选择题，把用户的选择当作工具结果拿到后再继续。
与「在正文里发问」的区别是后者**不阻塞**——正文发问时模型会按自己的假设继续往下做，
用户看到问题时改动已经落地了。实现见 `crates/app/src/engine/ask.rs`。

- **参数**：`questions`（1-4 个）；每项 `{ question, header(≤16 字符), options(2-4 个), multiSelect? }`；
  每个选项 `{ label(≤60 字符), description, preview? }`（`preview` 是选中时展示的 Markdown，仅单选有效）。
- **校验在代码里做**（不假定 provider 会执行 JSON Schema 的 `maxLength` / `minItems`）：问题数、选项数、
  各字段长度、重复问题、重复选项名，以及**保留选项名** `其他（自行输入）`——那一行由宿主自动追加，
  模型自己写同名选项会被拒，并收到一句可读的报错（含该怎么改）。
- **等待上限可配置**（默认 1800 秒 = 30 分钟）：设置键 `ask_timeout_secs`（范围 10–86400 秒，
  `PUT /api/settings` 可写）；设置 → 通用 → 「提问」有数字输入（失焦 / Enter 落盘）。同分区还有
  持久目标（`goal_enabled` / `goal_token_budget` / `goal_max_turns` / `goal_max_active_minutes` /
  `goal_model_proposed`）与全局技能目录（`skills_dir`）。
  超时后本次提问作废，模型收到一份**可执行**的说明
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

前端：提问卡片在 `frontend/src/features/chat/AskCard.tsx`（由 `Chat.tsx` 在活跃工具块里渲染），提交走 `api.answer`
（`frontend/src/api/client.ts`，保留行标签与后端
`ask::CUSTOM_LABEL` 逐字一致，两侧各有测试钉住）。

### 6.4 任务结论卡（`finish_task`）

**结论只出现一次，就是块列表。** `blocks` 是**按顺序渲染的块列表**，渲染成一张**结论卡**
（`frontend/src/features/chat/ToolCard.tsx` 的 `finish_task` 卡片）放在对话末尾；同一轮模型写出的正文
**原样留在对话流里**，不折叠、不藏（2026-11 操作者要求「完全不需要任何折叠」）。

- 为什么这么定：实测（2026-10-08，本机 7 次结束任务）有 **6 次**同轮正文与一句话摘要都非空、
  各 1200~2500 字、**措辞不同**——界面上因此是「正文气泡 + 工具行摘要 + 工具详情」三份结论。
  收敛不改库：正文照常落库（审计事实），只删掉摘要、只改渲染。
- 「不折叠」对**两条渲染路径**都生效：本轮实时（UI blocks）与刷新后（`messages`）。
  只改一条会重演「实时看到的与刷新后不一致」。
- **同一段话不得交付两次**：模型先把完整答案写成正文、被收尾追问后又把同一段答案写进 `blocks`，
  界面上就是「一遍完整正文 + 一张内容相同的结论卡」（操作者 2026-11 报的「输出重复」）。
  两处模型侧指令同口径挡住它：`finish.rs` 的写作规则要求交付走 `blocks`、正文只写过程与下一步；
  收尾追问 `engine/agent/round_support.rs::FINISH_NUDGE_HINT` 明说那段正文已经交付、不要在 `blocks` 里重复它
  （旧文案写「调用 finish_task 交付结论」，等于要求它重新产出）。
  两句都是**软约束**（模型可以不听），机械判据只到「两处都写着」：
  `crates/app/src/tools/desc_tests.rs` 的「交付不得在正文与结论块里各写一遍」。
- **进度汇报不是交付**：模型写到「已完成 A，还剩 B，要不要继续？」就停时，收尾追问只拉回一次
  （`engine/agent/round_support.rs::FINISH_NUDGE_HINT`），拉不回来那段正文就是最终结果——所以「一次做完」
  必须落在模型侧：内置身份正文（`Default.md` 的「No Mid-Process Requests for Approval」与自查闸）
  与追问文案点名同一批句式，并把「允许停下来问人」收窄到不可逆删除 / 凭据 / 对外发布三件事；
  `Default.md` 的「三个状态的门槛不一样」同时把 `partial` 限死为「被外部挡住」，「还剩几步」不算。
  两处同在场由 `crates/app/src/tools/desc_tests.rs` 的「进度汇报不得当交付」守着
  （反向对照：删掉任一侧的标记即红）。
- 成功的 `finish_task` 不再渲染工具行（结论就是那张卡）；**失败/未收尾**的调用照常渲染成
  普通工具行，让用户看见它没成功。判据是结果里的 `ok:true` **且** `finished:true`，
  与后端 `engine::agent::last_finish_result` 同口径。

#### 6.4.1 块列表（v4，2026-11；2026-12 加入自然语言回退）

报告的主形状是 `{status?, blocks[]}`：没有 `summary`，也没有 `report` 包装层（2026-11 操作者要求删除）。
`status` 取 `done` / `partial` / `blocked`，**可省略（缺省 `done`）**，并把常见同义词
（`completed` / `成功` / `部分完成` / `失败` 等）归一；`blocks` 是非空数组，**第一块就是用户读到的开头**。

**自然语言回退**（2026-12，对齐 Roo Code `attempt_completion` / Gemini CLI `complete_task` 的
单字符串交付工具）：小模型写不好嵌套 DSL 时，可直接传 `{status?, result: "结论正文"}`（也认
`text` / `content` / `message` / `answer` / `output` 等近义键），或直接把整段结论作为参数
字符串 / 把 blocks 数组作为参数。`result` 会被落成一个 `md` 块；`blocks` 同时存在时以 `blocks` 为准。

**形状宽容只到「抖动」为止**：`blocks` / `items` 是转义过的 JSON 字符串、单个块对象没包数组、
块字段用了近义键（`type` / `kind`、`text` / `content`、`items` / `entries`）、块 `t` 用了别名
（`markdown` → `md`、`paragraph` → `text`、`warning` → `note`）、字符串块 → `text` 块，
都在本地归一；**解不开的 JSON 字符串仍报错**（不得把解析失败静默当成成功）。
每次失败都回给模型可执行的修正提示：同时给出最简写法 `SIMPLE_HINT` 与结构化写法 `SHAPE_HINT`。

`blocks` 里的块**整体都没内容**（正文、条目、表头、行全空）时同样会被拒：空块本身保留
（带 `title` 的空分组是有意的分组标题），但一份渲染出来一个像素都没有的卡不算交付；
若同时给了 `result`，则回退到 `result` 文本。

> 旧 `report` 包装：`{report: {blocks}}` / `report` 数组 / `report` 字符串会被容忍（不丢旧调用）；
> `summary` 仅作为自然语言回退的兼容键，**模型侧文案不出现这个词**（`tools::desc_tests` 把守）。
> `SHAPE_HINT` 与 `SIMPLE_HINT` 只用于报错文案。
>
> 模型侧指令（`finish::report_contract` 加 `PURPOSE` / 可照抄示例 / 写作规则）是
> **九行块词汇表加示例**，不写否定句——描述里连 `summary` 这个词都不出现，
> 免得模型照着它写。工具 schema 的 `status` / `result` / `blocks` 都可选（无 `required`），
> 小模型可以直接传 `result`。未知块 `t` 两端都有降级出口：后端 `take_unknown` 原样保留
> `v` / `items` / 表格字段，前端 `report-plan.ts` 降级成文本或表格，`ReportCard.tsx` 的
> `default` 再兑底成可读文本（不抛错）；门禁 `finish-blocks.test.mjs` ⑤ 把守。

`blocks` **顺序即渲染顺序**（前后端都不排序），块数不设上限。每块的 `t` 是渲染器名：

| `t` | 字段 | 渲染成 |
| --- | --- | --- |
| `text` | `v` | 一段正文（行内 `code` 与**粗体**生效） |
| `list` | `title?`, `items[]`（字符串） | 条目列表 |
| `checks` | `title?`, `items[]`（`{label, value?, ok?, detail?}`） | 带 ✓ / ✗ / · 标记的检查项；带 `detail` 的行整行可点，展开明细日志 |
| `files` | `title?`, `items[]`（`{path, line?, add?, del?}`） | 改动文件 + 增删行数；变更行数 < 5 的文件默认折叠（可点「展开其余 N 个文件」）；`path:line` 可点击打开文件预览弹窗（`FilePeek`，`GET /api/file`）。**条目与数字由宿主生成**（见下） |
| `kv` | `title?`, `items[]`（`{k, v}` 或两元素数组） | 键值两列（读数/指标） |
| `table` | `title?`, `head[]`, `rows[][]` | 表格（列数按 `head` 对齐） |
| `code` | `title?`, `lang?`, `v` | 命令输出/代码块（保留换行，限高滚动） |
| `md` | `title?`, `v` | Markdown **正文**（不折叠；`title` 渲成小节标题，省略则直接是正文） |
| `note` | `tone?`（`info`/`ok`/`warn`/`err`）, `v` | 左侧色条的提示条 |

行内 Markdown（`**粗体**` / `` `code` ``）在**所有「一句话」位置**生效：段落、`list` 条目、
`checks` 的 `value`、`kv` 的值、`table` 的单元格。早先只有 list 条目走渲染，于是同一份报告里
`kv` 露星号、表格露反引号——看着像坏了。块级 Markdown（`note` / `md`）走完整 `renderMarkdown`。

**`GET /api/file` 是结论卡 `files` 路径点开的文件预览**（`frontend/src/features/chat/FilePeek.tsx`：
`ReportCard` 的 `files` 条目可点，弹窗显示后端切好的窗口、目标行高亮、位置/总行数/编码/截断徽标，
可复制路径 / 内容，失败给重试；后端实现 `crates/app/src/api/routes/files.rs::preview_file`）。
只读**三类位置**：会话工作区、数据目录（`skills/` / `memory/` / `Agents/` / `logs/`——技能与记忆
由 agent 直接改，天然在工作区外）、以及本会话内工具真正读写过的路径（`Db::tool_touched_paths`）。
判据是 canonicalize 后的**真实路径**：其余位置与 `..` / 软链逃逸一律 400，且文案点名这三类。
只返回目标行前后各 40/120 行的窗口，行号是原文**绝对行号**（不是数组下标）。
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
也不在体积超限时丢块。字节层面的上限（`crates/app/src/engine/agent/tool_names.rs` 的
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

`finish::BLOCK_TYPES`（模型能写哪些 `t`）、前端 `features/chat/report-plan.ts::BLOCK_KINDS`
与 `features/chat/ReportCard.tsx` 的 `case` 集合由门禁 `frontend/gates/finish-blocks.test.mjs`
三向比对（**数组同序**：后端注释写明顺序即推荐书写顺序）。改 `BLOCK_TYPES` 时必须同步前端清单与渲染器。
（旧树里的 `finishBlockContract.test.mjs` 与 `FinishCard.tsx` 已随 2026-12 前端重写删除；
「没有机械门禁」的那段窗口由这道新门禁关上。）
漂移的症状是**静默的**：后端多一种 → 界面上出现「未识别的块」；前端多一种 →
那个渲染器永远用不上。模型只读 description（`report_contract()` 一份文本，
无独立门禁），漏一种就永远收不到那一种。

### 6.5 Tavily 网络能力（内置工具，8 个）

2026-12 把 pi 扩展 `~/.pi/agent/extensions/tavily` 整份移植为 coder 的**内置工具**（不是 MCP server，
也不是 HTTP 插件：不需要 `mcp.json` / `plugins.json` 条目，也没有外部进程）。实现：
`crates/app/src/tools/tavily/`（`api.rs` REST 客户端 / `pool.rs` 多密钥池 / `format.rs` 输出格式化，
工具定义与分发在 `mod.rs`；`docs/DESIGN-architecture.md` 的内置工具落在它上）。

| 工具 | 说明 |
| --- | --- |
| `tavily_search` | 实时网络搜索：深度 / 话题（general/news/finance）/ 时间 / 域名黑白名单 / 语言 / 精确匹配 / 自动参数，可带 AI 答案（`include_answer`）、原文（`include_raw_content`）与图片。`query` **必填**；默认 `max_results=5`、`include_answer=true`、`include_raw_content=false` |
| `tavily_extract` | 从最多 20 个 URL 批量提取干净正文（`urls` **必填**）；`query` + `chunks_per_source` 做相关性重排 |
| `tavily_crawl` | 从入口 URL 爬取多页并提取正文（`url` **必填**；instructions、路径/域名正则、深度/广度/页数上限） |
| `tavily_map` | 发现站点的 URL 结构（`url` **必填**；只返回 URL，不含正文） |
| `tavily_research` | 深度多源研究报告（异步：创建 → `request_id` → 轮询；`max_wait_seconds` 0-300，默认 120）；**至少给一个**：创建给 `input`，轮询给 `request_id`；费用最高（mini 4-110 / pro 15-250 credits） |
| `tavily_usage` | 每个密钥的用量 / 额度 / 分项消耗 / 账号计划与 PayGo |
| `tavily_feedback` | 结果相关性反馈（beta，免费） |
| `tavily_keys_status` | 多密钥池状态（本地只读，不发请求） |

**密钥来源（按优先级，取第一个命中的来源）**：

1. **设置层**：设置 → 扩展 → **Tavily 密钥**（`settings` 表 `tavily_api_keys`，JSON 字符串数组；
   `GET /api/settings` 回显、`PUT /api/settings` 保存后**立即重建密钥池**，无需重启）
2. 环境变量 `TAVILY_API_KEYS`（逗号 / 分号 / 换行分隔），或 `TAVILY_API_KEY`
3. 密钥目录里的 `*.txt`（每行一个密钥，文件名为标签）：环境变量 `TAVILY_KEYS_DIR` 指定的目录，
   缺省 `<数据目录>/tavily-keys/`（`%APPDATA%\coder\tavily-keys`）

密钥池在**首次调用 tavily 工具时**加载一次（进程级；在设置页保存会自动重建，改密钥目录/环境
变量仍需重启），同时起一个一次性后台健康检查（逐个 `GET /usage`）。轮询调度；
`401/429/432/433/434/5xx/网络/超时` 换下一个密钥重试并让失败密钥进冷却（优先按 `Retry-After`，
否则按指数退避）；`400/403/404/422` 直接失败不换密钥。密钥原文**不进日志、不进工具输出**，
状态文本只显示标签。设置层留空（或清空）时回退到环境变量 / 密钥目录。

与上游的两处差异：**没有** `/tavily-status`、`/tavily-usage` 两个斜杠命令（coder 的命令是提示词载体，
不是可执行 handler），等价读数由 `tavily_keys_status` / `tavily_usage` 给出；上游的
`promptSnippet` / `promptGuidelines` 已并入各工具的 `description`。

## 7. MCP 与工具插件（外部工具）

coder 支持两类外部工具来源，**互相独立**：

| | MCP | HTTP 插件 |
| --- | --- | --- |
| 协议 | JSON-RPC 双工（stdio / streamable HTTP） | 纯 REST 三端点 |
| 实现 | `crates/app/src/integrations/mcp/mod.rs` | `crates/app/src/integrations/plugins/mod.rs` |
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
`enabled`（默认 true；false 的 server 既不连接也不暴露工具——显式重连/`connect_many` 同样跳过它）、
`lifecycle`（`eager` 默认，启动连接 / `lazy` **按需**——不自动连接，工具也不预先下发，见下）、
`requestTimeoutMs`（**同时**作用于连接与工具调用；缺省回落 30s 连接 / 60s 调用）、
`includeTools` / `excludeTools`（该 server 的**裸工具名**清单，精确匹配：`includeTools` 非空时只下发
列表里的工具，`excludeTools` 里的工具不下发也不可调用，两列同列时黑名单优先——见下）、
`whenUse`（可选字符串，一句话说明「什么时候该连接这个 server」；**只影响展示**——下发给模型的提示与
设置页卡片，不参与连接决策，见下）、
`extra`（**内部实现名，不是要你写的键**：本仓不认识的那些键都收在这里，`#[serde(flatten)]` 原样保留，
写回时一并带回去）。

**`lifecycle: "lazy"` = 按需加载**（2026-10-11 改语义）。工具 schema 只有在 server **连接之后**
才可能下发（必须先握手 + `tools/list` 才知道它有什么工具），因此 lazy 的 server 在任务开始时
**也不连接**，其工具不进请求。模型从系统提示 `<capabilities>` 段的「可按需加载的 MCP 服务器」得知清单，
调用 `mcp_reconnect(server="名称")` 连接；连接成功后该 server 的工具从**下一个工具轮**起进入
可用工具列表（同一次 run 内即生效，靠 `McpManager::revision` 驱动每轮的能力边界比较）。
断开或禁用后，工具从下一个工具轮起消失。

为什么需要这一档：MCP 工具的 schema 是**每个请求固定注入**的上下文开销。实测本机 5 个 server
（IDA / 逆向工具链 / 浏览器自动化等）共 394 个工具、约 63 万字节 schema ≈ **21 万 token/请求**，
而多数任务一个都用不到。改前 `lazy` 的语义是「首个任务前连接」——与 `eager` 的实际差别只剩
晚连几秒，工具一样全量注入。`mcp_reconnect(server="*")` 只重连**当前已连接**的 server，
不会把未连接的也一并加载（那正是这条设计要避免的）。

**`whenUse` = 给模型的「选型依据」**（2026-10-13 新增）。工具 schema 不在场时，`- 名称（传输）` 说明不了
「这个任务要不要连它」——写上 `whenUse` 后，`<capabilities>` 段的条目变成 `- 名称（传输）：<提示原文>`，
段首也点明这句话是适用场景。设置页 MCP 卡片同时显示这一行（单行省略，悬停看全文），因此
**字段名拼错时能当场发现**（多写的键被静默忽略，没有别的地方会报错）。未配置 / 空串 / 纯空白 = 未配置
（不留空尾巴）；进上下文前会折叠空白（换行不会撑坏列表）并按 200 字符截断（`mcp::MAX_WHEN_USE_CHARS`）。
它**不影响**连接、超时与生命周期；改它经 5 秒热重载生效，`<capabilities>` 段在**每个 run 装配 system 时重取**（不再是首轮上下文一次性注入），所以改完在下一个 run 就可见。

**`includeTools` / `excludeTools` = 按 server 过滤工具面**（2026-12-28 新增，借鉴 qwen-code）。
两列都写该 server 的**裸工具名**（`mcp__<server>__<tool>` 的 `<tool>` 段，不带前缀），**精确匹配**、
不做 glob；`includeTools` 非空时只有列表里的工具对模型可见，`excludeTools` 里的工具不下发也**不可调用**
（两列同时命中时黑名单优先）。判据唯一实现 `McpServerConfig::tool_visible`：`tool_defs` 与
`call_by_full_name` 共用它——被过滤的全名即使被模型幻觉出来，也只拿到一条结构化拒绝（说明是被
include/exclude 过滤）。两列**参与**连接参数比较（不在 `DISPLAY_ONLY_FIELDS`）：改清单触发重连，
工具面随下一次握手更新。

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

前端入口：设置 → 扩展（`ext` 分区，`frontend/src/features/settings/sections/Extensions.tsx`）里的 MCP 与插件两节：
MCP 请求按当前会话 `cwd` 解析项目级配置，支持「重新加载全部」与每项启停 / 重连 / 停止；
插件支持「重新加载全部」（`POST /api/plugins/reload`）、「＋ 添加插件」与行内「编辑 / 删除」（`PluginForm.tsx`：
名称 / URL / 启用 / 变量编辑，已有变量值不回显、留空不改、显式删除走 `remove_vars`；`POST /api/plugins/servers`、
`DELETE /api/plugins/servers/:name`），以及每项启停 / 重连 / 停止。详见 `docs/PLUGIN-API.md` §6。

---
## 8. 环境变量

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `CODER_PORT` | `7610` | HTTP 服务端口（`127.0.0.1`） |
| `CODER_DATA_DIR` | `%APPDATA%\coder` | 数据目录（可执行文件所在目录无关；SQLite、`mcp.json`、`plugins.json`、`skills/` 均在此） |
| `CODER_NODE` | `node`（按 `PATH` 解析） | `ahk_diagnostics` 与「写完 `.ahk` 自动诊断」用的 Node 可执行文件。**只在 Node 不在 `PATH` 上时才需要设置**（nvm / 非标准安装路径）；只写可执行文件路径，不带参数 |
| `CODER_DISABLE_HOOKS` | 未设置 | 置 `1` 时**整层关闭生命周期钩子**（等价于所有配置文件写 `disableAllHooks: true`）。用于「怀疑是某个 hook 脚本在捣乱」时二分——排查期间不必删用户自己的配置 |
| `TAVILY_API_KEYS` / `TAVILY_API_KEY` | 未设置 | Tavily 多 API 密钥的显式列表（逗号 / 分号 / 换行分隔；`TAVILY_API_KEYS` 优先）。设置层（`tavily_api_keys`）为空时才生效（见 §6.5） |
| `TAVILY_KEYS_DIR` | `<数据目录>/tavily-keys` | Tavily 密钥目录（`*.txt`，每行一个密钥，文件名为标签） |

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
<数据目录>/tavily-keys/ Tavily 多 API 密钥（*.txt，每行一个，文件名为标签；见 §6.5）
<数据目录>/tokens.txt   本地认证 token（三段一行；真实值只住这里，见 §2.17）
```

#### 数据库版本：逐级迁移（`v1 → v2 → … → LATEST`）

`data.db` 里带 `PRAGMA user_version`，进程启动时**在启动服务之前**与代码里的
`SCHEMA_VERSION` 比较，由 `crates/app/src/platform/db/migrations.rs` 的 `preflight` / `prepare` 分流：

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

当前无独立 `schemaVersion` 前端门禁（已随旧树删除）；三条约束由 `platform::db::测试` 与人工审守住：
改了 DDL 必须升版本；升了版本必须有对应步骤；迁移层必须被 `Db::open` 真正调用。

**版本历史（当前 v4）**：v1 = 重设前最后一版的形状（13 张表；`runs.status` 已有
六态 CHECK，其余五个封闭集合没有），v2 给那五个封闭集合补 CHECK——都是「拼错一个值就
静默失效」的列：

| 列 | 拼错的后果 |
| --- | --- |
| `messages.role` | 多一个值 ⇒ 发一份上游不认的请求（role 同时是 LLM 协议字段） |
| `scheduled_tasks.kind` | 拼错 ⇒ 那条定时任务永不触发，且 `last_error` 没有机会写 |
| `scheduled_tasks.enabled` | 写成字符串 ⇒ 读侧按 `!= 0` 判，语义反转 |
| `run_inputs.consumed` | 同上 ⇒ 待补注入的输入被读成「已消费」，静默消失 |
| `run_execs.ok` | 同上 ⇒ 交付门禁的两条判据都不认这一行 |

**v3（2026-12-28，纯数据迁移、结构不变）**：四个后台工具改名（`background_run` / `background_wait` / `background_output` / `background_kill`），v2→v3 在启动前把历史库里的旧名一次性抹平——`messages.tool_name`、`messages.tool_calls` 的 `function.name`、`run_events.payload` 的结构化 `tool`/`view` 字段、`run_execs.tool`；畸形 JSON 原样保留不阻断迁移，`result`/`args` 等自由文本不改写。迁移后执行一次整库 `VACUUM` 与 `PRAGMA optimize` 做库优化（失败只 warn，不阻断启动）。不做运行时旧名兼容。

**v4（qwen Goal 移植的存储面）**：v3→v4 四件事，均可在任意 v3 形状上重复执行：
① 删旧 Qoder 的单行目标表 `session_goals`（目标状态不迁移，整体被替换）；
② 新建只追加的 `goal_state_records` 表（transcript journal：`seq` / `uuid UNIQUE` / `session_id` / `run_id` / `payload` / `after_message_id` / `created_at`）与索引 `idx_goal_state_records_session(session_id, seq)`；
③ `messages` 在列尾追加 `goal_id` / `goal_revision` / `goal_turn_id` 三列（目标轮的上下文，NULL = 非目标轮）；
④ 删废弃设置键 `goal_max_token_budget` 的行（qwen 版预算键为 `goal_token_budget`）。
会话删除（`delete_session_rows`）与回退历史（`truncate_from_message`）都按会话清 `goal_state_records`。

同时明确三条**不改**的结构决定（详见 `crates/app/src/platform/db/schema.rs` 模块文档）：不开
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

> 系统指令固定文案是 `crates/app/src/prompt/builtin.rs` 的常量（见 §1.4.1）。
> 技能（Skills）分两层，顺序即优先级：`<工作区>/.coder/skills` →
> 全局（`<数据目录>/skills`，或 `skills_dir` 覆盖），同名技能以更具体那一层为准。
> `.pi/skills` 兼容层已删除（不再兼容其它编程工具的配置）。

**一个技能 = 一个子目录 + `SKILL.md`**。frontmatter 只认三个键（其余键静默忽略，与记忆同口径）：

| 键 | 作用 |
| --- | --- |
| `name` | 技能名（缺省用目录名）。`use_skill(name=…)` 与 `/技能名` 都按它寻址 |
| `description` | 一行适用场景，进系统提示 `<capabilities>` 段的「可用知识库」清单（缺省为空，清单里只显示名字） |
| `globs` | **可选**。逗号分隔的 glob（与规则**同一套语法、同一个拆分实现**）。本会话内工具读写过的文件命中它时，宿主替模型补一条**真实的 `use_skill` 调用对**（`assistant(tool_calls)` + 工具结果），正文由此进入上下文——就像模型自己调了 `use_skill` 一样，前端也渲染成普通工具卡 |

`globs` 的命中依据与规则完全同一份（见 §5.4）：`read_file` / `write_file` / `edit_file` 的 `path`，
归一为相对工作区后逐条比对。**每轮最多补 `skills::MAX_INJECTED_SKILLS`（3）条**——宽模式
（`globs: **/*`）会让十来个技能的正文一次性进上下文，那不会报错、只会让每轮请求翻几倍；
超出的技能仍列在「可用知识库」清单里，模型照常能 `use_skill` 取。

**判重按「整条调用对是否还在会话里」**：声明与结果两条都在 → 跳过（不重复塞正文）；
被压缩或硬裁剪吞掉后，下次碰到同类文件会再补一次。判据在 `engine::agent::skill_inject::already_loaded`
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
（`platform::db::MAX_TOUCHED_ARGS`），所以更早的访问掉出窗口后，技能也不会再被补——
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

1. **云端编的是 HEAD，不是工作树**：未提交改动不在产物里，脚本遇到脏工作树直接拒绝
   （`pwsh ./tools/cloud-build.ps1 -AllowDirty` 放行并告警；`build.ps1` 本身没有该开关）。
2. **`frontend/dist` 必须先于任何 cargo 步骤存在**：`crates/app/src/api/routes/mod.rs` 用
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
  它们不进二进制，编一遍只是白烧额度。这种情况要重编就显式 `pwsh ./tools/cloud-build.ps1 -Rerun`
  （`build.ps1` 没有 `-Rerun` 开关）。

### 门禁步骤（`gates.ps1` 是唯一实现）

> `check.ps1` 与 `build.ps1` 都 dot-source 同一个 `gates.ps1`，两边覆盖的步骤因此不会漂移：

| 步骤 | 命令 | 守什么 |
| --- | --- | --- |
| rustfmt | `cargo fmt --all -- --check` | 全仓格式 |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | 零告警 |
| Rust 测试（app lib） | `cargo test -p app --lib` | 单测；另钉用例数下限（`--bins` 静默跑 0 个会红） |
| Rust 测试（mdtable） | `cargo test -p mdtable` | workspace 成员，`-p app` 覆盖不到 |
| 前端类型检查 | `npm run typecheck`（`tsc --noEmit`） | **用了没导入 / 未声明标识符**——`vite build` 只转译不查类型，这条缺了坏代码能直接上线 |
| 前端契约 + 单测 | `npm test` | 跑 `frontend/gates/*.test.mjs` 全部门禁（2026-12-24 当前 11 道：`tokens` / `contrast` / `layout` / `routes` / `contract` / `code` / `schedule` / `finish-blocks` / `health` / `poll` / `sse`；地图见 `.coder/memory/前端总览.md`） |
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
| `frontend/**`、`crates/app/src/**`（前端门禁读后端 DTO/路由表） | tsc / 前端契约 + 单测 / vite 构建 |
| `docs/**`、`.coder/**`、`AGENTS.md` | **无机械步骤**（旧前端门禁已删；文档同步靠人工审） |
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

