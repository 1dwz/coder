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
//! 3. **只有有界面的执行环境能问**。无界面执行环境（无 run 上下文）没有独立的
//!    交互通道（前端只订阅主会话的事件流），它们拿不到 [`AskHandle`]
//!    （`ToolContext.ask == None`），工具会**如实说明**并给出替代做法，而不是白等到超时。
//!
//! # 重启之后：接着等，不当作已结束（2026-11-27）
//!
//! 提问只活在**进程内存**里（注册表），进程重启时它必然一起消失；而那次工具调用留在
//! 历史里。恢复流程若给它补一句「结果缺失」，模型就会当作「用户没回答」继续执行——
//! 实测形态是：问题卡片还在屏幕上，后台已经在跑下一条命令，而那条命令可能正是用户在
//! 犹豫要不要授权的那一个。
//!
//! 因此提问**一开始就落一枚只记截止时刻的标记**（[`crate::platform::db::BlockedAsk`]），重启恢复
//! 在重建上下文之前把它当成同一件事接着等（[`resume_wait`]），拿到答案或超时后再落成
//! **真实的工具结果行**：用户看到的问题卡片在重启后仍然可以作答，超时也仍然按原时限算。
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

use crate::model::llm::ToolSchema;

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
/// 不会让一个 run 空转一小时以上。**这个数字在工具描述里
/// 由 `format!` 插入**，不另写一份字面量——描述与实际时限必须永远一致。
pub const ANSWER_TIMEOUT_SECS: u64 = 1800;

/// 提问超时的设置键（设置页可改，作用于普通对话）。
pub const SETTING_ASK_TIMEOUT: &str = "ask_timeout_secs";
/// 提问超时的允许范围（秒）：下限避免「卡片刚出现就作废」，上限保证有界。
pub const ASK_TIMEOUT_MIN_SECS: u64 = 10;
pub const ASK_TIMEOUT_MAX_SECS: u64 = 24 * 3600;

/// 提问超时（秒），已钳制到允许范围（设置页展示与保存共用同一口径）。
pub fn setting_ask_timeout(db: &crate::platform::db::Db) -> u64 {
    // 读失败时按默认超时运行并留痕（2026-11-24）：本函数返回 `u64`、调用方是工具执行
    // 上下文，无处回 500；静默回落会让「用户把超时调到 30 分钟」在一次读库故障后变成
    // 默认值，提问被提前判超时，而没有任何记录。
    let raw = match db.get_setting(SETTING_ASK_TIMEOUT) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("读取提问超时设置失败，按默认值处理: {e:#}");
            None
        }
    }
    .unwrap_or_default();
    raw.trim()
        .parse::<u64>()
        .unwrap_or(ANSWER_TIMEOUT_SECS)
        .max(1)
        .clamp(ASK_TIMEOUT_MIN_SECS, ASK_TIMEOUT_MAX_SECS)
}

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

/// 无交互界面时的拒绝说明（无人值守任务）。
const NO_UI_MESSAGE: &str = "本工具需要用户在界面上直接作答，而当前执行环境没有交互界面\
                             （无人值守任务没有独立的提问通道）。请改用其它方式推进：\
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
    /// 提问所属任务：回答只接受来自同一 run 的提交）。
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
    /// 当前挂起提问所属的 run id 集合。
    ///
    /// 给会话列表用：前端只能订阅**当前会话**的事件流，其余会话的 `ask_user_question`
    /// 卡片不会到达；没有这个读数时，「别的会话在等人作答」在界面上完全不可见，
    /// 那个 run 会静默占着活跃位直到超时。只返回 run id（不暴露问题正文/选项）。
    pub fn pending_run_ids(&self) -> std::collections::HashSet<String> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.waiting.values().map(|w| w.run_id.clone()).collect()
    }

    /// 挂起提问的 run → **第一个问题的正文**（给系统通知用，截到 120 字符）。
    ///
    /// 只给提问正文，不给选项/补充说明：通知的可读宽度有限，它只需要回答
    /// 「是哪件事在等我」；点通知进会话后卡片上有完整内容。
    pub fn pending_ask_texts(&self) -> std::collections::HashMap<String, String> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.waiting
            .values()
            .filter_map(|w| {
                w.questions.first().map(|q| {
                    let text: String = q.question.chars().take(120).collect();
                    let text = if q.question.chars().count() > 120 {
                        format!("{text}…")
                    } else {
                        text
                    };
                    (w.run_id.clone(), text)
                })
            })
            .collect()
    }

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
                 本工具会一直等到用户作答为止（最长 {m} 分钟），\
                 或用户明确拒绝，或任务被取消。\
                 无人值守任务没有交互界面，调用会直接被拒绝。\n\
                 返回：用户的回答以「问题」=「回答」逐条回填；用户拒绝或超时则返回说明——\
                 此时**不要重复提问**，改为按你自己的判断继续，并在交付说明里写明你采用的假设。\
                 例外：若该问是为了授权一个**不可逆动作**（删数据 / 写远端 / 迁移 / 花钱），\
                 拒答与超时的默认值一律是「不做」——只报告「待确认」，不得自行继续。",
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
pub(crate) fn tool_def_def() -> crate::contracts::ToolDef {
    crate::contracts::ToolDef::from_json(&tool_def().function)
}

