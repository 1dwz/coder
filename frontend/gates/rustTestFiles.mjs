// 「哪个 Rust 文件算测试」的**唯一判据**。
//
// 为什么要有这个文件：同一条判据原本在两处各写一份——
// `fileSize` 用它决定「谁不受 1200 行棘轮约束」，`noBareUnwrap` 用它决定「谁可以裸 unwrap」。
// 两份口径一旦不同，就会长出「切分后测试文件被当成生产代码」这种错：
// 2026-12 把 `agent/tests.rs` 切成 `agent/tests/*.rs` 时，两个门禁同时红，
// 而它们各自的错法不一样（一个说过 1200 行、一个说生产路径有裸 unwrap）——
// 读起来像两个不相干的缺陷，改起来要改两处。
//
// 判据有两条腿，缺一条就漏一类：
// **文件名**含 `test`（`tests.rs` / `test_support.rs` / `*_tests.rs` / `tests_flow.rs`——本仓
// 命名不统一，只列前几种会漏掉最后那种），或**位于 `<模块>/tests/` 目录**（按关心点切
// 测试文件的标准落点，文件名往往叫 `unit.rs` / `carry.rs` 这类不含 test 的名字）。
import path from 'node:path'

/**
 * `rel` 是**相对仓库根或相对 `crates/app/src`** 的正斜杠路径，两者都认
 * （本判据只看文件名与是否处在 `tests/` 目录下）。
 */
export function isRustTestRel(rel) {
  const norm = rel.replace(/\\/g, '/')
  if (/test/i.test(path.basename(norm))) return true
  return /(^|\/)tests\//.test(norm)
}
