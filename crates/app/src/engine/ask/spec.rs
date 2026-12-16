//! `ask_user_question` 的参数解析与提交校验：纯函数，无状态。
//!
//! 为什么单独一个文件：判据（题数 / 选项数 / 各类字符上限 / 保留标签 / 越界与单选）
//! 会随「模型实际交什么」与前后端契约调整，错误文案本身就是模型与客户端可见的契约；
//! 而 `ask.rs` 的主体是等待注册表与工具执行的生命周期。两者的改动理由不同。
//!
//! 搬出来**语义一行未改**：检查顺序、文案、常量值全部照搬（只把 `super::` 前缀调过来）。

use super::{AskError, AskOption, AskQuestion, Submission, CUSTOM_LABEL};
use super::{
    MAX_CUSTOM_CHARS, MAX_DESCRIPTION_CHARS, MAX_HEADER_CHARS, MAX_LABEL_CHARS, MAX_NOTE_CHARS,
    MAX_OPTIONS, MAX_PREVIEW_CHARS, MAX_QUESTIONS, MAX_QUESTION_CHARS, MIN_OPTIONS,
};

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
