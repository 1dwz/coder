// 超长生产函数的**台账门禁**：清单里的每一项都必须有「保留理由」，且不许悄悄长出新的。
//
// 背景（2026-10-20 实测）：上一轮把「>150 行的生产函数」记成 4 处，其中
// `spec_kit.rs` 那处 764 行其实是 `mod tests` 里的 `#[test]`（不是生产代码），
// `routes/mod.rs::router` 是 68 条 `.route()` 声明。**读数错了，结论就会跟着错**
// （照着错清单去拆测试、去拆声明表，纯属白干还增加风险）。
//
// 因此这里做两件事：
//  ① 精确统计**生产代码**（排除 `tests.rs`、排除 `#[cfg(test)]` / `mod tests` 块）里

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

/**
 * 已判定「不拆」（保留）的生产函数 → 理由。键 = `<相对路径>::<函数名>`。
 *
 * **每条理由都必须说清「为什么拆了更差」**，不是「现在没空拆」。判据见
 * `.coder/memory/超长函数台账.md`：有分支的流程 → 按阶段边界拆；声明表 / 顺序取数 → 不拆。
 */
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
  [
    'routes/mod.rs::router',
    '**声明表，不是函数体**：90 余条 .route() 声明、零分支逻辑。按前缀拆成几个子 router' +
      '会让「哪个端点挂在哪个 router」这一层从代码里彻底看不出来，而排查路由问题首先要看的就是它。' +
      '拆了只多一层间接。保留。',
  ],
  [
    'agent/mod.rs::run_exec',
    '轮次主线的**唯一**实现，715 行里装的是「一轮 LLM 调用 → 判断该不该继续」的全部分支：' +
      '模型热切换、自动压缩、取消、补入输入、截断/断流/只有思考三种未完态、空轮追问、' +
      'finish 追问，外加 8 个跨轮存活的可变状态（caps/mode/schemas/recovery/continues_used/' +
      'carry/empty_round_retried/finish_nudge_retried）。这些状态的生命周期**就是整个循环**，' +
      '拆成子函数必须把它们装进结构体再穿 6~8 层参数；而每一处 continue 的语义（继续问模型？' +
      '重发本轮流？等补入输入？）都要跨函数边界才能看清。真正该收的是 17 个 return 站点，' +
      '但那是行为重构（改退出路径=改终态），不属于「拆函数」。保留，改动按阶段逐个止血。',
  ],
  [
    'agent/mod.rs::execute_tool_round',
    '一轮工具的完整闭环，天然分三段（广播 ToolStart/BlockStart → 并发/顺序执行 → 落库回填），' +
      '而三段共享的东西恰好最多：results/elapsed 两个按 calls 下标对齐的数组、join_set、' +
      'pipeline 裁定的 verdict 闭包、逐调用构造的 call_ctx。已抽出 persist_tool_results 与 ' +
      'tool_calls 模块两处（见同文件）。再拆剩下的主体，就是让「结果按 calls 下标回填」这条' +
      '不变量穿过三层函数——它一旦错位，症状是结果与调用错配且不报错。保留。',
  ],
  [
    'agent/mod.rs::stream_round',
    '一轮流式 LLM 调用的折叠器：建连重试、两个 UI block 的懒创建与收尾、`fold_stream_into` ' +
      '驱动的增量累积、断流分档（有输出则续写、无输出则重发）。它维护 6 个只在本次流内有意义的' +
      '闭包局部量（reasoning_open/text_open/reasoning_text/saw_output/...），拆开就变成把这些' +
      '状态外提。而 `close_reasoning!` / `emit_text_done!` 两个宏的存在理由正是「两条出口必须' +
      '吐出逐字节相同的 payload」——它们已是最好的封装粒度。保留。',
  ],
  [
    'agent/mod.rs::run_dispatch',
    '执行入口的前置编排：读 run → 幂等插 user 消息 → 生成标题 → 恢复未消费输入 → ' +
      '解析运行模式 → 调 run_exec → finalize。全程是**线性顺序**（无嵌套循环、无跨步共享状态），' +
      '每一步失败都有一条明确的早退路径。拆开只会把「哪一步失败该落什么终态」这件事切散到' +
      '多个函数里，而它恰恰要求一眼看全。保留。',
  ],
  [
    'agent/mod.rs::persist_tool_results',
      '工具结果落库 + 广播：按 calls 顺序逐条 insert → emit ToolResult → emit BlockDone → push 内存，' +
      '末尾统一追加本批图片。顺序本身是**协议**（先落库后广播，见函数内注释：反过来会造出永久缺口），' +
      '而 msg_ids/messages 等长不变量要求在同一个作用域里同步 push。拆成「落库」「广播」两个函数' +
      '就会让这条顺序依赖变成跨函数的隐含约定。保留。',
  ],
  [
    'subagent/mod.rs::run_single',
      '单个子任务的完整生命周期：建子会话 → 广播 Start → 解析类型白名单/模型/指令 → ' +
      '「取两道并发槽 + 调 runner + 竞速父取消」→ 成功落库 / 失败退避重试 / 终态收尾。' +
      '其中 run/permit/last_err 三个跨 attempt 存活，而两道闸门必须在同一作用域内同取同放' +
      '（先全局后批次，见注释）。拆开后「退避不占槽」这条不变量会变成跨函数的时序约定。保留。',
  ],
  [
    'subagent/mod.rs::execute',
      '批次派发：按 index 建 JoinSet → 无上界等待 → 按**输入顺序**回填结果 JSON。' +
      '它的长度来自「每个结果条目要合并 5 类字段」（meta/run_id/attempts/retry_history/result|error）' +
      '与两条异常分支（未来得及写终态、结果不是 object），都是**平铺的 json 组装**，没有可抽的阶段。' +
      '抽成「构造单条 entry」会需要传 4 个参数并返回 String-owned JSON，反而增加一次分配与一层间接。保留。',
  ],
  [
    'spec_kit.rs::refresh',
      '上游对账的五个编号阶段（探测清单 → 版本号 → 对账 → 逐份判定 → 写盘记账）线性串联，' +
      '中间量 meta/oids/manifest_known/candidates 贯穿多个阶段，且「探测读数必须当场落盘」' +
      '这条（否则第 ⑤ 步的 load_meta 读回旧值）是阶段之间的**时序约束**。拆开后该约束要靠' +
      '参数传递与注释维持。保留。',
  ],
  [
    'tools/encoding.rs::read_text_file_lines',
      '两条路径（小文件整份解码 / 大文件按 LINE_WINDOW 流式）共享同一组输出字段与同一套' +
      '「体积上限 + 码元对齐 + 二进制判定」判据。这些判据必须逐字同源：两条路径对同一文件给出' +
      '不同 encoding 标签或不同 binary 结论，就是静默错报（该文件记录过 GBK 大文件被读成空文本的' +
      '真实事故）。拆成两个函数后，8 个输出字段与 6 条判据要两处各写一遍。保留。',
  ],
]);

