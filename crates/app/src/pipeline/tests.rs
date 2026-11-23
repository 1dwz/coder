use super::*;

fn existing_dir() -> String {
    std::env::temp_dir().to_string_lossy().to_string()
}

/// 一个**确定不存在**的工作区路径。
///
/// 为什么不写死 `Z:/…`：那依赖「本机没有 Z 盘」这个巧合。真存在 Z 盘时
/// `dir_exists` 返回 true，于是「工作区只读」的全部断言都会静默变成反向的空转
/// （用例还是绿，但测的是「工作区存在」）。这里在临时目录下拼一段必然不存在的路径，
/// 并当场断言它确实不存在——造错时立刻红，而不是在另一台机器上才红。
fn missing_dir() -> String {
    let p = std::env::temp_dir().join(format!(
        "__coder_pipeline_missing_{}_{}__",
        std::process::id(),
        std::thread::current()
            .name()
            .unwrap_or("t")
            .replace("::", "-")
    ));
    let _ = std::fs::remove_dir_all(&p);
    let s = p.to_string_lossy().to_string();
    assert!(
        !crate::workspaces::dir_exists(&s),
        "测试前提被破坏：{s} 居然存在，本文件全部「只读回退」断言都将失去意义"
    );
    s
}

#[test]
fn 工作区存在时默认放行一切() {
    let cwd = existing_dir();
    let p = Pipeline::new(&cwd);
    assert!(p.check("write_file", "write_file").allowed());
    assert!(p.check("run_command", "run_command").allowed());
    assert!(p.check("mcp__x__y", "mcp__x__y").allowed());
}

#[test]
fn 工作区不存在时拒绝写类但放行读类与外部工具() {
    let cwd = missing_dir();
    let p = Pipeline::new(&cwd);
    for name in MUTATING_TOOLS {
        assert!(
            !p.check(name, name).allowed(),
            "工作区不存在时必须拒绝 {name}"
        );
    }
    for name in [
        "read_file",
        "list_dir",
        "search_code",
        "todo_write",
        "finish_task",
        "ask_user_question",
        "mcp__github__search_code",
    ] {
        assert!(
            p.check(name, name).allowed(),
            "工作区只读不得误伤读类/协议/外部工具: {name}"
        );
    }
}

/// 拒绝文案必须说清是**哪一层**拦的，且点出工具名。
#[test]
fn 拒绝文案可读且含工具名() {
    let cwd = missing_dir();
    let p = Pipeline::new(&cwd);
    let reason = p.check("write_file", "write_file").reason.unwrap();
    assert!(reason.contains("write_file"), "{reason}");
    assert!(reason.contains("工作目录不存在"), "{reason}");
}

/// 反向护栏：新加内置工具时必须显式归类，否则工作区只读会悄悄放行一个写工具。
#[test]
fn 内置工具全部被显式分类() {
    let known = |n: &str| {
        matches!(
            n,
            "read_file"
                | "list_dir"
                | "search_code"
                | "write_file"
                | "edit_file"
                | "run_command"
                | "run_background"
                | "wait_task"
                | "get_task_output"
                | "kill_task"
                | "ask_user_question"
        )
    };
    for name in crate::tools::BuiltinTools::builtin_tool_names() {
        assert!(
            known(&name),
            "内置工具未归类，请补进 MUTATING_TOOLS 判据: {name}"
        );
    }
}

/// 反向护栏：**条件性追加**的工具也必须被归类。
///
/// 为什么需要单独一条（2026-11-20 实测出来的假绿）：上一条只遍历
/// `BuiltinTools::builtin_tool_names()`，而条件性追加的工具根本不在那个清单里——
/// 它们由 `tool_assembly::append_conditional_defs` 追加。把其中一个从
/// `MUTATING_TOOLS` 里删掉再跑上一条，它照样全绿，于是「漏分类即红」这句注释对
/// 一半的工具是不成立的。
///
/// 这里取 `append_conditional_defs` 的**实际产出**作事实源，不手写名字清单
/// （手写清单自己会漂，而漂掉的那一项正是没人发现的那一项）。
///
/// 判据：条件性工具里既有写类（`mcp_reconnect`）也有只读（`use_skill` /
/// `use_command` / `todo_write` / `finish_task`），所以逐项断言它**被分到了恰当
/// 的一边**，而不是只看「有没有漏判」——后者对 `mcp_reconnect` 会放过真正的写类。
#[test]
fn 条件性追加的工具也被显式分类() {
    let mut defs = Vec::new();
    // 两个清单都非空，把所有条件项都逼出来
    crate::tool_assembly::append_conditional_defs(
        &mut defs,
        &["any-skill".to_string()],
        &["any-command".to_string()],
    );

    let missing = missing_dir();
    let read_only = Pipeline::new(&missing);
    // 写类：工作区只读时必须被剔除（它连本机外部服务，能造成副作用）
    let name = "mcp_reconnect";
    assert!(
        defs.iter().any(|d| d.name == name),
        "{name} 不在条件性追加集合里，本用例对它空转: {:?}",
        defs.iter().map(|d| &d.name).collect::<Vec<_>>()
    );
    assert!(
        !read_only.check(name, name).allowed(),
        "{name} 必须在 MUTATING_TOOLS 里：工作区只读时不得下发"
    );
    // 只读：不得被只读回退误伤
    for name in ["use_skill", "use_command", "todo_write", "finish_task"] {
        assert!(
            defs.iter().any(|d| d.name == name),
            "{name} 不在条件性追加集合里，本用例对它空转: {:?}",
            defs.iter().map(|d| &d.name).collect::<Vec<_>>()
        );
        assert!(
            read_only.check(name, name).allowed(),
            "{name} 只读，不得被只读回退剔除"
        );
    }
}
