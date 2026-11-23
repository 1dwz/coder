//! 指令优化（输入区「优化指令」按钮）：**一次**非流式 LLM 调用，把用户草稿改写成更可执行的指令。
//!
//! 设计要点（与 [`crate::title`] 同族：都是「辅助调用」，但两者的输入面不同）：
//!
//! - **产物走单个工具，不走自由正文**（见 [`TOOL_NAME`]）：这是「类似 `finish_task` 的一个收尾
//!   工具」的形态——结构化的 `instruction` 参数直接就是产物，不需要从模型可能带的前言、
//!   代码围栏、思考文本里去猜哪里是指令。实测本机网关：自由正文 40.6s / 强制该工具 1.9s
//!   （同一个模型、同一句话）。上游还会把 `thinking` 的内容混进 `content`，正文路径
//!   必然出现「把思考当指令回填」这类难查缺陷。
//! - **只读**：本模块不改库、不写消息、不建 run。用户点按钮只是「改写草稿」，改写结果回填
//!   输入框，发不发送仍由用户决定。若这里落库，用户点三次「优化」就会在会话里留下三条他
//!   从没发过的消息。
//! - **上下文由宿主拼**：模型不该自己探索工作区（那要工具、要多轮、要几十秒）。宿主把
//!   `AGENTS.md` + 规则 + 记忆索引 + 最近对话尾段一次性拼进 system，一次调用拿到结果。
//!   拼接口径直接复用 system 装配的同一批函数（[`crate::rules::render_for_prompt`] /
//!   [`crate::rules::render_memory`]）——「优化时看到的规则」与「真跑时看到的规则」不会分叉。
//! - **有界，且总时限在调用方兜住**：输入指令、拼进去的上下文、模型输出三处都有字符上限；
//!   调用侧再叠一层重试预算与 [`POLISH_DEADLINE_SECS`] 硬墙（见 [`optimize`] 里的 `deadline`）。
//!   这是局域网可达的端点（`bind 0.0.0.0` 时同网段可发），没有上限就等于把一份超大 prompt
//!   直接转成上游账单；而没有硬墙，一次上游挂起就能把按钮吊住几分钟，前端先超时就把
//!   「上游慢」错报成「连不上后端」（本模块修的正是这条）。
//! - **不携带其他工具**：只带这一个产物工具，模型没有其他可做的事。
//! - **前缀稳定以外的一切都不重要**：这个 system 每次请求都不同（含工作区上下文），
//!   因此不复用会话的 `session_id` 头（见 [`LlmConfig::session_id`]），避免牵动主对话的渠道粘性。

use crate::llm::{ChatMessage, LlmConfig, ToolSchema};
use crate::state::SharedState;

/// 单条指令的字符上限。与前端 `POLISH_INPUT_LIMIT` 同口径（那里先挡一次，这里再挡一次：
/// 前端校验只是体验，端点必须自己守住）。
pub const MAX_INSTRUCTION_CHARS: usize = 8_000;
/// 模型输出的字符上限。改写后的指令**不应**比原文长一个数量级；超限截断而不是报错——
/// 用户已经等了一次调用，此时把结果丢掉比给一份被截断的结果更糟。
///
/// **实际生效的封顶是 [`POLISH_MAX_TOKENS`]，不是这一条**：2048 token 远小于 20 000 字符
/// （中文约 1:1、英文约 1:3~4，即约 2k~8k 字符）。这条是**防御性兜底**——若将来把
/// `POLISH_MAX_TOKENS` 调大，它才会真正开始截断。留着而不是删掉：删了就没有第二道闸。
/// 它也不做用户可见的「已截断」提示（[`crate::text::truncate_chars`] 会补 `…`），
/// 因为按当前上限它触发不了；真触发时再补提示，不要为一个不可能发生的路径预先堆代码。
pub const MAX_OUTPUT_CHARS: usize = 20_000;
/// 拼进 system 的「规则 + 记忆索引」部分的上限（字符）。
const MAX_RULE_CONTEXT_CHARS: usize = 12_000;
/// 拼进 system 的「最近对话」部分的上限（字符）。
const MAX_RECENT_CHARS: usize = 4_000;
/// 最近对话最多取几条（只看 user / assistant 的正文）。
const RECENT_MESSAGES: usize = 8;
/// 每条历史消息的截断长度（字符）。
const PER_MESSAGE_CHARS: usize = 1_500;
/// 本次调用的输出 token 上限。
const POLISH_MAX_TOKENS: u64 = 2_048;

