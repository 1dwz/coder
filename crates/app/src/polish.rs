//! 指令优化（输入区「优化指令」按钮）：**一次**非流式 LLM 调用，把用户草稿改写成更可执行的指令。
//!
//! 设计要点（与 [`crate::title`] 同族：都是「辅助调用」，但两者的输入面不同）：
//!
//! - **产物走单个工具，不走自由正文**（见 [`TOOL_NAME`]）：这是「类似 `finish_task` 的一个收尾
//!   工具」的形态——结构化的 `instruction` 参数直接就是产物，不需要从模型可能带的前言、
//!   代码围栏、思考文本里去猜哪里是指令。实测本机网关：自由正文 40.6s / 强制该工具 1.9s
//!   （同一个模型、同一句话）。上游还会把 `thinking` 的内容混进 `content`，正文路径
//!   必然出现「把思考当指令回填」这类难查缺陷。
//! - **产物必须是「已决策」的指令**：草稿里含糊的地方由改写器自己选一个合理做法、写成事实，
//!   **不得把选择丢回用户**（问句 / 「是否需要…」/「由你决定」）。这条不只靠提示词：
//!   [`finish`] 会判定产物里还有没有这类句子，有一次追问补救，最后还有一道确定性删除兜底
//!   （[`decide`]）。旧版的 `RULES` 把「含糊处写成『待确认：…』」当成正确写法教给模型，
//!   于是用户拿到的往往是一条自己还得再做决定才能执行的草稿。
//! - **弱模型的不合格要补救**：小参数量模型最常见的两种不合格是「产物为空 / 参数被截断」
//!   与「产物里还留着提问」。一次追问（[`REPAIR_EMPTY`] / [`REPAIR_QUESTIONS`]）能用极小的
//!   额外开销把成功率拉回来；追问同样受同一个硬墙约束，且最多一次（[`POLISH_MAX_REPAIRS`]）。
//! - **用哪个模型由用户定**：`settings::Purpose::Polish` 那条链（优化模型 → 默认模型 →
//!   首个可用模型），绑定键是 `llm_polish_model`。它是短输出辅助调用，不该被迫跑在主对话
//!   那个最大最慢的模型上。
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

use crate::llm::{ChatMessage, ChatReply, LlmConfig, ToolSchema};
use crate::state::SharedState;

/// 单条指令的字符上限。与前端 `POLISH_INPUT_LIMIT` 同口径（那里先挡一次，这里再挡一次：
/// 前端校验只是体验，端点必须自己守住）。
pub const MAX_INSTRUCTION_CHARS: usize = 8_000;
/// 模型输出的字符上限。
///
/// **这是唯一的输出上限**（旧版的 `POLISH_MAX_TOKENS = 2048` 已删，理由见 `prepare` 里的注释）：请求里不再给 token 封顶，超过这个字符数就截断。
/// 超限截断而不是报错——用户已经等了一次调用，此时把结果丢掉比给一份被截断的结果更糟。
/// 它不做用户可见的「已截断」提示（[`crate::text::truncate_chars`] 会补 `…`）。
pub const MAX_OUTPUT_CHARS: usize = 20_000;
/// 拼进 system 的「规则 + 记忆索引」部分的上限（字符）。
const MAX_RULE_CONTEXT_CHARS: usize = 12_000;
/// 拼进 system 的「会话上下文」预算（字符）。
///
/// 为什么是 4000：它要装下 [`RECENT_TURNS`] 轮的「用户说过的 + 提问决策 + 交付摘要」，
/// 而每项已按 [`PER_ITEM_CHARS`] 截过。实测本机一段三轮对话拼出来 1.5k～3k 字符。
/// 名字保留 `MAX_RECENT_CHARS`（上一版叫这个）：它是同一笔预算，只是粒度从「条」改成了「轮」。
const MAX_RECENT_CHARS: usize = 4_000;
/// 会话上下文最多回溯多少轮「用户输入」（一轮 = 一条 user 正文及其后的工具与结论）。
/// 不按消息条数取：一轮里可能夹着几十条工具消息，按条数取会让「最近几轮」变成
/// 「最近半轮」。按轮取才是「当前意图」的正确粒度。
const RECENT_TURNS: usize = 3;
/// 每轮最多带几条附带事实（提问决策 / 结论 / 助手正文）。
const PER_TURN_ITEMS: usize = 4;
/// 每条附带事实的截断长度（字符）：提问的选项、结论卡的块都可能很长。
const PER_ITEM_CHARS: usize = 600;
/// 会话上下文的总预算（字符）。与 [`MAX_RECENT_CHARS`] 同值，分两处是因为语义不同：
/// 后者是上一版的名字（预算口径），前者是裁剪侧实际用的那个名字。
#[cfg(test)]
pub(super) const MAX_SESSION_CONTEXT_CHARS: usize = MAX_RECENT_CHARS;
/// 会话上下文的**行数上限**（防御性兜底）。
///
/// 真正的选择依据是「轮」，行数只防一个极端：一轮里的提问 / 结论异常多时不要把整段历史
/// 读回来。超过它时 `recent_context_messages` 的 `LIMIT` 会截断。
const MAX_SESSION_ROWS: usize = RECENT_TURNS * (PER_TURN_ITEMS + 1) * 4;
/// 一次改写最多附带几张历史图（含当前草稿里的）。
///
/// 取 4：多数「看图改指令」的场景是一两张截图 + 一两条补充，而 4 张大图的请求体已经是
/// 几 MB 量级。超过就只取**最近的**几张（信息密度最高的那几张）。
pub const MAX_CONTEXT_IMAGES: usize = 4;
/// 「## 用户原始指令」段的上限（字符）。它通常就是输入框里那句话（已限 8000），
/// 这里再兜一道，避免调用方绕过 `MAX_INSTRUCTION_CHARS` 直接调 `build_context`。
const MAX_RAW_CHARS: usize = MAX_INSTRUCTION_CHARS;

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

