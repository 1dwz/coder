//! 用户提问工具（`ask_user_question`）：把「需要人来拍板的事」变成一个**真正阻塞**的工具调用。
//!
//! # 为什么需要它
//!
//! 模型遇到只有人能定的取舍时（用哪个库、要不要删旧数据、两条实现路径选哪条），原先只有
//! 一条路：在正文里发问。而正文发问**不阻塞**——模型问完就按自己的假设继续做，用户看到
//! 问题时改动已经落地了。本工具把提问变成工具调用：事件流里立刻出现一张待回答的卡片，
//! 工具调用**一直挂起**，直到用户提交答案为止。
//!
//! # 三个不变量（缺一条都会变成「任务挂死」）
//!
//! 1. **等待一定可被终止**。等待只由三种信号结束：用户提交、超时（[`ANSWER_TIMEOUT_SECS`]）、
//!    任务被取消（工具 future 被 agent 循环的 `select!` 丢弃）。没有第四种出口，因此不存在
//!    「永远挂着」的提问。
//! 2. **注册表有界且自清理**。[`AskRegistry::begin`] 返回的 [`AskWaiter`] 自带清理守卫，
//!    随工具 future 一起 drop（正常返回、超时、取消、panic 四条路径全覆盖）；容量达到
//!    [`MAX_PENDING_ASKS`] 时**拒绝新提问**而不是驱逐旧的——驱逐一个正在等待的条目会让它
//!    对应的工具调用再也等不到回答。
//! 3. **只有有界面的执行环境能问**。子代理与无人值守任务没有独立的交互通道（前端只订阅主会话
//!    的事件流），它们拿不到 [`AskHandle`]（`ToolContext.ask == None`），工具会**如实说明**
//!    并给出替代做法，而不是白等到超时。
//!
//! # 与前端的分工
//!
//! 后端不做任何 UI 假设：卡片从 `tool_start` 事件的 `args.questions` 渲染，用户提交后
//! `POST /api/runs/:id/answer` 唤醒这里的等待端，工具返回的正文（[`render_answer`]）
//! 既是模型看到的工具结果，也是卡片「已回答」状态展示的原文。因此**没有任何一处需要
//! 前端解析后端文案**，也没有任何一处需要后端知道卡片长什么样。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::oneshot;

use crate::llm::ToolSchema;

/// 工具名（分发、白名单、前端卡片判据共用这一处）。
pub const TOOL_NAME: &str = "ask_user_question";

/// 一次提问的问题数上限。
pub const MAX_QUESTIONS: usize = 4;
/// 单个问题的选项数下限（少于两个就不是选择题了）。
pub const MIN_OPTIONS: usize = 2;
/// 单个问题的选项数上限。
pub const MAX_OPTIONS: usize = 4;
/// `header` 的字符上限（卡片刻度：它渲染成问题旁边的短标签）。
pub const MAX_HEADER_CHARS: usize = 16;
/// 选项 `label` 的字符上限（卡片刻度：它渲染成一行可点的选项）。
pub const MAX_LABEL_CHARS: usize = 60;
/// 问题正文的字符上限。卡片是给人看的，超长正文会把其它问题挤出视野。
pub const MAX_QUESTION_CHARS: usize = 400;
/// 选项说明的字符上限（同上：卡片里要能横向对比几个选项）。
pub const MAX_DESCRIPTION_CHARS: usize = 2000;
/// 选项 `preview` 的字符上限（Markdown，用于方案/代码对比）。
pub const MAX_PREVIEW_CHARS: usize = 4000;
/// 用户「自行输入」答案的字符上限。
pub const MAX_CUSTOM_CHARS: usize = 2000;
/// 用户补充说明的字符上限。
pub const MAX_NOTE_CHARS: usize = 2000;

/// 等待用户回答的时限（秒）。超时即作废本次提问并让模型自行决策。
///
/// 取 30 分钟：人在场时足够从容（离开一会儿回来还能作答），而不在场的场景
/// （autopilot / 定时任务）不会让一个 run 空转一小时以上。**这个数字在工具描述里
/// 由 `format!` 插入**，不另写一份字面量——描述与实际时限必须永远一致。
pub const ANSWER_TIMEOUT_SECS: u64 = 1800;

/// 同时挂起的提问数上限（进程级）。
///
/// 7x24 常驻进程里，任何长期存活的结构都必须有上限。正常值远小于它（每个 run 至多一条
/// 工具调用在等待，而每条工具调用只存在到用户作答为止），这个上限是「守卫失效」时的
/// 兜底：宁可拒绝一次提问（模型会收到可执行的说明），也不能让注册表无界增长。
pub const MAX_PENDING_ASKS: usize = 64;

/// 宿主自动追加的「自行输入」行的标签。
///
/// 前端把这个字符串**逐字**用作那行的标签，因此它是前后端之间的一份契约（前端
/// `askCard.js::CUSTOM_LABEL` 同值，双方各有测试钉住）。模型若把它当选项 label 提交，
/// 会被判为「保留标签」而拒绝——否则界面上会出现两行同名选项，其中一行点了没反应。
pub const CUSTOM_LABEL: &str = "其他（自行输入）";

/// 无交互界面时的拒绝说明（子代理 / 无人值守任务）。
const NO_UI_MESSAGE: &str = "本工具需要用户在界面上直接作答，而当前执行环境没有交互界面\
                             （子代理与无人值守任务没有独立的提问通道）。请改用其它方式推进：\
                             能自己查证的先查证；确实需要人来拍板的，把待确认项写进最终交付说明，\
                             由主会话或用户决定。";

// ---------------------------------------------------------------------------
// 问题与答案的数据形态
// ---------------------------------------------------------------------------

/// 一个选项：标签（用户点的那一行）+ 说明 + 可选 Markdown 预览。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskOption {
    pub label: String,
    pub description: String,
    /// 选中该选项时展示的 Markdown（仅单选问题有效）。
    pub preview: Option<String>,
}

/// 一个问题：正文 + 短标签 + 2-4 个选项（+ 是否多选）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskQuestion {
    pub question: String,
    pub header: String,
    pub options: Vec<AskOption>,
    pub multi_select: bool,
}