/// **整笔**优化调用的硬时限（秒）：含重试等待与上游响应，从此算起。
///
/// 为什么必须有、且不靠下层常量：下层那条是「单次请求 300s」与「重试阶梯单档可等 300s」，
/// 两者都不封顶总量（最坏可达数百秒）。而这是一个**用户在界面上等**的动作：
/// 超过前端等待上限后，浏览器会先 abort，而 `describeError` 把 transport 失败一律
/// 说成「连不上后端」——用户于是看到一个与本故障无关的原因（上游慢 ≠ 服务挂了）。
/// 取 90s，与前端 `POLISH_TIMEOUT_MS` 的关系由 `gates/polishContract.test.mjs` 把守：
/// **服务端必须比客户端早完**，否则错误归因永远错。
pub const POLISH_DEADLINE_SECS: u64 = 90;

/// 优化调用的重试次数上限（不含首次）。
///
/// 为什么不是 `llm::MAX_RETRIES`（6）：阶梯后几档是 60/120/300s，那是为后台的 agent 轮
/// 设计的（那一轮本来就要跑几分钟）。对一次点击，「抖两次不成就如实报错」比
/// 「把按钮吊住八分钟」有用得多。
pub const POLISH_MAX_RETRIES: u32 = 2;

/// 产物工具的函数名：本请求**唯一**下发的工具，也是 `tool_choice` 强制的那一个。
pub const TOOL_NAME: &str = "submit_optimized_instruction";

/// 产物工具的定义（下发模型用）。
///
/// 形状上就是「一个只收尾一次的 `finish_task`」：参数只有一个必填 `instruction`，
/// 没有可选项可让模型跑偏。描述里写的全是「正文本身的约束」——那些在旧写法里
/// 靠 system 里的「不要加围栏/不要解释」硬堆，而模型并不总听；搬进工具参数后，
/// 正文不在 `content` 里出现，围栏与前言连存在的入口都没有。
pub fn tool_def() -> ToolSchema {
    use crate::tool_schema::{params_object, string};
    ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": TOOL_NAME,
            "description": format!(
                "交回改写后的指令。本请求只给你这一个工具：调它 = 结束本轮，不调它就没有任何产出。\
                 只调用一次，不得先写正文再调、也不得调完再补一段说明。\n\n{RULES}",
            ),
            "parameters": params_object(&[ (
                "instruction",
                string().desc(
                    "改写后的指令正文：纯文本，**不要** Markdown 标题/表格/代码围栏，\
                     **不要**「优化后的指令：」这类前言，不要解释你改了什么。",
                ),
                true,
            )]),
        }),
    }
}

/// 改写约束（工具描述与 system 共用同一份，不得各写一份）。
///
/// 两处都要它们：主路径靠 `tool_choice` 强制走工具，而部分上游会**忽略** `tool_choice`
/// 直接回正文（本机网关实测 `sensenova` 对带 `tool_choice` 的请求 400，其余形态接受），
/// 那条降级后的正文仍需要同一套约束。
const RULES: &str = "\
改写要求：
- **忠实原意**：不新增用户没提的需求、不做取舍、不替用户拍板。含糊之处保留含糊，\
最多把它写成明确的一句「待确认：…」，不要自己给出答案。
- **只补执行所需要素**：目标物（指名到具体文件 / 模块 / 命令）、验收方式（怎么判断做完了）、\
边界（不做什么）。上下文里能推出的就写成事实，推不出的不要编。
- **保留原文的标识符**：路径、命令、函数名、参数、报错原文、URL 一律逐字保留，不要翻译、\
不要改写大小写、不要补全成你以为的样子。
- **语言跟随用户**：用户用中文就写中文，用英文就写英文。
- **长度**：通常比原文略长即可；原文本来就清楚时，只做轻微整理，不要为了显得用力而膨胀。";

