/**
 * 门禁：角色切换的判据与接线。
 *
 * Node 26 直接 import `.ts`（类型剥离），所以行为部分跑的是**真实实现**
 * （`src/features/chat/role-menu.ts`），不是复制一份判据。
 *
 * 守的失败模式（都属于「界面照常渲染、只是事实错了」）：
 * ① 把只能派发的专业角色（`reviewer` / `researcher`）列成可选项 —— 点下去后端 400；
 *    改坏 `isEntry`（恒 true）即红。
 * ② 在会话里拿全局默认当「当前角色」—— 会话绑定与全局默认可以不同；
 *    改坏 `effectiveId`（恒取 `selected`）即红。
 * ③ 用 `default` 标记猜当前角色 / 自己按历史行判锁 —— 改坏 `pickBlockReason` 的锁定分支即红。
 * ④ chip 上在读数未到时显示一个假身份 —— 改坏 `roleSummary` 的缺省分支即红。
 * ⑤ 弹层落进 `.composer__box`（焦点/层叠错位）或不再从输入区向上展开 —— 静态不变量即红。
 * ⑥ 设置页与弹层各写一份判据 —— 共用 import 断言即红。
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

import {
  capsLabel,
  effectiveId,
  isEntry,
  pickBlockReason,
  roleHint,
  roleLabel,
  roleSummary,
  selectableRows,
} from '../src/features/chat/role-menu.ts'

const ROOT = fileURLToPath(new URL('..', import.meta.url))
const read = (p) => readFileSync(join(ROOT, p), 'utf8')

const row = (id, extra = {}) => ({ id, name: id.toUpperCase(), entry: true, builtin: true, ...extra })
const view = (agents, extra = {}) => ({ root: '/agents', selected: 'coder', agents, ...extra })

const cases = []
const t = (name, fn) => cases.push([name, fn])

t('自检：模块导出齐全（改名会让下面几条空跑）', () => {
  for (const f of [capsLabel, effectiveId, isEntry, pickBlockReason, roleHint, roleLabel, roleSummary, selectableRows]) {
    assert.equal(typeof f, 'function')
  }
})

t('① 只有入口角色能选：reviewer / researcher 不进弹层清单', () => {
  const v = view([row('coder'), row('reviewer', { entry: false }), row('researcher', { entry: false })])
  assert.deepEqual(selectableRows(v).map((a) => a.id), ['coder'])
  assert.equal(isEntry(row('reviewer', { entry: false })), false)
  // `selectable` 是同一个事实的旧字段名：只有它说 false 也算不可选。
  assert.equal(isEntry(row('x', { entry: undefined, selectable: false })), false)
  // 两个字段都没有（旧后端）按可选处理：多列一行比静默藏掉一个真能选的角色代价小。
  assert.equal(isEntry({ id: 'x', name: 'X' }), true)
  assert.deepEqual(selectableRows(null), [])
})

t('② 当前角色：有会话读 session_selected，没会话读 selected（不拿 default 猜）', () => {
  const v = view([row('coder', { default: true }), row('debug')], {
    selected: 'coder',
    session_selected: 'debug',
  })
  assert.equal(effectiveId(v, 's1'), 'debug')
  assert.equal(effectiveId(v, null), 'coder')
  // 读数缺失不编一个身份
  assert.equal(effectiveId(null, 's1'), '')
  assert.equal(effectiveId(view([]), 's1'), '')
})

t('③ 不可选的原因：非入口 / 无会话 / 已锁定 / 已是当前，四种分开说', () => {
  const ctx = { sessionId: 's1', locked: false, current: 'coder' }
  assert.equal(pickBlockReason(row('debug'), ctx), null)
  assert.match(pickBlockReason(row('reviewer', { entry: false }), ctx), /派发/)
  assert.match(pickBlockReason(row('debug'), { ...ctx, sessionId: null }), /会话/)
  assert.match(pickBlockReason(row('debug'), { ...ctx, locked: true }), /锁定/)
  assert.equal(pickBlockReason(row('coder'), ctx), '当前角色')
  // 锁定优先于「已是当前」：锁住的会话里当前项也不给可点的暗示
  assert.match(pickBlockReason(row('coder'), { ...ctx, locked: true }), /锁定/)
})

t('④ 受限徽标区分「没写 groups」与「显式空 groups」', () => {
  assert.equal(capsLabel(row('old', { groups_declared: false, groups: [] })), null)
  assert.equal(capsLabel(row('none', { groups_declared: true, groups: [] })), '无工作区工具')
  assert.equal(capsLabel(row('nomcp', { allowed_mcp_servers: [] })), '无 MCP')
  assert.equal(capsLabel(row('some', { allowed_mcp_servers: ['github'] })), null)
})

t('⑤ 显示名与说明：name 空回落 id；description 优先、空白折叠成一行', () => {
  assert.equal(roleLabel({ id: 'x', name: '  ' }), 'x')
  assert.equal(roleLabel({ id: 'x', name: ' x ' }), 'x')
  assert.equal(roleHint({ id: 'x', name: 'X', description: '  一句\n  说明 ', when_to_use: '不该出现' }), '一句 说明')
  assert.equal(roleHint({ id: 'x', name: 'X', when_to_use: ' 何时\n用 ' }), '何时 用')
  assert.equal(roleHint({ id: 'x', name: 'X' }), '')
})

t('⑥ chip 读数：未到说读取中、失败说失败、锁定带标记（不显示假身份）', () => {
  const v = view([row('coder'), row('debug')], { session_selected: 'debug', locked: true })
  assert.equal(roleSummary(v, 's1', null), 'DEBUG · 已锁定')
  assert.equal(roleSummary(v, null, null), 'CODER')
  assert.equal(roleSummary(undefined, 's1', null), '读取中…')
  assert.equal(roleSummary(undefined, 's1', '网络错误'), '读取失败')
  // 有旧读数时一次失败不清空界面（保留上一份读数）
  assert.equal(roleSummary(v, 's1', '网络错误'), 'DEBUG · 已锁定')
})

t('⑦ 弹层接线：Composer 平铺 chip + 弹层是 .composer 直接子节点', () => {
  const composer = read('src/features/chat/Composer.tsx')
  assert.match(composer, /import \{ useRoleMenu \} from '\.\/RoleMenu'/, 'Composer 必须接上角色弹层')
  assert.match(composer, /data-rolemenu-trigger/, 'chip 要标 trigger（外部点击关闭时把它算内部，否则点一下等于没反应）')
  assert.match(composer, /\{roleMenu\.menu\}/, '弹层必须由 Composer 摆在 .composer 下（包进组件会落进 __box）')
  const menuAt = composer.indexOf('{roleMenu.menu}')
  const boxEnd = composer.lastIndexOf('</div>', menuAt)
  assert.ok(menuAt > boxEnd, '弹层节点必须在 composer__box 之后')
  const hook = read('src/features/chat/RoleMenu.tsx')
  assert.match(hook, /api\.agents\(session\.id\)/, '清单必须带 session_id（否则拿不到会话绑定与 locked）')
  assert.match(hook, /api\.selectAgent\(id, session\.id\)/, '切换必须带 session_id（不带会改掉全局默认）')
  assert.match(hook, /composer__menu modelmenu rolemenu/, '弹层复用 .composer__menu（向上展开由 layout ⑨ 守）')
  assert.doesNotMatch(hook, /messages\.length|count_messages/, '锁定只认服务端 locked，前端不按历史行自己判')
})

t('⑧ 设置页与弹层共用同一份判据（不许各写一份）', () => {
  const agents = read('src/features/settings/sections/Agents.tsx')
  assert.match(agents, /from '\.\.\/\.\.\/chat\/role-menu'/, '设置页必须 import 共用判据')
  assert.doesNotMatch(agents, /function capsLabel/, '设置页不得再自带一份 capsLabel')
  assert.match(agents, /api\.selectAgent\(id, null\)/, '「设为默认」必须不带 session_id（两条写入互不影响）')
  assert.match(agents, /仅派发/, '非入口角色要有可见标记，而不是给一个点了会 400 的按钮')
})

t('⑨ chip 读数是常驻的：只在弹层打开时拉会让关着的 chip 永远写「读取中…」', () => {
  // 真实缺陷（2026-12-28 截图）：usePoll(..., enabled=open) 时 chip 恒显示「读取中…」，
  // 用户看不出当前身份。把第四个参数改回 open / false 即红。
  const hook = read('src/features/chat/RoleMenu.tsx')
  const m = /usePoll\(\(\) => api\.agents\(session\.id\), \[session\.id\], 0([^)]*)\)/.exec(hook)
  assert.ok(m, '找不到角色读数的 usePoll 调用（判据失联）')
  assert.equal(m[1].trim(), '', '角色读数不得按 open/enabled 门控：chip 关着时也要有真实角色名')
  // 锁定标记要能被动刷新：首条消息落库后 Chat 派发事件，hook 复核一次（仍读服务端 locked）。
  assert.match(hook, /ROLE_LOCK_EVENT/, 'hook 必须订阅锁定复核事件')
  assert.match(read('src/features/chat/Chat.tsx'), /notifyRoleLock\(\)/, 'Chat 必须在历史重拉后通知复核')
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
  console.error(`role-menu: ${failed}/${cases.length} 失败`)
  process.exit(1)
}
console.log(`role-menu: 全部 ${cases.length} 个用例通过`)