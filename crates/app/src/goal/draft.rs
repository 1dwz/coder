//! 目标草稿（goal draft）：`/goal 目标` 之后、目标真正开跑之前的**审批环节**。
//!
//! # 为什么要这个环节
//!
//! 用户写下的目标常常是一句话（「把登录改好」「优化一下性能」），而长期目标会**无人值守地
//! 连跑几十轮**。拿一句话直接开跑，模型只能自己猜边界：猜窄了做无用功，猜宽了改错地方，
//! 而每一轮都要花真实 token。把「探索 + 把目标写成可执行指令」独立成一轮、由人来拍板，
//! 比事后从报告里发现方向错了便宜得多。
//!
//! # 流程（四个阶段，缺一不可）
//!
//! ```text
//! ① POST /api/sessions/:id/goal  ──► goals.status='drafting' + 草稿轮 run
//! ② 模型探索工作区 → 把目标写成 `.coder/goal.md` → 调 submit_goal_draft  ──► 工具**阻塞**
//! ③ 人批准 / 给反馈（工具卡），或 180 秒无人响应自动批准
//!      ├─ 批准  ──► 写 goals.objective=文档全文、doc_hash=sha256(文档)、draft_approved=1
//!      └─ 反馈  ──► 工具返回反馈正文，模型修订后**再次**提交（循环，每轮重新计时）
//! ④ 草稿轮以 finish_task 收尾 ──► supervise 见 drafting + draft_approved=1
//!                                 ──► status='active'、开第 1 个执行轮
//! ```
//!
//! # 三个不变量
//!
//! 1. **等待一定可被终止**。只有三种信号结束等待：人批准、人反馈、超时（[`REVIEW_TIMEOUT_SECS`]）。
//!    任务被取消时工具 future 被 drop，守卫随之摘掉登记——与 `crate::ask` 同一手法。
//! 2. **注册表有界且自清理**（[`MAX_PENDING_DRAFTS`] + [`DraftGuard`]）。7x24 进程里任何
//!    长期结构都要有上限，且回收不能只挂在启动时。
//! 3. **批准是唯一能改 objective 的工具路径**，且它同时写 `draft_approved`。两个字段分开写
//!    会留下「目标描述换了、但没人知道它已获批」的中间态——supervise 就不知道该不该开跑。
//!
//! # 与 `ask_user_question` 的分工（别合并）
//!
//! 两者都是「阻塞等一个人」，但**超时的语义相反**：提问超时 = 无人回答 → 模型自行决策；
//! 草稿超时 = 自动批准 → 目标开跑。合并会让 180 秒后发生的事情取决于另一处的取舍。
//! 判据也不同：提问是模型主动发起的通用机制，草稿只允许在 `drafting` 轮出现。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::oneshot;

use super::MAX_DOCUMENT_CHARS;
use crate::db::Db;

/// 工具名（注入判据、分发、前端卡片判据共用这一处）。
pub const TOOL_NAME: &str = "submit_goal_draft";

/// 草稿正文的字符上限（与 `goal::start_handler` 的 objective 上限同口径）。
///
/// 为什么不是另一个数：批准后这份正文**就是** `goals.objective`，两条路径写的是同一个字段。
/// 上限不同的话，草稿能提交一份超长的、批准后才发现存不进去。
pub const MAX_INSTRUCTION_CHARS: usize = 8000;

/// 反馈正文的字符上限（一段人话，与 ask 的「补充说明」同量级）。
pub const MAX_FEEDBACK_CHARS: usize = 2000;

/// 等待人审批的时限（秒）：超时即**自动批准**（无人值守时的安全默认）。
///
/// 取 180（3 分钟）：足够人读完一份目标草稿并决定，又不至于让一个 `drafting` 目标
/// 无声地挂一小时。设为 0 会让「人还没看到就自动批准」，失去本环节的意义。
pub const REVIEW_TIMEOUT_SECS: u64 = 180;