/// 把一次已投递的回答渲染成模型看到的正文。
///
/// - `cancelled` → `Err`（拒绝说明）；
/// - 什么都没答（无答案段且无备注）→ `Err`（与拒绝同一句话：对模型而言语义相同，
///   都表示「这次提问没拿到信息」，不该让它看到两种不同的信号）；
/// - 否则 → `Ok`，逐行「问题」=「回答」，并带上备注与「不要再重复提问」的收尾。
///
/// ## 部分作答必须**点名剩下那几个问题**（2026-11-19）
///
/// 旧实现里未作答的问题走 `continue` 静默跳过：用户答了 3 个里的 1 个，正文里就只有那
/// 1 行 —— 模型**无法分辨**「用户只关心这一项」与「用户只答了一半、剩下两个还是要用」。
/// 后果是它拿着 1 个答案就去执行一个需要 3 个答案的动作，而正文看起来一切正常。
///
/// 与 `timeout_message` / `decline_message` 的分工：那两条是**整次提问**都没拿到信息的
/// 两档结局（用户拒绝 / 无人作答），本条是**部分**拿到。三档都必须给出下一步，但
/// 默认值不同 —— 整次落空时「按自己的判断继续」，部分落空时**只对拿到的那部分继续**。
///
/// 选项 label 原样回填（不做任何改写）：模型要按它自己的选项语义继续，重写会引入歧义。
pub fn render_answer(questions: &[AskQuestion], sub: &Submission) -> Result<String, String> {
    if sub.cancelled {
        return Err(decline_message(&sub.note));
    }
    let mut segments: Vec<String> = Vec::new();
    // 已作答的下标集合，用于最后算出「哪些问题没被回答」。用下标而不是文本比较：
    // 同一份问题列表里出现两条字面相同的提问是合法的，按文本去重会把其中一条误判成已答。
    let mut answered: Vec<bool> = vec![false; questions.len()];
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
        answered[a.question_index] = true;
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
    // 未答的那几条必须点名：它们是**已知信息缺口**，不是「用户说不用管」。
    // 只写一句「其余未答」等于把模型判断该不该再问的依据抽掉了。
    let missing: Vec<&str> = questions
        .iter()
        .enumerate()
        .filter(|(i, _)| !answered.get(*i).copied().unwrap_or(false))
        .map(|(_, q)| q.question.as_str())
        .collect();
    if !missing.is_empty() {
        out.push_str(&format!(
            "未回答的问题（共 {} 个，用户没有作出选择）：\n",
            missing.len()
        ));
        for q in &missing {
            out.push_str(&format!("- {q:?}\n"));
        }
        out.push_str(
            "这些问题的答案你还没有拿到。只按已作答的部分继续；若某个未答项会让下一步\
             无法确定，用你自己的判断选一个可逆的默认值并在交付说明里写明，不要原样重复提问",
        );
    } else {
        out.push_str("请按用户的回答继续；不要再重复提问同一问题。");
    }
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
         并在交付说明里写明你采用的假设与理由（必要时在正文里提醒用户该项尚未确认）。\
         例外：若本问是为了授权一个不可逆动作（删数据 / 写远端 / 迁移 / 花钱），默认值是不做——\
         停下来报告「待确认」，不得自行执行。"
    )
}

