# 设计：模型用途绑定 · 思考配置 · 设置界面重构

> 状态：已实施（本文档先于实现写成，实施后逐条回填了「实测/验证」）。
> 关键词：默认模型、子代理模型、模型用途绑定、思考等级、设置页重构。
>
> **时效定位**：本文的「需求 → 决策 → 为什么否掉首版」仍有效，是决策依据的存放处。
> 但 §2 的现状快照与行号引用已过期（实施后又改过多轮），§3.5 的界面草图也被「设置改全屏页」
> 那轮重排覆盖——这些部分请当历史读，不要当现状引用。现行事实看三处：
> `docs/CONFIGURATION.md` §1.1.1 / §1.1.2、`.coder/memory/模型配置与用途绑定.md`、以及代码。
> 两条已推翻的写法：后端字段 `model_resolution` 从未落地（真实键名是 `model_purposes`），
> 以及思考**预算**（已整套移除，不存在「发 effort + budget」）。

## 1. 需求与验收标准

用户原话拆解：

| # | 需求 | 验收标准（可判定） |
|---|---|---|
| R1 | 支持配置默认模型 | 设置页能明确指定「默认模型」，并显示它当前实际生效于哪些用途；引用了不存在的模型时界面**显式**提示 |
| R2 | 支持配置默认子代理模型（如探索类子代理） | 能配「子代理默认模型」与**按子代理类型**的模型（general / explore / 自定义类型）；执行子代理时真的用上该模型 |
| R3 | 设置界面重构，交互与管理更好 | 模型相关配置集中在一处；能一眼看出「哪个用途在用哪个模型」；不引入「可以忘记的状态」 |
| R4 | 思考等级（如 high / max） | 能关掉思考、能设等级；等级按模型声明的能力收敛、按上游格式发送；**哪些参数真的生效必须有实测证据**，界面不得对未生效的能力做假保证。注：此条已被推翻重做（见 §3.4），预算维度已移除 |

非目标（本轮明确不做，见 §7）：为标题生成/上下文压缩单独配模型、按项目配模型、主动探测上游能力。

## 2. 现状（实测与代码证据）

### 2.1 模型解析链

> ⚠️ 本节与 §2.2 是**设计前的现状快照**，行号已全部漂移，且「子代理不继承父会话模型」
> 这一行为已被本设计改掉（见 §3.1）。只当「当时为何要改」的证据读。
> 现行入口：`settings/mod.rs::resolve_model`（返回 `Resolution`）与 `agent/mod.rs::load_llm_config`。

- 主 agent：`agent/mod.rs:758` → `load_llm_config(state, session_id)`（`:2323`）→
  `settings::active_model_for_session(db, Some(session_id))`（`settings/mod.rs:81`）。
  优先级：会话级 `session_models` → 全局 `llm_active` → 首个模型；指定模型名失效时回落全局。
- 子代理：**不继承父会话模型**。链路
  `agent/mod.rs:1171(is_subagent)` → `subagent::execute`（`subagent/mod.rs:1062`）→
  `run_single`（`:749`）→ `create_session` 子会话（`:819`）→ runner（`:899`）→
  `agent::run_subagent`（`agent/mod.rs:38`）→ `run_exec` → `load_llm_config(子会话id)`。
  子会话在 `session_models` 无条目 ⇒ 落回全局 `llm_active`。
  **含义：父会话显式选了模型 X，子代理仍用默认模型——与直觉不符，属需要一并修正的行为。**
- 子代理**类型名**在 `run_single` 里可用：`sub.effective_agent()`（见 `:848` 已用于 Start 事件）。
- `.coder/agents/*.yaml` 解析 `name` / `description` / `when_to_use` / `tools` / `instructions`（YAML）
  （`agents.rs:139-145`），**没有** `model` 字段。

### 2.2 请求体与思考参数

- 请求体唯一组装点：`llm/mod.rs::build_request`（`:474`），当前只会写 5 类键：
  `model` / `messages` / `tools`(非空) / `max_tokens`(>0) / `stream`+`stream_options`。
  **没有任何 extra-body 透传通道**。