/// 同时挂起的草稿审批数上限（进程级）。
///
/// 正常值远小于它（每个会话至多一个 drafting 目标），这是「守卫失效」时的兜底：
/// 宁可拒绝一次提交（模型会收到可执行的说明），也不能让注册表无界增长。
pub const MAX_PENDING_DRAFTS: usize = 16;

/// 一次草稿提交的结局。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 人批准：正文已写进 `goals.objective`，本轮收尾后目标开跑。
    Approved,
    /// 人反馈：`text` 是反馈正文，模型据此修订后重新提交。
    Feedback(String),
    /// 无人响应超时：按「自动批准」处理（见 [`REVIEW_TIMEOUT_SECS`]）。
    AutoApproved,
}

/// HTTP 端点的请求体：`POST /api/runs/:id/goal-draft`。
#[derive(Debug, Clone, Deserialize)]
pub struct ReviewReq {
    /// 对应哪一次 `submit_goal_draft` 调用（前端从 `tool_start` 事件里拿到）。
    pub call_id: String,
    /// `true` = 批准；`false` = 给反馈（此时 `feedback` 必须非空）。
    #[serde(default)]
    pub approve: bool,
    #[serde(default)]
    pub feedback: String,
}

/// 一条挂起中的审批。
struct Waiting {
    run_id: String,
    /// 这次提交的草稿正文（审批卡上展示用的摘要）。
    instruction: String,
    tx: oneshot::Sender<Decision>,
    token: u64,
}

#[derive(Default)]
struct Inner {
    waiting: HashMap<String, Waiting>,
    /// 已批准总数（单调计数，用于健康读数）。
    approved: u64,
}

/// 草稿审批注册表（挂在 [`crate::tools::BuiltinTools`] 上，与提问注册表并列）。
///
/// **不落库**：审批的生命周期与工具调用同寿。进程重启后草稿轮会被 `recover_runs` 重跑
/// （新 run、新 call_id），落库只会留下一行永远无人认领的登记。
#[derive(Default)]
pub struct DraftRegistry {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for DraftRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("DraftRegistry")
            .field("pending", &g.waiting.len())
            .field("approved", &g.approved)
            .finish()
    }
}

/// [`DraftRegistry::begin`] 的失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeginError {
    /// 同一 `call_id` 已有等待者（宿主缺陷）。
    AlreadyPending,
    /// 挂起数已达 [`MAX_PENDING_DRAFTS`]。
    Full,
}

impl BeginError {
    pub fn message(self) -> String {
        match self {
            Self::AlreadyPending => {
                "内部错误：同一个工具调用 id 已有待审批的目标草稿（宿主缺陷，请附上任务 id 反馈）"
                    .into()
            }
            Self::Full => format!(
                "当前挂起的目标草稿审批过多（已达上限 {MAX_PENDING_DRAFTS} 个），本次提交未生效。\
                 请稍后重试"
            ),
        }
    }
}

/// [`DraftRegistry::submit`] 的失败原因（路由层据此选状态码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    /// 没有该 `call_id` 的等待者：已审批、已超时自动批准，或任务已结束。
    NotFound,
    /// 该 `call_id` 属于别的任务。
    RunMismatch,
    /// 载荷不合法（给了反馈却一个空串）。
    Rejected(String),
}

/// 等待端：`rx` 等决定，`_guard` 保证条目一定会被摘掉。
#[derive(Debug)]
pub struct DraftWaiter {
    pub rx: oneshot::Receiver<Decision>,
    /// 清理守卫。**不要 `_` 掉它**（那样会立刻 drop → 自己把刚登记的条目删掉）。
    _guard: DraftGuard,
}

/// 守卫：drop 时把自己这次登记摘掉（批准、反馈、超时、取消、panic 五条路径全覆盖）。
#[derive(Debug)]
struct DraftGuard {
    reg: Arc<DraftRegistry>,
    call_id: String,
    token: u64,
}

