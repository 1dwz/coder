//! 工具描述里必须说清「必填项在哪」——这是 45% finish_task 失败率换来的教训。
//!
//! 真实数据（本机 data.db，2065 条 tool 行）：
//! - finish_task 20 次调用 10 次失败，全是必填项漏写 / 放错层级（summary / status / blocks）；
//! - edit_file 只传 path 会撞「缺少 edits 或 old_string」，而 schema 的 required 只有 path；
//! - search_code 的 required 是空数组，只传 path 会撞「缺少 pattern」。
//!
//! 共同形态：**schema 允许的输入组合里，有一半是必然失败的**，而描述没说。
//! 所以每个描述都必须显式写出「必填项 + 至少给一个的组合」，否则模型只能靠试错。
use crate::finish;
use crate::tools;

#[test]
fn 描述必须点明必填项与至少给一个的组合() {
    // finish_task：两项必填都在外层，且明确「没有 summary」（线上 5/11 失败源于层级/漏写）
    let f = finish::tool_def();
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

/// 描述里不得混进 CR：`\\r` 会把一整行拆成视觉上的两行，且白占体积。
#[test]
fn 工具描述不含回车符() {
    for (name, d) in [
        ("finish_task", finish::tool_def()),
        ("edit_file", tools::edit::def()),
        ("search_code", tools::search::def()),
    ] {
        assert!(
            !d.description.contains('\r'),
            "{name} 的描述里混进了 CR——多半是续行符后面直接接了 CRLF"
        );
    }
}