/// 参数校验失败的原因。每一种都对应一句**可执行**的说明（见 [`AskError::message`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskError {
    /// 缺 `questions` 字段，或它不是数组。
    NoQuestions,
    /// `questions` 为空数组。
    EmptyQuestions,
    /// 问题数超过 [`MAX_QUESTIONS`]。
    TooManyQuestions(usize),
    /// 缺必填字段（`question` / `header` / `options`），或字段类型不对。
    MissingField { index: usize, field: &'static str },
    /// 字符串字段去掉空白后为空。
    BlankField { index: usize, field: &'static str },
    /// 超出字符上限。
    TooLong {
        index: usize,
        field: &'static str,
        limit: usize,
        got: usize,
    },
    /// 同一个问题里的选项数少于 [`MIN_OPTIONS`]。
    TooFewOptions { index: usize, count: usize },
    /// 同一个问题里的选项数多于 [`MAX_OPTIONS`]。
    TooManyOptions { index: usize, count: usize },
    /// 选项 label 用了宿主保留字（[`CUSTOM_LABEL`] 等）。
    ReservedLabel { index: usize, label: String },
    /// 同一问题里两个选项用了同一个 label。
    DuplicateOptionLabel { index: usize, label: String },
    /// 两个问题的正文完全相同。
    DuplicateQuestion(String),
}

impl AskError {
    /// 给模型看的说明：**说清哪里错、下次怎么改**。
    ///
    /// 不复述整份参数（模型自己写着），只说越界的那一处与正确范围。
    pub fn message(&self) -> String {
        let q = |index: usize| format!("第 {} 个问题", index + 1);
        match self {
            Self::NoQuestions => "缺少 questions 参数：它必须是一个数组（1-4 个问题）".into(),
            Self::EmptyQuestions => {
                format!("questions 不能为空：至少 1 个问题，最多 {MAX_QUESTIONS} 个")
            }
            Self::TooManyQuestions(n) => format!(
                "一次最多提 {MAX_QUESTIONS} 个问题，收到 {n} 个。请拆成多次提问，或把次要问题留给用户自行补充"
            ),
            Self::MissingField { index, field } => {
                format!("{}缺少 {field}（或类型不对）", q(*index))
            }
            Self::BlankField { index, field } => format!("{}的 {field} 不能为空", q(*index)),
            Self::TooLong {
                index,
                field,
                limit,
                got,
            } => format!(
                "{}的 {field} 超长（{got} 字符 > 上限 {limit}）。请精简后重试",
                q(*index)
            ),
            Self::TooFewOptions { index, count } => format!(
                "{}只有 {count} 个选项：至少 {MIN_OPTIONS} 个（用户需要真正的备选）",
                q(*index)
            ),
            Self::TooManyOptions { index, count } => format!(
                "{}有 {count} 个选项：最多 {MAX_OPTIONS} 个。请合并同类项，把必要的补充交给「自行输入」行",
                q(*index)
            ),
            Self::ReservedLabel { index, label } => format!(
                "{}用了保留选项名 {label:?}：宿主会自动追加 {CUSTOM_LABEL:?} 这一行供用户自行输入，\
                 不要自己写它（也不要写 Other / Type something.）。请换一个能表达具体选择的标签",
                q(*index)
            ),
            Self::DuplicateOptionLabel { index, label } => format!(
                "{}里有两个选项都叫 {label:?}：用户无法区分。请改成互不相同的标签",
                q(*index)
            ),
            Self::DuplicateQuestion(text) => format!(
                "有两个问题的正文完全相同（{text:?}）：同一轮里重复提问会让用户不知道在答哪一个。请合并成一个问题"
            ),
        }
    }
}

/// 前端提交的一条回答（`POST /api/runs/:id/answer` 的载荷元素）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct AnswerReq {
    /// 对应 `questions` 里的下标。
    #[serde(default)]
    pub question_index: usize,
    /// 勾选的选项标签（多选时可能多于一个）。
    #[serde(default)]
    pub selected: Vec<String>,
    /// 「自行输入」的文本（非空时优先于 `selected`）。
    #[serde(default)]
    pub custom: String,
}

/// 前端提交的整份回答。空 `answers` + 空 `note` + `cancelled=false` 也是合法载荷
/// （等价于「什么都没答」，见 [`render_answer`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Submission {
    /// 用户主动放弃回答。
    #[serde(default)]
    pub cancelled: bool,
    /// 全局补充说明（不针对某个问题）。
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub answers: Vec<AnswerReq>,
}

// ---------------------------------------------------------------------------
// 参数解析与校验
// ---------------------------------------------------------------------------

/// 保留标签：宿主自己会追加的行，以及模型被训练成习惯性添加的同义行。
///
/// 为什么连 `Other` / `Type something.` 一起拒：模型（尤其是被 Claude Code 语料训练过的）
/// 习惯在选项里补一个「其他」。用户会看到两个语义相同、但只有一个能用的选项——
/// 要么点了没反应，要么输入框是假的。宁可让它收到明确报错后换标签。
///
/// 不保留 `Next`（参考实现的第三个保留字）：那是它的 TUI 用来翻页的行，本宿主用
/// 提交按钮，界面上不存在同名的运行期行——拒绝它只会误伤一个正常标签。
pub const RESERVED_LABELS: [&str; 4] = [CUSTOM_LABEL, "其他", "Other", "Type something."];

fn is_reserved(label: &str) -> bool {
    RESERVED_LABELS.iter().any(|r| r == &label)
}

/// 取一个必填字符串字段（去空白前先判类型，避免把数字当字符串用）。
fn str_field(v: &serde_json::Value, field: &'static str, index: usize) -> Result<String, AskError> {
    let s = v
        .get(field)
        .and_then(|x| x.as_str())
        .ok_or(AskError::MissingField { index, field })?;
    if s.trim().is_empty() {
        return Err(AskError::BlankField { index, field });
    }
    Ok(s.to_string())
}

fn check_len(text: &str, limit: usize, index: usize, field: &'static str) -> Result<(), AskError> {
    // 按**字符**而不是字节计数：上限是给人看的口径（「多少个字」），
    // 中文按字节算会得出 1/3 的荒谬额度。
    let got = text.chars().count();
    if got > limit {
        return Err(AskError::TooLong {
            index,
            field,
            limit,
            got,
        });
    }
    Ok(())
}

