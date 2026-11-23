use super::*;

fn def(name: &str) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: "d".into(),
        parameters: serde_json::json!({"type": "object", "properties": {}}),
    }
}

#[test]
fn 注册后可见_注销后不可见() {
    let r = ToolRegistry::new(vec![def("read_file")]);
    // 「有没有被占用」现在统一走 `source_of().is_some()`（`contains` 已随 TOCTOU 缺陷删除）
    assert!(r.source_of("probe").is_none());
    r.register_dynamic(def("probe").clone()).unwrap();
    assert!(r.source_of("probe").is_some());
    assert!(r.is_dynamic("probe"));
    assert_eq!(r.dynamic_names(), vec!["probe".to_string()]);
    assert_eq!(r.all_defs().len(), 2);
    assert!(r.unregister_dynamic("probe"));
    assert!(r.source_of("probe").is_none());
    assert!(!r.unregister_dynamic("probe"));
}

#[test]
fn 内置工具不可被注销也不可被覆盖() {
    let r = ToolRegistry::new(vec![def("read_file")]);
    assert!(!r.unregister_dynamic("read_file"));
    let err = r.register_dynamic(def("read_file")).unwrap_err();
    assert!(err.contains("已被占用"), "{err}");
}

#[test]
fn 保留前缀与协议工具与非法名被拒() {
    let r = ToolRegistry::new(vec![]);
    assert!(r.register_dynamic(def("mcp__x__y")).is_err());
    assert!(r.register_dynamic(def("ex__p__t")).is_err());
    assert!(r.register_dynamic(def("finish_task")).is_err());
    assert!(r.register_dynamic(def("")).is_err());
    assert!(r.register_dynamic(def("has space")).is_err());
    assert!(r.register_dynamic(def("OK_name-1")).is_ok());
}

#[test]
fn 动态工具数量有上限() {
    let r = ToolRegistry::new(vec![]);
    for i in 0..MAX_DYNAMIC_TOOLS {
        r.register_dynamic(def(&format!("t{i}"))).unwrap();
    }
    assert!(r.register_dynamic(def("overflow")).is_err());
}

/// **结构判据**：`register_dynamic` 的查重与写入必须在同一个临界区。
///
/// 为什么不用并发用例守这一条（实测结论，别再改回去）：探针跑同名并发注册
/// 500 轮，命中率是 2/4 线程 **0%**、8 线程 **0.2%**、16~32 线程 **0.6%**。
/// 一个 8 线程 × 20 轮的用例撞上缺陷的概率只有约 4%——**99.6% 的时间它给出假绿**。
/// 依赖概率的护栏对「窗口极窄但后果是全线 400」的缺陷没有意义。
///
/// 所以判据改成**读源码看结构**：函数体里 `contains(` 不得出现在 `lock()` 之前
/// 以「先判后写」的形态。具体地——
/// ① 函数体里必须只有**一处** `self.dynamic` 的取锁（一处 = 判与写共用一个临界区）；
/// ② 不得调用 `self.contains(`（那个封装读完即释放，天然引入 TOCTOU）。
///
/// 反向对照（实测）：把实现改回「先 contains 后 lock」→ 本用例红并点名原因。
#[test]
fn register_dynamic_查重必须在写入的同一临界区内() {
    const SRC: &str = include_str!("../registry.rs");
    // 取函数体：从 `pub fn register_dynamic` 起，到下一个顶格 `    }` 为止。
    let start = SRC
        .find("pub fn register_dynamic")
        .expect("找不到 register_dynamic —— 实现被改名了？同步改本用例");
    let rest = &SRC[start..];
    let end = rest.find("\n    }\n").map(|i| i + 6).unwrap_or(rest.len());
    let body = &rest[..end];

    // ① 先断言确实取到了函数体，否则下面的循环/计数会零次通过（假绿的经典形态）。
    assert!(
        body.len() > 200 && body.contains("d.push("),
        "抓到的函数体不像 register_dynamic（长度 {}）——切片判据失效，本用例会空转",
        body.len()
    );

    let lock_count = body.matches(".dynamic\n").count() + body.matches(".dynamic.").count();
    assert_eq!(
        lock_count, 1,
        "register_dynamic 里出现了 {lock_count} 处 `.dynamic` 访问（必须恰好 1 处）。\n\
         两处意味着「查重」与「写入」各取一次锁 —— 中间那个窗口允许两个并发注册\n\
         同时通过查重，把同一个名字写两遍；重名的 function.name 会让上游对之后\n\
         每一次请求回 400。"
    );

    assert!(
        !body.contains("self.contains("),
        "register_dynamic 不得调用 self.contains()：它在内部取锁、读完即释放，\n\
         天然把「判」与「写」拆成两个临界区（TOCTOU）。查重必须在已持有的\n\
         动态锁上直接遍历。"
    );

    // 正面对照：必须真的持锁并且真的在锁内判重（否则「什么都不写」也能过上面两条）。
    assert!(
        body.contains(".lock()"),
        "register_dynamic 必须自己取锁（否则上面两条会因「没有动态访问」而空转通过）"
    );
    assert!(
        body.contains("d.iter().any("),
        "register_dynamic 必须在已持有的锁上遍历判重（`d.iter().any(...)`）"
    );
}

/// **并发兜底**：同名并发注册最终只能留下一个。
///
/// ⚠️ 这条**不是**主要护栏（它抓不住缺陷，见上一条用例的实测命中率）。
/// 它守的是「修复之后结构没退化」这一层的不变量：最终状态里名字恰好出现一次。
/// 真正的判据是同文件的 `register_dynamic_查重必须在写入的同一临界区内`。
///
/// 保留它的理由：结构判据只读一个函数；若将来有人把查重挪进辅助函数、
/// 而该辅助函数又被正确地在锁内调用，结构判据可能误报或漏报，
/// 这条并发用例至少能证明「端到端行为仍然正确」。
#[test]
fn 并发注册同名工具只能成功一个() {
    // 轮数 > 1：单轮可能因调度不命中而碰巧正确，多轮把窗口撞出来。
    // 这个窗口很小（两次取锁之间），所以用足够多的线程同时起跑。
    for round in 0..20 {
        let r = std::sync::Arc::new(ToolRegistry::new(vec![]));
        let n = 8;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
        let mut hs = Vec::new();
        for _ in 0..n {
            let r = std::sync::Arc::clone(&r);
            let b = std::sync::Arc::clone(&barrier);
            hs.push(std::thread::spawn(move || {
                b.wait(); // 同时起跑，最大化撞进窗口的概率
                r.register_dynamic(def("race"))
            }));
        }
        let results: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        let ok = results.iter().filter(|x| x.is_ok()).count();

        let names = r.dynamic_names();
        let occurrences = names.iter().filter(|n| *n == "race").count();
        assert_eq!(
            occurrences, 1,
            "第 {round} 轮：动态工具名 `race` 出现了 {occurrences} 次（必须恰好 1 次）。\
             这说明查重与写入不在同一个临界区（TOCTOU）——注册成功 {ok} 个。\
             重名会让 all_defs() 下发重复的 function.name，上游按 400 拒收，\
             之后每次请求都失败。"
        );
        let in_defs = r.all_defs().iter().filter(|d| d.name == "race").count();
        assert_eq!(
            in_defs, 1,
            "第 {round} 轮：all_defs() 里 `race` 出现 {in_defs} 次（必须 1 次）"
        );
        assert_eq!(ok, 1, "第 {round} 轮：成功注册数 {ok}（必须恰好 1）");
    }
}
