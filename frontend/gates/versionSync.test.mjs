// 门禁：**版本号只有一个来源**（`Cargo.toml` 的 `[workspace.package].version`）。
//
// # 为什么需要这条
//
// `CHANGELOG.md` 的文件头明写「发版时改那一处，其余位置自动跟随」，而这句话此前
// **没有任何代码在执行**——`frontend/package.json` 的 `version` 是一份手写副本，
// `package-lock.json` 里还有它的第二份。三份副本必然漂移，且漂移**不报错**：
//
// 实测（2026-11-21）：把 `Cargo.toml` 与 `package.json` 改成 `2.0.0` 之后，
// `package-lock.json` 的根 `version` 仍停在 `1.0.0`。没有任何构建、测试或门禁因此变红，
// 而 `npm ci` 会拿 lock 里的版本做一致性校验，漂移到一个会红的程度只是时间问题。
//
// 这条门禁守的是「同一个事实不该有三份」，不是「三个数字要相等」——所以它查的是
// **谁在当真**：`Cargo.toml` 是权威，另外两处必须跟着它。
//
// 反向对照（2026-11-21 实测）：
// - 把 `package.json` 的 version 改成 `1.9.9` → ①② 红并点名该文件；
// - 把 `package-lock.json` 根 version 改成 `1.9.9` → 红并点名 lock；
// - 只改 `Cargo.toml`（另两处不动）→ 同上两条红（这正是新版本发布时的真实形态）。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

import { runCases } from './testRunner.mjs'

const ROOT = new URL('../../', import.meta.url)
const read = (p) => readFileSync(new URL(p, ROOT), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 从 `Cargo.toml` 的 `[workspace.package]` 段取 `version`。 */
function workspaceVersion() {
  const src = read('Cargo.toml')
  const section = src.split(/^\[/m).find((s) => s.startsWith('workspace.package]'))
  assert.ok(section, 'Cargo.toml 里找不到 [workspace.package] 段——解析漂移了')
  const m = /^version\s*=\s*"([^"]+)"/m.exec(section)
  assert.ok(m, '[workspace.package] 里没有 version 字段')
  return m[1]
}

const VERSION = workspaceVersion()

t('自检：权威版本号解析得到形如 X.Y.Z 的值', () => {
  assert.match(
    VERSION,
    /^\d+\.\d+\.\d+/,
    `从 Cargo.toml 解析出的版本号不像版本号：${JSON.stringify(VERSION)}`,
  )
})

t('frontend/package.json 的 version 与 Cargo.toml 一致', () => {
  const pkg = JSON.parse(read('frontend/package.json'))
  assert.equal(
    pkg.version,
    VERSION,
    `package.json 的 version 是手写副本，必须跟 Cargo.toml 走。\n` +
      `  Cargo.toml = ${VERSION}\n  package.json = ${pkg.version}\n` +
      `修法：把 package.json 的 version 改成 ${VERSION}（或跑 npm version 的那一步时一并改）。`,
  )
})

t('frontend/package-lock.json 的根 version 与 Cargo.toml 一致', () => {
  const lock = JSON.parse(read('frontend/package-lock.json'))
  // 根对象与 `packages[""]` 都带 version，`npm install` 会同时写这两处。
  const rootVersion = lock.version
  const pkgVersion = lock.packages?.['']?.version
  assert.equal(
    rootVersion,
    VERSION,
    `package-lock.json 顶层的 version 漂了：${rootVersion} ≠ ${VERSION}。\n` +
      `修法：把这两处一起改成 ${VERSION}（npm install 会同时写它们）。`,
  )
  assert.equal(
    pkgVersion,
    VERSION,
    `package-lock.json 的 packages[""].version 漂了：${pkgVersion} ≠ ${VERSION}。`,
  )
})

await runCases(cases)
