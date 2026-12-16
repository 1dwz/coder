//! 会话标题自动生成。
//!
//! 新建会话时标题默认是工作目录名（basename）。本模块在**首轮用户消息**之后，
//! 用一次轻量的非流式 LLM 调用把该消息概括为一个简短标题，并写回 `sessions.title`。
//!
//! 设计要点：
//! - **只生成一次**：仅当会话仍是「默认标题」（= 工作目录 basename）时才自动生成，
//!   用户已改过的标题不会被覆盖。手动「重新生成」（[`regenerate_for_session`]）是
//!   用户显式要求，**不走这条闸门**。
//! - **用哪个模型由用户定**：`settings::Purpose::Title` 那条链（标题模型 → 默认模型
//!   → 首个可用模型）。标题生成是纯为了阅读的可读性，不应该强制跑在主对话那个
//!   （往往最大最贵的）模型上。
//! - **非阻塞**：由 `run_dispatch` 在后台 spawn，失败仅 warn，绝不影响主任务执行。
//! - **不落消息/不进上下文**：标题调用独立构造 messages，不写入 messages 表，
//!   也不携带工具，避免污染会话历史与上下文缓存。
//! - **前缀稳定**：system 固定不变（无时间戳），便于上游 KV cache 复用。
//! - **行数安全**：截断到单行、去除引号/标点包裹、限制字符数。

use crate::api::respond::ServerFault;
use crate::model::llm::ChatMessage;
use crate::platform::state::SharedState;

/// 标题的**字符**上限（生成的标题与手改的权威模式一致）。
///
/// 标题调用的输出**不设 token 上限**（见 `generate_and_write` 的注释），真正的长度上限
/// 在这里：超过它就在写入前截断。
/// 与 `MANUAL_TITLE_MAX_CHARS` 是同一个值是有意的：自动生成的标题会被用户接着手改，
/// 「生成完比手改的还长」本身就会让人以为手改被截断了。
const TITLE_MAX_CHARS: usize = 24;
/// 送入标题模型的用户消息预览上限（字符数），防止超长输入浪费 token。
const INPUT_PREVIEW_CHARS: usize = 2000;
/// 标题调用的重试预算（次）。
///
/// 为什么不是 `llm::MAX_RETRIES`（6，阶梯合计可等 500s）：这条调用在**后台**跑，
/// 没有人等，但它会把一个 `tokio::spawn` 的任务挂在那里五分钟，而它需要的信息
/// （用户的第一句话）并不会因为多等五分钟就改变。抖两次不成就放弃、保留目录名——
/// 用户随时可以点「重新生成」。与 `polish::POLISH_MAX_RETRIES` 同一取向。
const TITLE_MAX_RETRIES: u32 = 2;
/// 标题调用的整笔硬时限（秒，含重试等待）。与 [`TITLE_MAX_RETRIES`] 配套：
/// 2 次重试 × 阶梯（3 / 5s）+ 单次请求 300s 上限，收在 120s 内足够。
const TITLE_DEADLINE_SECS: u64 = 120;

/// system 提示词：固定不变（无时间戳），要求只输出标题本身。
const TITLE_SYSTEM: &str = "你是一个会话标题生成器。请阅读用户的第一条任务描述，用不超过 20 个字概括它的主题，作为会话标题。\n要求：\n- 只输出标题本身，不要引号、不要句号、不要 Markdown、不要任何解释或前缀。\n- 使用与用户消息一致的语言（用户用中文就用中文）。\n- 抓住核心意图（做什么、对什么对象），而不是复述整句话。";

/// 判断某个标题是否等于工作目录 basename（即建会话时的默认标题）。
/// 用于「只在未被改动时生成标题」的判据。
pub fn is_default_title(title: &str, cwd: &str) -> bool {
    let base = crate::platform::paths::cwd_basename(cwd);
    title == base
}

