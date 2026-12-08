// 门禁共用判据：**「这个 .rs 文件是测试，不算生产代码」只许有一处实现**。
//
// 为什么抽出来：`archEdges.test.mjs`（依赖方向）与 `dbWriteDiscipline.test.mjs`
// （不得吞掉 DB 写失败）各自写过一遍同样的正则，而两处的排除清单都会随目录结构漂移——
// 2026-12 把 `db/tests.rs` 切成 `db/tests/` 目录之后，两份清单同时失配：测试夹具里的
// `crate::rules::rel_path` 被当成 `db -> rules` 反向依赖，测试夹具里的 `let _ =`
// 被当成生产代码吞错。两处各改一遍就会再漂一次。
//
// 新目录若整份都是测试，加在这里（并写明为什么它只能当测试夹具）：
// - `routes/tests/`：路由用例（含夹具 crate 构造）。
// - `db/tests/`：数据层用例（夹具大量使用临时目录清理与 `let _ =`）。
// - `subagent/tests/`：队友用例（2026-12 从单文件按关心点分片而来；夹具同样用 `let _ =`
//   清理临时目录，且跨模块调用 `tool_assembly` / `agent`，那两条边不是生产依赖）。

import path from 'node:path'

/**
 * 相对 `crates/app/src` 的路径 → 是不是测试产物。
 *
 * @param {string} rel 相对路径，正斜杠分隔
 */
export function isTestFile(rel) {
  return (
    /(^|\/)(tests\.rs|test_support\.rs|[^/]*_tests\.rs)$/.test(rel) ||
    // `subagent/tests/`：队友用例（分片按关心点切，夹具用 `let _ =` 清理临时目录）。
    rel.startsWith('routes/tests/') ||
    rel.startsWith('db/tests/') ||
    rel.startsWith('subagent/tests/')
  )
}

/**
 * 绝对路径 → 相对 `SRC_DIR` 的正斜杠路径（Windows 上是反斜杠，统一后再判）。
 *
 * @param {string} srcDir
 * @param {string} abs
 */
export function relOf(srcDir, abs) {
  return path.relative(srcDir, abs).split(path.sep).join('/')
}
