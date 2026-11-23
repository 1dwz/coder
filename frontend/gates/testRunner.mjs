// 前端用例执行器（**唯一实现**）。
//
// 为什么需要它：`src/*.test.mjs` 里曾有 38 个文件各抄一份逐字相同的收尾样板——
//   let failed = 0
//   for (const [name, fn] of cases) { try { fn() … } catch (e) { … } }
//   console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
//   process.exit(failed ? 1 : 0)
// 合计约 530 行恒等副本（`dupfind -MinLines 12` 里占两组、共 25 个重复块）。
// 副本之间已经开始漂移，其中一处是**真缺陷**：
//   - 失败行前缀两版不同（`FAIL  ${name}` 27 份 vs `  FAIL ${name}` 11 份）；
//   - `modeEditor.test.mjs` 写的是 `` `FAIL  ${name}\\n      ${e.message}` `` —— 双反斜杠，
//     于是失败信息里的换行变成了字面量 `\n`（整段挤在一行里）；
//   - 一部分文件用 `process.exit`，另一部分靠 `process.exitCode`。
//
// 用法（测试文件末尾一行）：
//   await runCases(cases)
//
// 为什么是 `await`：单元用例与端到端用例（`fn` 返回 Promise）共用同一个执行器，
// 同步用例被 `await` 包一层没有额外语义（返回值不是 promise 时立即继续）。
// 曾分裂成 `fn()` / `await fn()` 两版，那正是上面那批漂移的来源。
//
// 为什么末尾 `process.exit`：失败必须让 `npm test` 的退出码非零（那是门禁看的东西）；
// 显式 exit 还顺带掐掉用例里泄漏的定时器——否则最后一个用例挂住不动时，
// `npm test` 会一直不返回（历史上出现过）。**因此本调用必须是文件最后一条语句**：
// 它之后的用例注册永不执行。
//
// 这条约束由 `gateInventory.test.mjs::每个门禁都真的调用 runCases，且它是最后一条语句`
// 把守（2026-11-24 补的）。此前这里写的是「`check-imports.mjs` 有一条静态检查」，
// 而那两个脚本（`check-imports` / `check-unused-imports`）**早已不在磁盘上**，
// 也没有任何地方调用——注释在指一件不存在的事，于是这条约束实际上无人把守。
// 我自己就在补 `fileSize` 门禁时把 `runCases` 一起截断过，退出码照样是 0。
export async function runCases(cases) {
  let failed = 0
  for (const [name, fn] of cases) {
    try {
      await fn()
      console.log(`  ok  ${name}`)
    } catch (e) {
      failed++
      console.error(`FAIL  ${name}\n      ${e.message}`)
    }
  }
  console.log(failed ? `\n${failed} 个用例失败` : `\n全部 ${cases.length} 个用例通过`)
  process.exit(failed ? 1 : 0)
}