/// 追问补救的次数上限（不含首次调用）。
///
/// 只给一次：第二次还不合格就是模型能力/上游形状的问题，再追问只是把用户继续吊在按钮上，
/// 而每一次追问都是**真实计费**的上游请求。
const POLISH_MAX_REPAIRS: u32 = 1;

/// 剩余预算少于这个秒数就不再做追问：一次必然被硬墙砍断的调用既费钱又拿不到结果。
const MIN_REPAIR_REMAIN_SECS: u64 = 5;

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
- **忠实原意**：不新增用户没提的需求，不改用户已经说清楚的取舍。
- **必须已决策**：草稿里含糊的地方，由你自己选一个最合理的做法写成明确要求，\
并把选择写成事实（例如「按 X 处理」）。不得把选择丢回用户：不写问句或反问，\
不写「是否需要…」「要不要…」「请你确认…」，也不写「待确认」「由你决定」「任选其一」。
- **只补执行所需要素**：目标物（指名到具体文件 / 模块 / 命令）、验收方式（怎么判断做完了）、\
边界（不做什么）。上下文里能推出的就写成事实，推不出的不要编。
- **保留原文的标识符**：路径、命令、函数名、参数、报错原文、URL 一律逐字保留，不要翻译、\
不要改写大小写、不要补全成你以为的样子。
- **语言跟随用户**：用户用中文就写中文，用英文就写英文。
- **长度**：通常比原文略长即可；原文本来就清楚时，只做轻微整理，不要为了显得用力而膨胀。";

/// 「上一版什么都没交」时的追问正文。
///
/// 写入常量而不是拼在调用处：弱模型的两类不合格需要**两句不同的纠正**，\
/// 而两处的判据必须与 [`judge`] 同源——各自拼一句就会演变成「判据改了、文案没改」。
const REPAIR_EMPTY: &str = "\
上一版没有交回可用的改写正文。请只调用一次 `submit_optimized_instruction`，\
把改写后的指令正文放进 `instruction` 参数；不要解释、不要提问、不要留空。";