/// 解析并校验工具参数。校验全部在**代码里**做，不依赖上游是否执行 JSON Schema 的
/// `maxLength` / `minItems`（不同 provider 的实现并不一致，实测有渠道直接忽略它们）。
pub fn parse_questions(args: &serde_json::Value) -> Result<Vec<AskQuestion>, AskError> {
    let arr = args
        .get("questions")
        .and_then(|v| v.as_array())
        .ok_or(AskError::NoQuestions)?;
    if arr.is_empty() {
        return Err(AskError::EmptyQuestions);
    }
    if arr.len() > MAX_QUESTIONS {
        return Err(AskError::TooManyQuestions(arr.len()));
    }
    let mut out: Vec<AskQuestion> = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let question = str_field(item, "question", i)?;
        check_len(&question, MAX_QUESTION_CHARS, i, "question")?;
        let header = str_field(item, "header", i)?;
        check_len(&header, MAX_HEADER_CHARS, i, "header")?;
        let raw_options =
            item.get("options")
                .and_then(|v| v.as_array())
                .ok_or(AskError::MissingField {
                    index: i,
                    field: "options",
                })?;
        if raw_options.len() < MIN_OPTIONS {
            return Err(AskError::TooFewOptions {
                index: i,
                count: raw_options.len(),
            });
        }
        if raw_options.len() > MAX_OPTIONS {
            return Err(AskError::TooManyOptions {
                index: i,
                count: raw_options.len(),
            });
        }
        let mut options: Vec<AskOption> = Vec::with_capacity(raw_options.len());
        for raw in raw_options {
            let label = str_field(raw, "label", i)?;
            check_len(&label, MAX_LABEL_CHARS, i, "options[].label")?;
            let label = label.trim().to_string();
            // 保留标签先于重复标签检查（与参考实现同序）：一个用了保留字的标签，
            // 报「保留字」比报「重复」更能指向真正的错因。
            if is_reserved(&label) {
                return Err(AskError::ReservedLabel { index: i, label });
            }
            if options.iter().any(|o| o.label == label) {
                return Err(AskError::DuplicateOptionLabel { index: i, label });
            }
            // description 在参考实现里是必填；本宿主对缺省宽容（空串就空着），
            // 但**超长**要拒——它是卡片里最占地方的一段。
            let description = raw
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            check_len(
                &description,
                MAX_DESCRIPTION_CHARS,
                i,
                "options[].description",
            )?;
            let preview = raw
                .get("preview")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty());
            if let Some(p) = &preview {
                check_len(p, MAX_PREVIEW_CHARS, i, "options[].preview")?;
            }
            options.push(AskOption {
                label,
                description,
                preview,
            });
        }
        let question = question.trim().to_string();
        if out.iter().any(|q| q.question == question) {
            return Err(AskError::DuplicateQuestion(question));
        }
        out.push(AskQuestion {
            question,
            header: header.trim().to_string(),
            options,
            multi_select: item
                .get("multiSelect")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        });
    }
    Ok(out)
}

/// 校验一份提交载荷：索引必须在范围内、选项标签必须真是该问题的选项、单选不得多选。
///
/// 为什么在**投递前**校验而不是把原文交给工具：模型读到的是工具结果，一份越界的载荷
/// 会让它拿到「问题 7 的答案」这种无法对应的东西。校验失败以 400 回给客户端，
/// 模型侧根本看不到——客户端（本宿主自己的界面）才需要知道载荷过期了。
pub fn validate_submission(questions: &[AskQuestion], sub: &Submission) -> Result<(), String> {
    if sub.note.chars().count() > MAX_NOTE_CHARS {
        return Err(format!(
            "补充说明超长（{} 字符 > 上限 {MAX_NOTE_CHARS}）",
            sub.note.chars().count()
        ));
    }
    for a in &sub.answers {
        let Some(q) = questions.get(a.question_index) else {
            return Err(format!(
                "question_index {} 超出范围（本次提问共 {} 个问题）",
                a.question_index,
                questions.len()
            ));
        };
        if a.custom.chars().count() > MAX_CUSTOM_CHARS {
            return Err(format!(
                "第 {} 个问题的输入超长（{} 字符 > 上限 {MAX_CUSTOM_CHARS}）",
                a.question_index + 1,
                a.custom.chars().count()
            ));
        }
        if !q.multi_select && a.selected.len() > 1 {
            return Err(format!(
                "第 {} 个问题是单选，收到 {} 个选项",
                a.question_index + 1,
                a.selected.len()
            ));
        }
        for label in &a.selected {
            if !q.options.iter().any(|o| &o.label == label) {
                return Err(format!(
                    "第 {} 个问题没有名为 {label:?} 的选项（提交的选项可能已过期，请刷新页面重试）",
                    a.question_index + 1
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 等待注册表
// ---------------------------------------------------------------------------

/// 一次工具调用可用的提问通道（经 `ToolContext` 带外注入）。
///
/// 三个字段缺一不可：`registry` 是投递面、`run_id` 让回答只能投给本任务、`call_id`
/// 是前端卡片与等待端之间**唯一**的关联键（前端从 `tool_start` 事件里拿到的就是它）。
#[derive(Debug, Clone)]
pub struct AskHandle {
    pub registry: Arc<AskRegistry>,
    pub run_id: String,
    pub call_id: String,
}

/// 一条挂起中的提问。
struct Waiting {
    /// 提问所属任务：回答只接受来自同一 run 的提交（跨会话投递在语义上没有意义）。
    run_id: String,
    /// 用于校验提交载荷（选项白名单来自这里）。
    questions: Arc<Vec<AskQuestion>>,
    /// 唤醒等待端；发送失败 = 等待端已消失（超时/取消），不是错误。
    tx: oneshot::Sender<Submission>,
    /// 与 [`AskGuard`] 配对的一次性令牌，防止「已结束的提问」的守卫误删新条目。
    token: u64,
}

#[derive(Default)]
struct Inner {
    waiting: HashMap<String, Waiting>,
    /// 已成功投递的回答总数（单调计数，用于健康读数的趋势判断，不占内存）。
    answered: u64,
}

/// 挂起提问的注册表（进程级单例，挂在 [`crate::tools::BuiltinTools`] 上）。
///
/// 只做三件事：登记等待、投递回答、报告规模。**不落库**：提问的生命周期与工具调用同寿，
/// 进程重启后提问必然一起消失（工具调用本身也不会重放，见模块文档），落库只会留下
/// 永远无人认领的行。因此这里没有任何需要回收的持久化产物。
#[derive(Default)]
pub struct AskRegistry {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for AskRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("AskRegistry")
            .field("pending", &g.waiting.len())
            .field("answered", &g.answered)
            .finish()
    }
}

/// 注册表的规模读数（健康端点的真实探测值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskStats {
    pub pending: usize,
    pub answered_total: u64,
}

/// [`AskRegistry::begin`] 的失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeginError {
    /// 同一 `call_id` 已有等待者（宿主缺陷：同一工具调用重复注册）。
    AlreadyPending,
    /// 挂起数已达 [`MAX_PENDING_ASKS`]。
    Full,
}

impl BeginError {
    pub fn message(self) -> String {
        match self {
            Self::AlreadyPending => {
                "内部错误：同一个工具调用 id 已有待回答的提问（宿主缺陷，请附上任务 id 反馈）"
                    .into()
            }
            Self::Full => format!(
                "当前挂起的用户提问过多（已达上限 {MAX_PENDING_ASKS} 个），本次提问未提交。\
                 请稍后重试，或改为把待确认项写进交付说明"
            ),
        }
    }
}

/// [`AskRegistry::submit`] 的失败原因（路由层据此选状态码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    /// 没有该 `call_id` 的等待者：已回答、已超时、任务已取消，或进程重启过。
    NotFound,
    /// 该 `call_id` 属于别的任务。
    RunMismatch,
    /// 载荷不合法（越界索引 / 未知选项 / 单选多投），文案可直接回给客户端。
    Rejected(String),
}

/// 等待端：`rx` 等回答，`_guard` 保证条目一定会被摘掉。
#[derive(Debug)]
pub struct AskWaiter {
    /// 回答到达（`Err` = 发送端被丢弃，正常路径下不会发生）。
    pub rx: oneshot::Receiver<Submission>,
    /// 清理守卫。**不要 `_` 掉它**（那样会立刻 drop → 自己把刚登记的条目删掉）。
    _guard: AskGuard,
}

/// 守卫：drop 时把自己这次登记从注册表摘掉（正常、超时、取消、panic 四条路径全覆盖）。
#[derive(Debug)]
struct AskGuard {
    reg: Arc<AskRegistry>,
    call_id: String,
    token: u64,
}

impl Drop for AskGuard {
    fn drop(&mut self) {
        let mut g = self.reg.inner.lock().unwrap_or_else(|e| e.into_inner());
        // 令牌比对：只有当表里那条仍是我登记的才摘。理论上前者不可能被替换
        // （同一 call_id 不会二次登记），但「按令牌删除」让这条不变量不依赖任何推理。
        if g.waiting
            .get(&self.call_id)
            .is_some_and(|w| w.token == self.token)
        {
            g.waiting.remove(&self.call_id);
        }
    }
}

/// 令牌发号器（进程级单调）。
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

impl AskRegistry {
    /// 新建（返回 `Arc`：注册表要跨请求共享，且守卫需要持有它）。
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 登记一次等待。
    ///
    /// `self: &Arc<Self>` 而不是 `&self`：返回的守卫要在 drop 时回调注册表，因此必须
    /// 持有一份 `Arc`。用 `Arc` 接收者比让调用方多传一个 `Arc::clone` 更难写错。
    pub fn begin(
        self: &Arc<Self>,
        call_id: &str,
        run_id: &str,
        questions: Arc<Vec<AskQuestion>>,
    ) -> Result<AskWaiter, BeginError> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.waiting.contains_key(call_id) {
            return Err(BeginError::AlreadyPending);
        }
        if g.waiting.len() >= MAX_PENDING_ASKS {
            return Err(BeginError::Full);
        }
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        g.waiting.insert(
            call_id.to_string(),
            Waiting {
                run_id: run_id.to_string(),
                questions,
                tx,
                token,
            },
        );
        Ok(AskWaiter {
            rx,
            _guard: AskGuard {
                reg: Arc::clone(self),
                call_id: call_id.to_string(),
                token,
            },
        })
    }

    /// 投递一份回答并唤醒等待端。
    ///
    /// 顺序：先校验（拿等待者的问题清单），再摘条目，再发送。摘除与发送在同一临界区内完成，
    /// 因此不存在「条目已摘、回答未发」的中间态——那种中间态会让等待端一直等着一个
    /// 永远不会来的回答（另一个方向上的挂死）。
    pub fn submit(&self, call_id: &str, run_id: &str, raw: &Submission) -> Result<(), SubmitError> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let questions = {
            let entry = g.waiting.get(call_id).ok_or(SubmitError::NotFound)?;
            if entry.run_id != run_id {
                return Err(SubmitError::RunMismatch);
            }
            Arc::clone(&entry.questions)
        };
        validate_submission(&questions, raw).map_err(SubmitError::Rejected)?;
        let entry = g.waiting.remove(call_id).expect("上面刚确认存在");
        let delivered = entry.tx.send(raw.clone()).is_ok();
        drop(g);
        if !delivered {
            // 等待端已消失（工具被取消 / 超时后的 drop）——对客户端而言等同于「该提问已结束」。
            tracing::info!(call_id, "回答投递时等待端已消失（提问已超时或被取消）");
            return Err(SubmitError::NotFound);
        }
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .answered += 1;
        Ok(())
    }

    /// 规模读数（挂起数 + 累计回答数）。
    pub fn stats(&self) -> AskStats {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        AskStats {
            pending: g.waiting.len(),
            answered_total: g.answered,
        }
    }
}

