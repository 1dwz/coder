//! 设置模型层：多模型配置 + **模型用途解析**。
//!
//! 存储于 settings 表：`llm_models`（JSON 数组）+ `llm_active`（默认模型名）。
//! 早先还能从旧的单模型键（`llm_base_url` / `llm_api_key` / `llm_model`）合成，
//! 已于 2026-10-29 删除：本机库的 `llm_models` 一直存在，那条兜底分支从未被走到过
//! （单人使用、未分发，不存在“旧库只剩单模型字段”的情形）。
//!
//! # 模型「用途」（本模块的核心概念）
//!
//! 同一个模型库会被**多个用途**使用，每个用途有自己的解析链，全部收敛在
//! [`resolve_model`] 一个函数里（每个用途一条显式链条，不散落在调用点）：
//!
//! - [`Purpose::Chat`]（主对话）：会话级指定 → 默认模型 → 首个可用模型。
//! - [`Purpose::Title`]（会话标题生成）：标题模型 → 默认模型 → 首个可用模型。
//!   链头是**自己的绑定**（`llm_title_model`），因为标题生成是每次新建会话都要跑的
//!   一次短输出调用：让它跟主对话走同一个（往往是最大最贵的那个）模型，既慢又贵，
//!   而它只需要「读一句话、写一句话」的能力。
//! - [`Purpose::Polish`]（输入区「优化指令」）：优化模型 → 默认模型 → 首个可用模型。
//!   同样是自己一条绑定（`llm_polish_model`）：这是一次**非流式短输出**调用，
//!   而主对话模型常是能力最强、最慢的一个；弱模型在这件事上反而更好（短输出、
//!   要求「只改写不思考」），用户有权为它单独挑一个便宜、快的模型。
//! - [`Purpose::Locate`]（`locate_code` 的定位子循环）：只有自己的绑定（`llm_locate_model`），
//!   **不回落默认模型**。它按设计跑在免费的小模型上；悄悄滑到主对话模型身上，等于拿最贵
//!   的那只去跑子循环（而子循环一次就是好几轮）。
//!
//! # 两条宽容原则（与 `tool_policy` 同口径）
//!
//! 1. **解析不抛错**：候选模型不存在（被删/改名）或未启用（Base URL 为空）时**跳过并记 problem**，
//!    继续下一层；链条走完都没有就回落到首个可用模型。绝不因为一处配置失效就让整个 LLM 不可用。
//! 2. **失效必须可见**：每个 problem 都会随 [`Resolution::problems`] 带到 `GET /api/settings`，
//!    界面得以显示「这条绑定没生效」。静默回落正是「我明明配了却没生效」的成因。

use crate::platform::db::Db;
use serde::{Deserialize, Serialize};

/// 本地网关模型自动发现（`GET {base}/models` → 有数据的条目并进模型列表）。
pub mod discovery;

/// `settings` 表里「值是 JSON 数组」的键的统一读法。
///
/// 唯一目的是把「读库失败」与「没有值/值已损坏」分开：前者必须上抛，否则消费方的
/// 「读→改→写回整份」会把库里真实那批数据覆盖掉（详见 `kv.rs` 模块文档）。
/// 置顶 / 别名 / 书签三个消费方必须同源。
pub mod kv;