/// 改写器 system 的固定部分（不含工作区上下文）。
const POLISH_SYSTEM: &str = "\
你是一个「指令改写器」。输入是用户正在输入框里写的草稿，以及这个工作区的上下文\
（AGENTS.md、规则、记忆索引、最近的对话）。任务是**把草稿改写成一条更可执行的指令**。";

/// 一次「指令优化」请求的产物（只回填输入框，不落库）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Optimized {
    /// 改写后的指令正文（已清理围栏与前言，已按 [`MAX_OUTPUT_CHARS`] 截断）
    pub instruction: String,
    /// 本次拼进 system 的上下文是否为空（前端可据此提示「上下文为空，结果仅供参考」）
    pub has_context: bool,
    /// 产物是从工具参数拿到的（`true`）还是从正文兑底的（`false`）。
    ///
    /// 为什么要把这个形状告诉调用方：它是「这个模型的上游到底响不响 `tool_choice`」
    /// 的唯一现场证据。降级不是故障（结果可用），但也不该说成成功——
    /// 日志里它是 `false` 而本应永远是 `true`，就指向「该上游不支持强制工具」这个事实。
    pub via_tool: bool,
}

/// 「准备阶段」的产物：所有**阻塞**工作（两次 SQLite 查 + 读盘拼上下文）的结果。
///
/// 为什么要有这个结构而不是一个大函数：`prepare` 全部是同步阻塞的 DB/磁盘读取，
/// 必须跑在 `spawn_blocking` 里；而 `finish` 是网络调用。两者拼在一起写成一个 `async fn`
/// 就等于在 async worker 上持 SQLite 单连接锁跑大查询（实测最坏 122ms，且会顶住同进程
/// 里其他会话的流式落库）。分成两段后，路由层能各自放对位置。
///
/// `started` 从准备阶段就取：硬时限必须从**请求开始**算，不是从「开始调上游」算——
/// 否则一个卡住的磁盘读可以无限推迟计时起点，把上限变成「上游调用上限」而不是「点击上限」。
pub struct Prepared {
    llm_cfg: LlmConfig,
    messages: Vec<ChatMessage>,
    has_context: bool,
    in_chars: usize,
    session_id: String,
    started: std::time::Instant,
}

