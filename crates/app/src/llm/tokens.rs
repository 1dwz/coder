//! Token 估算（启发式）：**消息形状**与 **token 估算**之间的唯一桥梁。
//!
//! 为什么住在 `llm/` 下（2026-11 从 `context/mod.rs` 迁出）：估算的输入是
//! `ChatMessage`（`llm` 的类型），消费者是 `context`（压缩阈值）、`llm` 自己的
//! 调用日志读数、以及 `agent`（手动压缩预览）。它原先住在 `context` 里，于是
//! `llm → context` 成了反向依赖——**压缩策略会变，消息形状不会**，估算跟着形状走。
//!
//! 本模块所有数值均为启发式估算值（字符数/2 + 每条固定开销），非 provider 精确 usage。

use super::ChatMessage;

/// 粗略估算一条消息的 token 数。
///
/// **这是启发式估算，不是精确值**：中英混合按「字符数 / 2」计（约等于英文 4 字符/token、
/// 中文 1-2 字符/token 的折中），另加每条固定开销 4（角色名、消息分隔符等）；
/// tool_calls 的函数名与 JSON 参数字符串也计入字符数。
/// 与真实 tokenizer 相比存在 ±30% 级别误差，仅用于触发判断与统计展示。
pub fn est_tokens(m: &ChatMessage) -> u64 {
    let mut chars = 4u64; // 每条消息固定开销
    if let Some(c) = &m.content {
        chars += c.chars().count() as u64;
    }
    // 思考计入：DeepSeek 系上游会把它随历史一起读进上下文（且是硬要求），
    // 不计就会在长任务里系统性低估——实测一轮思考可达数万字符。
    if let Some(r) = &m.reasoning {
        chars += r.chars().count() as u64;
    }
    if let Some(calls) = &m.tool_calls {
        for c in calls {
            chars +=
                (c.function.name.chars().count() + c.function.arguments.chars().count()) as u64;
        }
    }
    (chars / 2) + PER_IMAGE_TOKENS * m.images.len() as u64
}

/// 单张图片的固定 token 估算（vision 模型按图计费，与分辨率/字节数近似无关：
/// gpt-4o 每图约 85–1105、Claude 约 1600–3200）。取保守中间值偏低——图片若按 0 计，
/// 图片多的会话会系统性低估上下文，压缩触发过晚、窗口溢出。
pub const PER_IMAGE_TOKENS: u64 = 800;

/// 估算一组消息的总 token 数（逐条 [`est_tokens`] 求和）。
pub fn est_total_tokens(messages: &[ChatMessage]) -> u64 {
    messages.iter().map(est_tokens).sum()
}

#[cfg(test)]
mod tests;