/// 一个模型配置。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelCfg {
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    /// 上下文窗口（tokens），0 = 未设置（不做历史裁剪）
    #[serde(default)]
    pub context_window: u64,
    /// 最大输出 tokens，0 = 未设置（不传给上游）
    #[serde(default)]
    pub max_tokens: u64,
    /// 模型是否支持图片输入
    #[serde(default)]
    pub vision: bool,
    /// 服务端按模型下发的 turn-budget 档位表（Qoder `dynamic_turn_budget.models[key].limits`，
    /// 缺省 `CTc = [24,48,96,192,384]`）。`None` = 未配置 → 不注入任何 turn-budget 提醒
    /// （Qoder `VCi` 无配置时返回 undefined）。
    ///
    /// 为什么放在模型配置上：原文的档位表就是**按模型 key** 下发的（`Object.hasOwn(t.models, A.key)`），
    /// 「这个模型有预算、预算几档」是模型的属性，不是进程全局设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_budget_limits: Option<Vec<u64>>,
    /// 思考等级：**空串（默认）= 不指定**（不发送任何思考参数，跟随上游默认）；
    /// 否则为 `off` / `minimal` / `low` / `medium` / `high` / `xhigh` / `max` 之一。
    ///
    /// 等级是**单一维度**（`off` 就是最低那一档），不是旧实现的「开关 + 等级」两个字段：
    /// 两个字段天然产生「等级有值但开关是 off」这种必须靠约定排除的组合，也无法表达
    /// 「这个模型不支持 xhigh」这类能力信息。归一为发送计划的唯一实现在 [`crate::model::thinking::plan`]。
    #[serde(default)]
    pub thinking_level: String,
    /// 该模型支持的思考等级：逗号分隔的 `等级` 或 `等级=上游取值`，`-` 表示不支持该等级。
    ///
    /// 留空 = 未声明 = 默认支持除 `xhigh` / `max` 外的全部等级；非空即白名单。
    /// 语法与语义见 [`crate::model::thinking::capability`]。
    #[serde(default)]
    pub thinking_map: String,
    /// 思考参数的发送格式：`auto`（按 `base_url` 与模型 id 探测）或
    /// [`crate::model::thinking::Format`] 的取值之一。字段名发错不会被上游报错，只会被静默忽略。
    #[serde(default)]
    pub thinking_format: String,
    /// 是否发送 `reasoning_effort`：`auto`（探测）/ `on` / `off`。
    #[serde(default)]
    pub effort_mode: String,
    /// 条目的来源标记：空串 = 手工添加；[`discovery::SOURCE_LOCAL_GATEWAY`] =
    /// 由「发现本机模型」自动导入。
    ///
    /// 它只影响界面的分组与徽标，**不参与**任何解析/请求逻辑——但必须有：
    /// 从同一个网关自动扫进来的 50 条与用户手填的一条，在列表里长得一模一样时，
    /// 用户无法判断「这条删了以后还会不会被自动加回来」，也无法一眼看出哪些是
    /// 自动采集的。来源是写入方（发现流程）知道、读取方无法推断的事实，因此落库。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// 上游**上一次**报告的能力元数据快照（`GET {base}/models` 的读数）。
    ///
    /// 它不是第二个事实来源，而是「上游是这么说的，用户是这么填的」这两份读数的**对照**：
    /// 落库的是**上游基线**，生效的仍是上面那几个字段（用户手填的值永远不会被覆盖）。
    ///
    /// 为什么需要它（2026-12 操作者实例）：`deepseek-v4.1-flash` 的上游窗口是 1,000,000，
    /// 用户故意改成 400,000 来压住开销。**只补不覆盖**保住了这个决定，但界面从此再也
    /// 回答不了「上游现在报多少」——上游若把窗口提到 2M，用户看不到；想把 400k 改回
    /// 上游值，也只能靠记忆手打。有这份基线，界面上就能并排显示两个值并一键「按上游」。
    ///
    /// 空缺（`None`）= 这条从未被同步过（手工条目，或同步发生在引入本字段之前）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced: Option<crate::config::settings::discovery::SyncedMeta>,
}

/// 进程内**唯一**的 `llm_models` 读—改—写锁。
///
/// 为什么必须有：`llm_models` 是**单键整份覆盖**。发现/周期同步这条路的「读库」与「写库」
/// 之间夹着一次**网络请求**（最长 `discovery::FETCH_TIMEOUT_SECS` = 8 秒），而用户此刻
/// 完全可能在设置页保存一次模型改动 —— 于是同步会把用户的整份改动写回旧值，
/// 而两边都返回成功、界面上看不出任何异常（2026-12 加周期同步时发现的真实窗口）。
///
/// 用法固定：**网络请求在锁外，读—改—写三件在锁内**，且锁内不得 `await`（`std` 锁）。
pub fn models_write_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // 中毒也要继续：这把锁保护的是「一次读改写不要交错」，前一个持锁者 panic 之后
    // 数据仍然是自洽的（要么写完了、要么没写），`unwrap()` 会让此后每次保存都 panic。
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

