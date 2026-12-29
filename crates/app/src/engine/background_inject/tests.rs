// 后台任务回注的契约测试。
//
// 为什么这些用例值得钉住：注入跑在**任务结束的异步路径**上，出错时的表现是
// 「任务跑完了但会话里什么都没有」——没有报错、没有异常，只有用户察觉不到。
// 因此每条断言都对应一个真实的失效形态。

use super::*;
use crate::tools::tasks::TaskFinish;

/// 造一个终态快照（默认成功、带输出）。
fn finish(status: &'static str, exit_code: Option<i32>) -> TaskFinish {
    TaskFinish {
        id: "t100-0001".into(),
        command: "echo hello".into(),
        status,
        exit_code,
        duration_ms: Some(1234),
        timeout: 600,
        stdout_tail: "BG-DONE".into(),
        stderr_tail: String::new(),
        output_truncated: false,
        session_id: Some("s-1".into()),
        run_id: Some("run-1".into()),
    }
}

#[test]
fn 文案含状态与退出码() {
    let t = render_finish_text(&finish("completed", Some(0)));
    assert!(t.contains("t100-0001"), "必须含 task_id: {t}");
    assert!(t.contains("completed"), "必须含状态: {t}");
    assert!(t.contains("退出码 0"), "必须含退出码: {t}");
    assert!(t.contains("BG-DONE"), "必须含输出尾部: {t}");
    assert!(t.contains("echo hello"), "必须含命令: {t}");
}

/// 失败必须**如实**呈现：只报成功会让用户以为任务干完了。
#[test]
fn 失败状态与退出码如实呈现() {
    let t = render_finish_text(&finish("failed", Some(1)));
    assert!(t.contains("failed"), "不得把失败写成成功: {t}");
    assert!(t.contains("退出码 1"), "必须含非零退出码: {t}");
}

/// 被杀 / 超时没有退出码：文案必须说清「无退出码」而不是漏掉这一段。
#[test]
fn 无退出码时明确说明() {
    let t = render_finish_text(&finish("killed", None));
    assert!(t.contains("killed"), "{t}");
    assert!(t.contains("无退出码"), "必须说明没有退出码: {t}");
}

/// 空输出不得产生空消息：模型看到内容为空的 user 消息只能猜发生了什么。
#[test]
fn 空输出时给出明确占位而非空消息() {
    let mut f = finish("completed", Some(0));
    f.stdout_tail = String::new();
    f.stderr_tail = String::new();
    let t = render_finish_text(&f);
    assert!(!t.trim().is_empty(), "不得是空串");
    assert!(t.contains("（无输出）"), "必须显式说明无输出: {t}");
    assert!(t.contains("completed"), "状态仍须在场: {t}");
}

/// 尾部截断：只保留最后 N 行（任务结论通常在末尾）。
#[test]
fn 输出只保留尾部行() {
    let mut f = finish("completed", Some(0));
    f.stdout_tail = (1..=200)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let t = render_finish_text(&f);
    assert!(t.contains("line200"), "末尾行必须在场: {t}");
    assert!(!t.contains("line1\n"), "过早的行应被截掉");
}

/// 超长输出兜底：整条文案有字符上限（防止一次灌爆上下文）。
#[test]
fn 超长输出被截断并标注() {
    let mut f = finish("completed", Some(0));
    // 单行超长（换行截断管不到它）→ 必须由字符上限兜住
    f.stdout_tail = "x".repeat(RENDER_MAX_CHARS * 2);
    let t = render_finish_text(&f);
    assert!(
        t.chars().count() <= RENDER_MAX_CHARS + 32,
        "必须被字符上限截断，实际 {}",
        t.chars().count()
    );
    assert!(t.contains("已截断"), "截断必须留痕: {t}");
}

/// 缓冲溢出时提示完整输出在哪，否则用户不知道该去查什么。
#[test]
fn 输出被裁剪时提示可查完整输出() {
    let mut f = finish("completed", Some(0));
    f.output_truncated = true;
    let t = render_finish_text(&f);
    assert!(
        t.contains("background_output"),
        "必须给出查看完整输出的途径: {t}"
    );
}

/// 无归属的任务**不得**触发任何投递（否则会给不存在的会话写消息）。
///
/// 判据：会话数不得因一次投递而增加（`s-1` 不存在，投递必须安静失败）。
#[test]
fn 无归属与不存在的会话都不投递() {
    let (state, dir) = crate::test_support::state("bginject-nosess");
    let before = state
        .db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap()
        .len();
    // ① 无归属
    let mut f = finish("completed", Some(0));
    f.session_id = None;
    deliver(&state, f);
    // ② 有归属但会话不存在
    deliver(&state, finish("completed", Some(0)));
    let after = state
        .db
        .list_sessions_with_runs(crate::platform::db::DEFAULT_SESSION_LIST_ROWS)
        .unwrap()
        .len();
    assert_eq!(
        before, after,
        "投递不得凭空创建会话（会话 s-1 不存在，应安静失败）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 尾部行数被截时（chat 里只给末 40 行）必须指明完整输出怎么拉。
///
/// 守的失败模式（2026-12 复盘 P3）：消息里只有末 40 行，模型以为「输出就这些」，
/// 续读还得自己想起 background_output。
///
/// 反向对照：删掉 `tail_cut` 那段 → 本用例红。
#[test]
fn 尾部行数被截时给出完整输出的入口() {
    let mut f = finish("completed", Some(0));
    f.stdout_tail = (1..=200)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let t = render_finish_text(&f);
    assert!(
        t.contains("background_output") && t.contains("t100-0001"),
        "必须给出 background_output 入口与 task_id: {t}"
    );
}