/// 「上一版里还留着提问 / 待确认」时的追问正文。
const REPAIR_QUESTIONS: &str = "\
上一版结果里还有向用户提问、或把选择丢回给用户的句子。请重写一遍：每一处含糊都由你选一个\
最合理的做法写成明确要求，不得出现问号，不得写「是否需要…」「要不要…」「请你确认…」\
「待确认」「由你决定」这类句子，只调用一次 `submit_optimized_instruction`。";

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
    /// 产物是否经过一次「追问补救」（首版为空 / 首版里还留着提问时）。
    pub repaired: bool,
    /// 这次点击一共发了几个上游请求（1 = 首版就合格，没花钱补救）。
    pub requests: u32,
    /// 被确定性删除的「待询问句」条数（0 = 产物本身没有把选择丢回用户）。
    ///
    /// 为什么要把这个数告诉调用方：删除是有代价的（用户看不到模型原本想问什么），
    /// 而它在界面上完全不可见——不报出来的话，「结果少了一半」就再也归因不了。
    pub removed_pending: usize,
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
    /// 这次拼的是哪种场景的上下文（新会话 / 会话中）。
    ///
    /// 落到 `finish` 的日志里：用户报「改得不准」时，第一件事就是分清「它到底看不看得见
    /// 前面的对话」——而这个字段是唯一能回答的现场读数（`has_context` 回答不了，
    /// 新会话有规则时它也是 true）。
    scene: Scene,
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
    images: &[crate::llm::ImagePart],
) -> anyhow::Result<Prepared> {
    let started = std::time::Instant::now();
    let session = state
        .db
        .get_session(session_id)?
        .ok_or_else(|| anyhow::anyhow!("会话不存在"))?;
    let raw = instruction.trim();
    // **只有图片也算有指令**：用户先拖进截图再点「优化」，是很正常的一次点击。
    if raw.is_empty() && images.is_empty() {
        anyhow::bail!("指令为空");
    }
    if raw.chars().count() > MAX_INSTRUCTION_CHARS {
        anyhow::bail!(
            "指令过长（{} 字符，上限 {MAX_INSTRUCTION_CHARS} 字符）",
            raw.chars().count()
        );
    }

    // 走 **`Purpose::Polish` 那条链**（优化模型 → 默认模型 → 首个可用模型）。
    //
    // 为什么不再用 `active_model_for_session`（= 主对话的链）：改写是短输出辅助调用，
    // 而主对话模型往往是最强、最慢、最贵的那一个；用户还可能给会话指定了一个更大的模型。
    // 一条用途一条链是 `settings` 的既有模型（标题早就是这么做的），调用点不再各自决定。
    let cfg = crate::settings::resolve_model(&state.db, crate::settings::Purpose::Polish)
        .model
        .filter(|c| !c.base_url.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("未配置可用的模型，无法优化指令（请先在设置页配置模型）"))?;
    // 思考计划要在把字段搬进 `LlmConfig` **之前**算（与 `agent::load_llm_config` 同一顺序）。
    //
    // 为什么不是旧的「固定 `Plan::follow()`」：那是为了「改写不需要思考」而写的，但它表达
    // 错了——`follow()` 是「不发思考字段」，对基线就思考的模型等于**关不掉**（旧注释自己
    // 写的担心正是「思考会挤占输出预算、把正文挤空」，而 `follow()` 一点也没防止这件事）。
    // 现在显式要求 `off`：归一与「这个格式怎么发关闭值」全在 `crate::thinking`，本模块不判规则。
    let thinking = off_thinking(&cfg);
    let llm_cfg = cfg.to_llm_config(
        // **不给自己设 token 上限**，直接用模型配置里的 `max_tokens`（`0` = 不写这个字段）。
        //
        // 旧实现封顶 2048，并写着「不设上限会让模型偶尔吐一大段解释」；但这个取舍实际代价更大：
        // 基线就思考的模型会先把预算吃光，回来的正文是空串——用户看到的是
        // 「模型没有返回任何内容」，而模型其实已经把改写写完了（只是被预算截在思考里）。
        // 输出长度真正由 [`MAX_OUTPUT_CHARS`] 在**字符**层面封顶，不需要用 token 去卡。
        cfg.max_tokens,
        thinking,
    );

    // `has_context` 只统计**实质内容**（规则 / 记忆 / 会话上下文），不含「## 工作区」那一行路径，
    // 也不含「## 用户原始指令」——后者就是用户这句话本身（详 [`ContextParts`] 的注释）。
    let context = build_context(&session.cwd, state, session_id, raw);
    let has_context = context.substantive;
    let scene = context.scene;
    let system = if context.text.is_empty() {
        POLISH_SYSTEM.to_string()
    } else {
        format!(
            "{POLISH_SYSTEM}\n{RULES}\n\n# 工作区上下文（只读参考，不是要执行的任务）\n\n{}",
            context.text
        )
    };
    let messages = vec![
        ChatMessage::text("system", system),
        ChatMessage {
            role: "user".into(),
            content: Some(raw.to_string()),
            tool_calls: None,
            tool_call_id: None,
            // **把图片也交给模型**（操作者要求：用户输入带图时要能看见图）。
            //
            // 两张来源合并、总数受 [`MAX_CONTEXT_IMAGES`] 封顶：
            // ① 草稿里**此刻**拖进来、还没发出去的图（`images` 参数）——优先级最高，
            //    它就是用户指着的那个「这个」；
            // ② 历史里最近几条用户输入带的图（仅会话中）。
            //
            // 为什么不按「有没有图」决定而是按**模型能力**决定：`image_url` 对不支持视觉的
            // 上游是 400，而改写是一次点击动作——静默丢掉图比直说「换个支持视觉的模型」更糟。
            images: if llm_cfg.vision {
                let mut all: Vec<crate::llm::ImagePart> =
                    images.iter().take(MAX_CONTEXT_IMAGES).cloned().collect();
                for img in recent_user_images(state, session_id, scene) {
                    if all.len() >= MAX_CONTEXT_IMAGES {
                        break;
                    }
                    all.push(img);
                }
                all
            } else {
                Vec::new()
            },
            reasoning: None,
        },
    ];
    Ok(Prepared {
        llm_cfg,
        messages,
        has_context,
        scene,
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
        scene,
        in_chars,
        session_id,
        started,
    } = prepared;
    let tools = vec![tool_def()];

    // ① 首版：正常调用（含下层重试预算与硬墙）。
    let mut reply = ask(
        state,
        &llm_cfg,
        &messages,
        &tools,
        started,
        deadline,
        POLISH_MAX_RETRIES,
    )
    .await?;
    let (body, mut via_tool) = extract_output(&reply);
    let mut out = clean_output(&body);
    let mut issue = judge(&out);
    let mut repaired = false;
    let mut requests = 1u32;
    let mut repairs = 0u32;

    // ② 补救：首版不合格（空 / 还留着提问）时追问一次。
    //
    // 为什么值得多花一次调用：这两类不合格在小参数量模型上占失败的大头，而它们与「模型
    // 根本不会写」不同——只要把「你上一版不合格、改这一处」说给它听，多数模型能自己修好。
    // 代价有界：最多 [`POLISH_MAX_REPAIRS`] 次、同一条硬墙、剩余预算不足
    // [`MIN_REPAIR_REMAIN_SECS`] 时直接放弃。
    while issue.needs_repair() && repairs < POLISH_MAX_REPAIRS {
        let enough =
            remaining(started, deadline).is_some_and(|r| r.as_secs() >= MIN_REPAIR_REMAIN_SECS);
        if !enough {
            tracing::warn!(session = %session_id, "剩余时限不足，放弃追问补救");
            break;
        }
        repairs += 1;
        // 追问**不贴回 assistant 的 tool_calls**：那要求下一条消息是配对的 tool 结果，
        // 而本模块不跑多轮工具循环。把上一版当引文塞进一条 user 消息，所有上游都接受。
        let mut msgs = messages.clone();
        msgs.push(ChatMessage::text(
            "user",
            repair_prompt(&out, repair_nudge(issue)),
        ));
        // 追问只给**一次**尝试（`max_retries = 0`）：它的目的是纠正产出，不是抗网络抖动。
        // 抗抖动已经由首版那 2 次重试与硬墙承担。
        match ask(state, &llm_cfg, &msgs, &tools, started, deadline, 0).await {
            Ok(r2) => {
                requests += 1;
                let (b2, v2) = extract_output(&r2);
                let out2 = clean_output(&b2);
                let issue2 = judge(&out2);
                if issue2.is_better_than(issue) {
                    tracing::info!(
                        session = %session_id,
                        pending_before = issue.pending,
                        pending_after = issue2.pending,
                        "首版不合格，追问一次后已修正"
                    );
                    reply = r2;
                    out = out2;
                    via_tool = v2;
                    issue = issue2;
                    repaired = true;
                }
            }
            // 追问失败不上抛：首版产物（如果有）仍然可用，如实降级比把整次点击弄丢更有用。
            Err(e) => tracing::warn!(session = %session_id, "追问补救失败，沿用首版产物: {e:#}"),
        }
    }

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

    // ③ 确定性兜底：追问后仍把选择丢回用户的句子一律删掉。
    //
    // 为什么必须有这一道而不是「提示词写了就够了」：用户要的是一份**能直接执行**的草稿，
    // 而小模型的服从度不可靠；既然“这条句子是提问”是可判定的，就不必把这种残次品交出去。
    // 只删这类句子，不动其余内容（判据见 [`is_pending_sentence`]）。
    let (decided, removed_pending) = decide(&out);
    if decided.is_empty() {
        anyhow::bail!(
            "模型交回的改写里只有「待确认 / 是否要…」这类提问，没有可执行的内容；\
             请在草稿里补上关键信息后重试"
        );
    }
    if removed_pending > 0 {
        tracing::warn!(
            session = %session_id,
            removed = removed_pending,
            "产物里有把选择丢回用户的句子，已按「自己拍板」口径删除"
        );
    }
    let out = decided;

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
        scene = scene.as_str(),
        via_tool,
        repaired,
        requests,
        removed_pending,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "指令优化完成"
    );
    Ok(Optimized {
        instruction: out,
        has_context,
        via_tool,
        repaired,
        requests,
        removed_pending,
    })
}