impl ModelCfg {
    /// 归一化手改/历史数据里的取值：未知思考字段一律回落「未指定」（宽容，不报错）。
    ///
    /// 宽容而不是报错：这些字段只影响请求体的可选项，写错了不该让整个模型不可用
    /// （与 [`resolve_model`] 的跳过策略同一考虑）。
    fn normalize(&mut self) {
        self.name = self.name.trim().to_string();
        self.thinking_level = crate::model::thinking::Level::parse(&self.thinking_level)
            .map(|l| l.as_str().to_string())
            .unwrap_or_default();
        self.thinking_map = crate::model::thinking::normalize_map_spec(&self.thinking_map);
        self.thinking_format = crate::model::thinking::Format::parse(&self.thinking_format)
            .map(|f| f.as_str().to_string())
            .unwrap_or_else(|| crate::model::thinking::Format::Auto.as_str().to_string());
        self.effort_mode = crate::model::thinking::normalize_effort_mode(&self.effort_mode);
        self.source = self.source.trim().to_string();
    }

    /// 该模型是否可用于调用：Base URL 为空视作未配置（不参与调用）。
    pub fn is_usable(&self) -> bool {
        !self.base_url.trim().is_empty()
    }

    /// 投影出提示词用的**自述事实**（见 [`ModelIdentity`]）。    ///
    /// **纯投影**：只 `trim`，不做任何展示决策（「上游 id 与配置名相同就不写」那类判断属于渲染侧，
    /// 见 [`crate::prompt::render::env_text`]）。
    pub fn identity(&self) -> ModelIdentity {
        ModelIdentity {
            name: self.name.trim().to_string(),
            upstream: self.model.trim().to_string(),
            vision: self.vision,
        }
    }

    /// 投影成**调用配置** `LlmConfig` 的公共部分（四个模型字段 + 图片能力 + 思考计划）。
    ///
    /// **唯一实现**：主对话（`agent::load_llm_config`）、标题生成（`title`）与指令优化
    /// （`polish`）三处都要把这份配置搬进 `LlmConfig`，而字段搬错（例如漏了 `vision`
    /// 或 `context_window`）不会报错，只会表现为「模型明明支持图片却报错」这类静默分叉。
    ///
    /// `max_tokens` 由调用方给：它按用途各有上限，**且 `0` 的语义两边相反**——
    /// 主对话用模型原值（0 = 不写该字段），标题 / 指令优化则回退到各自的短输出常量。
    /// `session_id` 也由调用方填（主对话填当前会话，辅助调用留空以免污染渠道粘性），
    /// 这里固定留空只是为了少一个必填参数。
    pub(crate) fn to_llm_config(
        &self,
        max_tokens: u64,
        thinking: crate::model::thinking::Plan,
    ) -> crate::model::llm::LlmConfig {
        crate::model::llm::LlmConfig {
            base_url: self.base_url.clone(),
            api_key: self.api_key.clone(),
            model: self.model.clone(),
            context_window: self.context_window,
            max_tokens,
            vision: self.vision,
            session_id: String::new(),
            thinking,
        }
    }
}

/// 模型**自述事实**：这一轮用的模型在系统提示词里怎么称呼、能不能读图。
///
/// 它是 [`ModelCfg`] 的**投影**，不是新的事实来源：取值只有一个出处——当前 run 解析出的那份配置
/// （[`resolve_model`]）。渲染期**不再**查库、不再解析一次模型，因此「系统提示词说的模型」与
/// 「实际请求用的模型 / `read_file` 实际采用的图片能力」不可能分叉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIdentity {
    /// 配置名（设置页模型列表里显示的名字），已 `trim`。
    pub name: String,
    /// 上游请求体 `model` 字段的取值，已 `trim`；空串 = 未填。
    pub upstream: String,
    /// 是否支持图片输入（与 `read_file` 图片分支同源，经 `tools::ToolContext::vision` 传入）。
    pub vision: bool,
}

/// 模型用途（一个用途 = 一条解析链）。
#[derive(Debug, Clone, Copy)]
pub enum Purpose<'a> {
    /// 主对话。`session_id` 为 `None` 时等价于「纯默认模型」。
    Chat { session_id: Option<&'a str> },
    /// 会话标题生成（`title::generate_for_session`）。**没有会话级指定**：
    /// 标题是会话的属性，用哪个模型写它是全局偏好，不按会话分叉。
    Title,
    /// 输入区「优化指令」（`polish::prepare`）。同样**没有会话级指定**：
    /// 改写器的输出质量取决于模型是否肯听「只输出指令」这条约束，
    /// 那是用户对模型的偏好，不是会话的属性。
    Polish,
    /// `locate_code` 的定位子循环（`engine::locate`）。**只有自己这一层绑定**
    /// （`llm_locate_model`）；未绑定 = 没有可用模型（不回落默认）。
    Locate,
}

