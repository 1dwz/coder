//! 工具描述里必须说清「必填项在哪」——这是 45% finish_task 失败率换来的教训。
//!
//! 真实数据（本机 data.db，2065 条 tool 行，**v3 时期**；summary 与 report 包装已在 2026-11 删除，
//! 但「必填项 / 放错层级」这个失败形态没有消失——v4 只有 status 与 blocks 两层）：
//! - finish_task 20 次调用 10 次失败，全是必填项漏写 / 放错层级（当时是 summary / status / blocks）；
//! - edit_file 只传 path 会撞「缺少 edits 或 old_string」，而 schema 的 required 只有 path；
//! - search_code 的 required 是空数组，只传 path 会撞「缺少 pattern」。
//!
//! 共同形态：**schema 允许的输入组合里，有一半是必然失败的**，而描述没说。
//! 所以每个描述都必须显式写出「必填项 + 至少给一个的组合」，否则模型只能靠试错。
use crate::finish;
use crate::tools;

#[test]
fn 描述必须点明必填项与至少给一个的组合() {
    // finish_task：两项必填都在外层（线上 5/11 失败源于层级/漏写）
    let f = finish::tool_def_def();
    assert!(
        f.description.contains("必填"),
        "finish_task 描述必须点明必填项：{}",
        f.description
    );
    for k in ["status", "blocks"] {
        assert!(
            f.description.contains(k),
            "finish_task 描述必须点明 `{k}` 是必填项"
        );
    }

    // edit_file：`path` 必填，且 old_string 与 edits 至少给一个
    let e = tools::edit::def();
    assert!(
        e.description.contains("old_string") && e.description.contains("edits"),
        "edit_file 描述必须说明 old_string 与 edits 至少给一个"
    );
    assert!(
        e.description.contains("至少给一个"),
        "edit_file 描述必须写明「至少给一个」这条组合约束"
    );
    assert!(
        e.description.contains("唯一"),
        "edit_file 描述必须写明 oldText 要求唯一（否则「出现 N 次」是必然踩的坑）"
    );

    // search_code：pattern 或 patterns 必须给一个（required 是空数组）
    let s = tools::search::def();
    assert!(
        s.description.contains("必填"),
        "search_code 描述必须点明搜索词必填（required 为空数组，不写就没人知道）"
    );
    assert!(
        s.description.contains("pattern"),
        "search_code 描述必须点明 pattern/patterns"
    );
}

/// 后台任务三个工具必须提醒「任务只存在进程内存里」。
///
/// 真实数据（本机 data.db）：`wait_task` 13 次失败里 **9 次**是
/// 「工具结果缺失：上次任务中断（进程重启/看门狗重启）」，另有 3 次是 task_id
/// 不存在/缺失。而三份描述里当时**没有一份**提到任务表住在进程内存里——于是
/// 只能反复拿旧 id 重试，每次都必然失败。
#[test]
fn 后台任务描述必须提醒重启后task_id失效() {
    let mut checked = 0;
    for t in tools::shell_defs() {
        if !matches!(
            t.name.as_str(),
            "run_background" | "wait_task" | "get_task_output"
        ) {
            continue;
        }
        checked += 1;
        assert!(
            t.description.contains("进程内存"),
            "{} 的描述必须提醒「任务只存在进程内存里，重启后 task_id 失效」",
            t.name
        );
    }
    // 自检：正则/名字失配时下面三条都没检查，全绿是假绿
    assert_eq!(checked, 3, "应检查到 3 个后台任务工具，实际 {checked} 个");
}

/// 已删除的契约字段不得出现在**发给模型的文字**里——描述、`items` 说明、续写/追问提示。
///
/// 2026-11 删 `summary` 与 `report` 包装时，工具描述已清干净，但收尾追问仍写着
/// 「调用 finish_task 给出结论摘要」；而旧 v3 形状的报错文案不得不提 `summary`
/// （那是为了救旧调用）。所以扫描面是「模型每轮都会读到的那几段」，不含报错文案。
///
/// **扫描面必须是全部 hint 常量**：上一版只扫两个，`REASONING_ONLY_HINT` 因此带着
/// 「结论摘要」活了下来——它教模型写一个 `parse_finish` 会**硬拒**的字段，每次
/// 「只想不写」的追问都可能换来一次 `ok:false` 加一轮重写（= 一轮 LLM 请求）。
#[test]
fn 模型可见文字不得再教已删除的字段() {
    let mut texts: Vec<(String, String)> = vec![
        (
            "finish_task.description".into(),
            finish::tool_def_def().description,
        ),
        (
            "finish_task.parameters".into(),
            finish::tool_def_def().parameters.to_string(),
        ),
    ];
    // 收尾追问 / 续写提示：下一轮原样送回模型，与描述同等地位。
    //
    // 它们住在 `agent::round_support`（`pub(super)`，不对外转出）。那边已有
    // `agent::tests` 守住行为；这里只守**用词**，所以直接读源码里的常量定义。
    //
    // 新增 hint 常量时**必须**加进这张表：`HINTS` 是清单，`found` 计数保证「一个都没
    // 找到」不会静默变绿（改名 / 常量挪走都必须当场暴露）。
    const HINTS: [&str; 5] = [
        "EMPTY_ROUND_HINT",
        "FINISH_NUDGE_HINT",
        "TRUNCATION_HINT",
        "STREAM_BREAK_HINT",
        "REASONING_ONLY_HINT",
    ];
    let round_support = include_str!("../agent/round_support.rs");
    let mut found = 0;
    for name in HINTS {
        let start = round_support
            .find(&format!("const {name}: &str = \""))
            .unwrap_or_else(|| panic!("round_support 里找不到 {name} 的定义——改名要同步本用例"));
        let end = start
            + round_support[start..]
                .find(";")
                .expect("常量定义必须以 ; 结尾");
        texts.push((name.into(), round_support[start..end].to_string()));
        found += 1;
    }
    assert_eq!(found, HINTS.len(), "hint 常量一个都没扫到 = 本用例假绿");

    for (name, t) in &texts {
        for stale in ["summary", "report.blocks", "摘要"] {
            assert!(
                !t.contains(stale),
                "{name} 里还留着已删除的字段/说法 {stale:?}——模型会照着写：{t}"
            );
        }
    }
}

/// 描述里不得混进 CR：`\r` 会把一整行拆成视觉上的两行，且白占体积。
#[test]
fn 工具描述不含回车符() {
    for (name, d) in [
        ("finish_task", finish::tool_def_def()),
        ("edit_file", tools::edit::def()),
        ("search_code", tools::search::def()),
    ] {
        assert!(
            !d.description.contains('\r'),
            "{name} 的描述里混进了 CR——多半是续行符后面直接接了 CRLF"
        );
    }
}