/// 把剩余预算算成一个可用的等待时长；已经用完时返回 `None`。
///
/// 抽成函数而不是在调用点减：`Duration` 减法在超时时会 **panic**，而这里恰好是
/// 「上下文太大把预算吃光」那条真实路径（`prepare` 的读库 + 读盘都在计时以内）。
fn remaining(
    started: std::time::Instant,
    deadline: std::time::Duration,
) -> Option<std::time::Duration> {
    deadline
        .checked_sub(started.elapsed())
        .filter(|r| !r.is_zero())
}

/// 发一次辅助调用，并把「预算烧在本地准备上」与「上游慢」两类失败分开报。
///
/// **每一轮都要重算剩余预算**：否则首版能跑满 [`POLISH_DEADLINE_SECS`]，追问再跑满一遍，
/// 总量翻倍——而前端只等 120s，先到期的会是浏览器，于是错误归因又回到「连不上后端」。
/// `max_retries` 由调用方给：首版用 [`POLISH_MAX_RETRIES`]，追问用 0（见 `finish` 里的理由）。
async fn ask(
    state: &SharedState,
    llm_cfg: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    started: std::time::Instant,
    deadline: std::time::Duration,
    max_retries: u32,
) -> anyhow::Result<ChatReply> {
    // 预算已经在读库/拼上下文上烧完：当场如实报错，不要再发一个注定越墙的上游请求
    //（那既费钱又只会换来一个更难归因的超时）。
    let Some(remain) = remaining(started, deadline) else {
        anyhow::bail!(
            "本次优化在调用模型前的本地准备已耗尽时限（{}s，上限 {}s）：\
             工作区上下文或历史过大，请新建会话或先「压缩上下文」后重试",
            started.elapsed().as_secs(),
            deadline.as_secs()
        );
    };
    match tokio::time::timeout(
        remain,
        crate::llm::chat_with_retry_budget(
            &state.http,
            llm_cfg,
            messages,
            tools,
            Some(TOOL_NAME),
            max_retries,
            remain.as_secs().max(1),
        ),
    )
    .await
    {
        Ok(r) => r.map_err(|e| {
            anyhow::anyhow!("上游调用失败（耗时 {}s）：{e}", started.elapsed().as_secs())
        }),
        Err(_) => anyhow::bail!(
            "本次优化超时（已等 {}s，上限 {}s）：上游模型响应过慢，\
             可重试或换一个更快的模型；服务本身正常（这与「连不上后端」是两回事）",
            started.elapsed().as_secs(),
            // 说**实际生效的那个上限**，不是说常量：常量在带 deadline 参数的调用里
            // 与真实上限可以不同（用例传 300ms），文案写常量就是在撒谎。
            deadline.as_secs().max(1)
        ),
    }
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
    optimize_with_images(state, session_id, instruction, &[]).await
}