/// 生效值来自哪一层（界面据此显示「→ X（来自默认）」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// 该会话显式指定（`session_models`）。
    SessionOverride,
    /// 该用途显式绑定的模型（`llm_title_model` 等专用绑定键）。
    PurposeBinding,
    /// 默认模型（`llm_active`）。
    Default,
    /// 未配置默认模型时取到的首个可用模型。
    FirstAvailable,
}

/// 一次解析的结果。
#[derive(Debug, Clone)]
pub struct Resolution {
    /// 最终生效的模型；`None` = 没有任何可用模型（mock 模式）。
    pub model: Option<ModelCfg>,
    /// 生效值来自哪一层；`None` 与 `model.is_none()` 同时出现。
    pub source: Option<ModelSource>,
    /// 链条上被跳过/未生效的绑定（已删或未启用的模型名），供界面如实展示。
    pub problems: Vec<String>,
}

impl Resolution {
    fn empty() -> Self {
        Self {
            model: None,
            source: None,
            problems: Vec::new(),
        }
    }
}

fn get(db: &Db, key: &str) -> String {
    match db.get_setting(key) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            tracing::warn!(key, "读取设置失败: {e:#}");
            String::new()
        }
    }
}

/// 读取全部模型配置（已归一化）。
///
/// 读不到就当空模型库：这是**只读投影**（解析链、`GET /api/settings` 的读侧）的用法。
/// 要在此基础上「读—改—写回整份」的路径一律用 [`load_models_checked`]——
/// 空表写回去等于把用户全部模型配置清空。
pub fn load_models(db: &Db) -> Vec<ModelCfg> {
    match load_models_checked(db) {
        Ok(models) => models,
        Err(e) => {
            // 解析失败不能静默变成“没有模型”：那会让所有用途同时失效且无从归因。
            tracing::warn!("读取 llm_models 失败，按空模型库处理: {e:#}");
            Vec::new()
        }
    }
}

/// 读取全部模型配置，**读不出就报错**（供读—改—写回路径使用）。
///
/// 与 [`load_models`] 的唯一差别是失败口径：那里降级成空表（界面能显示成「没配模型」），
/// 这里上抛，因为调用方会把结果**整份写回**——把一次瞬时读失败或一个坏 JSON 当成空表写回去，
/// 用户的全部模型配置就没了，而且屏幕上一个错字都不会出现。
pub fn load_models_checked(db: &Db) -> anyhow::Result<Vec<ModelCfg>> {
    let raw = db.get_setting("llm_models")?.unwrap_or_default();
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut models: Vec<ModelCfg> = serde_json::from_str(&raw)
        .map_err(|e| anyhow::anyhow!(e))
        .map_err(|e| e.context("库里 llm_models 不是合法 JSON，拒绝覆盖写入"))?;
    for model in &mut models {
        model.normalize();
    }
    Ok(models)
}

/// 默认模型名（`llm_active`）。
/// 当前默认模型名（`llm_active`）。读库失败时返回空串。
///
/// **只用于展示**。任何「据此决定要不要改写别的设置」的地方都必须用
/// [`default_model_name_checked`]：读失败被压成空串，会让调用方把「读不到」
/// 理解成「用户没设过」，进而把默认模型重置掉。
pub fn default_model_name(db: &Db) -> String {
    default_model_name_checked(db).unwrap_or_default()
}

/// 同 [`default_model_name`]，但把**读库失败**如实上抛。
///
/// 为什么需要（与 `settings/kv.rs` 是同一形态）：`routes/settings.rs::put_settings`
/// 在只收到 `llm_models`（没收到 `llm_active`）时，用它判断「库里现有的默认模型还在不在
/// 新列表里」。若读失败被压成空串，那个判断就得到「不在」，于是**默认模型被静默重置成
/// 列表第一个**——与 2026-10-29 那次真实事故（改一个模型的字段，默认模型被换掉、
/// 后续回合跑在另一个上游上、额度耗尽）完全同形，只是触发原因从「逻辑写错」变成
/// 「一次瞬时读失败」。
pub fn default_model_name_checked(db: &Db) -> anyhow::Result<String> {
    Ok(match db.get_setting("llm_active")? {
        Some(v) => v.trim().to_string(),
        None => String::new(),
    })
}

