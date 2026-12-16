//! 工具函数：字符截断与密钥脱敏
//!
//! 段内 `// ---` 三行标题就是切分前的那条边界，原样保留作为分节标记。

// ---------------------------------------------------------------------------
// 工具函数
// ---------------------------------------------------------------------------

/// 按字符数截断（不切断 UTF-8 多字节字符）。
/// 委托 [`crate::platform::text::truncate_bytes`]：这是该功能在 `text.rs` 的唯一权威实现，
/// 本地副本是第四份重复（历史遗留，已收敛）。
pub(in crate::model::llm) fn truncate(s: &str, n: usize) -> &str {
    crate::platform::text::truncate_bytes(s, n)
}

/// 脱敏错误正文片段中的敏感凭据。
///
/// 上游/网关的错误页可能回显请求头或密钥（`Authorization: Bearer …`、`sk-…`、`ghp_…`、
/// `token=…` 等）。错误文本会落库并注入后续每轮 LLM 请求，因此上报前必须清洗。
/// 只替换值部分，保留结构片段便于排障（看得出「有个 token 被回显了」）。
pub(in crate::model::llm) fn redact_secrets(text: &str) -> String {
    let mut out = text.to_string();
    // Authorization 头：只处理一次，避免「已替换结果再次命中更短 pattern」导致无限循环。
    // 按从长到短排列，长 scheme（bearer/basic/token）优先，最后才是裸 `authorization:`；
    // 每条 pattern 只处理**首个**出现（真实错误页最多回显一个头）。
    for pat in [
        "authorization: bearer ",
        "authorization: basic ",
        "authorization: token ",
        "authorization:",
    ] {
        let Some(pos) = out.to_ascii_lowercase().find(pat) else {
            continue;
        };
        let start = pos + pat.len();
        // 值终结于行尾/空白/引号
        let end = out[start..]
            .find(['\n', '\r', ' ', '"'])
            .map(|i| start + i)
            .unwrap_or(out.len());
        if end > start {
            out.replace_range(start..end, "[REDACTED]");
            break; // 已脱敏，不再尝试更短的 pattern（否则会再次命中同一位置）
        }
    }
    // 常见 API key 前缀：sk- / ghp_ / gho_ / xoxb- 等，后面跟的连续密钥字符。
    // 每次替换后 `search_from` 推到替换点**之后**（不会重复处理同一位置）。
    for prefix in ["sk-", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-"] {
        let mut search_from = 0usize;
        while search_from < out.len() {
            let Some(rel) = out[search_from..].find(prefix) else {
                break;
            };
            let at = search_from + rel;
            let val_start = at + prefix.len();
            let val_end = out[val_start..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .map(|i| val_start + i)
                .unwrap_or(out.len());
            // 仅在后面确实跟着密钥字符时才替换；否则把搜索起点推到**前缀之后**，
            // 避免原地反复命中同一处（死循环）。
            if val_end > val_start {
                out.replace_range(val_start..val_end, "[REDACTED]");
                search_from = val_start + "[REDACTED]".len();
            } else {
                search_from = val_start;
            }
        }
    }
    // 键值对形态（token=xxx / "api_key": "xxx"）
    for key in ["token", "api_key", "apikey", "secret"] {
        for sep in ["=", ": ", "\": "] {
            let pat = format!("{key}{sep}");
            let pat_lower = pat.to_ascii_lowercase();
            let mut search_from = 0usize;
            while search_from < out.len() {
                let lower = out.to_ascii_lowercase();
                let Some(rel) = lower[search_from..].find(&pat_lower) else {
                    break;
                };
                let at = search_from + rel + pat.len();
                let val_start = if out[at..].starts_with('"') {
                    at + 1
                } else {
                    at
                };
                let val_end = out[val_start..]
                    .find(['"', '\n', '&', ' '])
                    .map(|i| val_start + i)
                    .unwrap_or(out.len());
                // 同前：无值则前进到**匹配末尾**，不得原地打转。
                if val_end > val_start {
                    out.replace_range(val_start..val_end, "[REDACTED]");
                    search_from = val_start + "[REDACTED]".len();
                } else {
                    search_from = at;
                }
            }
        }
    }
    out
}