/// 同 [`optimize`]，但带一批图片（验「看图改指令」的那几条用例走这里）。
#[cfg(test)]
pub async fn optimize_with_images(
    state: &SharedState,
    session_id: &str,
    instruction: &str,
    images: &[crate::llm::ImagePart],
) -> anyhow::Result<Optimized> {
    let prepared = prepare(state, session_id, instruction, images)?;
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
/// 优先级：工具参数 > 正文。两边跑的都是同一条 [`clean_output`]：降级（上游不认
/// `tool_choice`）后走的仍是正文路径，那边「剥围栏 / 剥前言」必须保留。
///
/// 旧实现只认「整份 JSON 能解析 + 只有一个固定键名」，于是**弱模型**（小参数量、输出易被
/// 截断、爱自己换键名）在参数形态上就会失败——用户看到的是「模型没有返回任何内容」，
/// 而模型其实已经把正文写完了。宽容判据见 [`instruction_from_arguments`]。
fn extract_output(reply: &ChatReply) -> (String, bool) {
    if let Some(args) = reply
        .message
        .tool_calls
        .as_ref()
        .and_then(|calls| calls.iter().find(|c| c.function.name == TOOL_NAME))
        .map(|c| c.function.arguments.as_str())
    {
        if let Some(text) = instruction_from_arguments(args) {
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
    let content = reply.message.content.as_deref().unwrap_or_default();
    (instruction_from_content(content), false)
}

/// 产物可能出现的键名（按优先级）；旧实现只认第一个。
///
/// 为什么要兼容这些：小参数模型拿到 `{instruction: string}` 的 schema 后，实际输出里
/// 写成 `text` / `content` / `optimized_instruction` 的比例实测很高——它们交的是**正确内容**，
/// 只是键名不合契约。把它当「没有产物」丢掉，用户只能重试碰运气。
const INSTRUCTION_KEYS: [&str; 8] = [
    "instruction",
    "optimized_instruction",
    "optimizedInstruction",
    "text",
    "content",
    "result",
    "rewritten",
    "prompt",
];

/// 从工具 `arguments` 里取改写正文，**尽量宽容**。
///
/// 实测的三种不合契约形态（它们在旧实现里都等于「没有产物」）：
/// ① 参数被截断（`{"instruction": "把 A 改成 B`）：整份反序列化失败，但正文是完整的；
/// ② 键名写成 `text` / `content` / `optimized_instruction`；
/// ③ 直接把纯正文塞进 arguments（根本不写 JSON）。
///
/// 宽容的代价只是「多一轮尝试」，而反方向的代价是「用户重试一次、再花一次钱」。
fn instruction_from_arguments(args: &str) -> Option<String> {
    let raw = strip_whole_fence(args.trim());
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // ① 整份是合法 JSON
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        // 整份就是一个 JSON 字符串（`"把 A 改成 B"`）：去掉那对引号与转义。
        if let serde_json::Value::String(s) = &v {
            if !s.trim().is_empty() {
                return Some(s.clone());
            }
        }
        if let Some(t) = text_from_json(&v) {
            return Some(t);
        }
    }
    // ② 前后有垃圾（模型把 JSON 包在说明里）：只取第一个 `{` 到最后一个 `}`
    if let Some(t) = text_from_braced(raw) {
        return Some(t);
    }
    // ③ 括号都没闭合（被截断）：从键名后面把字符串读出来
    if let Some(t) = text_from_raw_key(raw) {
        return Some(t);
    }
    // ④ 完全不是 JSON：模型把正文直接写进了 arguments，那它就是产物
    if !raw.starts_with('{') {
        return Some(raw.to_string());
    }
    None
}

/// 从已解析的 JSON 里取正文：先按 [`INSTRUCTION_KEYS`] 找，再接受「只有一个字符串值」的对象。
fn text_from_json(v: &serde_json::Value) -> Option<String> {
    let obj = v.as_object()?;
    for key in INSTRUCTION_KEYS {
        if let Some(x) = obj.get(key) {
            match x {
                serde_json::Value::String(s) if !s.trim().is_empty() => return Some(s.clone()),
                serde_json::Value::String(_) | serde_json::Value::Null => {}
                // 非字符串（数组 / 对象）也算「上游形状不守契约」：to_string 出来的内容
                // 至少可读；直接丢掉会让用户以为模型什么都没交。
                other => return Some(other.to_string()),
            }
        }
    }
    // 只含一个字符串字段时（`{"value": "…"}`）也接受；多个时无法判断哪个是产物，放弃。
    let mut strings = obj
        .values()
        .filter_map(|v| v.as_str())
        .filter(|s| !s.trim().is_empty());
    let first = strings.next()?;
    if strings.next().is_none() {
        return Some(first.to_string());
    }
    None
}

/// 只取第一个 `{` 到最后一个 `}` 之间的那段再解析（容忍前后夹带说明文字）。
fn text_from_braced(raw: &str) -> Option<String> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&raw[start..=end]).ok()?;
    text_from_json(&v)
}