- 配置三层链：`settings::ModelCfg`（`settings/mod.rs:10-27`，持久化 JSON 数组）
  → `agent::load_llm_config`（`:2323`）→ `llm::LlmConfig`（`llm/mod.rs:76-93`）→ `build_request`。
- 读侧已就绪：`TokenUsage.reasoning_tokens`（`llm/mod.rs:104-108`）已解析并落用量。
- 写侧已有：`StreamEvent::Reasoning`（`:958`）由 `delta.reasoning_content`（`:1005`）驱动，
  经 `agent/mod.rs:1635` 上报为 `block_type="reasoning"`，前端 `messages.jsx` 的 `ReasoningBlock` 渲染。
  **不落库**（`fold_stream_into` 显式丢弃），只在实时流里可见。

### 2.3 上游对思考参数的接受度（真实网关实测，2026-10-04）

对本机 OpenAI 兼容网关（`http://127.0.0.1:3099/v1`）逐个打真实请求，`max_tokens` 给小值：

| 参数 | 状态码 | 是否生效（看 `reasoning_content` 帧数与 reasoning_tokens） |
|---|---|---|
| 基线（无参数） | 200 | `deepseek-v4-pro`/`-flash`/`-1-flash`/`glm-5.3` **默认就思考** |
| `"thinking":{"type":"disabled"}` | 200 | **生效**：reasoning 帧 74 → 0，rt 300 → 0 |
| `"thinking":{"type":"enabled","budget_tokens":1024}` | 200 | 无变化（忽略） |
| `"enable_thinking": true/false` | 200 | 无变化（忽略） |
| `"reasoning_effort": "low"/"high"/"max"` | 200 | 无变化（忽略） |
| `"chat_template_kwargs":{"thinking":false}` | 200 | 无变化（忽略） |
| `"thinking_budget": 4096` | 200 | 无变化（忽略） |

三条结论直接决定设计：

1. **「关思考」有真实可用的字段**（`thinking.type = "disabled"`），因此开关是**真能力**，可以如实承诺。
2. **「思考等级」在本网关无效**：所有候选字段名都被静默忽略（不报错、不改行为）。
   因此等级**只能按业界惯例发标准字段**（`reasoning_effort`；当时还考虑过 `thinking.budget_tokens`，
   现已随预算维度整套移除，见 §3.4），
   并在界面上如实标注「取决于上游是否支持」——**不得**在界面上承诺「设成 max 就一定思考更久」。
3. 基线默认就思考 ⇒ 「开」的正确实现是**不发任何参数**（跟随上游默认），而不是发 `enabled`。

额外发现（同批修复）：本网关部分模型用 **`reasoning`** 字段返回思考，而客户端只读
`reasoning_content`（`llm/mod.rs:1005`）⇒ 那些模型的思考内容被静默丢弃、前端思考块为空。
这会让「思考配置」看起来无效，属同一功能的必要修复。

### 2.4 错误行为（决定要不要做兜底）

`classify_http_error`（`llm/mod.rs:293`）把普通 400 归为 `Upstream` → `is_retryable()=false`
→ `recovery=GiveUp`：任务**立即失败、零重试**，用户看到
「LLM 调用失败: 上游返回错误: 400: …」。本网关对未知字段宽容（不 400），
但**异构网关可能对未知字段直接 400**——那样新增思考参数就会让任务从「能用」变成「全挂」。
故必须做「参数被拒 → 去掉参数重试一次」的降级（§3.4）。

### 2.5 设置界面现状

> **本节是设计前的快照（写于 2026-10-04 重构之前），行号为当时读数，现已全部漂移。**
> 界面的**当前**形态与分区清单见 `.coder/memory/设置页布局.md`（权威）。
> 两处差异最容易误导后来者，先在这里点明：① 设置早已不是弹窗，而是**全屏页面**
> （`position: fixed; inset: 0`）；② 分区已从 7 个增到 **8 个**（新增 `catalog`「工具与能力」，
> 收的是原先侧栏「🧰 工具」弹窗的内容），且模型分区**已有** `settingsModel.test.mjs` 覆盖。