/** 为什么 ALLOWED 之外还允许「已登记但暂未拆」：见 `.coder/memory/超长函数台账.md`。 */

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

/**
 * 标出「测试代码」的行区间。
 *
 * 三条口径，每条都对应一类已被实测的漏扫：
 *
 * ① `#[cfg(test)]` 是**属性**，管辖的是它后面那**一个 item**——不是「从这里到文件末尾」。
 *    旧实现用一个只增不减的 `pendingTest` 布尔（只在 `mod tests` 块闭合的分支里才被清掉），
 *    于是文件里出现第一个**独立的** `#[cfg(test)]`（如 `db/mod.rs` 的
 *    `#[cfg(test)] pub fn set_integrity_status_for_test`）之后，**全文件剩余行**都被当成
 *    测试代码。实测 69 个文件命中：`db/mod.rs` 隐藏 2826/2894 行、`goal/mod.rs` 2328/2380、
 *    `llm/mod.rs` 1826/2378、`main.rs` 1101/1157 —— 等于大半个后端从未被统计过。
 * ② item 可能**没有花括号**（`#[cfg(test)] mod tests;`、`#[cfg(test)] use x;`），
 *    此时区间只到该行结尾的分号。
 * ③ 已标成测试区的行里再出现的 `#[cfg(test)]` 不重复计算（否则嵌套会让区间互相覆盖）。
 */
function testMask(lines) {
  const inTest = new Array(lines.length).fill(false)
  for (let i = 0; i < lines.length; i++) {
    if (!/^\s*#\[cfg\(test\)\]/.test(lines[i])) continue
    if (inTest[i]) continue
    let d = 0
    let opened = false
    let j = i
    for (; j < lines.length; j++) {
      const opens = (lines[j].match(/\{/g) || []).length
      d += opens - (lines[j].match(/\}/g) || []).length
      if (opens > 0) opened = true
      // 口径 ②：还没见到花括号就遇到行尾分号 ⇒ 这是个无花括号的 item，到此为止
      if (!opened && /;\s*(\/\/.*)?$/.test(lines[j])) break
      if (opened && d <= 0) break
    }
    for (let k = i; k <= Math.min(j, lines.length - 1); k++) inTest[k] = true
  }
  return inTest
}

/** 找生产代码里所有 > LINE_LIMIT 行的函数：`[{ key, lines }]`。 */
function longFunctions() {
  const found = []
  for (const abs of rsFiles(SRC)) {
    const rel = abs.slice(SRC.length + 1).replace(/\\/g, '/')
    const lines = readFileSync(abs, 'utf8').split(/\r?\n/)
    const inTest = testMask(lines)

    // 再按大括号配对取每个生产函数。
    //
    // **必须等开括号出现后才开始配对**（`opened`）：签名跨行时声明行不含 `{`，从声明行起
    // 就累计大括号会让 `d` 在声明后第一行仍为 0，于是**第二行就被判「已闭合」**、长度量成
    // 2 行。本仓有 241 个函数的签名跨行，其中 9 个 >150 行——实测因此漏掉 `run_exec`(715)、
    // `execute_tool_round`(493)、`run_single`(304)、`stream_round`(294) 等，
    // 台账于是看起来一直很干净。这是本门禁最严重的一次假绿。
    let start = -1
    let name = ''
    let d = 0
    let opened = false
    for (let i = 0; i < lines.length; i++) {
      if (inTest[i]) continue
      if (start < 0) {
        const m = /^\s*(?:pub(?:\(crate\))? )?(?:async )?fn (\w+)/.exec(lines[i])
        if (m) {
          start = i
          name = m[1]
          d = 0
          opened = false
        }
      }
      if (start >= 0) {
        const opens = (lines[i].match(/\{/g) || []).length
        d += opens - (lines[i].match(/\}/g) || []).length
        if (opens > 0) opened = true
        if (opened && d <= 0) {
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


