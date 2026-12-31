//! 指令优化（输入区「优化指令」按钮）：**一次**非流式 LLM 调用，把用户草稿改写成更可执行的指令。
//!
//! 设计要点（与 [`crate::model::title`] 同族：都是「辅助调用」，但两者的输入面不同）：
//!
//! - **产物走单个工具，不走自由正文**（见 [`TOOL_NAME`]）：这是「类似 `finish_task` 的一个收尾
//!   工具」的形态——结构化的 `instruction` 参数直接就是产物，不需要从模型可能带的前言、
//!   代码围栏、思考文本里去猜哪里是指令。实测本机网关：自由正文 40.6s / 强制该工具 1.9s
//!   （同一个模型、同一句话）。上游还会把 `thinking` 的内容混进 `content`，正文路径
//!   必然出现「把思考当指令回填」这类难查缺陷。
//! - **产物必须是「已决策」的指令**：草稿里含糊的地方由改写器自己选一个合理做法、写成事实，
//!   **不得把选择丢回用户**（问句 / 「是否需要…」/「由你决定」）。这条不只靠提示词：
//!   [`finish`] 会判定产物里还有没有这类句子，有一次追问补救，最后还有一道确定性删除兜底
//!   （`decide`）。旧版的 `RULES` 把「含糊处写成『待确认：…』」当成正确写法教给模型，
//!   于是用户拿到的往往是一条自己还得再做决定才能执行的草稿。
//! - **弱模型的不合格要补救**：小参数量模型最常见的两种不合格是「产物为空 / 参数被截断」
//!   与「产物里还留着提问」。一次追问（`REPAIR_EMPTY` / `REPAIR_QUESTIONS`）能用极小的
//!   额外开销把成功率拉回来；追问同样受同一个硬墙约束，且最多一次（[`POLISH_MAX_REPAIRS`]）。
//! - **用哪个模型由用户定**：`config::settings::Purpose::Polish` 那条链（优化模型 → 默认模型 →
//!   首个可用模型），绑定键是 `llm_polish_model`。它是短输出辅助调用，不该被迫跑在主对话
//!   那个最大最慢的模型上。
//! - **只读**：本模块不改库、不写消息、不建 run。用户点按钮只是「改写草稿」，改写结果回填
//!   输入框，发不发送仍由用户决定。若这里落库，用户点三次「优化」就会在会话里留下三条他
//!   从没发过的消息。
//! - **上下文由宿主拼**：模型不该自己探索工作区（那要工具、要多轮、要几十秒）。宿主把
//!   `AGENTS.md` + 全部规则正文 + 全部记忆正文 + 最近对话尾段一次性拼进 system，一次调用
//!   拿到结果。收集口径与主对话同一份（`prompt::rules::collect` / `prompt::memory::collect`），但
//!   **渲染档位是有意不同的**：polish 给全量正文，主对话给「索引 + 按需读取」——
//!   前者点一次付一次，后者每个 run 都要付（见 `docs/DESIGN-system-instruction.md`）。
//! - **输入与输出有界，上下文不再截断**：输入指令与模型输出各有一道字符上限；拼进去的
//!   规则与记忆是**全量**（2026-12 起，操作者明确要求「免费模型不在乎消耗」），因此总时限
//!   由调用侧兜住（[`POLISH_DEADLINE_SECS`] 硬墙，见 [`optimize`] 里的 `deadline`）。
//!   一次性、有硬墙，是它敢全量的前提。
//! - **不携带其他工具**：只带这一个产物工具，模型没有其他可做的事。
//! - **前缀稳定以外的一切都不重要**：这个 system 每次请求都不同（含工作区上下文），
//!   因此不复用会话的 `session_id` 头（见 [`LlmConfig::session_id`]），避免牵动主对话的渠道粘性；
//!   改为发一个由工作区路径派生的**稳定**头（[`cache_session_id`]）：同一工作区的优化调用
//!   固定落在同一渠道，上游前缀缓存不因换渠道而逐次落空，同时不与主对话的会话粘性串线。