- 弹窗 `.modal.settings` 双栏（`App.jsx:3302-3777`），7 个 tab 由 `settingsTab`（默认 `'model'`）驱动。
- 模型分区：`App.jsx:3368-3440`；草稿态 `settings.llm_models` + `settings.llm_active`，
  展开态 `expandedModels`（默认全折叠）；7 个字段控件在 `3389-3435`；
  `updateModel` `2534` / `addModel` `2537` / `removeModel` `2544` / `setActiveModel` `2551`；
  保存走弹窗底部 `saveSettings`（`:2463`）→ `putSettings`（`api.js:114`）。
- 「通用」分区混用三种保存语义：草稿+保存（skills_dir）、即时（桌面通知走 localStorage）、
  即时请求（轮换口令）。
- **模型分区零测试覆盖**；而 settings 相关其他分区有按**字面量**扫 `App.jsx` 的测试
  （如 `uiCopy.test.mjs` / `narrowLayout.test.mjs` / `settingsFoot.test.mjs`；
  当时还有两个已删除的 `toolsTab` / `toolsLive`）
  ⇒ 重构搬走文案/类名会连带红（「改一半」高危区，必须逐个核对）。
- 无通用组件抽象可复用（只有 `settingsCards.jsx` 的 6 个展示组件）。

## 3. 设计决策

### 3.1 统一「模型用途」解析器（R1 + R2 的核心）

把「哪个用途该用哪个模型」收敛成**一个**解析函数，每个用途一条**显式**的解析链：

```rust
pub enum Purpose<'a> {
    /// 主对话：会话级指定 → 默认模型
    Chat { session_id: Option<&'a str> },
    /// 子代理：类型专属 → 子代理默认 → 父会话级指定 → 默认模型
    Subagent { agent_type: &'a str, parent_session_id: &'a str },
}
pub fn resolve_model(db: &Db, purpose: Purpose<'_>) -> Resolution;
// Resolution { model: Option<ModelCfg>, source: Option<ModelSource>, problems: Vec<String> }
```

- **为什么子代理链要含「父会话级指定」**：现状是父会话选了模型、子代理却用另一个（§2.1），
  用户无法解释。纳入链条后默认行为变成「子代理跟父会话一致」，而「子代理默认」「类型专属」
  两层让「想让子代理用便宜模型」成为显式配置。每层都有唯一用途，不重叠。
- `active_model_for_session` 保留为 `Purpose::Chat` 的薄包装（现有调用点零改动）。
- 解析结果**同时**能回答「这一层的值来自哪里」（回填界面用，见 §3.5），因此返回
  `Resolution{model, source, problems}`，`ModelSource` 枚举（`settings/mod.rs`）：`SessionOverride` /
  `SubagentType` / `SubagentDefault` / `ParentSession`（子代理跟随父会话）/ `Default` / `FirstAvailable`。
- **失效名字不静默**：名字已不存在时回落下一层并返回 `problems`（界面红字提示）。
  不拒绝保存——模型可能临时改名，拒绝会让用户改个名字就存不进去（与旧 `tool_policy` 的
  「宽容解析 + problems 上报」同口径；该模块已于 2026-10-08 删除，此处仅作口径参照）。

### 3.2 存储契约

| 键（settings 表） | 形状 | 语义 |
|---|---|---|
| `llm_active`（沿用） | 字符串 | **默认模型**名。UI 上正名为「默认模型」，存储与兼容都不变 |
| `subagent_models`（新增） | `{"default": "...", "types": {"explore": "..."}}` | 子代理默认模型 + 按类型覆盖；**空串 = 未配置 = 跟随上一层** |
| `llm_models`（沿用，元素加字段） | 数组 | 每个模型新增 `thinking_level` / `thinking_map` / `thinking_format` / `effort_mode`（`#[serde(default)]`，老库读回即默认值）；旧 `thinking` / `thinking_effort` 只读并迁移一次 |