/// 按名字取模型（**不要求可用**，可用性判定交给调用方）。
#[cfg(test)]
pub fn model_by_name(db: &Db, name: &str) -> Option<ModelCfg> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    load_models(db).into_iter().find(|m| m.name == name)
}

/// 当前选中的模型（主对话、无会话上下文）；未设置时取第一个可用模型。
#[cfg(test)]
pub fn active_model(db: &Db) -> Option<ModelCfg> {
    active_model_for_session(db, None)
}

/// 主对话用途的解析（保留旧签名，内部走统一的 [`resolve_model`]）。
pub fn active_model_for_session(db: &Db, session_id: Option<&str>) -> Option<ModelCfg> {
    resolve_model(db, Purpose::Chat { session_id }).model
}

/// 全局默认思考等级的设置键。
///
/// 与模型内部的 `ModelCfg.thinking_level` **同名不同层**：那个是「这个模型怎么想」，
/// 这个是「没单独特指过的模型默认怎么想」。键名故意一致（同一个语义概念），层级由
/// 读取路径区分——[`default_thinking_level`] 只读库，模型级只读 `ModelCfg`。
///
/// 为什么需要它：等级原本只能逐模型手填，而「发现本机网关」一次导入 40+ 条，每条都
/// 是空串 → 一个思考字段都不发。用户设一次全局默认，就能让所有未单独指定的模型
/// 立刻真正带上思考等级，不必逐行点开 40 次。
pub const THINKING_LEVEL_KEY: &str = "thinking_level";

/// 全局默认思考等级（空串 = 未指定 = 不发送任何思考参数）。
///
/// 归一到 [`crate::model::thinking::Level`] 的标准写法；认不出的词回落空串（宽容，
/// 与 `ModelCfg::normalize` 同一口径：写错一个词不该让整份设置不可用）。
pub fn default_thinking_level(db: &Db) -> String {
    crate::model::thinking::Level::parse(&get(db, THINKING_LEVEL_KEY))
        .map(|l| l.as_str().to_string())
        .unwrap_or_default()
}

/// 某个模型**真正生效**的思考发送计划（层级：会话级覆盖 → 模型级 → 全局默认 → 不发送）。
///
/// **唯一入口**：主对话（`agent::load_llm_config`）与手动压缩
/// （`agent::manual_compaction::llm_config_for`）都必须调它，不要自己拼
/// `thinking::plan(...)`——那样会话级 / 模型级 / 全局默认对那条路径静默失效，而界面上「思考等级」
/// 看起来是设过的。
///
/// 会话级覆盖（`session_thinking`，输入区模型弹窗里的「思考强度」）排在模型级之前：那里写的是
/// 「这个会话这一轮想多用力」，比静态的模型默认更接近用户当下的意图；空 = 未覆盖。
///
/// 为什么会话级 / 全局默认只替换**等级**、`thinking_map` / `thinking_format` / `effort_mode`
/// 仍取模型自己的：等级是「这一轮想多用力」，是用户对当前任务的偏好，可以全局一个值；
/// 后三个是「这个上游怎么认字段」的适配事实，逐模型不同，全局覆盖会把另一家网关的
/// 配置带过去——发出去的字段被上游静默忽略，比不发更难排查。
pub fn thinking_plan_for(
    db: &Db,
    cfg: &ModelCfg,
    session_id: Option<&str>,
) -> crate::model::thinking::Plan {
    let level = session_id
        .and_then(|sid| crate::config::session_thinking::get(db, sid))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let m = cfg.thinking_level.trim();
            (!m.is_empty()).then(|| m.to_string())
        })
        .unwrap_or_else(|| default_thinking_level(db));
    if level.is_empty() {
        return crate::model::thinking::Plan::follow();
    }
    crate::model::thinking::plan(
        &level,
        &cfg.thinking_map,
        &cfg.thinking_format,
        &cfg.effort_mode,
        &cfg.base_url,
        &cfg.model,
    )
}

/// 标题生成用途绑定的设置键。
///
/// 与 `llm_active`（默认模型）**并列**而不是复用它：标题生成是辅助调用，
/// 用户有权让它走一个更便宜/更快的模型，而默认模型是主对话的。
pub const TITLE_MODEL_KEY: &str = "llm_title_model";

/// 「优化指令」用途绑定的设置键。
///
/// 与 `llm_title_model` 同一形态：空串 = 跟随默认模型。
/// **单独一个键而不是复用 `llm_title_model`**：两件事的输出形态完全不同
/// （标题是一句话、改写是完整指令），合用一个键就必然有一边被牺牲。
pub const POLISH_MODEL_KEY: &str = "llm_polish_model";