// ---------------------------------------------------------------------------
// 工具定义与执行
// ---------------------------------------------------------------------------

/// `ask_user_question` 的工具定义（下发模型用）。
///
/// 描述里的时限用 [`ANSWER_TIMEOUT_SECS`] 插值：描述与实际行为共用同一个常量，
/// 改时限不会留下一条说谎的说明。
pub(crate) fn tool_def() -> ToolSchema {
    let timeout_minutes = ANSWER_TIMEOUT_SECS / 60;
    ToolSchema {
        r#type: "function".into(),
        function: serde_json::json!({
            "name": TOOL_NAME,
            "description": format!(
                "向用户提出 1-4 个选择题并**阻塞等待**其作答（用户也可以自行输入、补充说明或直接拒绝回答）。\n\
                 什么时候该用：只有人能拍板的**偏好 / 取舍 / 授权**问题——例如「用哪个库」「这两条实现路径走哪条」\
                 「要不要删掉旧数据」。你无法从文件、命令或测试里查证，而猜错的代价又明显时，用它；\
                 不要只在正文里发问（正文发问不阻塞：你会按自己的假设继续做，而用户还没看到问题）。\n\
                 什么时候不该用：能自己查证的（先查）、需求里已经写明的、语义上只有一个合理默认值的\
                 （按默认做，并在交付说明里写出你的假设）、以及同一轮里重复提问。\n\
                 硬性限制（超出会返回错误）：1-4 个问题；每个问题 2-4 个选项；header 最多 {h} 个字符；\
                 选项 label 最多 {l} 个字符（1-5 个词）且不得重复；问题正文不得重复；\
                 不得把「{custom}」当作选项名（宿主会自动追加这一行供用户输入，也不要用 Other）。\n\
                 每个选项都要给 description（选它意味着什么、代价是什么）。可选的 preview（Markdown）\
                 会在用户选中该选项时展示，用于方案 / 代码对比（仅单选问题有效）。\
                 multiSelect=true 表示可多选（用于「要开哪些功能」这类互不排斥的选择）。\n\
                 本工具会一直等到用户作答为止（最长 {m} 分钟），或用户明确拒绝，或任务被取消。\
                 子代理与无人值守任务没有交互界面，调用会直接被拒绝。\n\
                 返回：用户的回答以「问题」=「回答」逐条回填；用户拒绝或超时则返回说明——\
                 此时**不要重复提问**，改为按你自己的判断继续，并在交付说明里写明你采用的假设。",
                h = MAX_HEADER_CHARS,
                l = MAX_LABEL_CHARS,
                custom = CUSTOM_LABEL,
                m = timeout_minutes,
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_QUESTIONS,
                        "description": "要向用户提出的问题（1-4 个）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {
                                    "type": "string",
                                    "description": "完整的问句，以问号结尾。多选时措辞要相应调整（如「要开哪些…」）"
                                },
                                "header": {
                                    "type": "string",
                                    "maxLength": MAX_HEADER_CHARS,
                                    "description": format!("最多 {MAX_HEADER_CHARS} 个字符的短标签，显示在问题旁边，如「鉴权方式」「实现路径」")
                                },
                                "options": {
                                    "type": "array",
                                    "minItems": MIN_OPTIONS,
                                    "maxItems": MAX_OPTIONS,
                                    "description": "该问题的 2-4 个选项，彼此应有明确区分。「自行输入」那一行由宿主自动追加，不要自己写",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": {
                                                "type": "string",
                                                "maxLength": MAX_LABEL_CHARS,
                                                "description": format!("用户会看到并点击的选项文本，最多 {MAX_LABEL_CHARS} 个字符（1-5 个词）")
                                            },
                                            "description": {
                                                "type": "string",
                                                "description": "选它意味着什么、代价或影响是什么"
                                            },
                                            "preview": {
                                                "type": "string",
                                                "description": "选中该项时展示的 Markdown（方案草图、代码片段、对比表），仅单选问题有效"
                                            }
                                        },
                                        "required": ["label", "description"]
                                    }
                                },
                                "multiSelect": {
                                    "type": "boolean",
                                    "default": false,
                                    "description": "true = 允许多选（选项之间不互斥时用）"
                                }
                            },
                            "required": ["question", "header", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }
        }),
    }
}