/// 校验输入 + 解析模型 + 拼上下文（**同步**，调用方负资把它放线程池）。
///
/// `Err` 都是用户能自己处理的那一档（会话不存在 / 空 / 超长 / 未配置模型），
/// 路由层据此回 400/404，不花任何上游的钱。
pub fn prepare(
    state: &SharedState,
    session_id: &str,
    instruction: &str,
) -> anyhow::Result<Prepared> {
    let started = std::time::Instant::now();
    let session = state
        .db
        .get_session(session_id)?
        .ok_or_else(|| anyhow::anyhow!("会话不存在"))?;
    let raw = instruction.trim();
    if raw.is_empty() {
        anyhow::bail!("指令为空");
    }
    if raw.chars().count() > MAX_INSTRUCTION_CHARS {
        anyhow::bail!(
            "指令过长（{} 字符，上限 {MAX_INSTRUCTION_CHARS} 字符）",
            raw.chars().count()
        );
    }

    let cfg = crate::settings::active_model_for_session(&state.db, Some(session_id))
        .filter(|c| !c.base_url.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("未配置可用的模型，无法优化指令（请先在设置页配置模型）"))?;
    // 思考计划要在把字段 move 进 `LlmConfig` **之前**算（与 `agent::load_llm_config` 同一顺序）。
    //
    // 为什么不是旧的「固定 `Plan::follow()`」：那是为了「改写不需要思考」而写的，但它表达
    // 错了——`follow()` 是「不发思考字段」，对基线就思考的模型等于**关不掉**（旧注释自己
    // 写的担心正是「思考会挤占输出预算、把正文挤空」，而 `follow()` 一点也没防止这件事）。
    // 现在显式要求 `off`：归一与「这个格式怎么发关闭值」全在 `crate::thinking`，本模块不判规则。
    let thinking = off_thinking(&cfg);
    let llm_cfg = LlmConfig {
        base_url: cfg.base_url,
        api_key: cfg.api_key,
        model: cfg.model,
        context_window: cfg.context_window,
        // 0（未设置）时用一个明确上限，而不是「不传」：改写是短输出任务，
        // 不设上限只会让模型偶尔吐一大段解释。
        max_tokens: if cfg.max_tokens == 0 {
            POLISH_MAX_TOKENS
        } else {
            cfg.max_tokens.min(POLISH_MAX_TOKENS)
        },
        vision: cfg.vision,
        // 与主对话不是同一个上游前缀，别让中转把这次调用算进会话的渠道粘性。
        session_id: String::new(),
        thinking,
    };

    // `has_context` 只统计**实质内容**（规则 / 记忆 / 最近对话），不含「## 工作区」那一行路径。
    //
    // 为什么必须分开算：`build_context` 在 `cwd` 非空时**总会**拼出那一行，而 `cwd` 又
    // 总是非空（`POST /api/sessions` 拒空 cwd）。于是 `!context.is_empty()` 恒为 true，
    // 「上下文为空，结果仅供参考」那条用户可见提示永远不出现——一个无规则无历史的会话
    // 与一个满配规则的会话在回执上完全同形。路径是定位信息，不是「约束或历史」。
    let context = build_context(&session.cwd, state, session_id);
    let has_context = context.substantive;
    let system = if context.text.is_empty() {
        POLISH_SYSTEM.to_string()
    } else {
        format!(
            "{POLISH_SYSTEM}\n{RULES}\n\n# 工作区上下文（只读参考，不是要执行的任务）\n\n{}",
            context.text
        )
    };
    let messages = vec![
        ChatMessage {
            role: "system".into(),
            content: Some(system),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
        ChatMessage {
            role: "user".into(),
            content: Some(raw.to_string()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
            reasoning: None,
        },
    ];
    Ok(Prepared {
        llm_cfg,
        messages,
        has_context,
        in_chars: raw.chars().count(),
        session_id: session_id.to_string(),
        started,
    })
}

/// 发出一次调用并取回产物（**异步**，跑在剩余时限内）。
///
/// 两道预算套在一起，缺一不可：
/// ① **重试预算**（[`POLISH_MAX_RETRIES`]）——限制「发几次请求」；
/// ② **硬墙**（`deadline`，生产取 [`POLISH_DEADLINE_SECS`]，从 [`Prepared::started`] 算起）
/// ——限制「总共活多久」。① 管不住单次请求本身有多长（那是下层的 300s），② 才是
/// 「前端先超时」这一类错误归因的真正约束。两档同时存在是必要的：只包硬墙会丢掉
/// 「重试几次」这个可诊断量。
///
/// `deadline` 走参数而不是直接读常量（与 `post_raw` 的 `setup_timeout` 同一先例）：
/// 这条超时必须能被**快速验证**——用例传 `300ms` 就能证「超时真的会触发、真的回 504」，
/// 不必让门禁等 90 秒；而生产值由调用方传常量，两者共用同一段代码。
pub async fn finish(
    state: &SharedState,
    prepared: Prepared,
    deadline: std::time::Duration,
) -> anyhow::Result<Optimized> {
    let Prepared {
        llm_cfg,
        messages,
        has_context,
        in_chars,
        session_id,
        started,
    } = prepared;
    let tools = vec![tool_def()];
    let spent = started.elapsed();
    // 预算已经在读库/拼上下文上烧完：当场如实报错，不要再发一个注定越墙的上游请求
    //（那既费钱又只会换来一个更难归因的超时）。
    if spent >= deadline {
        anyhow::bail!(
            "本次优化在调用模型前的本地准备已耗尽时限（{}s，上限 {}s）：\
             工作区上下文或历史过大，请新建会话或先「压缩上下文」后重试",
            spent.as_secs(),
            deadline.as_secs()
        );
    }
    let remain = deadline - spent;
    let reply = match tokio::time::timeout(
        remain,
        crate::llm::chat_with_retry_budget(
            &state.http,
            &llm_cfg,
            &messages,
            &tools,
            Some(TOOL_NAME),
            POLISH_MAX_RETRIES,
            remain.as_secs().max(1),
        ),
    )
    .await
    {
        Ok(r) => r.map_err(|e| {
            anyhow::anyhow!("上游调用失败（耗时 {}s）：{e}", started.elapsed().as_secs())
        })?,
        Err(_) => anyhow::bail!(
            "本次优化超时（已等 {}s，上限 {}s）：上游模型响应过慢，\
             可重试或换一个更快的模型；服务本身正常（这与「连不上后端」是两回事）",
            started.elapsed().as_secs(),
            // 说**实际生效的那个上限**，不是说常量：常量在带 deadline 参数的调用里
            // 与真实上限可以不同（用例传 300ms），文案写常量就是在撒谎。
            deadline.as_secs().max(1)
        ),
    };

    // 产物优先取工具参数，取不到才兑到正文（上游忽略 `tool_choice` 时走这条）。
    let (body, via_tool) = extract_output(&reply);
    let out = clean_output(&body);
    if out.is_empty() {
        // 两类成因在界面上完全同形（都是「没有正文」）但对策不同，所以分文案：
        // `tool_calls` 有但参数为空 = 模型真的交了一份空产物；什么都没有 = 上游回了
        // 一份我们读不懂的东西（或只吐了思考）。不拆成两档时用户会对着「重试」反复点。
        if reply
            .message
            .tool_calls
            .as_ref()
            .is_some_and(|c| !c.is_empty())
        {
            anyhow::bail!("模型交回的改写结果为空，请重写草稿后重试");
        }
        anyhow::bail!("模型没有返回任何内容（原文为空或只有解释性文字），请重试");
    }
    if !via_tool {
        // 降级不是故障（结果可用），但必须可见：它是「这个上游不响 tool_choice」的现场证据。
        tracing::warn!(
            session = %session_id,
            model = %llm_cfg.model,
            "本次优化未走强制工具（上游忽略了 tool_choice），结果从正文兑底"
        );
    }
    tracing::info!(
        session = %session_id,
        in_chars,
        out_chars = out.chars().count(),
        has_context,
        via_tool,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "指令优化完成"
    );
    Ok(Optimized {
        instruction: out,
        has_context,
        via_tool,
    })
}

/// 一次走完两段。
///
/// **只存在于测试**：生产路径（`routes/polish.rs`）必须把两段分开——`prepare` 要进
/// `spawn_blocking`，`finish` 要在 async 上下文里跑。封一个 `async` 的合体入口给生产用，
/// 就是在邀请下一个人把阻塞的 DB 读重新拉回 async worker 上（那是本模块刚修掉的缺陷），
/// 而 clippy 的 dead_code 也会提醒：没人该调它。
#[cfg(test)]
pub async fn optimize(
    state: &SharedState,
    session_id: &str,
    instruction: &str,
) -> anyhow::Result<Optimized> {
    let prepared = prepare(state, session_id, instruction)?;
    finish(
        state,
        prepared,
        std::time::Duration::from_secs(POLISH_DEADLINE_SECS),
    )
    .await
}

/// 为辅助调用算出「关闭思考」的计划。
///
/// 不直接写 `Plan { level: Some(Off), .. }` 字面量：那会绕过 `thinking_map` 白名单与
/// 格式探测（某些上游需要一个显式的关闭取值，见 [`crate::thinking::Plan::off_value`]）。
/// 正确做法是把用户设的等级换成 `off` 后走同一个 `plan()`：能力表、格式、effort
/// 三件仍由 `crate::thinking` 管。
///
/// 公开成 `pub(crate)` 是为了让单测能直接断言「它真的会发关闭字段」而不是只能猜。
pub(crate) fn off_thinking(cfg: &crate::settings::ModelCfg) -> crate::thinking::Plan {
    crate::thinking::plan(
        crate::thinking::Level::Off.as_str(),
        &cfg.thinking_map,
        &cfg.thinking_format,
        &cfg.effort_mode,
        &cfg.base_url,
        &cfg.model,
    )
}

/// 从一次回复里取出「可用的改写产物」，并回答它是不是从工具参数来的。
///
/// 优先级：工具参数 > 正文。两个方跑的都是同一条 [`clean_output`]：降级（上游不认
/// `tool_choice`）后走的仍是正文路径，那边旧写法堆的「剥围栏 / 剥前言」必须保留。
fn extract_output(reply: &crate::llm::ChatReply) -> (String, bool) {
    if let Some(args) = reply
        .message
        .tool_calls
        .as_ref()
        .and_then(|calls| calls.iter().find(|c| c.function.name == TOOL_NAME))
        .map(|c| c.function.arguments.as_str())
    {
        // 工具的 `arguments` 是一个 JSON 字符串。解析失败不当即报错：那可能正是
        // 「上游把正文塑成了奇怪的 arguments」，退回正文还有得救。
        if let Some(text) = argument_text(args) {
            if !text.trim().is_empty() {
                return (text, true);
            }
        }
        tracing::warn!(
            tool = TOOL_NAME,
            args_chars = args.chars().count(),
            "工具参数里没有可用的 instruction，回落正文"
        );
    }
    (
        reply
            .message
            .content
            .as_deref()
            .unwrap_or_default()
            .to_string(),
        false,
    )
}

/// 从 `arguments` JSON 里取 `instruction` 的文本。
///
/// 为什么手写而不是 `serde_json::from_value::<struct>`：上游给的是一个**字符串**，
/// 里面可能不是合法 JSON（网关截断、模型自己编了一段），一个临时结构体反序列化
/// 会把「取一个字段」这件小事变成「必须整体合法」。这里只取需要的键，其余宽容。
///
/// 容忍上游把值写成非字符串（数组 / 对象）：按 `to_string()` 取。那是「上游形状不守契约」
/// 而不是「没有产物」，直接把可用内容丢掉会比多一步处理对用户更糟。
fn argument_text(args: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(args).ok()?;
    match v.get("instruction")? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// 拼进 system 的上下文 + 「里面有没有实质内容」。
///
/// 两件事**一次算出来**：判据要复用同一批渲染结果（规则 / 记忆 / 最近对话），
/// 各算一遍就是三次读盘 + 两次查库（`render_recent` 走 SQL），而 `prepare` 在
/// `spawn_blocking` 里跑、持着单连接锁。
///
/// 返回的 bool 只统计**实质内容**，不含「## 工作区」那一行路径——详见 [`Optimized::has_context`]。
#[derive(Debug, Default)]
pub struct ContextParts {
    pub text: String,
    pub substantive: bool,
}

/// 拼接工作区上下文：工作区路径 → `AGENTS.md` + 规则 → 记忆索引 → 最近对话尾段。
///
/// 四段都用**与真实运行同源**的渲染函数（规则与记忆的措辞、档位说明、路径提示因此完全一致），
/// 再按上限截断。同时给出「里面有没有实质内容」的判据（见 [`ContextParts::substantive`]）。
///
/// 只有这一个入口、没有「只要正文」的重载：两件事各写一个函数就等于把同一批读盘/查库
/// 跑两遍，而调用方（`prepare`）两样都要。
pub fn build_context(cwd: &str, state: &SharedState, session_id: &str) -> ContextParts {
    let mut out = String::new();
    // `globs` 档的命中依据取**本会话**读写过的文件：与真实运行同一判据
    // （`agent::touched_paths`），否则「优化时看到的规则集」与「跑起来看到的」不一样。
    let touched = crate::agent::touched_paths(state, session_id, cwd);
    let rules = crate::rules::render_for_prompt(&crate::rules::collect(cwd), &touched);
    let memory = crate::rules::render_memory(&crate::memory::collect(cwd));

    if !cwd.trim().is_empty() {
        out.push_str(&format!("## 工作区\n{}\n\n", cwd.trim().replace('\\', "/")));
    }
    if !rules.is_empty() {
        out.push_str("## AGENTS.md 与规则\n");
        out.push_str(&crate::text::truncate_chars(&rules, MAX_RULE_CONTEXT_CHARS));
        out.push_str("\n\n");
    }
    if !memory.is_empty() {
        out.push_str(&crate::text::truncate_chars(
            &memory,
            MAX_RULE_CONTEXT_CHARS,
        ));
        out.push_str("\n\n");
    }
    let recent = render_recent(state, session_id);
    if !recent.is_empty() {
        out.push_str("## 最近的对话（尾段，仅供理解用户当前意图）\n");
        out.push_str(&recent);
        out.push('\n');
    }
    // 判据与正文**同一次计算**：三样里有任何一样非空，就是「不只是这句话本身」。
    // 「## 工作区」那行路径不计入（它是定位信息，任何真实会话都有）。
    let substantive = !rules.is_empty() || !memory.is_empty() || !recent.is_empty();
    ContextParts {
        text: out.trim_end().to_string(),
        substantive,
    }
}

/// 最近几条 user / assistant 正文（**只要正文**）。
///
/// 三个刻意的设计：
/// 1. **取法走 SQL 而不是内存筛**（见 [`Db::recent_text_messages`]）：旧实现先 `load_history`
///    把整个会话的全列读进来再倒着取 8 条。实测本机最大会话：那会读 1364 行 / 928K 字符
///    （其中 928K 几乎全是 `tool_result`），在单连接的 `Mutex<Connection>` 里跑 122ms，
///    而同一进程里所有其他 DB 操作（含正在流的会话落库）都在等这把锁。
/// 2. **排除注入段**（kind 非 NULL）：首轮上下文段（技能/MCP/命令清单）不是「人说过的话」，
///    混进来只会误导改写器。
/// 3. 取不到历史时返回空串——优化仍然可用，只是少了这一层参考。
/// 4. **预算从最新往回分配**（见函数体）：这段上下文的用途是「理解当前意图」，
///    先拼后截会把最新的那几条砍掉。
fn render_recent(state: &SharedState, session_id: &str) -> String {
    let rows = match state
        .db
        .recent_text_messages(session_id, RECENT_MESSAGES, PER_MESSAGE_CHARS)
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(session = %session_id, "读取历史失败，指令优化不带最近对话: {e:#}");
            return String::new();
        }
    };
    // **预算从最新往回分配**：这段上下文的唯一用途是「理解用户当前意图」（本函数的
    // 文档、`build_context` 里那节标题都写明了）。而 `truncate_chars` 保留的是**前缀**
    // ——先把 8 条按时间顺序拼好再截，一超预算被砍掉的恰恰是最后（最新）那几条，
    // 模型于是拿「很久以前聊的内容」去改写用户当前这句话，表现为「优化结果跑题」
    // 且不报错（实测：8×1500 字符时最新一条完全不在上下文里）。
    //
    // 所以倒着累加：最新的先占预算，装不下的那些是更早的消息。最后再倒回时间顺序，
    // 让提示里的对话读起来自然。单条超预算时截它自己（`PER_MESSAGE_CHARS` 已先截过一遍，
    // 这里只兜「一条就吃掉全部预算」的极端情况）。
    let mut picked: Vec<String> = Vec::new();
    let mut used = 0usize;
    for (role, body) in rows.iter().rev() {
        let label = match role.as_str() {
            "user" => "用户",
            _ => "助手",
        };
        let line = format!(
            "- {label}：{}",
            crate::text::truncate_chars(body.trim(), PER_MESSAGE_CHARS)
        );
        let cost = line.chars().count() + 1; // +1 = 换行
        if used + cost > MAX_RECENT_CHARS {
            // 一条都还没装上：截这一条，别让整段为空（那等于白读了库）。
            if picked.is_empty() {
                picked.push(crate::text::truncate_chars(
                    &line,
                    MAX_RECENT_CHARS.saturating_sub(1),
                ));
            }
            break;
        }
        used += cost;
        picked.push(line);
    }
    picked.reverse();
    picked.join("\n")
}

/// 清理模型输出，得到「可以直接回填输入框」的正文。
///
/// 三件事，都是实测里模型真会做的事：
/// 1. **整段包在代码围栏里**（```…```）——回填后输入框里出现三个反引号，用户还得手删；
/// 2. **带一句前言**（「优化后的指令如下：」）——它不是指令的一部分；
/// 3. 末尾多余的空白行。
///
/// 只剥**整体**包裹的围栏：正文内部本来就可能含代码块，按行删围栏会把用户的示例代码破坏掉。
pub fn clean_output(raw: &str) -> String {
    let mut t = raw.trim();
    t = strip_leading_label(t);
    t = strip_whole_fence(t);
    t = strip_leading_label(t);
    let t = t.trim();
    // 三个以上连续空行压成两个（模型爱在段落之间留一大片）。
    let mut out: Vec<&str> = Vec::new();
    let mut blank = 0usize;
    for line in t.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 2 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push(line);
    }
    crate::text::truncate_chars(out.join("\n").trim_end(), MAX_OUTPUT_CHARS)
}