/// `locate_code` 定位子循环的模型绑定键。
///
/// 与 `llm_title_model` / `llm_polish_model` 同一形态（空串 = 未绑定），
/// 但解析链**只有它这一层**：未绑定 = 没有可用模型，工具那边据此如实拒绝。
/// 不回落主对话模型，否则「用免费小模型跑定位」这个设计目标就落空了。
pub const LOCATE_MODEL_KEY: &str = "llm_locate_model";

/// 标题生成用途解析出的模型名（空 = 跟随默认模型）。
///
/// 读库失败时返回空串，**只用于展示**；执行期走 [`resolve_model`]，那边把读失败
/// 与「没配」分开处理（读失败会让 `load_models` 返回空表 → 无可用模型 → 跳过标题生成，
/// 而不是静默换一个模型去冒用别人的额度）。
///
/// **要据此做判断（比如算「谁在用这个模型」）必须直接读 `get_setting` 并把错误上抛**：
/// 空串与「读不到」在 `String` 上分不开，而后果是「一次瞬时读失败 → 提示行说没人用它 →
/// 用户删掉了一个正在服役的模型」（这就是 `references` 为什么返回 `Result`）。
pub fn title_model_name(db: &Db) -> String {
    get(db, TITLE_MODEL_KEY).trim().to_string()
}

/// 标题生成用途的解析（内部走统一的 [`resolve_model`]）。
pub fn title_model(db: &Db) -> Option<ModelCfg> {
    resolve_model(db, Purpose::Title).model
}

/// 「优化指令」用途解析出的模型名（空 = 跟随默认模型）。读库失败时返回空串，只用于展示。
///
/// 执行期不调它，只调 [`resolve_model`]（`Purpose::Polish`）——因为只有那里能同时给出
/// 「值从哪一层来」与「哪条绑定失效了」。本函数只供展示层与用例使用。
pub fn polish_model_name(db: &Db) -> String {
    get(db, POLISH_MODEL_KEY).trim().to_string()
}

/// `locate_code` 定位用途解析出的模型名（空 = 未绑定）。读库失败时返回空串，只用于展示。
pub fn locate_model_name(db: &Db) -> String {
    get(db, LOCATE_MODEL_KEY).trim().to_string()
}

/// 解析某个用途应当使用的模型（**唯一实现**，每条链条在此显式展开）。
pub fn resolve_model(db: &Db, purpose: Purpose<'_>) -> Resolution {
    let models = load_models(db);
    if models.is_empty() {
        return Resolution::empty();
    }
    let mut result = Resolution::empty();

    // 依次尝试一个候选：能取到可用模型就定案，否则记一条 problem 继续下一层。
    //
    // 为什么「未启用的模型」也按未命中处理：Base URL 为空的模型本就不参与调用，
    // 把它定为生效值只会让整条链失效（用户视角是「我配了却不生效」）；跳过它并如实
    // 报一条 problem，才是「配置写错不该让功能整体失效」的应有行为。
    let take = |name: &str, source: ModelSource, result: &mut Resolution| -> bool {
        if name.trim().is_empty() {
            return false;
        }
        match models.iter().find(|m| m.name == name.trim()) {
            Some(m) if m.is_usable() => {
                result.model = Some(m.clone());
                result.source = Some(source);
                true
            }
            Some(_) => {
                result
                    .problems
                    .push(format!("{name} 已被停用（Base URL 为空），该绑定未生效"));
                false
            }
            None => {
                result
                    .problems
                    .push(format!("{name} 已不在模型列表中，该绑定未生效"));
                false
            }
        }
    };

    match purpose {
        Purpose::Chat { session_id } => {
            // 会话级指定：失效（已删/改名/停用）时**跳过并继续**走默认层，与历史回落行为一致。
            if let Some(name) =
                session_id.and_then(|sid| crate::config::session_models::get(db, sid))
            {
                take(&name, ModelSource::SessionOverride, &mut result);
            }
        }
        Purpose::Title => {
            // 标题专用绑定：同样「失效就跳过并记 problem」，不因为一个写错的名字
            // 就让会话标题彻底不生成（那时侧栏会永远停在目录名）。
            take(
                &title_model_name(db),
                ModelSource::PurposeBinding,
                &mut result,
            );
        }
        Purpose::Polish => {
            // 与标题同一取向：绑定失效只记 problem 并回落，按钮仍然可用。
            take(
                &polish_model_name(db),
                ModelSource::PurposeBinding,
                &mut result,
            );
        }
        Purpose::Locate => {
            // **刻意不回落默认模型**：定位子循环按设计跑在免费小模型上，
            // 落到主对话模型身上就等于拿最贵的那只去跑一圈又一圈子循环。
            // 未绑定 / 绑定失效 ⇒ 空结果（工具据此如实报「未绑定定位模型」）。
            take(
                &locate_model_name(db),
                ModelSource::PurposeBinding,
                &mut result,
            );
            return result;
        }
    }

    if result.model.is_some() {
        return result;
    }

    // ④ 默认模型 → ⑤ 首个可用模型
    let default_name = default_model_name(db);
    if !take(&default_name, ModelSource::Default, &mut result) {
        if let Some(m) = models.iter().find(|m| m.is_usable()) {
            result.model = Some(m.clone());
            result.source = Some(ModelSource::FirstAvailable);
        }
    }
    result
}

