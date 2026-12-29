//! 用户消息增强：`@文件` 与 `/技能` 引用的展开。
//!
//! 从 `agent/mod.rs` 抽出：这组逻辑把用户输入的 `@rel/path`、`/skill-name` 展开成
//! 实际内容注入提示词。它与 agent 的轮次循环无关，且**不变量很微妙**——
//! `is_skill_token` 必须把 Unix 绝对路径排除在「技能名」之外（否则 `/etc/hosts`
//! 会被当成技能、向模型注入「技能不存在」的误导提示）。独立成模块便于对照该契约。

/// `@文件` 引用注入时单文件内容的字节上限（超出截断并注明）。
const MAX_FILE_REF_BYTES: usize = 100 * 1024;

/// `@文件` 引用注入的**总字节预算**（单文件上限见 [`MAX_FILE_REF_BYTES`]）。
///
/// 单条消息可引用多个文件，只有单文件上限时总量仍可撑爆该条 user 消息；
/// 超预算的文件按引用顺序整体跳过，并在消息末尾显式说明被跳过的文件。
const MAX_FILE_REF_TOTAL_BYTES: usize = 256 * 1024;

/// 判定 `/` 之后的首个 token 是否「像技能名」。
///
/// 技能名来自技能目录名 / SKILL.md frontmatter，**不含路径分隔符**，也不是 `.`/`..`。
/// 因此含 `/`、`\` 或以 `~` 开头的 token 一律判为路径而非技能调用——否则 Unix 绝对路径
/// （`/etc/hosts`、`/tmp/x`）会被误当技能名，向提示词注入一条「该技能不存在」的误导提示。
pub(crate) fn is_skill_token(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['/', '\\'])
        && !name.starts_with('~')
        && name != "."
        && name != ".."
}

/// 解析用户输入中的 @文件引用 与开头 /技能、/命令调用，为发给 LLM 的消息附加对应上下文。
/// 数据库仍存用户原文，保持界面与历史干净。
///
/// `scope` 是本轮生效的技能作用域：`/技能名` 只能命中**本轮真正可用的**技能。
/// 不传它（只看全局目录）会让收窄后的作用域被 `/b` 直接绕过——用户看到的清单里没有 `b`，
/// 却能通过斜杠命令把它整篇注入提示词。
///
/// 用户输入增强的唯一入口：解析 `@文件`、`/技能名` 与 `/命令名`。
pub(crate) fn augment_user_content(
    scope: &crate::prompt::skills::Scope,
    cwd: &str,
    content: &str,
) -> String {
    augment(scope, cwd, content)
}

/// [`augment_user_content`] 的实现体。
fn augment(scope: &crate::prompt::skills::Scope, cwd: &str, content: &str) -> String {
    let mut extra = String::new();
    let mut rest = content;

    // /技能 或 /命令：仅当消息以 / 开头时，第一个词为名字。
    //
    // 触发前必须先排除「以 / 开头的**路径**」：Unix 绝对路径（`/etc/hosts 看一下`、
    // `/usr/local/bin 权限`）同样以 `/` 打头，若不加判别会被当成技能名 `etc/hosts`，
    // 于是往提示词里塞一条「该技能不存在」的误导性提示（名字不可能含路径分隔符）。
    if let Some(after) = content.strip_prefix('/') {
        let (name, tail) = after.split_once([' ', '\n']).unwrap_or((after, ""));
        let name = name.trim();
        if is_skill_token(name) {
            // 优先级：**技能在前、命令在后**。两者同名时按技能处理（技能是用户自己的领域工作流，
            // 而命令里有一批是宿主随附件；用户放一份同名技能，意图就是「用我这份」）。
            // 命令的清单段里会写明这一点，不存在「悄悄换了一个」的歧义：模型看到的是实际注入的内容。
            let skill_hit = crate::prompt::skills::load_body_in_scope(scope, name);
            let command_hit = if skill_hit.is_none() {
                crate::prompt::commands::resolve(cwd, name)
            } else {
                None
            };
            match (skill_hit, command_hit) {
                (Some(body), _) => {
                    extra.push_str(&format!(
                        "\n\n[知识库条目调用 /{name}] 用户显式调用该条目，以下是它的完整内容，请严格按其流程执行任务：\n\n{body}"
                    ));
                    rest = tail;
                }
                (None, Some(cmd)) => {
                    extra.push_str(&format!(
                        "\n\n[命令调用 /{name}] 用户显式调用该命令，以下是它的完整指引，请严格按其流程执行任务：\n\n{}\n\n（命令定义文件: {}）",
                        cmd.body, cmd.source
                    ));
                    rest = tail;
                }
                (None, None) => {
                    extra.push_str(&format!(
                        "\n\n[提示] 用户输入了 /{name}，但该知识库条目与命令都不存在（可用知识库见系统提示的「可用知识库」段；命令清单只在指令模板提到 use_command 时才会注入），请向用户确认。"
                    ));
                }
            }
        }
    }

    // @文件：空格分隔 token，@开头视为工作目录相对路径。
    // **总字节预算**：单文件上限之外再设总量上限，超预算的引用整体跳过并显式说明
    // （单文件上限只管单条，多个 @引用 叠加仍可撑爆该条 user 消息）。
    let mut refs: Vec<String> = Vec::new();
    for tok in rest.split_whitespace() {
        if let Some(p) = tok.strip_prefix('@') {
            let p = p.trim_matches(|c: char| ",.;:，。；：）)】》」』\"'`".contains(c));
            if !p.is_empty() && !refs.iter().any(|r: &String| r == p) {
                refs.push(p.to_string());
            }
        }
    }
    let mut ref_bytes = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    for p in &refs {
        let body = read_file_ref(cwd, p);
        let cost = body.len();
        if ref_bytes + cost > MAX_FILE_REF_TOTAL_BYTES {
            skipped.push(p.clone());
            continue;
        }
        ref_bytes += cost;
        extra.push_str(&format!("\n\n[引用文件 {p}]\n{body}"));
    }
    if !skipped.is_empty() {
        extra.push_str(&format!(
            "\n\n[提示] 以下 @引用 因超出单条消息引用总预算（{} 字节）未注入，需要时请用 read_file 按需读取：{}",
            MAX_FILE_REF_TOTAL_BYTES,
            skipped.join("、")
        ));
    }

    // **注入段在前、用户正文殿后**（qwen `movePromptContextAheadOfUserText` 同口径）：
    // 指令要在模型读到的**最后**位置——大段 @文件 / 技能正文在前，不会把用户那句「做什么」淹掉。
    // 只改发往模型的这一份（DB 里仍是用户原文，见 `run_loop` 的 augment 调用点）。
    let rest = rest.trim();
    if extra.is_empty() {
        return if rest.is_empty() {
            content.to_string()
        } else {
            rest.to_string()
        };
    }
    let extra = extra.trim_start_matches('\n');
    if rest.is_empty() {
        extra.to_string()
    } else {
        format!("{extra}\n\n{rest}")
    }
}