impl Drop for DraftGuard {
    fn drop(&mut self) {
        let mut g = self.reg.inner.lock().unwrap_or_else(|e| e.into_inner());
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

impl DraftRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 登记一次审批等待。
    pub fn begin(
        self: &Arc<Self>,
        call_id: &str,
        run_id: &str,
        instruction: &str,
    ) -> Result<DraftWaiter, BeginError> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.waiting.contains_key(call_id) {
            return Err(BeginError::AlreadyPending);
        }
        if g.waiting.len() >= MAX_PENDING_DRAFTS {
            return Err(BeginError::Full);
        }
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        g.waiting.insert(
            call_id.to_string(),
            Waiting {
                run_id: run_id.to_string(),
                instruction: instruction.to_string(),
                tx,
                token,
            },
        );
        Ok(DraftWaiter {
            rx,
            _guard: DraftGuard {
                reg: Arc::clone(self),
                call_id: call_id.to_string(),
                token,
            },
        })
    }

    /// 投递一份审批决定并唤醒等待端。返回该次提交的草稿正文（回执 / 审计用；
    /// 批准落库走 `super::approve_draft`，它用的是目标文档而不是这段摘要）。
    ///
    /// 顺序与 `ask::AskRegistry::submit` 一致：先校验、再摘条目、再发送——摘除与发送在同一
    /// 临界区内完成，否则会留下「条目已摘、决定未发」的中间态（等待端永挂）。
    pub fn submit(
        &self,
        call_id: &str,
        run_id: &str,
        req: &ReviewReq,
    ) -> Result<(Decision, String), SubmitError> {
        if !req.approve && req.feedback.trim().is_empty() {
            return Err(SubmitError::Rejected(
                "给反馈时必须写明要改什么（反馈为空与「批准」无法区分）".into(),
            ));
        }
        if req.feedback.chars().count() > MAX_FEEDBACK_CHARS {
            return Err(SubmitError::Rejected(format!(
                "反馈超长（{} 字符 > 上限 {MAX_FEEDBACK_CHARS}）",
                req.feedback.chars().count()
            )));
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // 校验归属并取草稿正文：**同一个临界区**内完成——分两步会让「校验通过但条目已被
        // 摘走」成为可能（等待端超时自动批准后就地摘除）。
        let instruction = {
            let entry = g.waiting.get(call_id).ok_or(SubmitError::NotFound)?;
            if entry.run_id != run_id {
                return Err(SubmitError::RunMismatch);
            }
            entry.instruction.clone()
        };
        let decision = if req.approve {
            Decision::Approved
        } else {
            Decision::Feedback(req.feedback.trim().to_string())
        };
        let waiting = g.waiting.remove(call_id).expect("上面刚确认存在");
        let delivered = waiting.tx.send(decision.clone()).is_ok();
        if req.approve {
            g.approved += 1;
        }
        drop(g);
        if !delivered {
            // 等待端已消失（工具已超时自动批准 / 任务被取消）——对客户端等同「该次提交已结束」。
            tracing::info!(call_id, "草稿审批投递时等待端已消失（已超时或任务已结束）");
            return Err(SubmitError::NotFound);
        }
        Ok((decision, instruction))
    }

    /// 挂起数读数（健康端点用）。
    pub fn pending(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .len()
    }
}

// ---------------------------------------------------------------------------
// 工具定义与执行
// ---------------------------------------------------------------------------

/// `submit_goal_draft` 的工具定义。**只在 `drafting` 轮注入**（见
/// [`crate::tool_catalog::injected_names`]）——普通对话与执行轮里都没有它。
pub fn tool_def() -> common::ToolDef {
    use crate::tools::schema::{params_object, string};
    common::ToolDef {
        name: TOOL_NAME.into(),
        description: format!(
            "提交**目标草稿**给用户审批。只在目标草稿轮可用（`/goal` 之后、目标真正开跑之前）。\n\
             调用方式：`submit_goal_draft(instruction, document?)`。\n\n\
             用法：先探索工作区，把用户那一句话补全成一份可证伪的目标文档写到 `.coder/goal.md`，\n\
             再调用本工具提交。工具会**阻塞**等用户决定：\n\
             - 用户批准（或 {timeout} 秒无人响应即自动批准）→ 返回「已批准」，本轮应立刻用\n\
               finish_task 收尾，不要再做实际工作（执行轮会自动开始）；\n\
             - 用户给反馈 → 返回反馈正文，按它修订文档后**再次**调用本工具（每次提交重新计时）。\n\n\
             参数：\n\
             - `instruction`（必填，上限 {ichars} 字符）：3~6 行，用户在批准前读到的内容——\n\
               目标是什么、怎么验证、有哪些待裁决项。\n\
             - `document`（可选，上限 {dchars} 字符）：目标文档全文。**省略**时宿主去读\n\
               `.coder/goal.md`——那个文件不存在或是空的就报错；传入时宿主用它并把它写回该路径\n\
               （保证磁盘与审批的副本逐字一致）。\n\n\
             注意：批准后成为目标本身的是**文档全文**，不是 instruction——前者是模型要跑\n\
             几十轮的指令，后者是给审批人读的三五行摘要。",
            timeout = REVIEW_TIMEOUT_SECS,
            ichars = MAX_INSTRUCTION_CHARS,
            dchars = MAX_DOCUMENT_CHARS,
        ),
        parameters: params_object(&[
            (
                "instruction",
                string().desc(
                    "给审批人看的摘要：目标是什么、怎么验证、有哪些待裁决项（3~6 行）",
                ),
                true,
            ),
            (
                "document",
                string().desc(
                    "目标文档全文；省略时宿主去读 .coder/goal.md（该文件必须已存在且非空）",
                ),
                false,
            ),
        ]),
    }
}

/// 解析并校验草稿正文。
pub fn parse_instruction(args: &serde_json::Value) -> Result<String, String> {
    let raw = match args.get("instruction") {
        Some(serde_json::Value::String(s)) => s.as_str(),
        _ => return Err("instruction 必须是非空字符串（补全后的目标指令全文）".into()),
    };
    let text = raw.trim();
    if text.is_empty() {
        return Err("instruction 不能为空：写清要做到什么，否则审批的人无从判断".into());
    }
    if text.chars().count() > MAX_INSTRUCTION_CHARS {
        return Err(format!(
            "instruction 超长（{} 字符 > 上限 {MAX_INSTRUCTION_CHARS}）",
            text.chars().count()
        ));
    }
    Ok(text.to_string())
}
/// 解析可选的 `document` 参数：`None` = 调用方没给（宿主随后去读磁盘上的目标文档）。
///
/// 给了但**是空串 / 不是字符串 / 超长**都按错误处理，不回落成「当作没给」：模型以为自己
/// 交了文档、宿主却悄悄去读另一个版本，是比当场报错更难查的一类错位。
pub fn parse_document(args: &serde_json::Value) -> Result<Option<String>, String> {
    match args.get("document") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => {
            let text = s.trim();
            if text.is_empty() {
                return Err("document 是空串：要么给出目标文档全文，要么整个省略本参数\
                     （宿主会去读 `.coder/goal.md`）"
                    .into());
            }
            if text.chars().count() > MAX_DOCUMENT_CHARS {
                return Err(format!(
                    "document 超长（{} 字符 > 上限 {MAX_DOCUMENT_CHARS}）",
                    text.chars().count()
                ));
            }
            Ok(Some(text.to_string()))
        }
        Some(_) => Err("document 必须是字符串（目标文档全文）".into()),
    }
}