/// `ToolDef` 形态（供工具装配与开关清单统一处理）。
pub(crate) fn tool_def_def() -> common::ToolDef {
    common::ToolDef::from_json(&tool_def().function)
}

/// 把一次已投递的回答渲染成模型看到的正文。
///
/// - `cancelled` → `Err`（拒绝说明）；
/// - 什么都没答（无答案段且无备注）→ `Err`（与拒绝同一句话：对模型而言语义相同，
///   都表示「这次提问没拿到信息」，不该让它看到两种不同的信号）；
/// - 否则 → `Ok`，逐行「问题」=「回答」，并带上备注与「不要再重复提问」的收尾。
///
/// 选项 label 原样回填（不做任何改写）：模型要按它自己的选项语义继续，重写会引入歧义。
pub fn render_answer(questions: &[AskQuestion], sub: &Submission) -> Result<String, String> {
    if sub.cancelled {
        return Err(decline_message(&sub.note));
    }
    let mut segments: Vec<String> = Vec::new();
    // 按 question_index 排序：前端提交顺序（用户点击顺序）不该影响模型看到的顺序。
    let mut items: Vec<&AnswerReq> = sub.answers.iter().collect();
    items.sort_by_key(|a| a.question_index);
    for a in items {
        let Some(q) = questions.get(a.question_index) else {
            continue;
        };
        let custom = a.custom.trim();
        let body = if !custom.is_empty() {
            format!("{custom:?}（自行输入）")
        } else if !a.selected.is_empty() {
            let labels = a.selected.join("、");
            if q.multi_select {
                format!("{labels:?}（多选）")
            } else {
                format!("{labels:?}")
            }
        } else {
            continue; // 该问题未作答：不产生答案段（部分提交是允许的）
        };
        segments.push(format!("- {:?} = {body}", q.question));
    }
    let note = sub.note.trim();
    if segments.is_empty() && note.is_empty() {
        return Err(decline_message(""));
    }
    let mut out = String::from("用户已回答你的提问：\n");
    if segments.is_empty() {
        out.push_str("（用户未选择任何选项）\n");
    } else {
        out.push_str(&segments.join("\n"));
        out.push('\n');
    }
    if !note.is_empty() {
        out.push_str(&format!("用户补充说明：{note}\n"));
    }
    out.push_str("请按用户的回答继续；不要再重复提问同一问题。");
    Ok(out)
}

/// 拒绝 / 未作答的说明。**必须给出下一步**（只说「用户没回答」会让模型换个说法再问一遍）。
fn decline_message(note: &str) -> String {
    let note = note.trim();
    let tail = if note.is_empty() {
        String::new()
    } else {
        format!("（用户备注：{note}）")
    };
    format!(
        "用户拒绝回答本次提问{tail}。**不要重复提问同一问题**：请按你自己的判断继续，\
         并在交付说明里写明你采用的假设与理由（必要时在正文里提醒用户该项尚未确认）。"
    )
}

/// 超时说明（同样必须给出下一步）。
fn timeout_message() -> String {
    format!(
        "等待用户回答超时（{} 分钟）：用户未在时限内作答，本次提问已作废。\
         不要再自动重试同一问题——请按你自己的判断继续，并在交付说明里写明你采用的假设，\
         同时提醒用户该问题尚未确认。",
        ANSWER_TIMEOUT_SECS / 60
    )
}

