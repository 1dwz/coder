use super::*;

/// 测试隔离：本模块经 `paths::data_dir()` 读全局层。实现收敛到
/// [`crate::test_support::with_temp_data_dir`]（建目录 + 钉变量 + 清理一处完成）。
fn with_data_dir<T>(f: impl FnOnce(&Path) -> T) -> T {
    crate::test_support::with_temp_data_dir("commands", f)
}

/// 在已 pin 的数据目录里写一条全局层命令（`<数据目录>/commands/<name>.md`）。
fn write_global(name: &str, front: &str, body: &str) {
    let g = global_dir();
    std::fs::create_dir_all(&g).unwrap();
    std::fs::write(
        g.join(format!("{name}.md")),
        format!("---\n{front}\n---\n{body}\n"),
    )
    .unwrap();
}

/// 层叠：项目级覆盖全局；坏文件逐项跳过。
#[test]
fn 项目级覆盖全局且坏文件跳过() {
    with_data_dir(|_| {
        let cwd = crate::test_support::fresh_temp_dir("commands-ws");
        let ws = cwd.to_string_lossy().to_string();

        // 基线：没有命令文件时清单为空（宿主不再内置命令）。
        assert!(collect(&ws).is_empty(), "空数据目录/空工作区不应有命令");

        // 全局层放两份。
        write_global(
            "demo",
            "name: demo\ndescription: 全局说明\nwhen: 全局触发",
            "全局正文",
        );
        write_global(
            "only-global",
            "description: 只有全局有\nwhen: 任何时候",
            "全局独有正文",
        );
        let after_global = collect(&ws);
        let demo = after_global.iter().find(|c| c.name == "demo").unwrap();
        assert_eq!(demo.description, "全局说明");
        assert_eq!(demo.body, "全局正文");
        assert!(!demo.builtin, "磁盘命令不是内置");
        assert!(after_global.iter().any(|c| c.name == "only-global"));

        // 项目级再覆盖一次，并放一个坏文件（缺正文）验证逐项跳过。
        let p = project_dir(&ws).unwrap();
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(
            p.join("demo.md"),
            "---\ndescription: 项目级说明\nwhen: 项目级触发\n---\n项目正文\n",
        )
        .unwrap();
        std::fs::write(p.join("broken.md"), "---\ndescription: 没有正文\n---\n").unwrap();
        let after_project = collect(&ws);
        let demo = after_project.iter().find(|c| c.name == "demo").unwrap();
        assert_eq!(demo.description, "项目级说明", "项目级应覆盖全局");
        assert_eq!(demo.body, "项目正文");
        assert!(
            !after_project.iter().any(|c| c.name == "broken"),
            "缺正文的命令应被跳过，而不是让整个清单消失"
        );
        // 项目级这一层只放了「一份同名覆盖 + 一份坏文件」，因此条数应与全局层相同：
        // 覆盖不新增条目，坏文件被跳过。多一条或少一条都说明覆盖/跳过语义错了。
        assert_eq!(
            after_project.len(),
            after_global.len(),
            "项目级只覆盖与跳过，不应改变条数"
        );

        let _ = std::fs::remove_dir_all(&cwd);
    });
}

/// 清单段：每条都要带上 `when`（这是主动路由的唯一依据），并给出两条入口。
#[test]
fn 清单段必须带触发条件与两条入口() {
    with_data_dir(|_| {
        let cwd = crate::test_support::fresh_temp_dir("commands-catalog");
        let ws = cwd.to_string_lossy().to_string();
        write_global(
            "demo",
            "description: 演示流程\nwhen: 用户说要做某件多步的事",
            "演示正文",
        );
        let list = collect(&ws);
        assert!(!list.is_empty(), "前置条件：应能发现全局层命令");
        let text = catalog_text(&list);
        assert!(text.contains("use_command"), "要给出模型的入口: {text}");
        assert!(
            text.contains("/命令名") || text.contains('/'),
            "要给出人的入口"
        );
        assert!(
            text.contains("不要等用户输入斜杠"),
            "要点明「主动」: {text}"
        );
        for c in &list {
            assert!(text.contains(&c.name), "清单缺 {}: {text}", c.name);
            assert!(
                text.contains(&c.when),
                "清单缺 {} 的触发条件（没有它就无法主动路由）",
                c.name
            );
        }
        assert_eq!(catalog_text(&[]), "", "空清单不产生段文");
        let _ = std::fs::remove_dir_all(&cwd);
    });
}

/// 注入判据挂在指令模板上：引用即注入，不引用即不注入。
///
/// 两条入口（角色正文 / `.coder/append_system.md` 追加段）由装配路径拼成一份
/// 未渲染的指令模板再进本判据；拼没拼上由 `engine::agent` 的装配用例守。
/// 反向对照：把 `wanted_in_context` 改成恒 `false` → 第一条断言红。
#[test]
fn 注入判据看指令模板() {
    assert!(wanted_in_context("命中触发条件时先 use_command 读取指引"));
    assert!(!wanted_in_context("你是一名只读模式智能体，只查证不改动"));
    // 内置 Default 是外部正文的原文，不提命令机制——清单段因此不注入默认身份。
    assert!(
        !wanted_in_context(crate::prompt::builtin::DEFAULT_ROLE),
        "内置 Default 没提命令机制，不得注入命令清单段"
    );
}