- 新增模块 `subagent_models.rs`，**照 `session_models.rs` 的既有模式**（同表、JSON、无迁移）。
- 清理：`types` 里引用了已不存在的子代理类型时，解析忽略并报 problem；
  **不主动删除**（用户可能只是临时移走了定义文件）。

### 3.3 子代理模型的注入点

两个候选：

| 方案 | 做法 | 评价 |
|---|---|---|
| A. 写 `session_models` 子会话条目 | 复用现有按 session_id 解析的链路，零签名变更 | **否**。`session_models` 是「用户对这个会话的显式选择」，写进去会污染用户可见状态（前端会显示子会话有独立模型）；且子代理会话是保留的历史会话，条目只有靠「每个终态出口都记得清理」才不会单调增长——7x24 不允许这种「靠记性」的有界性 |
| B. 扩展 `SubagentRunner` 签名 | 加一个 `Option<String>`（模型名覆盖），执行期参数，无持久化 | **采用**。无状态、无增长、无清理遗漏；代价是签名变更 3 处（`main.rs::make_subagent_runner` 注册、`subagent/tests.rs` 两处 stub） |

落地：

```
subagent::execute → run_single（在此按 sub.effective_agent() 解析出模型名）
   → (runner)(state, session_id, task, mode, model_override)
   → agent::run_subagent → run_exec → load_llm_config(state, session_id, model_override)
```

`load_llm_config` 的 `model_override` 为 `Some` 时按名字取模型（取不到则回落正常链条并 warn）。

### 3.4 思考等级（**已于第二轮重做**，设计取自 pi）

> 本节原先记录的是首版实现（`thinking` 开关 + `thinking_effort` 等级两个字段 + 预算映射）。
> 该版本已被推翻：等级现在是**单一维度**，预算整套移除，并新增能力收敛与按格式发送。
> 当前权威描述在 `docs/CONFIGURATION.md` §1.1.2；本节只保留两条**不能回退**的决策依据。

**首版为什么被推翻**（两条都写下来，免得以后又退回去）：

1. **两个字段表达同一件事**：`thinking`（开关）+ `thinking_effort`（等级）天然产生
   「等级有值但开关是 off」这种必须靠约定排除的组合，且无法描述「这个模型不支持 xhigh」。
   现代做法（pi `ModelThinkingLevel`）是单维度：`off` 就是最低那一档。
2. **思考预算是旧玩法**：`budget_tokens` / `thinking_budget` / `thinking_token_budget`
   在不同上游叫不同名字、且大量上游直接静默忽略。发一个不会生效的字段，
   比不发更坏——它让用户以为预算生效了。已整套移除（连设置字段都不保留）。

**保留自首版且仍然成立的部分**：

- **400 降级**（`llm::post_chat_request`，流式/非流式共用）：带思考参数收到 400/422 时
  去掉思考参数重发一次（只降一次）。异构网关对未知字段直接 400 是常见行为，
  少了它用户看到的会是「以前能用、一开思考就全挂」。
  现已加强为「被拒一次即记住」：`llm::mark_thinking_rejected` 记录模型名（FIFO 上限 64），
  后续请求直接按「不发送」构造，不再每个请求白撞一次 4xx；保存模型设置会清掉该记忆。
- **`reasoning` 与 `reasoning_content` 并列解析**（`StreamDelta`）：只认一个会让那些模型的
  思考内容被静默丢弃（前端思考块永远为空）。

**当前实现的三条硬规则**（细节见 `crates/app/src/thinking/mod.rs` 与 `CONFIGURATION.md`）：

- 请求的等级先按模型声明的能力收敛（先向上找最近的更高等级，再向下），
  而不是把一个上游不认的等级直接发出去等它报错。
- 按上游格式写对应字段（`reasoning_effort` / `thinking.type` / `reasoning.effort` /
  `enable_thinking` / 顶层字符串 / `chat_template_kwargs`），`auto` 按 `base_url` **与模型 id** 探测。
