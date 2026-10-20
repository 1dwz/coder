// 跨载体防复发门禁：第 4–5 轮收敛过的 4 组共享实现，副本不得长回来。
//
// 为什么单列一个文件：本仓已有的防复发断言散落在被收敛模块的测试里
// （`tool_catalog::{白名单校验与通配判定不得再长出副本}`、`catalogTab` 的 normalizeNames、
// `settingsSplit` 的旧骨架不得复活）。但那几组是同文件内自查，**跨模块**的那几组
// （routes↔routes、mcp/plugins↔tool_catalog、test_support↔三个模块）谁都没守——
// 而它们恰恰是最容易「改一处、另一处长回来」的形态：
// 副本活着不会报错，只会让两处再次漂移（本仓实测过：拒绝文案已经漂移过一次）。
//
// 判据：**读源码，断言「本地定义」不存在**。
// 与 `architectureDoc.test.mjs` / `settingsSplit.test.mjs` 同范式（静态读源断言结构）。
//
// 反向对照（已实测会红）：把任一副本塞回对应文件 → 本文件对应用例红；还原 → 绿。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const read = (rel) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('两个 admin 模块不得再持有 Target / resolve_write_target / require_cwd 的副本', () => {
  // 第 4 轮把这三件收敛到 `routes/respond.rs`。此前两处各写一份、连 impl 的三个方法
  // 都逐字相同，而拒绝文案已经开始漂移——两边测试都只断言「错误里有 scope 三个字母」。
  for (const rel of [
    '../../crates/app/src/routes/agents_admin.rs',
    '../../crates/app/src/routes/modes_admin.rs',
  ]) {
    const src = read(rel)
    for (const local of [
      'enum Target {',
      'fn resolve_write_target(',
      'fn require_cwd(',
      'fn resolve_target(',
    ]) {
      assert.ok(
        !src.includes(local),
        `${rel} 里又出现了本地方案 ${local}——判据已收敛到 routes/respond.rs，请改调它`,
      )
    }
    // 正面对照：必须真的在用共享实现（否则「本地没有」也可能是因为功能被删了）
    assert.match(src, /use super::respond::\{[^}]*Target[^}]*\}/, `${rel} 必须导入共享的 Target`)
    assert.match(src, /resolve_write_target\(/, `${rel} 必须调用共享的 resolve_write_target`)
  }
})

