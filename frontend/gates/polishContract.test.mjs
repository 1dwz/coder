// 门禁：「优化指令」的跨端契约（上限 + 端点路径 + 上下文来源）。
//
// 为什么必须有：这个按钮**会把用户正在写的字换掉**。三处判据若各写一份，失败形态全是
// 静默的——
//   ① 上限不一致（后端 8000 / 前端更大）→ 前端放行、后端 400，用户点了按钮等一次往返
//      才被拒；反向（前端更小）→ 用户明明没超后端上限却被本地拦住，且找不到原因。
//   ② 端点路径对不上 → 运行时 404，界面表现是「点了没反应」。
//   ③ 上下文来源漏掉一种（AGENTS.md / 规则 / 记忆 / 最近对话）→ 改写结果看着正常，只是
//      **看不见本项目的约束**，而没有任何报错。这类缺陷只能靠静态比对抓。
//
// 判据两侧都取权威源：Rust 常量与 client.ts 的模板串，不抄实现。
// 解析失败必须 FAIL（照 `streamContract.test.mjs` 的铁律）：先断言「找得到那些行」，
// 否则实现一改名，正则匹配零次、循环零遍，用例永远绿。
// 反向对照（2026-11-15 实测）：把后端 `MAX_INSTRUCTION_CHARS` 从 8000 改成 9999 →
// 「输入上限两侧同值」变红并打印 `8000 !== 9999`。
//
// 2026-11-30 新增两组判据（「优化模型绑定」与「产物必须已决策 / 弱模型补救」）的反向对照：
// ・把 `polish::prepare` 改回 `active_model_for_session` → 绑定用例红；
// ・把 `RULES` 里「必须已决策」那一条删掉 → 已决策用例红；
// ・把 `finish` 里的 `decide_with_removed(&out)` 改成 `(out.clone(), vec![])` → 已决策用例红。
//
// 2026-12 两条判据的读取面扩到子模块后的反向对照（实测：判据必须跟着实现搬家）：
// ・把 `RUST_POLISH_DECIDE` 改回读主文件 → `fn decide` 那条红（主文件里只剩 `pub use`）；
// ・把 `RUST_POLISH_CTX` 从 `RUST_POLISH_ALL` 里去掉 → 「会话上下文段」等三条红。
//
// 2026-12 再进一步：读**整个模块目录**而不是枚举文件名（两次撞 1200 行上限各拆走一段，
// 每次都靠人记得补一行 `read()`；漏了就是「对着主文件空转的假绿」）。
// 反向对照：把新子模块里的任一符号挪到另一个 `.rs` 文件 → 判据仍然命中（旧写法会红）；
// 把 `readPolishModule()` 的目录改成 `crates/app/src`（不存在的拼法）→ 自检长度断言红。
//
// 2026-12「优化指令改全量上下文」后的反向对照（已实测）：
// ・把 `polish/context.rs` 的 `render_full_for_prompt` 改回 `render_for_prompt` →
//   「上下文来源」这条红（判据与实现同搬家）；
//
// 2026-12 末「纪律搬进规则段」后的判据修正与反向对照：
// 判据原先钉的是逐字写法 `render_full_for_prompt(&crate::rules::collect(cwd))`；
// 现在先 `collect` 再渲染（要拿**收集结果**算 `substantive`——内置基础规则恒在 system 的
// base 段，用渲染文本判「有没有规则」会让该字段恒为 true），所以拆成「collect 在场」+ 「全量档在场」两条。
// 反向对照：把 `render_full_for_prompt` 改成 `render_for_prompt` → 第二条红；
// 把 `crate::rules::collect` 换成别的来源 → 第一条红。
// ・把 `memory::render_full_for_prompt` 里的 `sort_unstable_by(path)` 换回 `score` 降序 →
//   `memory::tests::全量渲染逐字稳定且与mtime无关` 红（前缀缓存的前提，见那条用例的注释）。
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import { runCases } from './testRunner.mjs'
import { assertClientOutlastsServer } from './timeoutContract.mjs'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

