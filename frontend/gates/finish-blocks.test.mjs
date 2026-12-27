/**
 * 门禁：`finish_task` 的块类型清单**两端必须一致**。
 *
 * 判据：
 * ① 后端 `finish.rs::BLOCK_TYPES` 与前端 `report-plan.ts::BLOCK_KINDS` **逐项同序**；
 * ② `ReportCard.tsx` 的 `case '<kind>':` 集合与后端集合相等——「清单里 9 个、渲染器只画 8 个」
 *    正是本门禁要抓的形态（那种漏项在旧组件里会静默渲染出一个没有正文的块）；
 * ③ 清单本身没有重复项（重复会让 ① 的两边「看起来一样」却少一种）；
 * ④ 后端 `report_contract()` 的文案里九种块**都出现**——那是模型读到的唯一词汇表，
 *    漏一种模型就永远写不出那种块（旧门禁曾管这条，重写后无判据）。
 *
 * ④ 只做正向覆盖、不比对顺序：文案会改版（改措辞、换示例），那是允许的；
 * 真正的错是「某一种从文案里消失了」。
 *
 * 为什么要有这道门禁：`finish.rs` 的注释曾经写「`frontend/gates/finishBlockContract.test.mjs`
 * 直接解析本文件的 `BLOCK_TYPES`，与 `FinishCard.tsx::BLOCK_RENDERERS` 逐项比对」——
 * 那个门禁与组件在 2026-12 的前端重写里被删掉了，注释成了空承诺，两端块类型一度
 * **没有任何机械判据**。两处各写一份清单必然分叉（模型照抄哪一份都能通过），
 * 所以把「清单」钉在一处、用门禁双向对齐。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const READ = (rel) => readFileSync(join(ROOT, rel), 'utf8')

const BACKEND = 'crates/app/src/engine/finish.rs'
const KINDS = 'frontend/src/features/chat/report-plan.ts'
const CARD = 'frontend/src/features/chat/ReportCard.tsx'

/** 取 `名字 = [ … ]`（中间可选带类型注解）这段里的引号字符串（顺序保留）。 */
function quotedList(src, decl, file) {
  const m = new RegExp(`${decl}\\s*(?::[^=]*)?=\\s*\\[([\\s\\S]*?)\\]`).exec(src)
  assert.ok(m, `${file} 里找不到 ${decl} 的数组字面量（改名了就要同步改本门禁）`)
  return [...m[1].matchAll(/["']([^"']+)["']/g)].map((x) => x[1])
}

const backend = quotedList(READ(BACKEND), 'BLOCK_TYPES', BACKEND)
const frontend = quotedList(READ(KINDS), 'BLOCK_KINDS', KINDS)
const cases = [...READ(CARD).matchAll(/\bcase\s+'([a-z][a-z0-9_]*)'\s*:/g)].map((m) => m[1])

/**
 * 截 `pub fn report_contract() …` 的函数体（到其后第一个只含 `}` 的行）。
 *
 * 不用括号配平：函数体是一串 `\` 续行的字符串字面量，里面本来就有花括号（`{"t":"text"}`），
 * 数括号会把 JSON 示例当成代码结构。行首 `}` 是这封函数的唯一收尾形态。
 */
function contractBody(src, file) {
  const lines = src.split('\n')
  const start = lines.findIndex((l) => /^pub fn report_contract\(\)/.test(l))
  assert.ok(start >= 0, `${file} 里找不到 report_contract()（改名了就要同步改本门禁）`)
  const end = lines.findIndex((l, i) => i > start && l === '}')
  assert.ok(end > start, `${file} 的 report_contract() 找不到收尾的那一行`)
  return lines.slice(start, end).join('\n')
}

const contract = contractBody(READ(BACKEND), BACKEND)

const cases_ = []
const t = (name, fn) => cases_.push([name, fn])

t('自检：四处都读到了内容（路径写错会让下面几条空跑成绿）', () => {
  assert.ok(backend.length >= 9, `${BACKEND} 只解析到 ${backend.length} 个块类型`)
  assert.ok(frontend.length >= 9, `${KINDS} 只解析到 ${frontend.length} 个块类型`)
  assert.ok(cases.length >= 9, `${CARD} 只解析到 ${cases.length} 个 case`)
  assert.ok(contract.length > 300, `${BACKEND} 的 report_contract() 只截到 ${contract.length} 字符`)
})

t('① 后端 BLOCK_TYPES 与前端 BLOCK_KINDS 逐项同序', () => {
  assert.deepEqual(frontend, backend, `两端块类型/顺序不一致：\n  后端 ${backend.join(',')}\n  前端 ${frontend.join(',')}`)
})

t('② ReportCard 的 case 集合与后端集合相等', () => {
  const missing = backend.filter((k) => !cases.includes(k))
  const extra = cases.filter((k) => !backend.includes(k))
  assert.deepEqual(
    { missing, extra },
    { missing: [], extra: [] },
    `渲染器与块类型对不上：\n  少了渲染分支: ${missing.join(',') || '（无）'}\n  多出未知分支: ${extra.join(',') || '（无）'}`,
  )
})

t('③ 清单里没有重复项', () => {
  for (const [name, list] of [
    ['后端 BLOCK_TYPES', backend],
    ['前端 BLOCK_KINDS', frontend],
    ['ReportCard 的 case', cases],
  ]) {
    assert.equal(new Set(list).size, list.length, `${name} 有重复项：${list.join(',')}`)
  }
})

t('④ report_contract() 文案里九种块都出现', () => {
  // 文案里每种块都带一行可直接照抄的示例 `{"t":"<kind>"`；按这个形态判覆盖。
  // Rust 源码里那是转义字符串（`{\"t\":\"text\"`），所以先抹掉反斜杠再匹配——
  // 两种写法（带与不带转义）都算命中，改文案时不用先想着这道门禁。
  const flat = contract.replace(/\\/g, '')
  const missing = backend.filter((k) => !flat.includes(`"t":"${k}"`))
  assert.deepEqual(
    missing,
    [],
    `report_contract() 漏了这些块（模型只读这段文案，漏了就永远写不出）：\n  ${missing.join(', ')}`,
  )
})

t('⑤ 未知块两端都有降级出口（不报错、不崩卡）', () => {
  const card = READ(CARD)
  const plan = READ(KINDS)
  const rust = READ(BACKEND)
  assert.ok(!/assertNever\s*\(\s*block\s*\)/.test(card), 'ReportCard 不得让未知块抛 assertNever')
  assert.match(card, /default:\s*\{/, 'ReportCard.tsx 的 default 分支必须降级渲染未知块')
  assert.match(card, /report__unknown/, '未知块降级必须有可见的兜底样式类')
  assert.match(plan, /default:\s*\{/, 'report-plan.ts 的 default 分支必须把未知 t 降级成已知块')
  assert.match(rust, /fn take_unknown/, '后端必须保留未知 t 的原样保留路径')
  assert.ok(
    !rust.includes('fn normalize_block(raw: &Value) -> Result<Value, String> {\n    let obj = raw.as_object()'),
    'normalize_block 不得退回「未知 t 直接报错」的旧形态',
  )
})

let failed = 0
for (const [name, fn] of cases_) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`finish-blocks: ${failed}/${cases_.length} 失败`)
  process.exit(1)
}
console.log(`finish-blocks: 全部 ${cases_.length} 个用例通过（${backend.length} 种块，两端一致）`)