/// 保存：写 llm_models / llm_active。
pub fn save_models(db: &Db, models: &[ModelCfg], active: &str) -> anyhow::Result<()> {
    let models: Vec<ModelCfg> = models
        .iter()
        .cloned()
        .map(|mut model| {
            model.normalize();
            model
        })
        .collect();
    let active = active.trim();
    db.set_setting("llm_models", &serde_json::to_string(&models)?)?;
    db.set_setting("llm_active", active)?;
    Ok(())
}

/// 模型库当前被哪些用途引用（界面用来提示「删了这个模型会影响谁」）。
///
/// 返回 `模型名 → 引用它的用途描述`（有序，便于展示与断言）。
///
/// # 为何返回 `Result`
///
/// 三处全局用途都是「读不到就当没配」的宽松读，而**这里不能宽松**：空串与读失败在
/// `String` 上分不开，于是一次瞬时读失败会让清单少报一项 → 设置页显示「没被引用」→
/// 用户删掉一个正在服役的默认模型（2026-12 审查 P3；与该次「默认模型被静默换掉」
/// 的事故同形，只是触发原因变成一次读失败）。读不出就 500，让用户重试，而不是给一份
/// 「看起来很确定」的错清单。
///
/// # 为什么会话级指定也要算进来
///
/// `session_models`（`{会话 id → 模型名}`）是**第四处**引用：任务会话可以单独指定模型。
/// 改名或删除一个模型时，那些会话会静默回落到上一层——执行期用的是另一个模型，
/// 而设置页的「被引用」清单里一个字都没有（2026-12 审查 P2）。
/// 只报「N 个会话指定」而不列会话 id：设置页那行提示要短，且 id 对用户无意义。
///
/// 由**调用方**传入（而不是这里自己去读）：`session_models` 依赖 `settings::kv`，
/// 反过来引用会把两个顶层模块连成环（`archAcyclic.test.mjs`）。
pub fn references(
    db: &Db,
    session_models: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<std::collections::BTreeMap<String, Vec<String>>> {
    let mut out: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let name = default_model_name_checked(db)?;
    if !name.trim().is_empty() {
        out.entry(name).or_default().push("默认模型".to_string());
    }
    let title = db.get_setting(TITLE_MODEL_KEY)?.unwrap_or_default();
    if !title.trim().is_empty() {
        out.entry(title).or_default().push("会话标题".to_string());
    }
    let polish = db.get_setting(POLISH_MODEL_KEY)?.unwrap_or_default();
    if !polish.trim().is_empty() {
        out.entry(polish).or_default().push("指令优化".to_string());
    }
    let locate = db.get_setting(LOCATE_MODEL_KEY)?.unwrap_or_default();
    if !locate.trim().is_empty() {
        out.entry(locate).or_default().push("代码定位".to_string());
    }
    // 会话级指定：同一模型被 N 个会话点名时只占一条（数字比逐条 id 可读）。
    let mut per_model: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for name in session_models.values() {
        if !name.trim().is_empty() {
            *per_model.entry(name.as_str()).or_default() += 1;
        }
    }
    for (model, n) in per_model {
        out.entry(model.to_string())
            .or_default()
            .push(format!("{n} 个会话指定"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
