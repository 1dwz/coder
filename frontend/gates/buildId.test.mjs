// 门禁：`CODER_BUILD` 必须跟着**工作树**变，而不只是跟着提交变。
//
// # 为什么需要这条（2026-10-31 实测缺陷）
//
// ADR-19 的判据是「后端 `/api/health.frontend_build` 与前端 bundle 里的 `__BUILD__`
// 是同一个值」，不等就提示「新版本已部署 · 刷新」。
//
// 但两侧算值的时机不同：
// - **前端**：`vite.config.ts::buildId()` 每次构建**现算** → `sha+dirty`；
// - **后端**：`build.rs` 写进编译期常量 → 只要 build script 不重跑，它就是上次编译时的值。
//
// `build.rs` 原先只对 `.git/{HEAD,logs/HEAD,index,<branch-ref>}` 发 `rerun-if-changed`。
// 「改了源码但没提交」不改 `.git/` 下任何文件 → build script 不重跑 → 后端嵌旧 `sha`
// （**没有** `+dirty`），前端却是 `sha+dirty` → 两者永久不等，提示消不掉。
// 实测读数：二进制里同时存在 `61933d6+dirty`（bundle）与 `61933d6`（`CODER_BUILD`）。
//
// 修法：对 `git ls-files` 的每个已跟踪文件补发 `rerun-if-changed`。
//
// # 这条门禁守什么
//
// 只看 `build.rs` 源码里那两条判据还在（静态读源码，不跑 cargo）：
// ① 有 `ls-files` 的 `rerun-if-changed` 循环；
// ② 该循环用的是**相对当前目录**的路径（`{f}`），**没有** `../../` 前缀——
//    后者会让 225 条路径全部指向不存在的文件，cargo 静默忽略，缺陷原样保留且无报错。
//
// 反向对照：把 `rerun-if-changed={f}` 改成 `rerun-if-changed=../../{f}` → ② 变红；
// 整个 `ls-files` 循环删掉 → ①② 一起变红。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

/** `crates/app/build.rs`（`frontend/gates/` 往上是仓库根）。 */
const SRC = new URL('../../crates/app/build.rs', import.meta.url)

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 读 build.rs，并剥掉 `//` 行注释（注释里提到这些字样不能算证据）。 */
function readBuildRs() {
  const raw = readFileSync(SRC, 'utf8')
  return raw
    .split('\n')
    .map((l) => {
      const i = l.indexOf('//')
      return i >= 0 ? l.slice(0, i) : l
    })
    .join('\n')
}

t('build.rs 对已跟踪源码发 rerun-if-changed（否则「改了没提交」不刷新 CODER_BUILD）', () => {
  const src = readBuildRs()
  assert.match(
    src,
    /git\(&\["ls-files"\]\)/,
    'build.rs 必须调 `git ls-files`：只盯 .git 元数据时，工作树改了但没提交 → ' +
      'CODER_BUILD 不刷新（仍是旧 sha、无 +dirty），而前端现算 sha+dirty → ' +
      '两端永久不等，界面永远提示「新版本已部署」。',
  )
  assert.match(
    src,
    /rerun-if-changed=\{f\}/,
    '必须对 ls-files 的结果逐个发 `cargo:rerun-if-changed={f}`（否则路径写死了不随文件增减）',
  )
})

t('ls-files 的路径不加 ../../ 前缀（子目录下输出是相对当前目录）', () => {
  const src = readBuildRs()
  // 允许出现 `../../.git/...`（那是相对仓库根的 git 元数据），
  // 但不允许 `rerun-if-changed=../../{}`——那会把工作树文件路径算错。
  assert.doesNotMatch(
    src,
    /rerun-if-changed=\.\.\/\.\.\/\{f\}/,
    '`git ls-files` 在子目录（build.rs 的 cwd 是 crates/app）输出的是**相对当前目录**的路径。' +
      '加 `../../` 前缀会让全部路径指向不存在的文件，cargo 静默忽略 —— ' +
      '缺陷原样保留且没有任何报错。',
  )
})

t('git 元数据路径由 git 解析（worktree 下 .git 是文件，硬编码全部落空）', () => {
  const src = readBuildRs()
  assert.match(
    src,
    /"--git-path"/,
    'HEAD / 分支 ref 必须用 `git rev-parse --git-path` 解析：`git worktree` 的 .git 是文件，' +
      '硬编码 ../../.git 全部不存在 → 提交后 build script 不重跑，CODER_BUILD 永久落后。',
  )
  assert.doesNotMatch(
    src,
    /"\.\.\/\.\.\/\.git\//,
    '不得硬编码 ../../.git/...（只在普通工作树成立，worktree 里会让监听静默失效）',
  )
})

t('自检：确实读到了 build.rs（改文件名后本门禁不得静默变绿）', () => {
  const src = readBuildRs()
  assert.ok(src.length > 500, `build.rs 只读到 ${src.length} 字符——路径变了，本门禁已失联`)
  assert.match(src, /cargo:rustc-env=CODER_BUILD=/, 'build.rs 必须仍写 CODER_BUILD')
})

await runCases(cases)