/// 去掉开头的一个 Markdown 前缀标记：`#`/`##`/… + 空格、或列表符号 `- `/`* `/`+ `。
///
/// 仅当**标记之后紧跟空格**时才剥离——`-c`、`--help`、`-1` 这类是标题正文的一部分，
/// 不是 Markdown 标记，必须原样保留（旧实现用字符类 `trim_start_matches` 会把开头的
/// `#`/`*`/`-` 一路吃光，截坏合法标题）。
fn strip_md_prefix(t: &str) -> &str {
    if t.starts_with('#') {
        // `#`..`######` + 空格 → 剥离；整行只有 `#` → 空标题；`#foo` → 原样保留。
        let rest = t.trim_start_matches('#');
        return match rest.strip_prefix(' ') {
            Some(after) => after,
            None if rest.is_empty() => "",
            None => t,
        };
    }
    for marker in ['-', '*', '+'] {
        if let Some(rest) = t.strip_prefix(marker) {
            if let Some(after) = rest.strip_prefix(' ') {
                return after;
            }
            if rest.is_empty() {
                return ""; // 整行只有一个列表符号：空标题
            }
        }
    }
    t
}

/// 清理模型返回的标题文本：
/// - 取第一行（模型偶尔会多输出一行解释）；
/// - 去掉包裹的引号（中/英文）、末尾句号；
/// - 折叠空白；按字符数截断。
pub fn clean_title(raw: &str) -> String {
    let first_line = raw.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mut t = first_line.trim();
    // 去掉成对包裹的引号：`"..."`、`'...'`、`“...”`、`「...」`、`《...》`（可重复，处理多重包裹）
    loop {
        let mut stripped = false;
        for (open, close) in [
            ('"', '"'),
            ('\'', '\''),
            ('“', '”'),
            ('「', '」'),
            ('『', '』'),
            ('《', '》'),
            ('<', '>'),
        ] {
            if t.starts_with(open) && t.ends_with(close) && t.chars().count() >= 2 {
                t = t[open.len_utf8()..t.len() - close.len_utf8()].trim();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    // 去掉 **一个** Markdown 标题/列表前缀（`# `、`## `、`- `、`* `、`+ `），而不是把开头
    // 的 `#`/`*`/`-` 字符一路扫掉：后者会吃掉有意义的标题首字符，如 `-c 参数说明` → `c 参数说明`、
    // `--help 用法` → `help 用法`、`-1 到 1` → `1 到 1`（模型输出的合法标题被截坏）。
    t = strip_md_prefix(t).trim();
    t = t.trim_end_matches(['。', '.', '！', '!', '？', '?', ':', '：', '、', ' ']);
    // 折叠内部空白为单空格
    let collapsed = t.split_whitespace().collect::<Vec<_>>().join(" ");
    // 按字符截断
    let trimmed: String = collapsed.chars().take(TITLE_MAX_CHARS).collect();
    trimmed.trim().to_string()
}

/// 手动标题的上限（Unicode 字符数）。自动生成的更短（`TITLE_MAX_CHARS`），
/// 手填给用户更多表达空间，但**必须有上限**：标题会渲染进侧栏一行、tooltip 与
/// `GET /api/sessions` 的每个 DTO，无上限时长粘贴文本会撑坏列表。
const MANUAL_TITLE_MAX_CHARS: usize = 60;

/// 归一化用户手填的会话标题：折叠空白（含换行/制表）为单空格、去首尾、按字符截断。
///
/// 与 [`clean_title`]（清洗**模型**输出）故意不同：那边要剥包裹引号、Markdown 前缀、
/// 末尾句号，因为那些是模型的习惯性赘余；用户手打的字符是他的原意，除空白与超长外不改。
pub fn normalize_manual_title(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MANUAL_TITLE_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// 为一个会话生成并写入标题（供 `run_dispatch` 后台调用）。
///
/// 前置条件（调用方已保证或此处再次校验）：会话仍是默认标题。
/// 返回写入后的标题（未生成时返回 None）。
pub async fn generate_for_session(
    state: &SharedState,
    session_id: &str,
    user_content: &str,
) -> Option<String> {
    // **正文为空就不生成**：纯图片首轮（`user_content` 为空串）时标题模型拿到的预览也是
    // 空串，它只能对着自己的 system（「你是一个会话标题生成器」）编一个名字——线上实测把
    // 一个纯图片会话命名成了「会话标题生成器」，而「只生成一次」让那个名字永久留在侧栏。
    //
    // 这个判据原先只写在调用方（`agent/mod.rs` 的 `first_round_has_text`）。放在这里是为了
    // **函数自身安全**：将来若有第二个调用点（例如「重新生成标题」按钮），调用方忘了判就会
    // 重新引入同一个缺陷，而症状（侧栏出现「会话标题生成器」）不会让任何测试变红——
    // 除非那条路径也被单独测到。判据下沉后，任何调用点都自动受保护。
    if user_content.trim().is_empty() {
        tracing::debug!(session = %session_id, "首轮正文为空（可能是纯图片），跳过标题生成");
        return None;
    }
    let session = match state.db.get_session(session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return None,
        Err(e) => {
            tracing::warn!(session = %session_id, "读取会话失败，跳过标题生成: {e:#}");
            return None;
        }
    };
    if !is_default_title(&session.title, &session.cwd) {
        return None; // 已被手动改过，不覆盖
    }
    generate_and_write(state, session_id, user_content, &session.title).await
}

/// 手动重新生成标题：**不要求**会话仍是默认标题。
///
/// 与 [`generate_for_session`] 的差别只有「闸门」一条：这里是被用户显式要求的
/// （标题旁的重命名输入框里的「重新生成」），所以已有的标题理应被换掉。其余全部
/// 共享同一条实现——写入仍是同一条带 `WHERE title = <发起时的值>` 的 UPDATE，
/// 因此「上游调用的几秒里用户又手改了一次」这种竞态依旧不会把他打的字换掉。
///
/// 原文取自本会话**第一条** user 正文（从库里查，不由调用方传）：重新生成可以发生在
/// 会话的任意时刻，而首次生成发生在首轮——两者必须看到同一句话，否则同一会话在不同
/// 时间点会得到两份不同题材的标题。
///
/// 返回 `Err` 的只有「用户能自己处理」那一类（会话不存在 / 没有可概括的正文 /
/// 上游没给出可用标题 / 未配置可用模型），路由层据此回 404/400；读库失败也如实上抛
/// 而不是静默什么都不做——那个症状是「点了没反应」，比报错更难查。
pub async fn regenerate_for_session(
    state: &SharedState,
    session_id: &str,
) -> anyhow::Result<String> {
    let session = state
        .db
        .get_session(session_id)
        .map_err(ServerFault::wrap)?
        .ok_or_else(|| anyhow::anyhow!("会话不存在"))?;
    let first = state
        .db
        .first_user_content(session_id, INPUT_PREVIEW_CHARS)
        .map_err(ServerFault::wrap)?;
    let first = first.unwrap_or_default();
    if first.trim().is_empty() {
        // 纯图片/空正文的会话没有可概括的东西：说清楚，而不是让模型对着 system 编一个
        // （那正是「会话标题生成器」那个线上缺陷的形态）。
        anyhow::bail!("这个会话还没有可概括的文字（首轮只有图片或为空），无法生成标题");
    }
    generate_and_write(state, session_id, &first, &session.title)
        .await
        .ok_or_else(|| {
            anyhow::anyhow!("标题生成失败（上游未返回可用标题，或未配置可用的模型），原标题已保留")
        })
}

/// 两条入口共用的实现：解析模型 → 调一次上游 → 带「未被抢先改名」判据地写入。
///
/// `expected_title` 是**发起这次生成时**库里的标题，写入用它做 `WHERE` 条件——
/// 「上游调用的这几秒里用户手改了标题」这一竞态因此不会把人打的字换掉。
async fn generate_and_write(
    state: &SharedState,
    session_id: &str,
    user_content: &str,
    expected_title: &str,
) -> Option<String> {
    // 标题生成走 **`Purpose::Title` 那条链**（标题模型 → 默认模型 → 首个可用模型）。
    // 为什么不跟主对话走同一个：它是每次新建会话都要跑的一次短输出调用，让它跑在
    // 用户为「写代码」选的（往往是最大最贵的）模型上，既慢又贵；而用户可以在
    // 设置 → 模型 → 用途绑定里单独给它指一个便宜的。
    let cfg = crate::config::settings::title_model(&state.db)?;
    if cfg.base_url.trim().is_empty() {
        return None; // 未配置模型（mock 模式）：跳过
    }
    let llm_cfg = cfg.to_llm_config(
        // **不给自己设 token 上限**：直接用模型配置里的 `max_tokens`（`0` = 不写这个字段，
        // 走上游默认）。
        //
        // 旧实现封顶 64 token，实测的后果是「重新生成标题直接失败」：基线就思考的模型会先把
        // 那 64 token 的预算吃光，回来的 `content` 是空串，于是用户看到
        // 「上游未返回可用标题」——限了预算反而一个字都拿不到。标题的长短由
        // [`TITLE_MAX_CHARS`] 在字符层面封顶，不需要拿 token 去卡。
        cfg.max_tokens,
        // 思考仍需**显式关闭**：不是为了省 token（现在没有上限了），而是为了不让标题跟着
        // 一段推理走——思考完再输出会让侧栏标题晚几秒才出现。发不发得出去由
        // `crate::model::thinking` 按格式探测决定（某些格式没有公认的关闭值）。
        crate::model::polish::off_thinking(&cfg),
    );

    let preview: String = user_content.chars().take(INPUT_PREVIEW_CHARS).collect();
    let messages = vec![
        ChatMessage::text("system", TITLE_SYSTEM.to_string()),
        ChatMessage::text("user", preview),
    ];

    let reply = match crate::model::llm::chat_with_retry_budget(
        &state.http,
        &llm_cfg,
        &messages,
        &[],
        None,
        TITLE_MAX_RETRIES,
        TITLE_DEADLINE_SECS,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(session = %session_id, "会话标题生成失败: {e}");
            return None;
        }
    };
    let raw = reply.message.content.unwrap_or_default();
    let title = clean_title(&raw);
    if title.is_empty() {
        // **别猜，把上游这次真正说的读出来**：旧文案写的是「思考吃掉了输出预算？」，
        // 而三个辅助调用早已不设输出上限（见 `docs/CONFIGURATION.md` 的用途绑定），
        // 「预算被吃光」是最不可能的一种解释。6 次生产 WARN 里一条读数都没有，排查
        // 只能靠猜。这三项足够把「上游自己截断（`length`）」「只回了思考（completion
        // 全是 reasoning）」「真回了空串」分开——它们下一步的处置完全不同。
        tracing::warn!(
            session = %session_id,
            finish_reason = ?reply.finish_reason,
            raw_len = raw.len(),
            completion_tokens = reply.usage.as_ref().map(|u| u.completion_tokens),
            reasoning_tokens = reply.usage.as_ref().and_then(|u| u.reasoning_tokens),
            "标题模型没有给出可用标题，原标题保留"
        );
        return None;
    }
    // 判据与写入同一条 UPDATE：闸门之后过了**一次上游调用**（实测 3 秒量级），
    // 用户完全可能在这期间手改标题。无条件 `rename_session` 会把他刚打的字悄悄换掉
    // ——而那正是 `is_default_title` 承诺不会发生的事。
    match state
        .db
        .rename_session_if_default(session_id, &title, expected_title)
    {
        Ok(true) => {
            tracing::info!(session = %session_id, title = %title, "会话标题已生成");
            Some(title)
        }
        Ok(false) => {
            // 被用户抢先改了：这是**正常**的竞态结果，不是故障。
            tracing::info!(
                session = %session_id,
                "标题生成期间会话已被改名，本次生成作废（不覆盖用户改的标题）"
            );
            None
        }
        Err(e) => {
            tracing::warn!(session = %session_id, "会话标题写入失败: {e:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod manual_title_tests;