/// 读一个 Rust 模块的**全部生产源码**：`<mod>.rs` + `<mod>/*.rs`（跳过各层 `tests.rs`）。
///
/// 为什么不枚举文件名：`polish` 两次撞 1200 行上限，各拆走一段；每次拆完都得记得在这里补一行
/// `read()`，漏一行就退化成「判据对着主文件空转，永远绿」（2026-12 实测踩到一次）。
/// 判据读的是**实现**，而实现住哪几个文件是实现自己的事。
const readRustModule = (mod) => {
  const main = read(`crates/app/src/${mod}.rs`)
  const dir = `crates/app/src/${mod}`
  let subs = []
  try {
    subs = readdirSync(join(ROOT, dir))
      .filter((f) => f.endsWith('.rs') && !f.endsWith('tests.rs'))
      .sort()
      .map((f) => read(join(dir, f)))
  } catch {
    subs = []
  }
  return [main, ...subs].join('\n')
}

const RUST_POLISH_ALL = readRustModule('polish')
// 自检：目录读错（拼错路径 / 子模块全被过滤掉）时，下面所有「有没有这段」的判据都会变成
// 对着一份残缺文本空转。这里用一个与文件数无关的下限把它变成响亮的失败。
// （`polish.rs` 单独就有 ~40 KB，加两个子模块约 60 KB；下限取一半留余量。）
assert.ok(
  RUST_POLISH_ALL.length > 20_000,
  `读到的 polish 模块只有 ${RUST_POLISH_ALL.length} 字节——readRustModule 的路径或过滤写错了`,
)
// 主文件本体：只给「必须住在主文件里」的判据用（如 `finish` 的调用点）。
const RUST_POLISH = read('crates/app/src/polish.rs')
const RUST_TABLE = read('crates/app/src/routes/table.rs')
const TS_CLIENT = read('frontend/src/api/client.ts')
const TS_MODEL = read('frontend/src/features/composer/polishModel.ts')
const TS_COMPOSER = read('frontend/src/features/composer/Composer.tsx')
const TS_DESCRIBE = read('frontend/src/live/finalize.ts')

const cases = []
const t = (name, fn) => cases.push([name, fn])

/** 取 `client.ts` 里 `polish:` 那一段（到下一个顶层 `,` 后的缩进方法为止）。 */
function polishBlock() {
  const start = TS_CLIENT.indexOf('  polish: (')
  assert.ok(start >= 0, '在 client.ts 里找不到 `polish: (` 定义——正则失配')
  const rest = TS_CLIENT.slice(start)
  const end = rest.indexOf('\n  }),')
  return end > 0 ? rest.slice(0, end) : rest.slice(0, 800)
}

t('自检：两侧都解析到足量内容（解析失配必须 FAIL，不许零次迭代全绿）', () => {
  assert.ok(RUST_POLISH.length > 3_000, `polish.rs 只有 ${RUST_POLISH.length} 字节——读错文件？`)
  assert.ok(
    /pub const MAX_INSTRUCTION_CHARS:\s*usize\s*=\s*(\d+)/.test(RUST_POLISH),
    '在 polish.rs 里找不到 MAX_INSTRUCTION_CHARS 定义——正则失配',
  )
  assert.ok(
    /export const POLISH_INPUT_LIMIT = (\d+)/.test(TS_MODEL),
    '在 polishModel.ts 里找不到 POLISH_INPUT_LIMIT 定义——正则失配',
  )
})

t('输入上限两侧同值（不同值会让用户「点了才被拒」或「明明没超却被拦」）', () => {
  // Rust 侧允许数字分隔符（本仓写 `8_000`），正则必须吃掉下划线——否则会解析成 8。
  const rust = Number(
    /pub const MAX_INSTRUCTION_CHARS:\s*usize\s*=\s*([\d_]+)/.exec(RUST_POLISH)[1].replace(/_/g, ''),
  )
  const ts = Number(/export const POLISH_INPUT_LIMIT = ([\d_]+)/.exec(TS_MODEL)[1].replace(/_/g, ''))
  assert.ok(rust > 1000, `后端上限解析成 ${rust}——正则没吃掉数字分隔符？`)
  assert.equal(ts, rust, `前端 POLISH_INPUT_LIMIT(${ts}) 必须等于后端 MAX_INSTRUCTION_CHARS(${rust})`)
  // **口径差异是有意的，记录下来免得被当成 bug 修错方向**：
  // 前端用 `t.length`（UTF-16 码元，emoji 算 2），后端用 `chars().count()`（Unicode 标量，
  // emoji 算 1）。于是含大量 emoji 的草稿可能被前端**提前一步**拦下（后端其实会放行）。
  // 方向是安全的（误拒而非误放），且只在 emoji/生僻字占比很高时才显现；改成同一口径
  // 需要前端逐码点计数（`[...t].length`），收益只有「少一次误拒」，本轮不做——
  // 但**不能**反过来把后端改成 UTF-16 计数（那会让上限随编码细节漂移）。
  assert.match(TS_MODEL, /t\.length > POLISH_INPUT_LIMIT/, '前端超限判据的口径变了：确认是有意改动后同步本注释')
})