/// 读取被引用文件内容（截断至 100KB；二进制/目录/缺失给出说明而非内容）。
/// 复用编码 hook：GBK/UTF-16 等非 UTF-8 文件与换行符自动归一。
fn read_file_ref(cwd: &str, rel: &str) -> String {
    let path = std::path::Path::new(cwd).join(rel);
    let Ok(meta) = std::fs::metadata(&path) else {
        return format!("（文件不存在或不可读: {}）", path.to_string_lossy());
    };
    if meta.is_dir() {
        return format!("（{rel} 是目录，不是文件；可用 list_dir 查看）");
    }
    match std::fs::read(&path) {
        Ok(bytes) => {
            if crate::platform::text::looks_binary(&bytes) {
                return format!("（{rel} 是二进制文件，不直接注入内容，需要时请用工具处理）");
            }
            // 编码 hook：统一转 UTF-8 + LF 换行符
            let decoded = crate::platform::encoding::decode_file_bytes(&bytes);
            // 截断点回退到 UTF-8 字符边界由 `text::truncate_bytes` 唯一实现
            // （旧实现五处各写一遍 `is_char_boundary` 回退循环）。
            let text = crate::platform::text::truncate_bytes(&decoded.text, MAX_FILE_REF_BYTES);
            if bytes.len() > MAX_FILE_REF_BYTES {
                format!(
                    "{text}\n…（文件过大，已截断前 {MAX_FILE_REF_BYTES} 字节，完整文件: {rel}）"
                )
            } else {
                text.to_string()
            }
        }
        Err(e) => format!("（读取失败: {e}）"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 空技能作用域（本模块只关心 @文件 与顺序）。
    fn empty_scope() -> crate::prompt::skills::Scope {
        crate::prompt::skills::Scope {
            dirs: Vec::new(),
            only: None,
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("coder-augment-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 判据：`@文件` 注入段在**前**、用户正文殿后（指令在模型最后读到的位置）。
    /// 改坏哪一处会红：把顺序换回 `rest + extra` → 「必须以用户原文结尾」断言红。
    #[test]
    fn 注入段在前_用户正文殿后() {
        let dir = temp_dir("order");
        std::fs::write(dir.join("a.txt"), "文件内容").unwrap();
        let out = augment_user_content(&empty_scope(), &dir.to_string_lossy(), "请读 @a.txt");
        let pos_ref = out.find("[引用文件 a.txt]").expect("必须注入引用段");
        let pos_user = out.rfind("请读 @a.txt").expect("必须保留用户原文");
        assert!(out.contains("文件内容"));
        assert!(pos_ref < pos_user, "引用段要在用户正文之前: {out}");
        assert!(out.ends_with("请读 @a.txt"), "用户原文必须在最后: {out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 判据：没有任何注入（无 @文件 / 无技能 / 无命令）时输出与旧行为一致（trim 后的原文）。
    /// 改坏哪一处会红：无注入分支拼出多余空行 → 相等断言红。
    #[test]
    fn 无注入时原样返回() {
        let dir = temp_dir("plain");
        let out = augment_user_content(&empty_scope(), &dir.to_string_lossy(), "  你好  ");
        assert_eq!(out, "你好");
        // 纯空白输入保持原文（历史行为）
        let blank = augment_user_content(&empty_scope(), &dir.to_string_lossy(), "   ");
        assert_eq!(blank, "   ");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