/// 剥掉模型爱加的一行前言：`优化后的指令：` / `改写结果：` / `Here is ...:` 之类。
///
/// 判据收紧到「整行只有『标签 + 冒号』」：`目标：把 X 改成 Y` 这种**正文本身**就以冒号
/// 分节，绝不能当成前言剥掉——那会把用户真正的第一节整个删掉。
fn strip_leading_label(s: &str) -> &str {
    const LABELS: [&str; 7] = [
        "优化后的指令",
        "优化后",
        "改写后的指令",
        "改写后",
        "改写结果",
        "优化结果",
        "结果",
    ];
    let Some(first) = s.split_inclusive('\n').next() else {
        return s;
    };
    let head = first.trim();
    let is_label = LABELS.iter().any(|l| {
        ['：', ':']
            .iter()
            .any(|sep| head == format!("{l}{sep}") || head == format!("**{l}**{sep}"))
    });
    if is_label {
        &s[first.len()..]
    } else {
        s
    }
}

/// 剥掉**整体**包裹的 Markdown 代码围栏（首行 ```lang、末行 ```）。
fn strip_whole_fence(s: &str) -> &str {
    let t = s.trim();
    if !t.starts_with("```") {
        return t;
    }
    let after_open = match t.find('\n') {
        Some(i) => &t[i + 1..],
        None => return t,
    };
    let trimmed_end = after_open.trim_end();
    if !trimmed_end.ends_with("```") {
        return t;
    }
    let body = &trimmed_end[..trimmed_end.len() - 3];
    // 只有**一对**围栏时才剥：正文里还有 ``` 说明那是内容里的代码块。
    if body.contains("```") {
        return t;
    }
    body.trim()
}

#[cfg(test)]
mod tests;
