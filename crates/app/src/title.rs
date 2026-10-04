//! 会话标题自动生成。
//!
//! 新建会话时标题默认是工作目录名（basename）。本模块在**首轮用户消息**之后，
//! 用一次轻量的非流式 LLM 调用把该消息概括为一个简短标题，并写回 `sessions.title`。
//!
//! 设计要点：
//! - **只生成一次**：仅当会话仍是「默认标题」（= 工作目录 basename）时才生成，
//!   用户/子代理已改过的标题不会被覆盖。
//! - **非阻塞**：由 `run_dispatch` 在后台 spawn，失败仅 warn，绝不影响主任务执行。
//! - **不落消息/不进上下文**：标题调用独立构造 messages，不写入 messages 表，
//!   也不携带工具，避免污染会话历史与上下文缓存。
//! - **前缀稳定**：system 固定不变（无时间戳），便于上游 KV cache 复用。
//! - **行数安全**：截断到单行、去除引号/标点包裹、限制字符数。

use crate::llm::{ChatMessage, LlmConfig};
use crate::state::SharedState;

/// 生成标题调用的输出上限（tokens）：标题很短，给足余量但避免异常长输出。
const TITLE_MAX_TOKENS: u64 = 64;
/// 标题最大字符数（按 Unicode 字符计，中文/emoji 安全）。
const TITLE_MAX_CHARS: usize = 24;
/// 送入标题模型的用户消息预览上限（字符数），防止超长输入浪费 token。
const INPUT_PREVIEW_CHARS: usize = 2000;

/// system 提示词：固定不变（无时间戳），要求只输出标题本身。
const TITLE_SYSTEM: &str = "你是一个会话标题生成器。请阅读用户的第一条任务描述，用不超过 20 个字概括它的主题，作为会话标题。\n要求：\n- 只输出标题本身，不要引号、不要句号、不要 Markdown、不要任何解释或前缀。\n- 使用与用户消息一致的语言（用户用中文就用中文）。\n- 抓住核心意图（做什么、对什么对象），而不是复述整句话。";