t('mcp / plugins 不得再持有 split_full_name 的本地实现', () => {
  // 第 4 轮收敛到 `tool_catalog::split_external_full_name`。
  for (const rel of ['../../crates/app/src/mcp/mod.rs', '../../crates/app/src/plugins/mod.rs']) {
    const src = read(rel)
    assert.ok(
      !/fn split_full_name\(full: &str\) -> Option<\(String, String\)> \{\s*\n\s*let rest = full\.strip_prefix/
        .test(src),
      `${rel} 里的 split_full_name 又变回了本地实现——应转调 tool_catalog::split_external_full_name`,
    )
    assert.match(
      src,
      /crate::tool_catalog::split_external_full_name\(/,
      `${rel} 必须调用共享的 split_external_full_name`,
    )
  }
  // 共享实现必须还在（否则上面两条会因「压根没有这个函数」而失去意义）
  const cat = read('../../crates/app/src/tool_catalog.rs')
  assert.match(cat, /pub fn split_external_full_name\(/, 'tool_catalog 必须仍提供共享实现')
})

t('三个模块的测试夹具不得再各写一份 with_data_dir 的完整实现', () => {
  // 第 2 轮把「建目录 + 钉变量 + 记录旧值 + 清理」收敛到
  // `test_support::{with_temp_data_dir, pin_data_dir_at}`；
  // 三处只保留**薄包装**（调用点零改动）。判据是「不得再出现手写的 env 读写序列」。
  const HANDWRITTEN = [
    /let _guard = crate::paths::ENV_LOCK[\s\S]{0,200}?std::env::set_var\("CODER_DATA_DIR"/,
    /std::env::temp_dir\(\)\.join\(format!\(\s*\n?\s*"coder-(commands|speckit)-test-/,
  ]
  for (const rel of [
    '../../crates/app/src/commands.rs',
    '../../crates/app/src/spec_kit.rs',
    '../../crates/app/src/identity.rs',
  ]) {
    const src = read(rel)
    for (const re of HANDWRITTEN) {
      assert.ok(
        !re.test(src),
        `${rel} 的测试夹具又手写了完整实现——应转调 test_support::{with_temp_data_dir, pin_data_dir_at}`,
      )
    }
  }
  // 共享实现必须还在，且三处都在用
  const ts = read('../../crates/app/src/test_support.rs')
  assert.match(ts, /pub fn with_temp_data_dir\s*[<(]/, 'test_support 必须仍提供 with_temp_data_dir')
  assert.match(ts, /pub fn pin_data_dir_at\s*\(/, 'test_support 必须仍提供 pin_data_dir_at')
  for (const [rel, fn] of [
    ['../../crates/app/src/commands.rs', 'with_temp_data_dir'],
    ['../../crates/app/src/spec_kit.rs', 'with_temp_data_dir'],
    ['../../crates/app/src/identity.rs', 'pin_data_dir_at'],
  ]) {
    assert.match(read(rel), new RegExp(`crate::test_support::${fn}\\(`), `${rel} 必须调用 ${fn}`)
  }
})

t('前端两个测试文件不得再各写一份 test() 执行器', () => {
  // 第 4 轮把 finishCard / markdownCache 的本地 `function test(...)` 并入 runCases。
  for (const rel of ['./finishCard.test.mjs', './markdownCache.test.mjs']) {
    const src = read(rel)
    assert.ok(
      !/^function test\(name, fn\) \{/m.test(src),
      `${rel} 里又出现了本地 test() 执行器——应改用 testRunner.mjs 的 runCases`,
    )
    assert.match(src, /import \{ runCases \} from '\.\/testRunner\.mjs'/, `${rel} 必须导入 runCases`)
    assert.match(src, /await runCases\(cases\)/, `${rel} 必须以 runCases(cases) 收尾`)
  }
})

t('MCP / 插件的操作 handler 只能住在 useMcpPlugins.js，不得长回 App.jsx', () => {
  // 2026-10-20 把这 8 个 handler 从 App.jsx 抽进 useMcpPlugins.js。
  // 副本长回来的后果不是行数变多，而是「改完要同时刷新清单与工具列表」这条口径
  // 重新分成两处——两处必然漂移，漂移的症状是静默的（设置页说已连上、模型手上没工具）。
  // 判据只看**定义**：`function <名>(` 与 `const <名> =` 都算副本；调用/传参不算。
  const APP = read('./App.jsx')
  for (const name of [
    'mcpOp', 'toggleMcpEnabled', 'pluginOp', 'togglePluginEnabled',
    'savePlugin', 'deletePlugin', 'startAddPlugin',
  ]) {
    assert.ok(
      !new RegExp(`function ${name}\\(`).test(APP) && !new RegExp(`const ${name} =`).test(APP),
      `App.jsx 里又定义了 ${name}——它应留在 useMcpPlugins.js（宿主只解构使用）`,
    )
    assert.match(
      APP, new RegExp(`\\b${name}\\b`),
      `App.jsx 里没有用到 ${name}——抽走后没人接，等于功能被切断`,
    )
  }
  // 反向的一半：hook 必须真的被调用（防止「文件存在但没人用」这种假完成）。
  assert.match(APP, /useMcpPlugins\(\{/, 'App.jsx 必须调用 useMcpPlugins')
})

t('声音/通知开关的状态簇只住 useSoundNotify.js，不得长回 App.jsx', () => {
  // 2026-10-20 把 3 个 useState + soundOnRef + 2 个 toggle + 音频解锁 effect
  // 从 App.jsx 抽进 useSoundNotify.js。副本长回来的后果不是行数变多，而是
  // 「两个开关的默认值方向相反」（通知默认关 / 提示音默认开，且持久化写法也相反）
  // 这条口径重新分成两处——两处必然漂移，而漂移后页面看着完全正常。
  // 判据只看**定义**：useState / function 声明都算副本；解构与调用不算。
  const APP = read('./App.jsx')
  for (const name of ['desktopNotify', 'notifyPerm', 'soundOn']) {
    assert.ok(
      !new RegExp(`const \\[${name},\\s*set`).test(APP),
      `App.jsx 里又定义了 ${name} 的 useState——它应留在 useSoundNotify.js（宿主只解构）`,
    )
  }
  for (const name of ['toggleSound', 'toggleDesktopNotify']) {
    assert.ok(
      !new RegExp(`function ${name}\\(`).test(APP),
      `App.jsx 里又定义了 ${name}——它应留在 useSoundNotify.js`,
    )
    assert.match(APP, new RegExp(`\\b${name}\\b`), `App.jsx 没有用到 ${name}——抽走后没人接（开关会从界面消失）`)
  }
  assert.ok(
    !/const soundOnRef = useRef\(/.test(APP),
    'soundOnRef 应住 useSoundNotify.js（渲染期同步赋值那条纪律只该有一处实现）',
  )
  assert.match(APP, /useSoundNotify\(/, 'App.jsx 必须调用 useSoundNotify')
})

await runCases(cases)
