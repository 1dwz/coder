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
    let tests = include_str!("../tests.rs");
    assert!(
        tests.contains("heal_orphan_tool_calls(")
            && tests.contains("hoist_tool_block_interlopers("),
        "既有回归用例必须仍覆盖这两条（搬走后测试也得跟上）"
    );
}