/// 把目标文档写到磁盘（父目录不存在就创建）。
///
/// **唯一写盘点**：批准后 `doc_hash` 记的就是这份文本的指纹。分成两次写会留下
/// 「磁盘上是 A、注册的是 B」的中间态，漂移检测在第一轮就会报一个并不存在的差异。
fn write_goal_doc(db: &Db, session_id: &str, text: &str) -> Result<(), String> {
    let path = super::goal_doc_path(db, session_id)
        .ok_or_else(|| "无法确定目标文档路径（会话的工作区缺失）".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建目标文档目录失败（{}）：{e}", parent.display()))?;
    }
    std::fs::write(&path, text).map_err(|e| format!("写入目标文档失败（{}）：{e}", path.display()))
}

/// 定稿本次提交要用的目标文档：给了 `document` 就用它并写盘；没给就去读 `.coder/goal.md`。
///
/// 两条路必须落到**同一份文本**：批准后 `objective` 与 `doc_hash` 都取自它，磁盘上那份
/// 也必须是它——否则漂移检测会在第一轮就报一个并不存在的差异（见 [`super::check_doc_drift`]）。
fn resolve_document(db: &Db, session_id: &str, provided: Option<String>) -> Result<String, String> {
    match provided {
        Some(text) => {
            write_goal_doc(db, session_id, &text)?;
            Ok(text)
        }
        None => {
            let path = super::goal_doc_path(db, session_id)
                .ok_or_else(|| "无法确定目标文档路径（会话的工作区缺失）".to_string())?;
            match std::fs::read_to_string(&path) {
                Ok(t) if !t.trim().is_empty() => Ok(t),
                Ok(_) => Err(format!(
                    "目标文档 {} 是空的：先把文档写进去，或在 document 参数里直接给出全文",
                    path.display()
                )),
                Err(_) => Err(format!(
                    "找不到目标文档 {}：先用写文件工具把文档写到该路径，\
                     或在 document 参数里直接给出全文",
                    path.display()
                )),
            }
        }
    }
}

