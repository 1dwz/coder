//! `view` 的回归用例：两条预算的切分与 `background_wait` 回执的截断提示。

use super::*;
use crate::tools::tasks::TaskManager;

/// 未到上限时 `fit_side` 原样返回、不标截断、不给提示。
///
/// 守的两个失败模式：①窗口不是全文时不得谎报「这就是全部」；②**窗口就是全文时
/// 不得虚报截断**——后者由「真实总量」与窗口的字节口径差一个尾部换行引起
/// （`buf.text` 含尾换行、窗口 `join` 之后不含），若把字节也纳入
/// `limit::fit` 的 `truth_says_more`，这条立刻变红（实测 8 字节 vs 9 字节）。
#[test]
fn fit_side_未超预算原样返回() {
    let mut b = OutBuf::default();
    b.append("l1\nl2\nl3\n");
    let s = fit_side(&b, "tail", 10);
    assert_eq!(s.text, "l1\nl2\nl3");
    assert!(!s.truncated);
    assert!(!s.head_lost);
    assert!(s.note.is_empty());
}

/// 尾部分支给出的是**尾部**，不是头部——报错在最后几行，方向反了等于没给。
#[test]
fn fit_side_尾模式保尾部() {
    let mut b = OutBuf::default();
    let body: String = (0..50).map(|i| format!("row{i}\n")).collect();
    b.append(&body);
    let s = fit_side(&b, "tail", 3);
    assert!(s.truncated);
    assert_eq!(s.text, "row47\nrow48\nrow49");
}

/// 单行超长时字节预算先到：**必须说清被切掉了什么**，不能写成「这就是全部」。
///
/// 构造上必须是**两行**才能区分这几种情形：单行时窗口与全文行数相等，
/// 旧的 `note` 会落到「这就是全部可给内容」——而这句是假的（只给了那一行的前 64KB）。
#[test]
fn fit_side_字节预算先到说清原因() {
    let mut b = OutBuf::default();
    let long = format!(
        "{}\n{}",
        "z".repeat(TASK_VIEW_MAX_BYTES + 4096),
        "tail-line"
    );
    b.append(&long);
    let s = fit_side(&b, "tail", 2000);
    assert!(s.truncated);
    assert!(
        !s.note.contains("这就是全部"),
        "行数没少、字节少了，不能说这就是全部: {}",
        s.note
    );
    assert!(
        s.note.contains("截短"),
        "必须说清某行被字节上限切短了: {}",
        s.note
    );
}

/// `background_wait` 回执的截断提示必须在场：只给尾部 20 行而不说明，
/// 模型会据此断定「任务成功、没有报错」。
#[test]
fn fmt_task_尾部截断要说明() {
    let tm = TaskManager::new();
    let t = tm.create("echo hi", 60, None, None);
    {
        let mut inner = lock_ok(&t.inner);
        inner.status = "completed".into();
        let body: String = (0..100).map(|i| format!("line{i}\n")).collect();
        inner.stdout.append(&body);
    }
    let s = fmt_task(&t, 20);
    assert!(s.contains("任务:"), "{s}");
    assert!(s.contains("line99"), "应给出最后一行: {s}");
    assert!(!s.contains("line00"), "应只给尾部 20 行: {s}");
    assert!(
        s.contains("只是**尾部若干行**"),
        "截断必须明说，否则模型会以为这就是全部: {s}"
    );
}