/// 超时说明（同样必须给出下一步）。
fn timeout_message(timeout: std::time::Duration) -> String {
    // **报实际生效的时限，不报常量**：`timeout` 由调用方传入（普通对话按设置项，
    // 跨会话唤醒轮用短时限）。旧实现写死 `ANSWER_TIMEOUT_SECS / 60`，
    // 于是在唤醒轮里模型读到「30 分钟超时」而实际只等了 2 分钟——
    // 它会据此判断「用户应该只是慢」，从而更倾向于等而不是带着假设继续。
    let secs = timeout.as_secs();
    // 毫秒级时限（只出现在单测里）向下取整会得到「0 秒」——那比不报还糟。
    // 一律至少报 1 秒，并保留毫秒级输入的可读性。
    let human = if secs >= 60 && secs.is_multiple_of(60) {
        format!("{} 分钟", secs / 60)
    } else if secs == 0 {
        format!("{} 毫秒", timeout.as_millis())
    } else {
        format!("{secs} 秒")
    };
    format!(
        "等待用户回答超时（{human}）：用户未在时限内作答，本次提问已作废。\
         不要再自动重试同一问题——请按你自己的判断继续，并在交付说明里写明你采用的假设，\
         同时提醒用户该问题尚未确认。例外：若本问是为了授权一个不可逆动作，默认值是不做。"
    )
}

/// 执行一次提问：校验 → 登记等待 → 等到回答 / 超时。
///
/// `timeout` 由调用方给出（生产用 [`ANSWER_TIMEOUT_SECS`]，单测用毫秒级值），
/// 因此「等待上限」是一个可测的参数而不是散在代码里的魔数。
pub async fn execute(
    handle: Option<&AskHandle>,
    args: &serde_json::Value,
    timeout: Duration,
) -> crate::contracts::ExecuteResponse {
    // 只接收「提问通道」这一个能力，不接收整个 `ToolContext`：
    // 后者是工具执行层的类型，ask 若依赖它就会与 `tools` 成环
    // （`tools` 要分发 ask 工具，ask 又要 tools 的上下文类型）。
    let Some(handle) = handle else {
        return crate::contracts::ExecuteResponse::err(NO_UI_MESSAGE);
    };
    let questions = match parse_questions(args) {
        Ok(q) => Arc::new(q),
        Err(e) => return crate::contracts::ExecuteResponse::err(e.message()),
    };
    wait_for_submission(handle, questions, timeout).await
}

/// 重启恢复：接着等一次**已经挂起**的提问（问题清单来自历史里那次调用的参数）。
///
/// 与 [`execute`] 的差别只有「不再解析参数」这一处：那份参数当初已经校验过，卡片上
/// 呈现给用户的也正是它。参数若已损坏（升级改过字段之类），由调用方
/// （`agent::ask_resume`）如实记录并放弃续等，而不是在这里换一份与卡片对不上的问题。
///
/// **为什么必须续等而不是当作已结束**：进程在等待期间被重启（本项目自迭代构建时看门狗
/// 重启正是这种情形）时，工具调用没有结果，重启恢复会给它补一条「结果缺失」占位，
/// 模型于是**按自己的假设继续执行**——用户看到的是「问题卡片还在屏幕上，后台已经在跑
/// 下一条命令」，而那条命令可能正是他在犹豫要不要授权的那一个。
pub async fn resume_wait(
    handle: &AskHandle,
    questions: Vec<AskQuestion>,
    timeout: Duration,
) -> crate::contracts::ExecuteResponse {
    wait_for_submission(handle, Arc::new(questions), timeout).await
}

/// 登记等待 → 等回答 / 超时 → 渲染成模型看到的正文（两条入口的唯一实现）。
async fn wait_for_submission(
    handle: &AskHandle,
    questions: Arc<Vec<AskQuestion>>,
    timeout: Duration,
) -> crate::contracts::ExecuteResponse {
    let mut waiter =
        match handle
            .registry
            .begin(&handle.call_id, &handle.run_id, Arc::clone(&questions))
        {
            Ok(w) => w,
            Err(e) => return crate::contracts::ExecuteResponse::err(e.message()),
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
            return crate::contracts::ExecuteResponse::err(timeout_message(timeout));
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
                Ok(t) => crate::contracts::ExecuteResponse::ok(t),
                Err(msg) => crate::contracts::ExecuteResponse::err(msg),
            }
        }
        Err(_) => {
            // 发送端被丢弃却没人发信号：只能是宿主缺陷（注册表摘除路径漏了一处）。
            tracing::error!(call_id = %handle.call_id, "提问的等待端被提前丢弃（宿主缺陷）");
            crate::contracts::ExecuteResponse::err(
                "内部错误：提问等待端被提前丢弃（宿主缺陷，请附上任务 id 反馈）",
            )
        }
    }
}

#[cfg(test)]
mod tests;