/// 判断某个标题是否等于工作目录 basename（即建会话时的默认标题）。
/// 用于「只在未被改动时生成标题」的判据。
pub fn is_default_title(title: &str, cwd: &str) -> bool {
    let base = crate::paths::cwd_basename(cwd);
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
    let session = match state.db.get_session(session_id) {
        Ok(Some(s)) => s,
        Ok(None) => return None,
        Err(e) => {
            tracing::warn!(session = %session_id, "读取会话失败，跳过标题生成: {e:#}");
            return None;
        }
    };
    if !is_default_title(&session.title, &session.cwd) {
        return None; // 已被手动/子代理改过，不覆盖
    }
    // 标题生成跟随**该会话**的模型（会话级指定优先，回退全局），
    // 与主对话保持一致——否则用会话模型 A 的会话会得到由模型 B 生成的标题。
    let cfg = crate::settings::active_model_for_session(&state.db, Some(session_id))?;
    if cfg.base_url.trim().is_empty() {
        return None; // 未配置模型（mock 模式）：跳过
    }
    let llm_cfg = LlmConfig {
        base_url: cfg.base_url,
        api_key: cfg.api_key,
        model: cfg.model,
        context_window: cfg.context_window,
        max_tokens: cfg.max_tokens.min(TITLE_MAX_TOKENS),
        vision: cfg.vision,
        // 标题调用与主对话**不是同一个上游前缀**（独立 system + 独立 messages），
        // 若沿用会话 id 会让中转把它当作同会话请求而牵动主对话的渠道粘性；留空即不发该头。
        session_id: String::new(),
        // 标题生成是**辅助调用**：max_tokens 很小，主动要求思考只会挤占输出（甚至把标题
        // 挤成空）。因此这里固定「不发送思考参数」——注意这不等于「不思考」：
        // 实测基线默认就思考的模型仍会思考，那是上游默认行为，本地不干预。
        thinking: crate::llm::ThinkingPlan::Follow,
    };

    let preview: String = user_content.chars().take(INPUT_PREVIEW_CHARS).collect();
    let messages = vec![
        ChatMessage {
            role: "system".into(),
            content: Some(TITLE_SYSTEM.to_string()),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        },
        ChatMessage {
            role: "user".into(),
            content: Some(preview),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        },
    ];

    let reply = match crate::llm::chat_with_retry(&state.http, &llm_cfg, &messages, &[]).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(session = %session_id, "会话标题生成失败: {e}");
            return None;
        }
    };
    let raw = reply.message.content.unwrap_or_default();
    let title = clean_title(&raw);
    if title.is_empty() {
        return None;
    }
    match state.db.rename_session(session_id, &title) {
        Ok(()) => {
            tracing::info!(session = %session_id, title = %title, "会话标题已生成");
            Some(title)
        }
        Err(e) => {
            tracing::warn!(session = %session_id, "会话标题写入失败: {e:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认标题判定() {
        assert!(is_default_title("demo", "D:/ws/demo"));
        assert!(is_default_title("demo", "D:\\ws\\demo\\"));
        assert!(!is_default_title("写个 README", "D:/ws/demo"));
    }

    #[test]
    fn 清理_去引号与标点与多行() {
        assert_eq!(clean_title("\"修复登录 bug\""), "修复登录 bug");
        assert_eq!(clean_title("「实现置顶功能」"), "实现置顶功能");
        assert_eq!(clean_title("生成会话标题。"), "生成会话标题");
        assert_eq!(clean_title("  标题一  \n多余的第二行"), "标题一");
        assert_eq!(clean_title("# 加个功能"), "加个功能");
        assert_eq!(clean_title("Bug fix: 修复滚动"), "Bug fix: 修复滚动");
    }

    #[test]
    fn 清理_按字符截断不切坏多字节() {
        let long = "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十";
        let t = clean_title(long);
        assert_eq!(t.chars().count(), TITLE_MAX_CHARS);
        assert!(long.starts_with(&t));
    }

    /// 回归护栏：只剥离**一个** Markdown 前缀，且必须「标记 + 空格」才算标记。
    /// 旧实现用 `trim_start_matches(['#','*','-',' '])` 会把开头的 `-`/`#`/`*` 一路吃光，
    /// 截坏合法标题（`-c 参数说明` → `c 参数说明`、`--help 用法` → `help 用法`）。
    #[test]
    fn 清理_只剥一个markdown前缀() {
        // 正常前缀：剥离
        assert_eq!(clean_title("# 加个功能"), "加个功能");
        assert_eq!(clean_title("## 二级标题"), "二级标题");
        assert_eq!(clean_title("- 列表项"), "列表项");
        assert_eq!(clean_title("* 星号项"), "星号项");
        assert_eq!(clean_title("+ 加号项"), "加号项");
        // 非标记：`-c`、`--help`、`-1` 是正文，必须保留（旧实现会吃掉前导 `-`）
        assert_eq!(clean_title("-c 参数说明"), "-c 参数说明");
        assert_eq!(clean_title("--help 用法"), "--help 用法");
        assert_eq!(clean_title("-1 到 1 的区间"), "-1 到 1 的区间");
        assert_eq!(clean_title("#tag 含义"), "#tag 含义", "无空格不算 MD 前缀");
        // 双重前缀只剥一层（保留剩余内容原样，不再继续吃）
        assert_eq!(clean_title("- - 双层"), "- 双层");
        // 裸标记 → 空标题（后续截断/trim 得空串）
        assert_eq!(clean_title("#"), "");
        assert_eq!(clean_title("-"), "");
        assert_eq!(clean_title("*"), "");
    }

    #[test]
    fn 清理_空输入() {
        assert_eq!(clean_title(""), "");
        assert_eq!(clean_title("   \n  "), "");
        assert_eq!(clean_title("\"\"\"\""), "");
    }

    /// 默认标题必须与 `is_default_title` 用同一 basename 口径，否则带尾斜杠的 cwd
    /// （盘根 `D:/`、`--cwd` 直传、子代理派发）会让判定恒为 false，自动标题静默失效。
    #[test]
    fn 默认标题判定_带尾斜杠的cwd也算默认() {
        for cwd in [
            r"D:\MyFiles\workspace\rust\coder",
            "D:/MyFiles/workspace/rust/coder/",
            "D:/",
            "/home/user/proj/",
        ] {
            let base = crate::paths::cwd_basename(cwd);
            assert!(!base.is_empty());
            assert!(
                is_default_title(base, cwd),
                "cwd={cwd} base={base} 应被判为默认标题"
            );
        }
    }

    /// 会话创建时写入的标题，必须能被 `is_default_title` 认出来。
    #[test]
    fn 默认标题判定_与创建会话同口径() {
        for cwd in ["D:/proj/", "D:\\proj", "/tmp/x/"] {
            let created = crate::paths::cwd_basename(cwd).to_string();
            assert!(is_default_title(&created, cwd), "cwd={cwd}");
        }
    }
}

#[cfg(test)]
mod manual_title_tests {
    use super::normalize_manual_title;

    /// 手动标题的归一化口径：折叠空白、截断，但**不改**用户打的字符。
    /// 最后一条是与 `clean_title` 的分界：那边剥引号/Markdown 前缀/末尾句号是治模型的
    /// 习惯性赘余，用户手打的「重要：先看这里」被吃掉句号就是改坏内容。
    #[test]
    fn 归一化_折叠空白与截断() {
        assert_eq!(normalize_manual_title("  a \n\t b  "), "a b");
        assert_eq!(normalize_manual_title("\n\n"), "");
        // 按 Unicode 字符截断，不切坏多字节
        assert_eq!(
            normalize_manual_title(&"汉".repeat(200)).chars().count(),
            60
        );
        // 截断处留下的尾空格也要去掉
        let s = normalize_manual_title(&format!("{} x", "汉".repeat(59)));
        assert!(!s.ends_with(' '), "截断后不得留尾空格: {s:?}");
        // 用户原意保留
        assert_eq!(
            normalize_manual_title("重要：先看这里。"),
            "重要：先看这里。"
        );
        assert_eq!(normalize_manual_title("\"带引号\""), "\"带引号\"");
    }

    /// 手动重命名后，自动标题生成必须**不再**接手 —— `is_default_title` 是它唯一的闸门
    /// （`generate_for_session` 开头靠它 return）。这条链断掉的后果很实际：
    /// 用户辛苦改好的名字，会在下一条消息后被模型重新生成的标题冲掉。
    #[test]
    fn 手动重命名后的标题不再被自动生成覆盖() {
        use super::is_default_title;
        let cwd = "D:/MyFiles/workspace/rust/coder";
        let base = crate::paths::cwd_basename(cwd);
        assert!(
            is_default_title(base, cwd),
            "刚建会话时闸门必须是开着的（否则自动标题永远不生效）"
        );
        // 用后端实际入库的那份归一化值来判定，而不是前端手里的字符串
        let renamed = normalize_manual_title("  修复登录\n  bug ");
        assert_eq!(renamed, "修复登录 bug");
        assert!(
            !is_default_title(&renamed, cwd),
            "改过名之后闸门必须关掉，自动生成不得覆盖用户输入"
        );
    }
}
