// 超长生产函数的**台账门禁**：清单里的每一项都必须有「保留理由」，且不许悄悄长出新的。
//
// 背景（2026-10-20 实测）：上一轮把「>150 行的生产函数」记成 4 处，其中
// `spec_kit.rs` 那处 764 行其实是 `mod tests` 里的 `#[test]`（不是生产代码），
// `routes/mod.rs::router` 是 68 条 `.route()` 声明。**读数错了，结论就会跟着错**
// （照着错清单去拆测试、去拆声明表，纯属白干还增加风险）。
//
// 因此这里做两件事：
//  ① 精确统计**生产代码**（排除 `tests.rs`、排除 `#[cfg(test)]` / `mod tests` 块）里
//     超过阈值的函数，逐个断言它在 ALLOWED 里有登记；
//  ② 登记项必须带**保留理由**（不能空写），且理由是「为什么拆了更差」，不是「懒得拆」。
//
// 反向对照（已实测会红）：
//  - 把 ALLOWED 里某项删掉 → 红并点名该函数（说明它「超长但无结论」）；
//  - 新增一个 >150 行的生产函数且不登记 → 红；
//  - 把登记理由写成空串 → 红。
//
// 统计口径与 `.coder/memory/代码质量基线.md` 的「超长函数」段一致，改阈值时两处同步。
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'

const SRC = fileURLToPath(new URL('../../crates/app/src', import.meta.url))
const LINE_LIMIT = 150

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 已判定「保留、不拆」的超长生产函数 → 理由。键 = `<相对路径>::<函数名>`。 */
const ALLOWED = new Map([
  [
    'tools/edit/mod.rs::apply_file',
    '单文件编辑的完整闭环（读→解码→定位→冲突检测→序列化），24 条测试逐分支覆盖，' +
      '其中两条钉的是修过的线上 panic（CRLF 长度按归一化算、重叠编辑拒绝）。' +
      '按阶段拆成 3~4 个函数后，共享的 5 个中间量（d/base/replacements/lines/applied/failed）' +
      '要么塞进结构体（多一层间接），要么当参数穿 4 层，出错面反而变大。保留。',
  ],
  [
    'health/mod.rs::snapshot',
    '纯读数聚合：顺序取 12 组读数 + 一个 json! 收尾，**没有任何业务分支可拆**。' +
      '拆成子函数只是把「按顺序读 12 行」变成「跳两次才看全」，而这条路径的价值恰恰是' +
      '一眼看清「哪些读数参与 status 判定」。保留。',
  ],
])

/** 递归收集 `.rs` 文件（排除 `tests.rs` 与 target）。 */
function rsFiles(dir) {
  const out = []
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) {
      out.push(...rsFiles(p))
    } else if (name.endsWith('.rs') && name !== 'tests.rs') {
      out.push(p)
    }
  }
  return out
}

/** 找生产代码里所有 > LINE_LIMIT 行的函数：`[{ key, lines }]`。 */
function longFunctions() {
  const found = []
  for (const abs of rsFiles(SRC)) {
    const rel = abs.slice(SRC.length + 1).replace(/\\/g, '/')
    const lines = readFileSync(abs, 'utf8').split(/\r?\n/)

    // 先标记「哪几行属于测试块」（`#[cfg(test)]` 或 `mod tests {`）。
    const inTest = new Array(lines.length).fill(false)
    let depth = 0
    let testDepth = 0
    let pendingTest = false
    for (let i = 0; i < lines.length; i++) {
      if (/^\s*#\[cfg\(test\)\]/.test(lines[i])) pendingTest = true
      if (/^\s*mod tests\s*\{/.test(lines[i])) testDepth = depth + 1
      inTest[i] = testDepth > 0 || pendingTest
      depth += (lines[i].match(/\{/g) || []).length
      depth -= (lines[i].match(/\}/g) || []).length
      if (testDepth > 0 && depth < testDepth) {
        testDepth = 0
        pendingTest = false
      }
    }

    // 再按大括号配对取每个生产函数。
    let start = -1
    let name = ''
    let d = 0
    for (let i = 0; i < lines.length; i++) {
      if (inTest[i]) continue
      if (start < 0) {
        const m = /^\s*(?:pub(?:\(crate\))? )?(?:async )?fn (\w+)/.exec(lines[i])
        if (m) {
          start = i
          name = m[1]
          d = 0
        }
      }
      if (start >= 0) {
        d += (lines[i].match(/\{/g) || []).length
        d -= (lines[i].match(/\}/g) || []).length
        if (d <= 0 && i > start) {
          const len = i - start + 1
          if (len > LINE_LIMIT) found.push({ key: `${rel}::${name}`, lines: len })
          start = -1
        }
      }
    }
  }
  return found
}

t('超长生产函数（>150 行）必须逐个有「保留理由」', () => {
  const longs = longFunctions()
  // 解析失败的防护：一个 >150 行的函数都找不到时，多半是扫描逻辑坏了（而不是代码变优秀了）。
  // 但那是**可能**的合法状态，所以只在「明明有 ALLOWED 却一个都没扫到」时报错。
  if (ALLOWED.size > 0) {
    assert.ok(
      longs.length > 0,
      'ALLOWED 里登记了函数却一个超长都没扫到 → 扫描口径坏了（改名/换行风格？），断言已无意义',
    )
  }
  for (const { key, lines: n } of longs) {
    assert.ok(
      ALLOWED.has(key),
      `${key} 是 ${n} 行的生产函数但台账里没有结论。` +
        '要么拆掉它，要么在 ALLOWED 里写清「为什么拆了更差」——不许留一个没有结论的超长函数',
    )
  }
})

t('台账不得残留已不超长的条目（结论跟着代码走）', () => {
  const keys = new Set(longFunctions().map((x) => x.key))
  for (const key of ALLOWED.keys()) {
    assert.ok(
      keys.has(key),
      `${key} 已不在超长清单里（被拆了或改名了）→ 请从 ALLOWED 删掉这条，` +
        '否则台账会变成一份描述不存在问题的手写清单',
    )
  }
})

t('每条保留理由都必须是实质理由，不是占位', () => {
  for (const [key, why] of ALLOWED) {
    assert.ok(why.trim().length > 40, `${key} 的理由太短（≥40 字才说得清「为什么拆了更差」）`)
    // 「懒得拆」「以后再说」这类不是结论，是拖延——它们会让台账失去意义。
    for (const bad of ['懒得', '以后再说', 'TODO', '暂时不', '待定']) {
      assert.ok(!why.includes(bad), `${key} 的理由含「${bad}」：这不是结论`)
    }
  }
})

await runCases(cases)