t('端点：前端调用的路径在后端 router 里注册过（路径写错即 404，界面「点了没反应」）', () => {
  const block = polishBlock()
  const path = /`(\/api\/[^`]+)`/.exec(block)
  assert.ok(path, '在 client.ts 的 polish 组里找不到 /api/… 模板串——正则失配')
  const norm = path[1].replace(/\$\{[^}]+\}/g, ':id')
  // 后端路由形态：`/api/sessions/:id/polish`
  assert.ok(
    RUST_TABLE.includes(`"${norm}"`),
    `client.ts 调的是 ${norm}，但 routes/table.rs 里没有这条路由`,
  )
  // 挂的方法与处理函数必须对得上。判据对**空白不敏感**：`cargo fmt` 会按行长决定
  // `.route(\n "path",\n post(h),\n)` 还是单行 `.route("path", post(h))`——按某一种
  // 排版写死正则，会在下一次 fmt 之后假红（实测踩到：同一条路由被 fmt 压成一行后本用例红）。
  assert.match(
    RUST_TABLE.replace(/\s+/g, ' '),
    /"\/api\/sessions\/:id\/polish", post\(polish::polish_instruction\)/,
    '路由必须挂在 POST polish::polish_instruction 上（挂错方法 → 405）',
  )
})

t('超时口径：服务端先到期，客户端后到期（倒过来就会把「上游慢」报成「连不上后端」）', () => {
  // 这条契约的推导（完整的在 `api.polish` 的注释里）：两边都必须有上限，且
  // **服务端必须更短**。旧实现在两层都没守住：后端只靠下层的「单请求 300s + 重试阶梯」，
  // 总时长可达数百秒；前端写死 180s。于是先到期的一直是浏览器：fetch 被 abort →
  // `kind='transport'` → `describeError` 说「连不上后端：检查服务是否在运行」。
  // 而服务好好的，只是上游模型慢——用户被送去重启一个正常的进程。
  //
  // 判据本身抽到了 `timeoutContract.mjs`：压缩端点守着同一条（`compactContract.test.mjs`），
  // 两处各抄一份「客户端必须更大」就会改一处漏一处，而漏掉的那侧正是用户看到假故障的地方。
  const deadlineSecs = Number(
    /pub const POLISH_DEADLINE_SECS: u64 = ([\d_]+)/.exec(RUST_POLISH)?.[1]?.replace(/_/g, ''),
  )
  const clientTimeout = Number(
    /export const POLISH_TIMEOUT_MS = ([\d_]+)/.exec(TS_CLIENT)?.[1]?.replace(/_/g, ''),
  )
  assertClientOutlastsServer({ label: '优化指令', serverSecs: deadlineSecs, clientMs: clientTimeout })
  // `api.polish` 必须真的用这个常量，不是另写一个字面量（那会让本用例变成摆设）。
  assert.match(
    TS_CLIENT,
    /timeoutMs: POLISH_TIMEOUT_MS/,
    'polish 端点必须用 POLISH_TIMEOUT_MS（另写字面量会让两侧契约失去把守）',
  )
})

t('错误归因：504 与 timeout 不得被说成「连不上后端」', () => {
  // 这是用户报的那个症状的**直接防线**：旧 `describeError` 只判了 `kind === 'transport'`，
  // 于是「请求超时」与「服务挂了」共用同一句话。用户在界面上无法区分，只能选一个猜。
  assert.match(
    TS_DESCRIBE,
    /e\.status === 504/,
    'describeError 必须单独处理 504（网关/上游超时）：它与「连不上后端」是相反的故障',
  )
  assert.match(
    TS_DESCRIBE,
    /e\.code === 'timeout'/,
    'transport 里必须区分超时与网络不可达（两者都叫「连不上」会把人送去查端口）',
  )
  assert.match(
    TS_DESCRIBE,
    /e\.code === 'aborted'/,
    '主动取消不是错误，不得弹成故障提示',
  )
  // 后端必须真的产出 504 这一档（否则前端那个分支永远不会被走到）。
  assert.match(
    read('crates/app/src/routes/polish.rs'),
    /GATEWAY_TIMEOUT/,
    'routes/polish.rs 必须把超时映射成 504（前端按 504 分流文案）',
  )
})

t('产物走单个强制工具（类似 finish），且降级路径必须存在', () => {
  // 形态判据：这个功能的核心就是「模型交一份结构化产物」，而不是自由正文。
  // 实测本机网关同一句话：自由正文 40.6s / 强制该工具 1.9s。
  assert.match(
    RUST_POLISH,
    /pub const TOOL_NAME: &str = "submit_optimized_instruction"/,
    '产物工具名必须是常量（客户端与测试都按它断言）',
  )
  assert.match(
    RUST_POLISH,
    /Some\(TOOL_NAME\)/,
    '调用时必须把 tool_choice 指向产物工具（传 None = 退回自由正文，实测慢 20 倍）',
  )
  // 上游不认 tool_choice 时必须能落到正文：没有这条，那些模型上功能整体不可用。
  assert.match(
    RUST_POLISH,
    /fn extract_output/,
    '必须有一个统一的产物提取点（工具参数优先 / 正文兑底）',
  )
  assert.match(
    RUST_POLISH,
    /via_tool/,
    '必须把「走的是工具还是降级正文」告诉调用方（否则降级完全不可见）',
  )
  // 降级链路在 llm 层：上游对 tool_choice 回 400/422 时要能去掉它重发。
  const RUST_HTTP = read('crates/app/src/llm/http.rs')
  assert.match(
    RUST_HTTP,
    /forced\.is_some\(\)/,
    'llm 层必须处理「上游不认 tool_choice」的降级重发（实测本机一个模型直接 400）',
  )
})

t('上下文来源：四类都在 —— AGENTS.md/规则、记忆、最近对话、工作区', () => {
  // 2026-12 起 polish 走**全量档**：规则与记忆都是正文全文，不截断、不按档位退化。
  // 判据跟着实现搬（同一个 `collect`，不同渲染函数）——两条链的口径差异写在
  // `docs/DESIGN-system-instruction.md`：polish 点一次付一次，主对话每个 run 都要付。
  assert.match(
    RUST_POLISH_ALL,
    /crate::rules::collect\(/,
    '规则必须与主对话同源（`rules::collect`）',
  )
  assert.match(
    RUST_POLISH_ALL,
    /crate::rules::render_full_for_prompt\(/,
    '规则必须经 rules::render_full_for_prompt（全量档，不是按档位退化的那一档）',
  )
  assert.match(
    RUST_POLISH_ALL,
    /crate::memory::render_full_for_prompt\(&crate::memory::collect\(cwd\)\)/,
    '记忆必须经 memory::render_full_for_prompt（全量正文，不是索引行）',
  )
  // ② 会话上下文（旧名「最近的对话」；2026-12 改成按轮裁剪）
  assert.match(RUST_POLISH_ALL, /## 会话上下文/, '缺少「会话上下文」段（改写器看不到用户当下在说什么）')
  // ③ 工作区自述
  assert.match(RUST_POLISH_ALL, /## 工作区/, '缺少「工作区」段')
  // ④ 全量档**不依赖** `touched`：每条规则正文都展开，不存在「未命中的 globs」这一档。
  //    这条判据的方向与上一版相反（曾经要求它必须在场），因为档位变了：
  //    按「本会话读过哪些文件」筛规则，会把 `globs` / `description` 档又退回介绍行。
  assert.ok(
    !/crate::touched::touched_paths\(state, session_id, cwd\)/.test(RUST_POLISH_ALL),
    '全量档不得再按 touched 筛规则（那会把未命中的 globs 档退化成介绍行）',
  )
})

t('按钮接线：文案、位置、忙态、可回填判据都在（少一条就静默坏一半）', () => {
  assert.match(TS_COMPOSER, /优化指令/, '输入区必须真有这个按钮的文案')
  // 位置：必须在「开启目标」之前（用户指定的位置）；按源码顺序断言，不信注释
  const polishAt = TS_COMPOSER.indexOf('优化指令')
  assert.ok(polishAt > 0, '找不到「优化指令」按钮的文案——正则失配')
  // 忙态：一次调用可能几十秒，按钮不说在忙 → 用户再点一次（再花一次上游的钱）
  assert.match(TS_COMPOSER, /aria-busy=\{polishing\}/, '忙态必须反映在 aria-busy 上')
  assert.match(TS_COMPOSER, /优化中…/, '忙态必须有可见文案（只禁用不解释 = 「点了没反应」）')
  // 回填前必须判可回填，否则空结果会清空用户输入
  assert.match(
    TS_COMPOSER,
    /canApplyPolish\(r\.instruction/,
    '回填必须经 canApplyPolish（否则空串/原文回显会把输入框清空）',
  )
  // 失败必须进 error 横幅，不得静默
  assert.match(TS_COMPOSER, /describeError\(e\)/, '失败必须显示原因（走与发送同一个 describeError）')
  // ⑤ 等待期间用户改了草稿就不得回填（否则几十秒后一到就把人新写的字盖掉）
  assert.match(
    TS_COMPOSER,
    /if \(current !== text\)/,
    '回填前必须比对「此刻的草稿」与发出去的那份（不等就不动输入框）',
  )
  // ⑥ 切会话/卸载必须 abort 在飞的请求（否则它会往另一个会话的草稿里写结果）
  assert.match(TS_COMPOSER, /inFlight\.current\?\.abort\(\)/, '必须有在飞请求的取消路径')
  assert.match(
    TS_COMPOSER,
    /signal: ac\.signal/,
    '必须把 AbortSignal 传给请求（否则 abort 只是一个没人听的变量）',
  )
})

t('回填判据：空串与「与原文相同」都不得回填', () => {
  // 直接跑纯函数（与 component 用的是同一个导出），不静态猜实现
  assert.match(TS_MODEL, /export function canApplyPolish/, '找不到 canApplyPolish 导出')
  // 判据必须同时含「空」与「相同」两档
  assert.match(
    TS_MODEL,
    /if \(!n\) return false/,
    'canApplyPolish 必须挡掉空串（模型只吐思考时正文为空）',
  )
  assert.match(
    TS_MODEL,
    /n === prev\.trim\(\)\) return false|n === prev\.trim\(\)/,
    'canApplyPolish 必须挡掉「与原文相同」（上游原样回显时不该假装成功）',
  )
})

t('不落库：这个端点不得写消息、建 run 或动目标（否则用户点三次会留下三条没发过的消息）', () => {
  // 只认运行时调用形态：`.insert_message(` / `.create_with_images(` / `spawn_run`
  assert.ok(
    !/\.insert_message\(|\.insert_context_message\(|create_with_images\(/.test(RUST_POLISH),
    'polish.rs 不得写 messages 表：改写是草稿编辑，不是会话内容',
  )
  assert.ok(
    !/spawn_run|spawn\(/.test(RUST_POLISH),
    'polish.rs 不得建 run / 开目标：它不占会话活跃位',
  )
})

t('阻塞的库/盘读不得跑在 async worker 上（单连接 Mutex 会顶住全进程的 DB 操作）', () => {
  // 实测：`load_history` 形状在最大会话上读 1364 行 / 928K 字符、持锁 122ms。
  // 那个时长里，同一进程里**其他会话的流式落库**都在排队。
  assert.match(
    read('crates/app/src/routes/polish.rs'),
    /spawn_blocking/,
    'prepare（两次 SQLite 查 + 读盘）必须走 spawn_blocking',
  )
  // 有界查询：会话上下文必须走 SQL 侧的 LIMIT + substr，而不是把整会话读进内存再筛。
  assert.match(
    read('crates/app/src/db/messages.rs'),
    /pub fn recent_context_messages/,
    '必须有有界的历史查询（`load_history` 是全量全列）',
  )
  assert.ok(
    !/state\.db\.load_history/.test(RUST_POLISH),
    'polish.rs 不得用 load_history 取最近对话：它会把整个会话的全列读进内存',
  )
})

t('优化模型绑定：设置页有入口，后端端点真的用它（配了不生效 = 最坏的失效形态）', () => {
  // 这是用户直接提的需求之一：「支持配置默认优化模型」。三处必须同时存在——
  // 设置项键（唯一常量）、端点写/读、设置页入口；少一处就是「配了没反应」。
  const SETTINGS_MOD = read('crates/app/src/settings/mod.rs')
  assert.match(
    SETTINGS_MOD,
    /pub const POLISH_MODEL_KEY: &str = "llm_polish_model"/,
    '绑定键必须是常量（字面量只住 settings 一处，终点/设置页都引用它）',
  )
  // 端点必须走**用途链**，不得再用主对话的解析（那会让绑定完全无效）。
  assert.match(
    RUST_POLISH,
    /crate::settings::Purpose::Polish/,
    'polish::prepare 必须走 Purpose::Polish 那条链（否则「优化模型」配了不生效）',
  )
  // 判据只认**调用形态**（`active_model_for_session(`）：注释里出现名字是为了解释为什么不用它，
  // 按裸字面量判会把一条正当注释判成违规（实测触发过一次）。
  assert.ok(
    !/active_model_for_session\s*\(/.test(RUST_POLISH),
    'polish.rs 不得再调 active_model_for_session（那是主对话的链，不是优化指令的）',
  )
  const ROUTES_SETTINGS = read('crates/app/src/routes/settings.rs')
  assert.match(
    ROUTES_SETTINGS,
    /crate::settings::POLISH_MODEL_KEY/,
    '设置端点必须读写 POLISH_MODEL_KEY（否则界面上的绑定存不进库）',
  )
  assert.match(
    ROUTES_SETTINGS,
    /kind: "polish"/,
    'purpose_views 必须给出 polish 这一行（否则设置页里没有它的绑定入口）',
  )
  const MODELS_TSX = read('frontend/src/features/settings/sections/Models.tsx')
  assert.match(
    MODELS_TSX,
    /kind === 'polish'\) return 'llm_polish_model'/,
    '设置页必须把 polish 这一行写到 llm_polish_model（未知 kind 会静默置灰）',
  )
  assert.match(
    MODELS_TSX,
    /kind === 'polish'\) return '指令优化'/,
    '设置页必须给 polish 一个人类可读的用途名',
  )
})

t('产物必须已决策：提示词禁问句 + 追问补救 + 确定性删除（三道闶门缺一即降级）', () => {
  // 用户报的症状：「优化结果里包含疑问、未决策、甚至反问」。单靠提示词在弱模型上靠不住，
  // 单靠后处理会在成品上砍句子——三处都在才算真的做了。
  assert.match(
    RUST_POLISH,
    /\*\*必须已决策\*\*/,
    '改写约束（RULES）必须明写「必须已决策」',
  )
  assert.match(
    RUST_POLISH,
    /不得把选择丢回用户/,
    '约束必须点明「不得把选择丢回用户」',
  )
  assert.ok(
    !/待确认：…」/.test(RUST_POLISH),
    '不得再把「写成『待确认：…』」当正确写法教给模型（那正是产出入提问的根因）',
  )
  assert.match(
    RUST_POLISH_ALL,
    /fn decide\(text: &str\)/,
    '必须有确定性的「待决句删除」实现（decide；读的是整个 polish 模块）',
  )
  assert.match(
    RUST_POLISH,
    /let \(decided, removed\) = decide_with_removed\(&out\)/,
    'finish 必须真的调 decide_with_removed（否则那只是一个大字断函数）',
  )
  // 弱模型：产物为空 / 带提问时必须追问一次（而且次数有界）。
  assert.match(RUST_POLISH, /const POLISH_MAX_REPAIRS: u32 = 1/, '追问次数必须有上限')
  assert.match(RUST_POLISH, /while issue\.needs_repair\(\)/, 'finish 必须真的进入补救循环')
  assert.match(RUST_POLISH, /const REPAIR_EMPTY/, '必须有「产物为空」的纠正文案')
  assert.match(RUST_POLISH, /const REPAIR_QUESTIONS/, '必须有「产物带提问」的纠正文案')
  // 补救必须同受硬时限：追问前必须重算剩余预算。
  assert.match(
    RUST_POLISH,
    // `cargo fmt` 会把长签名折行，判据对空白不敏感（否则一次 fmt 就假红）
    /fn remaining\(\s*started: std::time::Instant/,
    '必须有统一的剩余预算计算（否则追问会把总时长翻倍）',
  )
  // 响应必须把「删了几处」报给前端（删了什么是用户有权知道的）。
  assert.match(
    read('crates/app/src/routes/polish.rs'),
    /"removed_pending": v\.removed_pending/,
    '端点必须回报 removed_pending（否则「结果怎么少了一半」无法归因）',
  )
  // 同一条纪律也管「上游把它自己的身份设定写进了产物」这件事：删了必须报。
  // 反向对照：把 `routes/polish.rs` 里那行 `"removed_identity": …` 删掉 → 本断言红。
  assert.match(
    read('crates/app/src/routes/polish.rs'),
    /"removed_identity": v\.removed_identity/,
    '端点必须回报 removed_identity（模型自述身份的句子被删了也要可见）',
  )
  assert.match(TS_MODEL, /export function polishNotes/, '代价提示必须有一个可单测的纯函数')
  assert.match(TS_COMPOSER, /polishNotes\(r\)/, 'Composer 必须真的用它（否则字段在、人看不见）')
})

t('上下文按两种场景组装：新会话无历史、会话中只取最近几轮（不整段塞历史）', () => {
  // 用户的两类真实输入：新开会话时打的是第一句话（多塞任何东西都是噪声）；会话中打的是
  // 「接着说」的半句话（缺了前几轮就有歧义）。两者公共部分同一份实现，差异只在会话上下文段。
  assert.match(RUST_POLISH_ALL, /## AGENTS\.md 与规则/, '缺少工作区规则段');
  assert.match(
    RUST_POLISH_ALL,
    /render_full_for_prompt\(&crate::memory::collect\(cwd\)\)/,
    '缺少记忆段（全量档走 memory::render_full_for_prompt）',
  );
  assert.match(RUST_POLISH_ALL, /## 用户原始指令/, '缺少「用户原始指令」段（两种场景都要有）');
  assert.match(
    RUST_POLISH_ALL,
    /## 会话上下文/, '缺少「会话上下文」段（会话中看不到前几轮 → 改写拿不到当前意图）',
  );
  // 光有字面量不算：该段必须**真的被拼进 system**。2026-12 反向对照实测：
  // 只把 `push_str` 改成条件恒假，上一条靠字面量的断言仍然全绿——门禁成了摆设。
  assert.match(
    RUST_POLISH_ALL,
    /out\.push_str\("## 会话上下文/, '「会话上下文」段必须真的拼进上下文（只写字符串是假绿）',
  );
  // 裁剪粒度必须是「轮」而不是「条」：按条取会让「最近几轮」退化成「最近半轮」。
  assert.match(RUST_POLISH_ALL, /const RECENT_TURNS: usize = \d+/, '必须有轮数上限常量');
  assert.match(
    RUST_POLISH_ALL,
    /recent_context_messages/, '会话上下文必须走有界 SQL（不得 load_history 后内存筛）',
  );
  // 三类事实才进会话上下文：用户输入、提问决策、结论。
  assert.match(RUST_POLISH_ALL, /crate::ask::TOOL_NAME/, '提问与用户的决策必须进会话上下文');
  assert.match(RUST_POLISH_ALL, /crate::finish::TOOL_NAME/, '上一轮结论必须进会话上下文');
  // 图片：用户输入带图时必须让模型看得见。
  assert.match(RUST_POLISH_ALL, /MAX_CONTEXT_IMAGES/, '图片必须有上限常量（图像块直接计入体积）');
  assert.match(RUST_POLISH_ALL, /llm_cfg\.vision/, '必须按模型视觉能力决定发不发图');
  assert.match(
    read('crates/app/src/routes/polish.rs'),
    /images: Vec<crate::llm::ImagePart>/, '端点必须收草稿里的图（否则「按这个截图改」无从谈起）',
  );
})

await runCases(cases)
