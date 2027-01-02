/**
 * 门禁：右栏队友行的纯函数投影（`features/panels/teammate-row.ts`）与接线。
 *
 * 判据：
 * ① `statusLabel` 给中文标签（未知值原样、空状态显示「未知」），不再把原始英文状态甩给用户；
 * ② `statusTone` 把状态映射成 4 档颜色 + 中性档；
 * ③ `canStop` 的三条边界：进行中且有 run_id 才可停；进行中但缺 run_id 不可停；终态即便有 run_id 也不可停；
 * ④ 删除二次确认是纯函数状态机：第一次点只上膛、同一行 3 秒内再点才 fire、点别的行改上膛不触发；
 * ⑤ 结论摘要：首行截断进列表、终态可展开完整 summary、运行中不给展开；
 * ⑥ 接线静态不变量：Aside 走 api.cancel / api.deleteSession + subs.reload()（不本地改状态）、
 *    失败走 notice--err、不用 window.confirm、summary 不再进 title；App 顶栏有「返回父会话」；
 *    panels.css 的按钮行任何宽度都能换行且不新增 @media 块。
 *
 * Node v26 可直接 import `.ts`（类型语法自动剥离），但源码沿用无扩展名相对导入
 * （tsc bundler 解析），这里用 `module.registerHooks` 补上 `.ts` 解析。
 */
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { registerHooks } from 'node:module'
import { fileURLToPath, URL as NodeURL } from 'node:url'

registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context)
    } catch (err) {
      if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
        for (const ext of ['.ts', '.tsx', '/index.ts']) {
          const url = new NodeURL(`${specifier}${ext}`, context.parentURL)
          if (existsSync(fileURLToPath(url))) return nextResolve(url.href, context)
        }
      }
      throw err
    }
  },
})

const mod = await import('../src/features/panels/teammate-row.ts')
const {
  CONFIRM_MS,
  canDelete,
  canStop,
  confirmStep,
  deleteLabel,
  expandedSummary,
  statusLabel,
  statusTone,
  summaryFirstLine,
} = mod

const read = (p) => readFileSync(new URL(`../${p}`, import.meta.url), 'utf8')

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：模块导出齐全', () => {
  for (const fn of [
    statusLabel,
    statusTone,
    canStop,
    canDelete,
    confirmStep,
    deleteLabel,
    summaryFirstLine,
    expandedSummary,
  ]) {
    assert.equal(typeof fn, 'function')
  }
  assert.equal(CONFIRM_MS, 3000)
})

t('① 状态中文标签：已知值译成中文、未知值原样、空状态显示「未知」', () => {
  assert.equal(statusLabel({ status: 'pending' }), '排队中')
  assert.equal(statusLabel({ status: 'running' }), '运行中')
  assert.equal(statusLabel({ status: 'done' }), '已完成')
  assert.equal(statusLabel({ status: 'error' }), '失败')
  assert.equal(statusLabel({ status: 'cancelled' }), '已取消')
  assert.equal(statusLabel({ status: 'interrupted' }), '已中断')
  assert.equal(statusLabel({ status: 'queued-custom' }), 'queued-custom', '未知状态不得被吞成空/中文猜测')
  assert.equal(statusLabel({ status: '' }), '未知', '空状态不得让徽标空白')
  assert.equal(statusLabel({ status: null }), '未知')
  assert.equal(statusLabel({}), '未知')
})

t('② 状态颜色档：进行中 run、完成 ok、失败 err、取消 warn、未知/空 plain', () => {
  assert.equal(statusTone({ status: 'pending' }), 'run')
  assert.equal(statusTone({ status: 'running' }), 'run')
  assert.equal(statusTone({ status: 'done' }), 'ok')
  assert.equal(statusTone({ status: 'error' }), 'err')
  assert.equal(statusTone({ status: 'interrupted' }), 'err')
  assert.equal(statusTone({ status: 'cancelled' }), 'warn')
  assert.equal(statusTone({ status: '' }), 'plain')
  assert.equal(statusTone({ status: 'weird' }), 'plain')
})

t('③ canStop 三条边界：进行中+run_id=true；缺 run_id=false；终态/空状态=false', () => {
  // 进行中且后端给了 run_id：可停
  assert.equal(canStop({ status: 'pending', run_id: 'run-1' }), true)
  assert.equal(canStop({ status: 'running', run_id: 'run-2' }), true)
  // 进行中没有 run_id（null / 空串 / 空白）：不可停——不知道要取消哪个 run
  assert.equal(canStop({ status: 'running', run_id: null }), false)
  assert.equal(canStop({ status: 'running', run_id: '' }), false)
  assert.equal(canStop({ status: 'running', run_id: '   ' }), false)
  assert.equal(canStop({ status: 'pending', run_id: undefined }), false)
  // 终态即便还留着旧 run_id 也不可停；空状态也不可停
  for (const status of ['done', 'error', 'cancelled', 'interrupted', '']) {
    assert.equal(canStop({ status, run_id: 'run-1' }), false, `终态 ${status || '(空)'} 不应显示停止按钮`)
  }
  assert.equal(canStop({ status: null, run_id: 'run-1' }), false)
})

t('④ canDelete：有 session_id 才能删', () => {
  assert.equal(canDelete({ session_id: 'sess-1' }), true)
  assert.equal(canDelete({ session_id: '' }), false)
  assert.equal(canDelete({ session_id: '  ' }), false)
})