/// 从**未闭合**的 JSON 串里把 `"instruction": "…"` 读出来。
///
/// 弱模型最常见的硬失败是「输出被 max_tokens 或网关截断」：JSON 后半截没了，但正文本身
/// 完整。旧实现整份解析失败即放弃——把已经写好的正文连同用户的时间一起丢掉。
fn text_from_raw_key(raw: &str) -> Option<String> {
    for key in INSTRUCTION_KEYS {
        let needle = format!("\"{key}\"");
        let Some(i) = raw.find(&needle) else { continue };
        let rest = raw[i + needle.len()..].trim_start();
        let Some(rest) = rest.strip_prefix(':').map(str::trim_start) else {
            continue;
        };
        let Some(mut it) = rest.strip_prefix('"').map(str::chars) else {
            continue;
        };
        let mut out = String::new();
        while let Some(c) = it.next() {
            match c {
                '\\' => match it.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('/') => out.push('/'),
                    Some('u') => {
                        let hex: String = (0..4).filter_map(|_| it.next()).collect();
                        match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            Some(ch) => out.push(ch),
                            None => out.push_str(&format!("\\u{hex}")),
                        }
                    }
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => break,
                },
                '"' => return Some(out),
                c => out.push(c),
            }
        }
        // 被截断在半截：已读到的部分就是正文，别再丢掉
        if !out.trim().is_empty() {
            return Some(out);
        }
    }
    None
}

/// 正文整段就是那段 JSON 时，取 `instruction` 而不是把 JSON 当指令回填。
///
/// 有的模型不调工具，却把 `{"instruction": "…"}` 写进 `content`（实测于小参数模型）。
/// 直接回填那段 JSON，用户还得自己把壳剥掉。
fn instruction_from_content(content: &str) -> String {
    let trimmed = strip_whole_fence(content.trim()).trim();
    if trimmed.starts_with('{') {
        if let Some(text) = text_from_braced(trimmed) {
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    content.to_string()
}

/// 一次产物的可用性判定：[`finish`] 的补救与报错都只看它。
///
/// 两个维度刻意**不分级**：空串是「没有产物」，待决语句是「产物不能用」，两者都需要
/// 追问一次；而判据一旦分档，下一步就会有人给它们各写一套处理，最后还是合并回来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OutputIssue {
    empty: bool,
    pending: usize,
}

impl OutputIssue {
    fn needs_repair(self) -> bool {
        self.empty || self.pending > 0
    }

    /// 新产物是否**严格更好**：空串最差，其次按待决语句数。
    ///
    /// 「不更差就不换」是有意的：追问回来的东西往往换了措辞，拿持平的一组去替换只会
    /// 让用户看到与首版不同的文本，却得不到任何改善。
    fn is_better_than(self, old: Self) -> bool {
        if self.empty {
            return false;
        }
        if old.empty {
            return true;
        }
        self.pending < old.pending
    }
}

/// 判定一次产物：空串？还留着几处待询问句？
fn judge(out: &str) -> OutputIssue {
    OutputIssue {
        empty: out.trim().is_empty(),
        pending: decide(out).1,
    }
}

/// 追问正文的**唯一入口**（判据与文案同处一函数，防止「判据改了、文案没改」）。
fn repair_nudge(issue: OutputIssue) -> &'static str {
    if issue.empty {
        REPAIR_EMPTY
    } else {
        REPAIR_QUESTIONS
    }
}

/// 把上一版（可能为空）如实贴回去 + 一条针对性的纠正要求。
///
/// **不带 assistant 的 `tool_calls`**：那要求下一条消息是配对的 tool 结果，而本模块不跑
/// 多轮工具循环；把它当引文塞进一条 user 消息，所有上游都接受。
fn repair_prompt(prev: &str, nudge: &str) -> String {
    let prev = prev.trim();
    if prev.is_empty() {
        format!("上一版没有返回任何可用的正文。\n\n{nudge}")
    } else {
        format!(
            "上一版结果不合格，原文如下：\n<<<\n{}\n>>>\n\n{nudge}",
            crate::text::truncate_chars(prev, MAX_OUTPUT_CHARS)
        )
    }
}