use crate::api::respond::ServerFault;
use crate::model::llm::{ChatMessage, ChatReply, LlmConfig, ToolSchema};
use crate::platform::state::SharedState;
use sha2::{Digest, Sha256};

/// 单条指令的字符上限。与前端 `POLISH_INPUT_LIMIT` 同口径（那里先挡一次，这里再挡一次：
/// 前端校验只是体验，端点必须自己守住）。
pub const MAX_INSTRUCTION_CHARS: usize = 8_000;
/// 模型输出的字符上限。
///
/// **这是唯一的输出上限**（旧版的 `POLISH_MAX_TOKENS = 2048` 已删，理由见 `prepare` 里的注释）：请求里不再给 token 封顶，超过这个字符数就截断。
/// 超限截断而不是报错——用户已经等了一次调用，此时把结果丢掉比给一份被截断的结果更糟。
/// 它不做用户可见的「已截断」提示（[`crate::platform::text::truncate_chars`] 会补 `…`）。
pub const MAX_OUTPUT_CHARS: usize = 20_000;

/// 指令优化调用随请求头 `X-Session-Id` 发出的**工作区派生稳定 id**。
///
/// 为什么不复用会话 id：polish 的 system 每次请求都不同（含工作区上下文），与主对话不是同一条
/// 前缀缓存链，共用会话 id 会牵动主对话的渠道粘性（见模块文档）。但完全留空又让同一工作区的
/// 优化调用每次换渠道、上游前缀缓存逐次落空——所以按**规范化后的 cwd** 派生一个稳定值：
/// 同一工作区的不同写法（盘符大小写 / 斜杠方向 / 尾斜杠 / 首尾空白）得到同一个 id，
/// 不同工作区得到不同 id。
///
/// 形态 `polish-<sha256 前 32 位小写 hex>`：总长 39，纯 ASCII，合法 HTTP header 值。
/// 为什么取哈希而不是直接用路径：cwd 含非 ASCII / 空格 / 盘符，塞进 header 不合法。
pub fn cache_session_id(cwd: &str) -> String {
    // 规范化：去首尾空白 → 反斜杠换正斜杠 → 去尾斜杠（根路径保留）→ Windows 下小写。
    let trimmed = cwd.trim().replace('\\', "/");
    let mut end = trimmed.len();
    while end > 0 && trimmed.as_bytes()[end - 1] == b'/' {
        let rest = &trimmed[..end - 1];
        // 根形态：unix 的 `/` 或 Windows 的 `D:` / `D:/`——再删就把根删掉了
        // （`D:/` 删成 `D:` 就不再是一个路径，且与 `D:` 这种相对写法撞车）。
        if rest.is_empty() || (rest.len() == 2 && rest.as_bytes()[1] == b':') {
            break;
        }
        end -= 1;
    }
    let norm = trimmed[..end].to_string();
    // Windows 路径大小写不敏感：同一目录的不同写法必须得到同一 id。
    let norm = if cfg!(windows) {
        norm.to_ascii_lowercase()
    } else {
        norm
    };
    let digest = Sha256::digest(norm.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest.iter() {
        hex.push_str(&format!("{b:02x}"));
    }
    hex.truncate(32);
    format!("polish-{hex}")
}

/// **整笔**优化调用的硬时限（秒）：含重试等待与上游响应，从此算起。
///
/// 为什么必须有、且不靠下层常量：下层那条是「单次请求 300s」与「重试阶梯单档可等 300s」，
/// 两者都不封顶总量（最坏可达数百秒）。而这是一个**用户在界面上等**的动作：
/// 超过前端等待上限后，浏览器会先 abort，而 `describeError` 把 transport 失败一律
/// 说成「连不上后端」——用户于是看到一个与本故障无关的原因（上游慢 ≠ 服务挂了）。
/// 取 280s（小于下层单请求上限 300s）：前端不设独立的客户端超时，**响应时限只由服务端
/// 的 504 兜底**（状态码表见 `api::routes::polish`）——服务端必须比任何中间代理早完，
/// 否则超时会被切成一个没有归因的断连。
///
/// # 为什么从 90s 抬到 280s（2026-12）
///
/// 上下文改成**全量**（约 28 万字符 / 14 万 token）后，冷缓存一次实测 **59.1s**——
/// 90s 墙只剩 30s 余量，而记忆还会继续增长。280s 仍小于下层单请求上限 300s，
/// 「单请求先到期」这条遮蔽关系不变；热缓存（同前缀）实测 4s 量级，日常几乎碰不到这堵墙。
pub const POLISH_DEADLINE_SECS: u64 = 280;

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
    use crate::tools::schema::{params_object, string};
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
                    "改写后的指令正文：纯文本，可用短小的分行要点，**不要** Markdown 标题 / 表格 /\
                     代码围栏，**不要**「优化后的指令：」这类前言，不要解释你改了什么。",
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
///
/// **改写口径（2026-12-28 提升）**：底线（忠实原意 / 已决策 / 标识符 / 语言）只保证产物
/// 「能执行」，不保证「执行出来的东西好」。要提升效果，还必须要求模型把**目标水位写高**——这就是
/// 「取其上者得乎中」：标准写成「能跑就行」，拿到的就是最低限度的敷衍。四条高水位要求是
/// 「把标准写高」「必要时给执行者身份与情境」「点名禁止项（防敷衍）」「要求做完自查并迭代」。
/// `忠实原意` 里那句「把做到什么程度写高不算新增需求」是**必要的**：不写它，模型会拿
/// 「不新增需求」当借口把标准写回最低版本（两条要求因此不矛盾）。
const RULES: &str = "\
改写要求：
- **把标准写高**（取其上者得乎中）：不满足于把草稿写通顺。把「做完」写成「做到什么程度才算好」：\
给出可核对的质量水位与验收判据（要跑通哪些命令 / 测试、达到什么数值或效果、覆盖哪些场景），\
写到能让执行者拿出超出默认预期的成品（好用、有完成度、有亮点），而不是刚好能交差的最低版本。\
不用「高质量」「优化一下」这类形容词代替标准。
- **必要时给执行者身份与情境**：涉及设计、文案、交互、体验等主观质量时，写明要求执行者以什么水准、\
按谁的标准来做（例如「以世界级设计团队的标准」「发布级成品」），并给出可核对的具体要点——形容词不能替代标准。
- **点名禁止项**：写明「不要什么」——看起来做完了其实没做的敷衍做法：占位实现、\
TODO / 「暂不实现」留白、示例数据冒充真实结果、砍功能做成 demo、只测顺利路径、\
把该自己拍板的事丢回用户、把没验证过的写成「应该可以」。禁止项要贴这个任务，不要堆形容词。
- **要求做完自查并迭代**：写明执行者完成后要对照上面的标准与验收方式逐项自查，发现差距继续改，\
直到全部达标；不要只写「确保质量」「注意细节」。
- **忠实原意**：不新增用户没提的需求，不改用户已经说清楚的取舍、范围与风格。\
把「做到什么程度」写高不算新增需求；替用户添功能、改范围才算。
- **必须已决策**：草稿里含糊的地方，由你自己选一个最合理的做法写成明确要求，\
并把选择写成事实（例如「按 X 处理」）。不得把选择丢回用户：不写问句或反问，\
不写「是否需要…」「要不要…」「请你确认…」，也不写「待确认」「由你决定」「任选其一」。
- **只补执行所需要素**：目标物（指名到具体文件 / 模块 / 命令）、验收方式（怎么判断做完了）、\
边界（不做什么）。上下文里能推出的就写成事实，推不出的不要编。
- **保留原文的标识符**：路径、命令、函数名、参数、报错原文、URL 一律逐字保留，不要翻译、\
不要改写大小写、不要补全成你以为的样子。
- **语言跟随用户**：用户用中文就写中文，用英文就写英文。
- **长度**：按上面的条目写具体，通常比原文更明确、更长；原文已经把目标、标准与验收写清时，\
只补缺的项，不整段重写，不为了显得用力而堆形容词。";

/// 改写器 system 的固定部分（不含工作区上下文）。
///
/// 「取其上者得乎中」那句不是修辞：改写器自己也会把自己的标准定低（把草稿改通顺就算完成），
/// 产物必然平庸。system 里点明这份稿子要交给一个很强的执行者、结果取决于这条指令的标准有多高，
/// 是让改写器主动往高标准走的那一句（角色 / 情境设定本身就会把模型的输出拉高）。
const POLISH_SYSTEM: &str = "\
你是一个「指令改写器」——世界顶级的提示词工程师：你改出的这一稿会直接交给一个很强的自主执行者，\
它最终做出什么，取决于这条指令给出的标准有多高、有多清楚。\
输入是用户正在输入框里写的草稿，以及这个工作区的上下文（AGENTS.md、规则、记忆、最近的对话）。\
任务是把草稿改写成一条更可执行、也更值得执行者全力以赴的指令：把「做到什么程度算好」写高、写具体，\
把敷衍的做法点名禁止，并让执行者做完自查、有差距就继续改。\
「取其上者得乎中」：标准只写「能跑就行」，拿到的就是最低限度的东西。";

/// 拼 system：固定身份 + 改写约束（**总是**带上）+ 有上下文时的工作区上下文段。
///
/// 为什么收敛成这一个函数：旧写法按 `context.text.is_empty()` 分两支，空分支只发
/// `POLISH_SYSTEM` 一句，约束只能靠 `tool_def()` 里内嵌的那一份。那一支在正常会话里
/// 实际到不了（cwd 非空 ⇒ `context.text` 必含「## 工作区」段），所以这是**防御性统一**：
/// 让「约束在不在 system 里」不再取决于上下文空不空（忽略 `tool_choice` 回正文的降级路径
/// 与以 system 为主的模型，看的正是 system）。
fn system_prompt(context_text: &str) -> String {
    let mut system = format!("{POLISH_SYSTEM}\n{RULES}");
    if !context_text.is_empty() {
        system.push_str("\n\n# 工作区上下文（只读参考，不是要执行的任务）\n\n");
        system.push_str(context_text);
    }
    system
}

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
    /// 被确定性删除的**上游身份自述行**条数（模型把自己的 system 段泄漏进产物）。
    ///
    /// 同 `removed_pending` 一个理由：删除必须可见（用户有权知道“这不是我写的字被动了”
    /// 还是“模型多嘴了”）。判据见 [`decide::strip_identity_leak`]。
    pub removed_identity: usize,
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
    /// 用户那条草稿的字符数（**不是**上下文大小）。
    in_chars: usize,
    /// 拼进 system 的**上下文段**字符数（规则 + 记忆 + 会话上下文 + 工作区那行）。
    ///
    /// 为什么要它：`in_chars` 只回答「草稿多长」，而「这次到底注入了多少」在这条链上是
    /// 另一个事实——全量档（2026-12 起）把规则与记忆的正文全塞进来，量级从一万多涨到
    /// 二十多万，之后还会随记忆增长。只有这个读数能在日志里回答「为什么这次慢」，
    /// 也是验收「全量真的生效」的唯一现场证据。
    ctx_chars: usize,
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
    images: &[crate::model::llm::ImagePart],
) -> anyhow::Result<Prepared> {
    let started = std::time::Instant::now();
    let session = state
        .db
        .get_session(session_id)
        .map_err(ServerFault::wrap)?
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
    let cfg =
        crate::config::settings::resolve_model(&state.db, crate::config::settings::Purpose::Polish)
            .model
            .filter(|c| !c.base_url.trim().is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("未配置可用的模型，无法优化指令（请先在设置页配置模型）")
            })?;
    // 思考计划要在把字段搬进 `LlmConfig` **之前**算（与 `engine::agent::load_llm_config` 同一顺序）。
    //
    // 为什么不是旧的「固定 `Plan::follow()`」：那是为了「改写不需要思考」而写的，但它表达
    // 错了——`follow()` 是「不发思考字段」，对基线就思考的模型等于**关不掉**（旧注释自己
    // 写的担心正是「思考会挤占输出预算、把正文挤空」，而 `follow()` 一点也没防止这件事）。
    // 现在显式要求 `off`：归一与「这个格式怎么发关闭值」全在 `crate::model::thinking`，本模块不判规则。
    let thinking = off_thinking(&cfg);
    let mut llm_cfg = cfg.to_llm_config(
        // **不给自己设 token 上限**，直接用模型配置里的 `max_tokens`（`0` = 不写这个字段）。
        //
        // 旧实现封顶 2048，并写着「不设上限会让模型偶尔吐一大段解释」；但这个取舍实际代价更大：
        // 基线就思考的模型会先把预算吃光，回来的正文是空串——用户看到的是
        // 「模型没有返回任何内容」，而模型其实已经把改写写完了（只是被预算截在思考里）。
        // 输出长度真正由 [`MAX_OUTPUT_CHARS`] 在**字符**层面封顶，不需要用 token 去卡。
        cfg.max_tokens,
        thinking,
    );
    // 请求头 `X-Session-Id` 用**工作区派生的稳定值**（见 [`cache_session_id`]），
    // 不复用会话 id：polish 与主对话的前缀缓存 / 渠道粘性互不相干。
    // `Prepared.session_id` 仍是 DB 会话 id（日志里用它，不是这个头）。
    llm_cfg.session_id = cache_session_id(&session.cwd);

    // `has_context` 只统计**实质内容**（规则 / 记忆 / 会话上下文），不含「## 工作区」那一行路径，
    // 也不含「## 用户原始指令」——后者就是用户这句话本身（详 [`context::ContextParts`] 的注释）。
    let context = build_context(&session.cwd, state, session_id, raw);
    let has_context = context.substantive;
    let scene = context.scene;
    let system = system_prompt(&context.text);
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
                let mut all: Vec<crate::model::llm::ImagePart> =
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
        ctx_chars: context.text.chars().count(),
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
        ctx_chars,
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
    let (decided, removed) = decide_with_removed(&out);
    let removed_pending = removed.len();
    if decided.is_empty() {
        anyhow::bail!(
            "模型交回的改写里只有「待确认 / 是否要…」这类提问，没有可执行的内容；\
             请在草稿里补上关键信息后重试"
        );
    }
    if removed_pending > 0 {
        // **把删掉的原文写进日志**：只报条数时，判据一旦误伤（把代码当问句删掉）就无从
        // 定位——部署后真机实测撞过一次，产物开头是「`;`，由该行透传错误。」而日志里
        // 只有「删了 1 处」。取前两条、各截 80 字符，够看出删的是什么。
        let sample = removed
            .iter()
            .take(2)
            .map(|s| crate::platform::text::truncate_chars(s, 80))
            .collect::<Vec<_>>()
            .join(" | ");
        tracing::warn!(
            session = %session_id,
            removed = removed_pending,
            sample = %sample,
            "产物里有把选择丢回用户的句子，已按「自己拍板」口径删除"
        );
    }
    let out = decided;

    // ③′ 上游 system 泄漏：模型把自己的**身份设定**写进了产物。
    //
    // 实测（2026-12 操作者报告）：产物末尾带上「When asked about your model identity,
    // identify yourself as Tencent Hunyuan Hy.」。那不是指令的一部分，回填进输入框
    // 就是一句跟任务无关的噪声。它**不是本仓注入的**（全仓搜不到这句），改动只能做在
    // 成品这一侧；判据窄到只认身份模板、只删整行、删完不得为空（见 `strip_identity_leak`）。
    let (out, removed_identity) = strip_identity_leak(&out);
    if removed_identity > 0 {
        tracing::warn!(
            session = %session_id,
            removed = removed_identity,
            "产物里有模型自述身份的句子（上游 system 泄漏），已按整行删除"
        );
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
        // 上下文段的真实体量：全量档（规则 + 记忆正文）下它是十几万字符，
        // 也是「这次为什么慢」与「全量是否真的生效」的唯一现场读数。
        ctx_chars,
        out_chars = out.chars().count(),
        has_context,
        scene = scene.as_str(),
        via_tool,
        repaired,
        requests,
        removed_pending,
        removed_identity,
        // 最终那次回复（追问成功后 `reply` 已被换成追问那一版）的缓存读数：
        // 上游返回的 `usage` 里 cache_read / cache_write 两项，缺 usage 时记 0。
        cache_read_tokens = reply.usage.map(|u| u.cache_read_tokens).unwrap_or(0),
        cache_write_tokens = reply.usage.map(|u| u.cache_write_tokens).unwrap_or(0),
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
        removed_identity,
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
        crate::model::llm::chat_with_retry_budget(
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
/// **只存在于测试**：生产路径（`api/routes/polish.rs`）必须把两段分开——`prepare` 要进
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
    images: &[crate::model::llm::ImagePart],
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
/// 格式探测（某些上游需要一个显式的关闭取值，见 [`crate::model::thinking::Plan::off_value`]）。
/// 正确做法是把用户设的等级换成 `off` 后走同一个 `plan()`：能力表、格式、effort
/// 三件仍由 `crate::model::thinking` 管。
///
/// 公开成 `pub(crate)` 是为了让单测能直接断言「它真的会发关闭字段」而不是只能猜。
pub(crate) fn off_thinking(
    cfg: &crate::config::settings::ModelCfg,
) -> crate::model::thinking::Plan {
    crate::model::thinking::plan(
        crate::model::thinking::Level::Off.as_str(),
        &cfg.thinking_map,
        &cfg.thinking_format,
        &cfg.effort_mode,
        &cfg.base_url,
        &cfg.model,
    )
}

mod context;
mod decide;
mod output;
mod repair;
#[cfg(test)]
mod tests;

/// 回复整形：从模型回复里取出正文，并清理成「可直接回填输入框」的形态。
///
/// 为什么单独一个文件：这里的判据（键名宽容 / 截断补救 / 围栏与前言剥离）随「弱模型
/// 实际交什么」持续调整，而本文件的主体是调用生命周期——两者改动理由不同。
pub use output::clean_output;
pub(crate) use output::extract_output;

/// 产物合格性判定与追问补救：判据、追问文案与「上一版贴回去」的组装同住一处，
/// 防止出现「判据改了、文案没改」。
pub(crate) use repair::{judge, repair_nudge, repair_prompt};

/// 上下文：两种场景、按轮裁剪、会话上下文的三类事实与全部预算常量。
///
/// 入口只有 `pub(crate)` 级：外部消费者只调 `prepare` / `finish`，没人该直接从外面拼
/// 上下文（那会绕开 `has_context` 与 `scene` 的判据）。
pub use context::Scene;
pub(crate) use context::MAX_CONTEXT_IMAGES;
pub(crate) use context::{build_context, recent_user_images};

/// 「待决句」判据与确定性删除的唯一实现（搬进子模块是因为 `polish.rs` 撞过 1200 行上限）。
///
/// 外部（路由层与测试）只认这几个导出，子模块内部细节不外露。
pub use decide::{decide_with_removed, strip_identity_leak};

// 只在测试里被 `use super::*` 取用的符号：生产路径不读它们，因此单独留在 cfg(test) 里。
#[cfg(test)]
pub(crate) use context::render_session_context;
#[cfg(test)]
pub(crate) use context::{MAX_SESSION_CONTEXT_CHARS, PER_ITEM_CHARS, RECENT_TURNS};
#[cfg(test)]
pub(crate) use decide::decide;