/// 执行一次提问：校验 → 登记等待 → 等到回答 / 超时。
///
/// `timeout` 由调用方给出（生产用 [`ANSWER_TIMEOUT_SECS`]，单测用毫秒级值），
/// 因此「等待上限」是一个可测的参数而不是散在代码里的魔数。
pub async fn execute(
    ctx: &crate::tools::ToolContext,
    args: &serde_json::Value,
    timeout: Duration,
) -> common::ExecuteResponse {
    let Some(handle) = ctx.ask.as_ref() else {
        return common::ExecuteResponse::err(NO_UI_MESSAGE);
    };
    let questions = match parse_questions(args) {
        Ok(q) => Arc::new(q),
        Err(e) => return common::ExecuteResponse::err(e.message()),
    };
    let mut waiter =
        match handle
            .registry
            .begin(&handle.call_id, &handle.run_id, Arc::clone(&questions))
        {
            Ok(w) => w,
            Err(e) => return common::ExecuteResponse::err(e.message()),
        };
    tracing::info!(
        run = %handle.run_id,
        call_id = %handle.call_id,
        questions = questions.len(),
        timeout_secs = timeout.as_secs(),
        "已向用户提问，等待作答"
    );
    let started = std::time::Instant::now();
    let got = tokio::select! {
        biased;
        // 回答先于超时被看到（同刻到达时以回答为准）。
        // 取消不由这里处理：agent 循环用 `select!` 与取消信号竞速，取消即 drop 本 future，
        // 守卫随之摘掉登记（见模块文档的不变量 1）。
        got = &mut waiter.rx => got,
        _ = tokio::time::sleep(timeout) => {
            tracing::info!(
                run = %handle.run_id,
                call_id = %handle.call_id,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "等待用户回答超时，提问作废"
            );
            return common::ExecuteResponse::err(timeout_message());
        }
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match got {
        Ok(sub) => {
            let text = render_answer(&questions, &sub);
            tracing::info!(
                run = %handle.run_id,
                call_id = %handle.call_id,
                elapsed_ms,
                cancelled = sub.cancelled,
                answered = text.is_ok(),
                "用户已作答"
            );
            match text {
                Ok(t) => common::ExecuteResponse::ok(t),
                Err(msg) => common::ExecuteResponse::err(msg),
            }
        }
        Err(_) => {
            // 发送端被丢弃却没人发信号：只能是宿主缺陷（注册表摘除路径漏了一处）。
            tracing::error!(call_id = %handle.call_id, "提问的等待端被提前丢弃（宿主缺陷）");
            common::ExecuteResponse::err(
                "内部错误：提问等待端被提前丢弃（宿主缺陷，请附上任务 id 反馈）",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(labels: &[&str]) -> serde_json::Value {
        serde_json::json!(labels
            .iter()
            .map(|l| serde_json::json!({"label": l, "description": "说明"}))
            .collect::<Vec<_>>())
    }

    fn args(questions: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "questions": questions })
    }

    /// 一个合法问题（单测的最小夹具）。
    fn one_question() -> serde_json::Value {
        serde_json::json!({
            "question": "用哪种鉴权？",
            "header": "鉴权",
            "options": opts(&["Cookie", "Bearer"]),
        })
    }

    fn ctx_with(handle: Option<AskHandle>) -> crate::tools::ToolContext {
        let mut ctx = crate::tools::ToolContext::new(".", false);
        ctx.ask = handle;
        ctx
    }

    // ------------------------------------------------------------------
    // 参数校验
    // ------------------------------------------------------------------

    #[test]
    fn 合法参数被完整解析() {
        let parsed = parse_questions(&args(serde_json::json!([
            {
                "question": "用哪种鉴权？",
                "header": "鉴权",
                "options": [
                    {"label": "Cookie", "description": "浏览器自动携带", "preview": "**优点**：无感"},
                    {"label": "Bearer", "description": "需要显式带上头"},
                ],
                "multiSelect": false,
            },
            {
                "question": "要开哪些功能？",
                "header": "功能",
                "options": opts(&["搜索", "导出"]),
                "multiSelect": true,
            }
        ])))
        .unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].header, "鉴权");
        assert_eq!(parsed[0].options.len(), 2);
        assert_eq!(
            parsed[0].options[0].preview.as_deref(),
            Some("**优点**：无感")
        );
        assert_eq!(parsed[0].options[1].preview, None);
        assert!(!parsed[0].multi_select);
        assert!(parsed[1].multi_select);
    }

    #[test]
    fn 越界与非法参数被逐条拒绝() {
        // 缺 questions
        assert_eq!(
            parse_questions(&serde_json::json!({})).unwrap_err(),
            AskError::NoQuestions
        );
        // 空数组
        assert_eq!(
            parse_questions(&args(serde_json::json!([]))).unwrap_err(),
            AskError::EmptyQuestions
        );
        // 问题过多
        let many = serde_json::json!((0..MAX_QUESTIONS + 1)
            .map(|i| serde_json::json!({
                "question": format!("问题 {i}？"),
                "header": "h",
                "options": opts(&["A", "B"]),
            }))
            .collect::<Vec<_>>());
        assert_eq!(
            parse_questions(&args(many)).unwrap_err(),
            AskError::TooManyQuestions(MAX_QUESTIONS + 1)
        );
        // 选项过少
        let few = serde_json::json!([{
            "question": "只有一个选项？",
            "header": "h",
            "options": opts(&["A"]),
        }]);
        assert_eq!(
            parse_questions(&args(few)).unwrap_err(),
            AskError::TooFewOptions { index: 0, count: 1 }
        );
        // 选项过多
        let lots = serde_json::json!([{
            "question": "选项太多？",
            "header": "h",
            "options": opts(&["A", "B", "C", "D", "E"]),
        }]);
        assert_eq!(
            parse_questions(&args(lots)).unwrap_err(),
            AskError::TooManyOptions { index: 0, count: 5 }
        );
        // header 超长（按字符计数，不是字节）
        let long_header = serde_json::json!([{
            "question": "问题？",
            "header": "字".repeat(MAX_HEADER_CHARS + 1),
            "options": opts(&["A", "B"]),
        }]);
        assert!(matches!(
            parse_questions(&args(long_header)).unwrap_err(),
            AskError::TooLong {
                field: "header",
                ..
            }
        ));
        // label 超长
        let long_label = serde_json::json!([{
            "question": "问题？",
            "header": "h",
            "options": opts(&[
                &"字".repeat(MAX_LABEL_CHARS + 1),
                "B",
            ]),
        }]);
        assert!(matches!(
            parse_questions(&args(long_label)).unwrap_err(),
            AskError::TooLong {
                field: "options[].label",
                ..
            }
        ));
        // 空字段
        let blank = serde_json::json!([{
            "question": "   ",
            "header": "h",
            "options": opts(&["A", "B"]),
        }]);
        assert_eq!(
            parse_questions(&args(blank)).unwrap_err(),
            AskError::BlankField {
                index: 0,
                field: "question"
            }
        );
    }

    #[test]
    fn 保留标签与重复标签被拒且报错可读() {
        for reserved in RESERVED_LABELS {
            let bad = serde_json::json!([{
                "question": "问题？",
                "header": "h",
                "options": opts(&[reserved, "B"]),
            }]);
            let err = parse_questions(&args(bad)).unwrap_err();
            assert_eq!(
                err,
                AskError::ReservedLabel {
                    index: 0,
                    label: reserved.to_string()
                }
            );
            let msg = err.message();
            assert!(
                msg.contains(CUSTOM_LABEL),
                "报错必须告诉模型不要写哪一行: {msg}"
            );
            assert!(msg.contains("请"), "报错要给出下一步: {msg}");
        }
        let dup = serde_json::json!([{
            "question": "问题？",
            "header": "h",
            "options": opts(&["A", "A"]),
        }]);
        assert!(parse_questions(&args(dup))
            .unwrap_err()
            .message()
            .contains("无法区分"));
        // 重复问题
        let dup_q = serde_json::json!([one_question(), one_question()]);
        assert!(matches!(
            parse_questions(&args(dup_q)).unwrap_err(),
            AskError::DuplicateQuestion(_)
        ));
    }

    #[test]
    fn 工具定义与常量保持同步() {
        let def = tool_def_def();
        assert_eq!(def.name, TOOL_NAME);
        // 描述的时限必须来自常量（防止改了 ANSWER_TIMEOUT_SECS 而描述仍说谎）
        assert!(
            def.description
                .contains(&format!("{} 分钟", ANSWER_TIMEOUT_SECS / 60)),
            "工具描述必须写明真实时限: {}",
            def.description
        );
        // 保留标签也要出现在描述里（模型才会回避它）
        assert!(def.description.contains(CUSTOM_LABEL));
        assert_eq!(
            def.parameters["properties"]["questions"]["maxItems"],
            serde_json::json!(MAX_QUESTIONS)
        );
        assert_eq!(
            def.parameters["properties"]["questions"]["items"]["properties"]["options"]["minItems"],
            serde_json::json!(MIN_OPTIONS)
        );
    }

    // ------------------------------------------------------------------
    // 回答渲染
    // ------------------------------------------------------------------

    fn questions() -> Vec<AskQuestion> {
        parse_questions(&args(serde_json::json!([
            {"question": "用哪种鉴权？", "header": "鉴权", "options": opts(&["Cookie", "Bearer"])},
            {"question": "要开哪些功能？", "header": "功能", "options": opts(&["搜索", "导出"]), "multiSelect": true},
        ])))
        .unwrap()
    }

    #[test]
    fn 信封含问答对与备注且顺序稳定() {
        let sub = Submission {
            cancelled: false,
            note: " 顺手把文档也更新一下 ".into(),
            // 故意乱序提交：输出必须按问题下标排序
            answers: vec![
                AnswerReq {
                    question_index: 1,
                    selected: vec!["搜索".into(), "导出".into()],
                    custom: String::new(),
                },
                AnswerReq {
                    question_index: 0,
                    selected: vec!["Cookie".into()],
                    custom: String::new(),
                },
            ],
        };
        let text = render_answer(&questions(), &sub).unwrap();
        let first = text.find("用哪种鉴权？").expect("含第一个问题");
        let second = text.find("要开哪些功能？").expect("含第二个问题");
        assert!(first < second, "问题顺序必须按下标: {text}");
        assert!(text.contains("\"用哪种鉴权？\" = \"Cookie\""), "{text}");
        assert!(text.contains("\"搜索、导出\"（多选）"), "{text}");
        assert!(
            text.contains("用户补充说明：顺手把文档也更新一下"),
            "{text}"
        );
        assert!(text.contains("不要再重复提问同一问题"), "{text}");
        assert!(!text.contains("  "), "不得把首尾空白带进正文: {text:?}");
    }

    #[test]
    fn 自行输入优先于勾选且单独提交也算作答() {
        let sub = Submission {
            cancelled: false,
            note: String::new(),
            answers: vec![AnswerReq {
                question_index: 0,
                selected: vec!["Cookie".into()],
                custom: " 用双向 TLS ".into(),
            }],
        };
        let text = render_answer(&questions(), &sub).unwrap();
        assert!(text.contains("\"用双向 TLS\"（自行输入）"), "{text}");
        assert!(!text.contains("Cookie"), "自行输入应优先于勾选: {text}");
        // 只填备注、一个选项都没选：也算作答（否则用户想补充说明时只能写选项）
        let note_only = Submission {
            cancelled: false,
            note: "都行，你决定".into(),
            answers: vec![],
        };
        let text = render_answer(&questions(), &note_only).unwrap();
        assert!(text.contains("（用户未选择任何选项）"), "{text}");
        assert!(text.contains("都行，你决定"), "{text}");
    }

    #[test]
    fn 拒绝与空提交收敛为同一句且都给出下一步() {
        let cancelled = Submission {
            cancelled: true,
            note: String::new(),
            answers: vec![],
        };
        let empty = Submission::default();
        let a = render_answer(&questions(), &cancelled).unwrap_err();
        let b = render_answer(&questions(), &empty).unwrap_err();
        assert_eq!(a, b, "两种「没拿到信息」必须给出同一个信号");
        assert!(a.contains("不要重复提问"), "{a}");
        assert!(a.contains("交付说明"), "要给出下一步: {a}");
        // 取消时用户的备注也要带到模型侧
        let with_note = Submission {
            cancelled: true,
            note: "先别动数据库".into(),
            answers: vec![],
        };
        assert!(render_answer(&questions(), &with_note)
            .unwrap_err()
            .contains("先别动数据库"));
    }

    #[test]
    fn 提交校验拦住越界与未知选项() {
        let qs = questions();
        // 越界下标
        let bad_index = Submission {
            answers: vec![AnswerReq {
                question_index: 9,
                selected: vec![],
                custom: "x".into(),
            }],
            ..Default::default()
        };
        assert!(validate_submission(&qs, &bad_index)
            .unwrap_err()
            .contains("超出范围"));
        // 未知选项（前端提交的选项可能已过期）
        let bad_label = Submission {
            answers: vec![AnswerReq {
                question_index: 0,
                selected: vec!["不存在的选项".into()],
                custom: String::new(),
            }],
            ..Default::default()
        };
        assert!(validate_submission(&qs, &bad_label)
            .unwrap_err()
            .contains("没有名为"));
        // 单选问题给了两个选项
        let too_many = Submission {
            answers: vec![AnswerReq {
                question_index: 0,
                selected: vec!["Cookie".into(), "Bearer".into()],
                custom: String::new(),
            }],
            ..Default::default()
        };
        assert!(validate_submission(&qs, &too_many)
            .unwrap_err()
            .contains("是单选"));
        // 合法：多选问题给两个
        let ok = Submission {
            answers: vec![AnswerReq {
                question_index: 1,
                selected: vec!["搜索".into(), "导出".into()],
                custom: String::new(),
            }],
            ..Default::default()
        };
        assert!(validate_submission(&qs, &ok).is_ok());
    }

    // ------------------------------------------------------------------
    // 注册表
    // ------------------------------------------------------------------

    #[test]
    fn 守卫自清理且容量有界() {
        let reg = AskRegistry::new();
        let qs = Arc::new(questions());
        let waiter = reg.begin("call-1", "run-1", Arc::clone(&qs)).unwrap();
        assert_eq!(reg.stats().pending, 1);
        // 同一 call_id 重复登记必须被拒（宿主缺陷的可观测形式）
        assert_eq!(
            reg.begin("call-1", "run-1", Arc::clone(&qs)).unwrap_err(),
            BeginError::AlreadyPending
        );
        // drop 等待端 = 工具被取消/超时 → 条目必须自己消失
        drop(waiter);
        assert_eq!(reg.stats().pending, 0, "守卫必须在 drop 时摘掉条目");
        // 摘掉之后同一 call_id 可以再次登记（不会残留旧条目）
        let _w = reg.begin("call-1", "run-1", Arc::clone(&qs)).unwrap();
        assert_eq!(reg.stats().pending, 1);
    }

    #[tokio::test]
    async fn 达到上限时拒绝新提问而不是驱逐旧的() {
        let reg = AskRegistry::new();
        let qs = Arc::new(questions());
        let mut held = Vec::new();
        for i in 0..MAX_PENDING_ASKS {
            held.push(
                reg.begin(&format!("call-{i}"), "run-1", Arc::clone(&qs))
                    .unwrap(),
            );
        }
        assert_eq!(reg.stats().pending, MAX_PENDING_ASKS);
        assert_eq!(
            reg.begin("call-overflow", "run-1", Arc::clone(&qs))
                .unwrap_err(),
            BeginError::Full
        );
        // 溢出时不得动到已挂起的那些：随便挑一条投递，必须还能送达
        let sub = Submission {
            answers: vec![AnswerReq {
                question_index: 0,
                selected: vec!["Cookie".into()],
                custom: String::new(),
            }],
            ..Default::default()
        };
        reg.submit("call-0", "run-1", &sub).unwrap();
        assert_eq!(reg.stats().pending, MAX_PENDING_ASKS - 1);
        assert_eq!(reg.stats().answered_total, 1);
        assert!(reg.begin("call-overflow", "run-1", Arc::clone(&qs)).is_ok());
    }

    #[tokio::test]
    async fn 投递校验与归属检查都在摘除之前() {
        let reg = AskRegistry::new();
        let qs = Arc::new(questions());
        let mut w = reg.begin("c1", "run-1", Arc::clone(&qs)).unwrap();
        // 归属不对：拒绝，且条目仍在（否则正确的那次提交就再也送不到了）
        let ok_sub = Submission {
            answers: vec![AnswerReq {
                question_index: 0,
                selected: vec!["Cookie".into()],
                custom: String::new(),
            }],
            ..Default::default()
        };
        assert_eq!(
            reg.submit("c1", "run-other", &ok_sub).unwrap_err(),
            SubmitError::RunMismatch
        );
        assert_eq!(reg.stats().pending, 1);
        // 载荷非法：拒绝，条目仍在
        let bad = Submission {
            answers: vec![AnswerReq {
                question_index: 0,
                selected: vec!["不存在".into()],
                custom: String::new(),
            }],
            ..Default::default()
        };
        assert!(matches!(
            reg.submit("c1", "run-1", &bad).unwrap_err(),
            SubmitError::Rejected(_)
        ));
        assert_eq!(reg.stats().pending, 1);
        // 正确提交：送达并摘除
        assert!(reg.submit("c1", "run-1", &ok_sub).is_ok());
        assert_eq!(reg.stats().pending, 0);
        assert!(w.rx.try_recv().is_ok(), "等待端必须收到回答");
        // 同一个 call_id 再投一次：已不存在
        assert_eq!(
            reg.submit("c1", "run-1", &ok_sub).unwrap_err(),
            SubmitError::NotFound
        );
    }

    // ------------------------------------------------------------------
    // 执行（含阻塞与超时）
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn 无交互界面时如实拒绝而不是白等() {
        let r = execute(
            &ctx_with(None),
            &args(serde_json::json!([one_question()])),
            Duration::from_millis(50),
        )
        .await;
        assert!(!r.ok);
        let msg = r.error.unwrap_or_default();
        assert!(msg.contains("没有交互界面"), "{msg}");
        assert!(msg.contains("交付说明"), "要给出替代做法: {msg}");
    }

    #[tokio::test]
    async fn 参数非法时立即返回错误而不登记等待() {
        let reg = AskRegistry::new();
        let ctx = ctx_with(Some(AskHandle {
            registry: Arc::clone(&reg),
            run_id: "run-1".into(),
            call_id: "c1".into(),
        }));
        let r = execute(
            &ctx,
            &serde_json::json!({ "questions": [] }),
            Duration::from_secs(5),
        )
        .await;
        assert!(!r.ok);
        assert!(r.error.unwrap_or_default().contains("questions 不能为空"));
        assert_eq!(reg.stats().pending, 0, "校验失败不得留下挂起条目");
    }

    #[tokio::test]
    async fn 提交后工具返回问答信封() {
        let reg = AskRegistry::new();
        let ctx = ctx_with(Some(AskHandle {
            registry: Arc::clone(&reg),
            run_id: "run-1".into(),
            call_id: "c1".into(),
        }));
        let args = args(serde_json::json!([one_question()]));
        let answer = tokio::spawn(async move {
            // 等工具登记完成再投递（模拟用户点提交）
            for _ in 0..100 {
                if reg.stats().pending == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            reg.submit(
                "c1",
                "run-1",
                &Submission {
                    answers: vec![AnswerReq {
                        question_index: 0,
                        selected: vec!["Bearer".into()],
                        custom: String::new(),
                    }],
                    ..Default::default()
                },
            )
        });
        let r = execute(&ctx, &args, Duration::from_secs(5)).await;
        answer.await.unwrap().unwrap();
        assert!(r.ok, "应返回成功: {:?}", r.error);
        let out = r.output.unwrap_or_default();
        assert!(out.contains("\"用哪种鉴权？\" = \"Bearer\""), "{out}");
    }

    #[tokio::test]
    async fn 超时返回可执行的说明且不残留条目() {
        let reg = AskRegistry::new();
        let ctx = ctx_with(Some(AskHandle {
            registry: Arc::clone(&reg),
            run_id: "run-1".into(),
            call_id: "c1".into(),
        }));
        let r = execute(
            &ctx,
            &args(serde_json::json!([one_question()])),
            Duration::from_millis(80),
        )
        .await;
        assert!(!r.ok);
        let msg = r.error.unwrap_or_default();
        assert!(msg.contains("超时"), "{msg}");
        assert!(msg.contains("作废"), "{msg}");
        assert_eq!(reg.stats().pending, 0, "超时后不得残留挂起条目");
    }

    #[tokio::test]
    async fn 取消即丢弃future时条目随之释放() {
        let reg = AskRegistry::new();
        let ctx = Arc::new(ctx_with(Some(AskHandle {
            registry: Arc::clone(&reg),
            run_id: "run-1".into(),
            call_id: "c1".into(),
        })));
        let args = Arc::new(args(serde_json::json!([one_question()])));
        // agent 循环用 select! 与取消信号竞速：取消即 drop 工具 future。
        // 这里直接模拟那一刻，验证守卫把登记也一起收走（否则就是条目泄漏）。
        let fut = {
            let ctx = Arc::clone(&ctx);
            let args = Arc::clone(&args);
            async move { execute(&ctx, &args, Duration::from_secs(30)).await }
        };
        let handle = tokio::spawn(fut);
        for _ in 0..100 {
            if reg.stats().pending == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(reg.stats().pending, 1);
        handle.abort();
        let _ = handle.await;
        for _ in 0..100 {
            if reg.stats().pending == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(reg.stats().pending, 0, "future 被丢弃后条目必须释放");
    }
}