/// 这一段更像**代码**而不是人话吗（只用于保护 `?` 运算符不被当成问句）。
///
/// 判据取「代码符号 + 代码开头关键词」，不取「有没有中文」：草稿里中文句子夹一行 Rust
/// 是最常见的形态（本仓自己的草稿就这样），而英文提问（`Should I use Redis?`）一个
/// 标记都不含、仍会被判成待决。
///
/// 只列**不可能出现在自然语言句尾**的符号：`;` `{` `}` `=>` `->` `::` `==` `//`。
/// 刻意不含 `(` `)` `=` 单独出现——`Should I call foo(x)?` 是问句而不是代码，
/// 把它当代码放过去只会多留一句问句，代价远小于删掉一行代码。
fn looks_like_code(s: &str) -> bool {
    const MARKERS: [&str; 8] = ["=>", "->", "::", "==", ";", "{", "}", "//"];
    if MARKERS.iter().any(|m| s.contains(m)) {
        return true;
    }
    const HEADS: [&str; 8] = [
        "let ", "fn ", "pub ", "use ", "impl ", "struct ", "enum ", "#",
    ];
    let head = s.trim_start();
    HEADS.iter().any(|k| head.starts_with(k))
}

/// 一个句子是否「把选择丢回用户」（待决语句）——**唯一判据**。
///
/// 三条命中其一即算：
/// ① 去掉尾部空白与收尾括号/引号后**以 `？` / `?` 结束**；
/// ② 句子里含「把选择丢回用户」的措辞（`由你决定` / `任选其一` / `请你选择` …）；
/// ③ 句子以确认请求开头（`待确认` / `请确认` / `是否需要` / `需要我` …）。
///
/// **刻意不按「含『是否』」判**：`验收是否通过以 cargo test 为准` 是一条事实要求，
/// 按词删会把内容改坏（那比多说一句更糟）。
fn is_pending_sentence(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    // 问号常被收尾括号包着：`…吗？」`、`…吗？」）`
    let core = t.trim_end_matches(|c: char| "」』”\"')）】 \t\u{3000}".contains(c));
    if core.ends_with('？') || core.ends_with('?') {
        // **代码行里的 `?` 不是问号**：Rust 的 `?` 运算符就在行尾（`let v = load()?;`），
        // 而 `decide` 正是在 `？?!` 处断句——那一小段与「先改哪一处？」在后缀上无法区分，
        // 只能看整句像不像代码。实测：一行 `let v = load()?;` 会被整句删掉，产物里只剩
        // 一颗孤零零的 `;`，而唯一痕迹是一条 warn 与一个计数。
        // 取舍与下面「刻意不按『是否』判」一致：宁可漏删一句真问句（用户看得见、再点一次
        // 就行），也不能删掉用户草稿里的一行代码。
        if !looks_like_code(core) {
            return true;
        }
    }
    const HANDS_BACK: [&str; 8] = [
        "由你决定",
        "由你来定",
        "由你选择",
        "请你选择",
        "请自行选择",
        "任选其一",
        "你来定",
        "你来选",
    ];
    if HANDS_BACK.iter().any(|k| t.contains(k)) {
        return true;
    }
    const ASK: [&str; 6] = [
        "待确认",
        "请确认",
        "请你确认",
        "是否需要",
        "需要我",
        "要不要",
    ];
    ASK.iter()
        .any(|k| t.starts_with(k) || t.contains(&format!("{k}：")) || t.contains(&format!("{k}:")))
}

/// 删掉产物里「把选择丢回用户」的句子，并回答删了几处。
///
/// 为什么是「删」而不是「改写」：把问句改写成一句结论需要理解语义，机械改写只会编出
/// 一个与草稿无关的假定；而这类句子本来就是「用户还得自己填的空白」，删掉后剩余正文
/// 仍是可执行的。交付时把删除数报给调用方（[`Optimized::removed_pending`]），
/// 用户至少知道模型原本想问什么。
///
/// 按行 → 按句切分，**保留其它句子的原样**（包括行结构）：用户可能已经在草稿里写了多条要求。
pub fn decide(text: &str) -> (String, usize) {
    let mut out: Vec<String> = Vec::new();
    let mut removed = 0usize;
    for line in text.split('\n') {
        if line.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let mut kept = String::new();
        let mut buf = String::new();
        let mut line_removed = 0usize;
        for ch in line.chars() {
            buf.push(ch);
            if matches!(ch, '。' | '？' | '！' | '?' | '!') {
                if is_pending_sentence(&buf) {
                    line_removed += 1;
                } else {
                    kept.push_str(&buf);
                }
                buf.clear();
            }
        }
        if !buf.is_empty() {
            if is_pending_sentence(&buf) {
                line_removed += 1;
            } else {
                kept.push_str(&buf);
            }
        }
        removed += line_removed;
        // 整行都是待询问句时不保留空行（模型常把「待确认：…？」单独写一行）
        if line_removed > 0 && kept.trim().is_empty() {
            continue;
        }
        out.push(kept.trim_end().to_string());
    }
    (out.join("\n").trim().to_string(), removed)
}