t('⑤ 二次点击确认：第一次上膛、同 id 再点触发、换 id 改上膛；文案跟随上膛', () => {
  const first = confirmStep(null, 's1')
  assert.deepEqual(first, { armed: 's1', fire: false }, '第一次点只能上膛，不得直接删除')
  assert.equal(deleteLabel(first.armed, 's1'), '确认删除？')
  assert.equal(deleteLabel(first.armed, 's2'), '删除', '上膛只影响当前行，别的行仍是「删除」')

  const second = confirmStep(first.armed, 's1')
  assert.deepEqual(second, { armed: null, fire: true }, '同一行第二次点才真正执行，并清掉上膛')
  assert.equal(deleteLabel(second.armed, 's1'), '删除')

  const other = confirmStep('s1', 's2')
  assert.deepEqual(other, { armed: 's2', fire: false }, '点别的行改上膛，不得误触发删除')
})

t('⑥ 结论摘要：首行截断进列表；终态可展开完整 summary；运行中/空摘要不展开', () => {
  assert.equal(summaryFirstLine('第一行\n第二行'), '第一行')
  assert.equal(summaryFirstLine('\n  \n真正首行\n尾巴'), '真正首行')
  assert.equal(summaryFirstLine(''), '')
  assert.equal(summaryFirstLine(null), '')
  const long = 'x'.repeat(100)
  assert.equal(summaryFirstLine(long), `${'x'.repeat(80)}…`)
  assert.equal(summaryFirstLine(long, 10), `${'x'.repeat(10)}…`)

  const full = '第一行结论\n\n补充细节：很多很多字'
  assert.equal(expandedSummary({ status: 'done', summary: full }), full, '终态要保留完整 summary 可展开')
  assert.equal(expandedSummary({ status: 'error', summary: '失败原因' }), '失败原因')
  assert.equal(expandedSummary({ status: 'running', summary: full }), '', '运行中不显示 summary')
  assert.equal(expandedSummary({ status: 'pending', summary: full }), '', '排队中不显示 summary')
  assert.equal(expandedSummary({ status: 'done', summary: '' }), '')
  assert.equal(expandedSummary({ status: 'done', summary: null }), '')
})

t('⑦ 接线：Aside 走服务端操作与重拉、二次确认、错误常驻；App 有返回父会话', () => {
  const aside = read('src/features/panels/Aside.tsx')
  assert.ok(aside.includes("from './teammate-row'"), 'Aside 必须用纯函数模块的判据')
  for (const want of ['canStop(', 'canDelete(', 'confirmStep(', 'deleteLabel(', 'statusLabel(', 'statusTone(', 'expandedSummary(']) {
    assert.ok(aside.includes(want), `Aside 没接上 ${want}`)
  }
  assert.ok(aside.includes('api.cancel(runId)'), '停止队友必须走 api.cancel(run_id)')
  assert.ok(aside.includes('api.deleteSession(s.session_id)'), '删除队友必须走 api.deleteSession')
  assert.ok(aside.includes('subs.reload()'), '操作成功后必须重拉名册（服务器权威，不本地改状态）')
  assert.ok(aside.includes('notice notice--err'), '操作失败必须在块内显示 notice--err')
  assert.ok(!/window\.confirm\s*\(/.test(aside), '不得用 window.confirm 做确认')
  assert.ok(!/title=\{s\.summary/.test(aside), 'summary 不得再塞进 title tooltip')
  assert.ok(aside.includes('<details'), '终态 summary 必须可展开')

  const app = read('src/app/App.tsx')
  assert.ok(app.includes('parent_session_id'), '顶栏必须看 session.parent_session_id')
  assert.ok(app.includes('返回父会话'), '顶栏必须提供「返回父会话」入口')
  assert.ok(app.includes('队友会话'), '顶栏必须标出「队友会话」')

  const css = read('src/styles/panels.css')
  const actions = /\.teamrow__actions\s*\{([^}]*)\}/.exec(css)
  assert.ok(actions, 'panels.css 缺 .teamrow__actions 规则')
  assert.match(actions[1], /flex-wrap:\s*wrap/, '队友按钮行任何宽度都必须能换行')
  const row = /\.teamrow\s*\{([^}]*)\}/.exec(css)
  assert.ok(row, 'panels.css 缺 .teamrow 规则')
  assert.match(row[1], /flex-wrap:\s*wrap/, '队友行本身也要能换行')
  assert.ok(!/@media/.test(css), 'panels.css 不得新增 @media 块（900px 断点只在 settings.css 一处）')

  // 共享映射唯一一处：tool-team 不再自带一份 STATUS_LABEL。
  const toolTeam = read('src/features/chat/tool-team.ts')
  assert.ok(!/STATUS_LABEL/.test(toolTeam), 'tool-team 不得再保留第二份状态标签映射（复用 text/teammate.ts）')
  assert.ok(toolTeam.includes("from '../../text/teammate'"), 'tool-team 必须复用共享映射')
})

let failed = 0
for (const [name, fn] of cases) {
  try {
    fn()
    console.log(`  ok  ${name}`)
  } catch (e) {
    failed++
    console.error(`  FAIL ${name}\n       ${String(e.message).replace(/\n/g, '\n       ')}`)
  }
}
if (failed > 0) {
  console.error(`teammate-row: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`teammate-row: 全部 ${cases.length} 个用例通过`)
