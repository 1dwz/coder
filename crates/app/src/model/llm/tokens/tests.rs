//! `tokens` 模块的单元测试：启发式估算的行为判据。

use super::*;

fn msg(role: &str, content: impl Into<String>) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        images: Vec::new(),
        reasoning: None,
    }
}

/// 回归护栏：图片消息必须计入 token 估算——vision 会话里图片若按 0 计，
/// 上下文被系统性低估，压缩触发过晚导致窗口溢出（旧实现忽略 images 字段）。
#[test]
fn est_tokens_图片计入估算() {
    let plain = msg("user", "看图");
    let mut with_img = plain.clone();
    with_img.images = vec![
        crate::model::llm::ImagePart {
            mime: "image/png".into(),
            data: "iVBORw0KGgoAAAANSUhEUg==".into(),
        },
        crate::model::llm::ImagePart {
            mime: "image/png".into(),
            data: "iVBORw0KGgoAAAANSUhEUg==".into(),
        },
    ];
    let without = est_tokens(&plain);
    let with = est_tokens(&with_img);
    assert!(
        with > without,
        "图片消息估算应大于无图消息: with={with} without={without}"
    );
    assert!(
        with >= without + 2 * PER_IMAGE_TOKENS,
        "每张图片至少按 PER_IMAGE_TOKENS 计: with={with} without={without}"
    );
    // 组估算同样包含图片成本
    let total = est_total_tokens(&[with_img.clone(), msg("assistant", "已看到")]);
    assert!(
        total >= with,
        "组估算应包含图片成本: total={total} with={with}"
    );
}

/// 思考计入估算：DeepSeek 系上游把 `reasoning` 随历史一起读进上下文，
/// 不计会让长任务里的占用被系统性低估（实测一轮思考可达数万字符）。
#[test]
fn est_tokens_思考计入估算() {
    let plain = msg("assistant", "答案");
    let mut with_reasoning = plain.clone();
    with_reasoning.reasoning = Some("想".repeat(200));
    assert!(
        est_tokens(&with_reasoning) > est_tokens(&plain),
        "reasoning 必须计入"
    );
}