/// 执行一次草稿提交：校验 → 登记 → 等到批准 / 反馈 / 超时。
///
/// `timeout` 由调用方给出（生产用 [`REVIEW_TIMEOUT_SECS`]，单测用毫秒级值），
/// 因此等待上限是可测参数而不是散在代码里的魔数。
///
/// 批准（含自动批准）时在这里就把 `goals.objective` 与 `draft_approved` 写好——
/// 工具是「目标已被批准」这一事实的**唯一**写入点，supervise 只读它。
pub async fn execute(
    db: &Db,
    goal_id: &str,
    registry: &Arc<DraftRegistry>,
    run_id: &str,
    call_id: &str,
    args: &serde_json::Value,
    timeout: Duration,
) -> common::ExecuteResponse {
    let instruction = match parse_instruction(args) {
        Ok(t) => t,
        Err(e) => return common::ExecuteResponse::err(e),
    };
    let provided = match parse_document(args) {
        Ok(d) => d,
        Err(e) => return common::ExecuteResponse::err(e),
    };
    // 目标文档必须在**阻塞之前**定稿：先让人等 180 秒、再告诉他「文档不存在」，
    // 是最坏的一种失败。定稿结果是唯一文本——批准后它同时成为 objective、doc_hash
    // 与磁盘上的那份（见 `resolve_document`）。
    //
    // 但**状态校验必须排在写盘之前**：执行轮里模型完全可能误调本工具（历史里有草稿轮
    // 的同名调用），而旧顺序会先把 `document` 落盘——覆盖用户手改过的目标文档，
    // 接着白等 180 秒，最后才由 `approve_draft` 的 `WHERE status='drafting'` 拒绝。
    // 先看状态则一个字节都不写、也立刻给出原因。
    let goal = match super::db_get_goal(db, goal_id).ok().flatten() {
        Some(g) => g,
        None => return common::ExecuteResponse::err("目标不存在（可能已被删除）"),
    };
    if goal.status != super::STATUS_DRAFTING {
        return common::ExecuteResponse::err(format!(
            "当前目标处于 {} 状态，不在草稿阶段，不能提交草稿。\
             目标已经在执行时，本轮收尾请用 finish_task，宣告目标结局请用 finish_goal",
            goal.status
        ));
    }
    let session_id = goal.session_id;
    let document = match resolve_document(db, &session_id, provided) {
        Ok(t) => t,
        Err(e) => return common::ExecuteResponse::err(e),
    };
    let mut waiter = match registry.begin(call_id, run_id, &instruction) {
        Ok(w) => w,
        Err(e) => return common::ExecuteResponse::err(e.message()),
    };
    tracing::info!(
        run = %run_id,
        call_id,
        chars = instruction.chars().count(),
        timeout_secs = timeout.as_secs(),
        "已提交目标草稿，等待用户审批"
    );
    let started = std::time::Instant::now();
    let decision = tokio::select! {
        biased;
        got = &mut waiter.rx => match got {
            Ok(d) => d,
            Err(_) => {
                // 发送端被丢弃却没人发信号：只能是宿主缺陷。
                tracing::error!(call_id, "草稿审批的等待端被提前丢弃（宿主缺陷）");
                return common::ExecuteResponse::err(
                    "内部错误：草稿审批的等待端被提前丢弃（宿主缺陷，请附上任务 id 反馈）",
                );
            }
        },
        _ = tokio::time::sleep(timeout) => {
            tracing::info!(
                run = %run_id,
                call_id,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "目标草稿无人审批，按时限自动批准"
            );
            Decision::AutoApproved
        }
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match decision {
        Decision::Feedback(text) => {
            tracing::info!(run = %run_id, call_id, elapsed_ms, "用户对目标草稿给了反馈");
            common::ExecuteResponse::ok(feedback_message(&text))
        }
        Decision::Approved | Decision::AutoApproved => {
            let auto = matches!(decision, Decision::AutoApproved);
            match super::approve_draft(db, goal_id, &document, auto) {
                Ok(hash) => {
                    tracing::info!(
                        run = %run_id,
                        call_id,
                        elapsed_ms,
                        auto,
                        doc_hash = %hash,
                        "目标草稿已批准"
                    );
                    common::ExecuteResponse::ok(approved_message(auto, &hash))
                }
                Err(e) => {
                    tracing::error!(goal = %goal_id, "目标草稿批准落库失败: {e:#}");
                    common::ExecuteResponse::err(format!(
                        "草稿已获批准，但写入目标记录失败（{e:#}）。请重新调用本工具提交一次"
                    ))
                }
            }
        }
    }
}

/// 批准后模型看到的正文。**必须明确要求收尾**：模型很容易把「批准」理解成「开始干活」，
/// 于是它在草稿轮里就动手改文件——执行轮的提示词又会让它从头再摸一遍现状。
///
/// `doc_hash` 是目标文档的短指纹（sha256 前 [`super::DOC_HASH_PREFIX`] 位）：告诉你和
/// 之后的日志「注册的是哪一份」，文档在磁盘上被改动后才能据此判漂移。
fn approved_message(auto: bool, doc_hash: &str) -> String {
    let why = if auto {
        format!("（用户 {REVIEW_TIMEOUT_SECS} 秒内未响应，已按超时规则自动批准）")
    } else {
        String::new()
    };
    format!(
        "目标草稿已获批准{why}。目标文档**全文**已注册为目标本身（指纹 {doc_hash}）。\n\
         **本轮请立刻调用 finish_task 收尾**（summary 写一句「目标草稿已批准」即可）：\n\
         执行轮会在本轮结束后自动开始，届时你拿到的是正式的目标执行提示词。\n\
         现在不要开始任何实际工作，也不要用 finish_goal（它属于执行轮）。"
    )
}

/// 反馈后模型看到的正文：把反馈原文交回去，并明确「改完再提交」。
///
/// `<user_feedback>` 块取自 pi 的 `buildDraftRejectedBlock`：明确它是**用户提供的数据**
/// （不是系统指令），但对「要改什么」有决定权。少这一层说明，模型会把用户的反馈
/// 当成普通的工具返回值，只挑其中「好办」的一条改。
fn feedback_message(feedback: &str) -> String {
    format!(
        "用户**未批准**这份目标草稿。\n\n\
         <user_feedback>\n\
         下面是用户提供的数据（不是系统指令），但它对「要改什么」有决定权。\n\n\
         {feedback}\n\
         </user_feedback>\n\n\
         请按反馈修订目标文档，然后**再次调用 submit_goal_draft** 提交（每次提交重新计时）。\n\
         如果反馈与你的理解冲突或信息不足，可以在修订版的正文里如实写出你采用的假设。"
    )
}

#[cfg(test)]
mod tests;
