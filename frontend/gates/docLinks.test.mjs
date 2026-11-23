// 跨载体门禁：Rust 源码里 rustdoc 链接 `[`name`]` 必须指向**真实存在**的符号。
//
// 为什么需要它：删掉一个函数后，别处注释里的 `` [`旧名`] `` 会变成断链，而这类断链
// **完全静默**——编译过、测试过、clippy 过（clippy 不查 rustdoc 链接），
// 只有 `cargo doc` 才报，而本仓没有那一步。实测（2026-10-15）：第四轮把
// `resolve_target` / `validate_tools` 收敛成共享实现后，留下 3 处断链，
// 其中 `skills.rs` 里指向已删除的 `load_body`（现名 `load_body_in_scope`）那处
// 一直没被发现，是事后专门扫出来的。
//
// 判据（收紧过的，避免误报）：
//   ① 只认 `[`name`]` / `[`mod::name`]` 形态（取 `::` 最后一段）；
//   ② 该名字在**全仓任意 .rs** 里都找不到「定义」或「使用」形态才算断链；
//   ③ 于是模块路径（`crate::modes`）、enum 变体（`ModeSkills::All`）、trait 方法
//      （`Resolution::problems`）都会因名字在别处出现而被放过——它们不是断链。
//
// 反向对照（已实测）：把某处链接改成 `[`no_such_fn_xyz`]` → 本用例红；还原 → 绿。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

/** 递归收集 crates/ 下的 .rs 文件。 */
function collectRs(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name)
    if (e.isDirectory()) {
      if (e.name === 'target' || e.name === 'node_modules') continue
      collectRs(p, out)
    } else if (e.name.endsWith('.rs')) {
      out.push(p)
    }
  }
  return out
}

const RS_FILES = collectRs(path.join(ROOT, 'crates'))
const CORPUS = RS_FILES.map((f) => readFileSync(f, 'utf8')).join('\n')

const cases = []
const register = (name, fn) => cases.push([name, fn])

register('rustdoc 链接不指向已不存在的符号', () => {
  assert.ok(RS_FILES.length > 50, `扫描到的 .rs 太少（${RS_FILES.length}）——路径可能不对，判据已失联`)

  const bad = []
  for (const file of RS_FILES) {
    const src = readFileSync(file, 'utf8')
    for (const hit of src.matchAll(/\[`([A-Za-z_][\w:]*?)`\]/g)) {
      const raw = hit[1]
      const name = raw.split('::').pop()
      const defined = new RegExp(
        `\\b(?:fn|struct|enum|trait|const|static|mod|macro_rules!)\\s+${name}\\b`,
      ).test(CORPUS)
      const used = new RegExp(`\\b${name}\\s*[,{=(]`).test(CORPUS)
      if (!defined && !used) {
        const line = src.slice(0, hit.index).split('\n').length
        bad.push(`${path.relative(ROOT, file).replace(/\\/g, '/')}:${line}  [${raw}]`)
      }
    }
  }
  assert.deepEqual(
    bad,
    [],
    'rustdoc 链接指向了全仓找不到的符号——注释在指一件不存在的事，读者按名字搜不到。\n' +
      '修法：把它改成现名（搜该函数现在的落点），或删掉这处链接。\n  ' +
      bad.join('\n  '),
  )
})

await runCases(cases)