/// 拼进 system 的上下文 + 「里面有没有实质内容」。
///
/// 两件事**一次算出来**：判据要复用同一批渲染结果（规则 / 记忆 / 会话上下文 / 原始指令），
/// 各算一遍就是三次读盘 + 两次查库（会话上下文走 SQL），而 `prepare` 在
/// `spawn_blocking` 里跑、持着单连接锁。
///
/// 返回的 bool 只统计**实质内容**，不含「## 工作区」那一行路径——详见 [`Optimized::has_context`]。
#[derive(Debug, Default)]
pub struct ContextParts {
    pub text: String,
    pub substantive: bool,
    /// 这次给模型看的是哪种场景（`New` / `InSession`），供日志与调用方读数。
    pub scene: Scene,
}

/// 两种上下文场景——**判据是「这个会话有没有历史」，不是「输入框里有没有字」**。
///
/// 分开的理由：新开会话时用户打的往往是第一句话，多塞任何东西都是噪声；而会话中
/// 用户打的往往是「接着说」的半句话，缺了前几轮就有歧义。两者的段集合因此不同，
/// 但**公共部分（工作区 / 规则 / 记忆 / 原始指令）完全同一份实现**——不复制粘贴。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scene {
    /// 新开会话：`AGENTS.md` + 规则 + 记忆 + 用户原始指令。
    #[default]
    New,
    /// 会话中：上面四样 + **会话上下文**（最近几轮用户输入 / 提问决策 / 结论）。
    InSession,
}

impl Scene {
    pub fn as_str(self) -> &'static str {
        match self {
            Scene::New => "new",
            Scene::InSession => "in_session",
        }
    }
}

/// 会话上下文原料的一行（形状定义在 db::types，查询也在 db）。
pub use crate::db::ContextRow;

/// 会话上下文里可以出现的一类事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextItemKind {
    /// 用户输入（一轮的开头）
    UserInput,
    /// `ask_user_question` 的问与答（用户替模型做的**决定**）
    Ask,
    /// `finish_task` 交出的结论（上一轮交付了什么）
    Finish,
    /// 助手的普通正文（没调工具就直接回车的那句）
    AssistantText,
}

/// 一条已裁剪的历史事实（只留渲染需要的部分）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextItem {
    pub kind: ContextItemKind,
    pub body: String,
}

impl ContextItem {
    fn render(&self) -> String {
        match self.kind {
            ContextItemKind::UserInput => format!("- 用户：{}", self.body),
            ContextItemKind::Ask => format!("- 提问与决策：{}", self.body),
            ContextItemKind::Finish => format!("- 上一轮交付：{}", self.body),
            ContextItemKind::AssistantText => format!("- 助手：{}", self.body),
        }
    }
}

impl ContextRow {
    /// 这一行能不能成为会话上下文的一项；不能则返回 `None`（工具结果、注入段等）。
    fn as_context_item(&self) -> Option<ContextItem> {
        match self.role.as_str() {
            "user" => Some(ContextItem {
                kind: ContextItemKind::UserInput,
                body: context::render_user_input(self)?,
            }),
            "assistant" => {
                let body = self.content.trim();
                if body.is_empty() {
                    return None;
                }
                Some(ContextItem {
                    kind: ContextItemKind::AssistantText,
                    body: crate::text::truncate_chars(body, PER_ITEM_CHARS),
                })
            }
            "tool" => {
                // 只收两类工具：提问（用户做的决定）与收尾（上一轮交付了什么）。
                // 其它工具（读文件 / 跑命令）的结果对「改写这句话」没有信息量，且体积最大。
                let name = self.tool_name.as_deref().unwrap_or_default();
                let body = if name == crate::ask::TOOL_NAME {
                    context::render_ask_pair(
                        self.tool_args.as_deref(),
                        self.tool_result.as_deref(),
                    )?
                } else if name == crate::finish::TOOL_NAME {
                    context::render_finish(self.tool_args.as_deref())?
                } else {
                    return None;
                };
                let kind = if name == crate::ask::TOOL_NAME {
                    ContextItemKind::Ask
                } else {
                    ContextItemKind::Finish
                };
                Some(ContextItem {
                    kind,
                    body: crate::text::truncate_chars(&body, PER_ITEM_CHARS),
                })
            }
            _ => None,
        }
    }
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

mod context;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use context::render_session_context;
/// 上下文组装的两个入口与「最近用户图片」。
///
/// 只有 `pub(crate)` 级：外部消费者只调 `prepare` / `finish`，没人该直接从外面拼上下文
/// （那会绕开 `has_context` 与 `scene` 的判据）。
pub(crate) use context::{build_context, recent_user_images};