- 关闭思考要发**该格式的关闭形态**；`openai` 与 `string-thinking` 没有公认关闭值，
  只在用户显式写了 `off=值` 时才发。

**400 降级**（`llm/mod.rs`，两条路径共用 helper）：

```
发请求（带思考参数）→ 400/422 → warn 日志 → 重建请求体（不带任何思考参数）→ 再发一次
```

- 只在**首次**400 时降级一次，不会与既有重试叠加（`chat_full` / `chat_stream` 内部，
  单次调用内完成，`retry_with_backoff` 语义不变）。
- 降级发生后，本次调用的思考配置**不生效**——因此把降级原因写进 `tracing::warn`，
  且**不**在界面承诺任何事（界面文案已经说明「取决于上游」）。

**顺带修复**：`StreamDelta` 并列解析 `reasoning` 字段（与 `reasoning_content` 同义），
否则部分模型的思考内容永远为空。

**界面文案的诚实边界**（写入代码常量与文档，避免后人不慎改成承诺）：

- 关闭：真能力（已实测）。
- 等级：按 OpenAI / Anthropic 惯例发送；**部分网关忽略它**，不可承诺效果。

### 3.5 设置界面重构（R3）

模型分区重排为三段，全部收在**草稿 + 统一保存**（与现状一致，不引入第二种语义）：

1. **用途绑定**（顶部，回答「谁在用哪个模型」）
   - 默认模型（下拉）
   - 子代理默认模型（下拉，含「跟随默认模型」空选项）
   - 每个子代理类型一行（下拉，含「跟随子代理默认」空选项）
   - 每行右侧显示**解析结果**（如「→ DeepSeek V4（来自子代理默认）」），来自后端
     `GET /api/settings` 的 `model_purposes` 字段——让用户看到真实生效值而不是猜。
2. **模型库**（中部）：模型卡列表
   - 卡头摘要行：名称 / 模型 ID / 状态点 / 徽标（`默认`、`被 N 处引用`）
   - 展开后：连接（Base URL / API Key）+ 模型参数（显示名 / 模型 ID / 上下文窗口 / 最大输出 / 图片）
     + **思考**（开关 + 等级，含「取决于上游」说明）
   - 引用中的模型**删除前提示**，避免出现悬空引用
3. **失效引用提示**（底部）：列出「引用了不存在的模型名」的用途，逐条给出清除按钮
   ——这是现状缺失的可管理性（`llm_active` 指向已删模型时界面完全无感，只在运行时静默回落）。

新增前端文件 `frontend/src/settingsModel.js`（纯逻辑：用途列表构造、引用计数、失效引用检测、
payload 组装）+ `frontend/src/settingsCardsModel.jsx`（组件；实际落地时拆到了卡片组件层，
并随后被「设置改全屏页」那轮重排覆盖）。后端 `model_purposes`
只做数据源，展示逻辑留在前端纯函数里便于单测。

**不引入「可以忘记的状态」**（项目级工具开关那条历史教训，该机制已于 2026-10-08 删除）：所有用途绑定的目标工作区无关，
是全局设置，因此不需要工作区选择器；下拉值全部来自当前 `llm_models`，没有「上一次的草稿」
跨会话残留问题。

## 4. 影响面清单（改动完整性）

