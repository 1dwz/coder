/// 防复发：这四条实现必须留在本模块，`agent/mod.rs` 不得再长出本地副本。
///
/// 判据沿用 `tool_catalog.rs` 的同一手法（`include_str!` 读源码 + 断言定义不存在）。
#[test]
fn 实现不得在_agent_里长出副本() {
    let agent = include_str!("../mod.rs");
    for f in [
        "fn hoist_tool_block_interlopers(",
        "fn heal_orphan_tool_calls(",
        "fn splice_placeholders(",
        "fn build_placeholders(",
    ] {
        assert!(
            !agent.contains(f),
            "agent/mod.rs 里又出现了本地方案 {f} —— 它只该有一处实现（本文件）"
        );
    }
    // 正向：调用点与既有测试都必须真的走新模块
    assert!(
        agent.contains("use tool_calls::{heal_orphan_tool_calls, hoist_tool_block_interlopers};"),
        "agent/mod.rs 必须从新模块导入（只抽出不接线 = 白抽）"
    );
    let tests = agent_test_corpus();
    assert!(
        tests.contains("heal_orphan_tool_calls(")
            && tests.contains("hoist_tool_block_interlopers("),
        "既有回归用例必须仍覆盖这两条（搬走后测试也得跟上）"
    );
}

/// `agent/tests.rs` 与它 `tests/` 下所有分片的源码合集。
///
/// 为什么不在 `include_str!` 里写死分片清单（2026-12 切分 `agent/tests.rs` 时踩到）：
/// 切分把这两个调用搬进了 `tests/unit.rs`，而原判据只读 `tests.rs` —— 断言立刻失败，
/// 读起来像「用例被删了」。写死清单是同一个坑的下一形态：以后再切一片，忘了加一行就
/// **静默**退化成只扫一部分。按目录实况收集，扫描面就不会落后于目录布局。
fn agent_test_corpus() -> String {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/engine/agent");
    let mut corpus = std::fs::read_to_string(dir.join("tests.rs")).unwrap_or_default();
    let shards = dir.join("tests");
    let mut names: Vec<_> = std::fs::read_dir(&shards)
        .map(|it| {
            it.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("rs"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    assert!(
        !names.is_empty(),
        "agent/tests/ 下一个分片都没读到——扫描面失联，判据会对着空串通过"
    );
    for p in names {
        corpus.push('\n');
        corpus.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
    }
    corpus
}