| 层 | 位置 | 改动 |
|---|---|---|
| 设置模型 | `settings/mod.rs` | `ModelCfg` +2 字段；`Purpose` / `resolve_model` / `ModelSource` / `problems`；`active_model_for_session` 变薄包装 |
| 设置存储 | `subagent_models.rs`（新） | 子代理模型映射（读写、单测） |
| LLM 客户端 | `llm/mod.rs` | `LlmConfig` +`thinking`；`ThinkingPlan`；`build_request` 组装；400 降级 helper；`reasoning` 字段解析修复；11 处字面量构造点同步 |
| Agent | `agent/mod.rs` | `load_llm_config` 加 `model_override`；`run_subagent` 传递 |
| 子代理 | `subagent/mod.rs` | `SubagentRunner` 签名 +1 参；`run_single` 解析并传入 |
| 集成 | `main.rs`（`make_subagent_runner`） | runner 闭包签名同步 |
| HTTP | `routes/mod.rs` | `SettingsDto`/`SettingsPut` 增字段；`model_purposes` / `model_references` 计算 |
| 前端 | `settingsModel.js(x)`（新）、`App.jsx`、`api.js`、`styles.css` | 模型分区重构 + 思考配置 + 失效引用提示 |
| 测试 | `settings/tests.rs`、`subagent_models` 内测、`llm/tests.rs`、`agent/tests.rs`、`subagent/tests.rs`（stub 签名）、`frontend/src/settingsModel.test.mjs`（新） | 见 §5 |
| 文档 | `docs/CONFIGURATION.md`、`docs/USAGE-agents.md`、`.coder/memory/`（子代理子系统 / 新增模型配置记忆）、`crates/app/src/prompt_builtin.rs` 的 `ENGINEERING_FACTS` 若涉及模型默认值 | 同步 |
| 反例护栏 | `frontend/src/uiCopy.test.mjs` / `narrowLayout.test.mjs` / `settingsFoot.test.mjs`（当时还有已删除的 `toolsTab` / `toolsLive`） | 逐条核对字面量不被打散 |

## 5. 测试计划

后端（`cargo test -p app --bins`）：

1. `resolve_model` 每条链：Chat（会话级覆盖 / 默认 / 失效回落）、Subagent（类型 > 子代理默认 >
   父会话 > 默认，逐层覆盖与空串跟随）。
2. `subagent_models` 存储：读写往返、脏数据回落、空串语义。
3. `ThinkingPlan`：`on`（不发）/ `off`（发 disabled）/ 各等级（**只发按格式选定的单一等级字段，
   一个预算字段都不发**；`budget_tokens` / `thinking_budget` / `thinking_token_budget` 由
   `llm/tests.rs` 反向断言钉住）；`off` + 等级 → 不发送；未知值回落默认（宽容）。
4. `build_request`：三种思考形态的请求体逐键断言；`Follow` 时**请求体与旧版逐字节一致**
   （不能因为新增字段改变既有 payload）。
5. 400 降级：stub 上游，首次 400 断言「第二次请求体里思考参数消失」且**只降级一次**。
6. `reasoning` 字段：stub SSE 用 `reasoning` 返回 → 产出 `StreamEvent::Reasoning`。
7. 子代理模型注入（agent 集成）：配了类型专属模型 → 子会话 run 的请求体 `model` 命中该模型。
8. 前端 `settingsModel.test.mjs`：用途行构造、引用计数、失效引用检测、payload 组装、
   「跟随上一层」的空值语义。

变异验证（至少一条）：把「子代理类型专属优先」改成「无条件用默认」→ 用例 1/7 应变红。

## 6. 验收命令

```powershell
pwsh ./check.ps1    curl "http://127.0.0.1:7610/api/settings"     # 含 subagent_models / model_purposes / model_references / thinkinguild.ps1            # 部署（看门狗替换 + 重启）
# 线上读数
curl "http://127.0.0.1:7610/api/settings"     # 含 subagent_models 与 model_resolution
```

浏览器点验：设置 → 模型，改默认模型 / 子代理默认 / 类型专属，保存后刷新确认落库；
把某用途指向一个不存在的模型名，确认界面出现失效提示。

## 7. 明确不做（YAGNI）

- 不为「标题生成」「上下文压缩」单独配模型：它们复用默认模型已够，多一层配置多一处要维护的
  一致性。将来真需要时，`Purpose` 枚举加一个分支即可（本设计已把扩展点留好）。
- 不做主动能力探测（发请求去探测上游是否支持某参数）：与本仓「健康读数被动观察」的既有口径冲突，
  且会给上游产生额外调用。
- 不做按项目/按工作区配模型：模型是账号级资源，与工作区无关。
- 不做 `reasoning_effort` 的「等级真的生效」保证：实测证据不支持（§2.3）。
