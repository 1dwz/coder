// 提示/错误条的契约（纯逻辑 + 静态接线检查）。
//
// 为什么值得钉住：这几条规则都不是「风格偏好」，每一条对应一个实测过的坏结果：
//   1. 提示级必须能自动消失 —— 旧实现只有一条 error 通道，状态提示永远挂着；
//   2. 错误级**不许**自动消失 —— 自动消失的错误等于没报（人可能正在别的窗口）；
//   3. 同一条重复写入不得重置计时 —— 失联期间轮询连失几十次，续期会让提示永不消失；
//   4. 关闭只能靠 ✕，整条不可点 —— 否则想选中复制错误文案就会把它关掉；
//   5. 条子必须融进布局（宽度与输入区一致），不得再 `position:absolute` 盖住输入区。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import {
  INFO_NOTICE_MS, NOTICE_KIND, noticeExpired, noticeRole, nextNotice, makeNotice,
} from './notice.js'

let n = 0
const t = (msg, fn) => {
  fn()
  n++
  console.log(`  ok  ${msg}`)
}

const NOW = 1_000_000

t('空文案 = 没有提示（null），据此收起条子', () => {
  assert.equal(makeNotice('', NOTICE_KIND.ERROR, NOW), null)
  assert.equal(makeNotice(null, NOTICE_KIND.INFO, NOW), null)
  assert.equal(makeNotice(undefined, NOTICE_KIND.ERROR, NOW), null)
  assert.equal(nextNotice(null, '', NOTICE_KIND.ERROR, NOW), null, '清空必须归约成 null')
})

t('级别只有两种，未知值一律按错误处理（代价不对称）', () => {
  assert.equal(makeNotice('x', NOTICE_KIND.INFO, NOW).kind, 'info')
  assert.equal(makeNotice('x', NOTICE_KIND.ERROR, NOW).kind, 'error')
  // 写错了级别时按 error：把提示误标成错误只是不够醒目；把错误标成提示会悄悄自愈消失。
  assert.equal(makeNotice('x', 'warn', NOW).kind, 'error')
  assert.equal(makeNotice('x', undefined, NOW).kind, 'error')
})

t('提示级到期自动消失，错误级永不自动消失', () => {
  const info = makeNotice('状态已刷新', NOTICE_KIND.INFO, NOW)
  const err = makeNotice('请求失败', NOTICE_KIND.ERROR, NOW)
  assert.equal(noticeExpired(info, NOW + INFO_NOTICE_MS - 1), false, '未到期不得提前消失')
  assert.equal(noticeExpired(info, NOW + INFO_NOTICE_MS), true)
  assert.equal(noticeExpired(err, NOW + INFO_NOTICE_MS * 100), false, '错误必须由人看见')
  assert.equal(noticeExpired(null, NOW), false)
})

t('同一条重复写入保留原对象（不重置计时、不换引用）', () => {
  const a = nextNotice(null, '与服务器失联', NOTICE_KIND.ERROR, NOW)
  const b = nextNotice(a, '与服务器失联', NOTICE_KIND.ERROR, NOW + 30_000)
  assert.equal(b, a, '重复写同一条必须返回原对象')
  assert.equal(b.at, NOW, '计时不得被续期：失联期轮询连失几十次，续期会让 info 级提示永不消失')
})

t('文案或级别变了就是新的一条（重新计时）', () => {
  const a = nextNotice(null, 'A', NOTICE_KIND.INFO, NOW)
  const b = nextNotice(a, 'B', NOTICE_KIND.INFO, NOW + 1000)
  assert.notEqual(b, a)
  assert.equal(b.at, NOW + 1000)
  const c = nextNotice(a, 'A', NOTICE_KIND.ERROR, NOW + 2000)
  assert.notEqual(c, a, '级别变了必须换对象，否则 React 不会重渲染、配色不会变')
  assert.equal(c.kind, 'error')
})

t('无障碍语义：错误 alert、提示 status', () => {
  assert.equal(noticeRole(NOTICE_KIND.ERROR), 'alert')
  assert.equal(noticeRole(NOTICE_KIND.INFO), 'status')
})

// ---------------------------------------------------------------------------
// 静态接线：这三条是「改了 App 忘了改另一半」的高发处（本仓最高频的真实事故）。
// ---------------------------------------------------------------------------

const read = (f) => readFileSync(fileURLToPath(new URL(`./${f}`, import.meta.url)), 'utf8')
const app = read('App.jsx')
const bar = read('noticeBar.jsx')
const hook = read('useNotice.js')
const css = read('styles.css')

t('App 必须走 notice 模块，不得再裸用一条 error 字符串 + error-bar', () => {
  assert.match(app, /useNotice\(\)/, 'App 必须用 useNotice（状态 + 自动消失定时器）')
  assert.match(app, /createBannerMachine\(\(v\) => setNotice\(v, NOTICE_KIND\.ERROR\)\)/,
    '失联横幅必须经 setNotice 写入（且标 error 级）——旧写法把它直接塞进 error 字符串')
  assert.doesNotMatch(app, /className="error-bar"/, 'error-bar 已整体替换为 NoticeBar')
  // 只禁**裸** setError（提示条那条通道）；`goalCtl.setError` 是目标面板自己的行内错误，
  // 是另一个通道，不属于本条。用 matchAll 而不是 doesNotMatch：后者失败时会把整份 App.jsx
  // 打印出来（两万行），噪音把真正的原因淹没。
  const bare = [...app.matchAll(/(?<![\w.])setError\(/g)].length
  assert.equal(bare, 0, 'App 不该再有裸 setError（提示条状态只由 useNotice 持有）')
  assert.match(app, /\{noticeBar\}[\s\S]{0,400}?<Composer/, '提示条必须渲染在输入区**之前**（正上方）')
  assert.match(app, /\{!current && noticeBar\}/, '无会话的空状态页也要能看见提示（启动时失联就发生在这里）')
})

t('关闭只能靠 ✕：整条不可点，文案可选中', () => {
  assert.doesNotMatch(bar, /onClick=\{onClose\}[^>]*>\s*\{notice\.text\}/,
    '整条 onClick=关闭 会让「选中复制错误文案」把它关掉')
  assert.match(bar, /className="nb-close"/, '必须有独立的关闭按钮')
  assert.match(css, /\.nb-text\s*\{[^}]*user-select:\s*text/, '文案必须可选中（错误文案常要复制去找原因）')
  assert.match(css, /\.nb-text\s*\{[^}]*max-height:[^}]*overflow-y:\s*auto/,
    '长错误文案必须自己滚动，不得抻满屏幕')
})

t('样式不得退回覆盖式绝对定位', () => {
  const body = /\.notice-bar\s*\{([^}]*)\}/.exec(css)?.[1] || ''
  assert.ok(body, 'styles.css 必须定义 .notice-bar')
  assert.doesNotMatch(body, /position:\s*absolute/,
    'position:absolute 铺满底部会盖住输入区（用户实测截图），必须融进布局')
  assert.match(body, /width:\s*100%/, '宽度必须写死（.main 是 flex 列，auto margin 会顶掉 stretch）')
  assert.match(css, /\.notice-bar\.error\s*\{/, '错误级配色缺失')
  assert.match(css, /\.notice-bar\.info\s*\{/, '提示级配色缺失')
})

t('停止成功不再弹提示（用户自己按的按钮，再告诉他一次是噪声）', () => {
  const stale = ['已发送停止请求', '（点击关闭）'].filter((s) => app.includes(s))
  assert.deepEqual(stale, [], `这些文案已删除，不得再回来：${stale.join('、')}`)
})

t('定时器只认提示级，且到期只清自己那一条', () => {
  assert.match(hook, /notice\.kind !== NOTICE_KIND\.INFO\) return undefined/,
    '错误级不得挂定时器（错误必须由人看见或由写入方自愈）')
  assert.match(hook, /cur === notice \? null : cur/,
    '旧定时器不得吞掉期间新写入的提示')
})

console.log(`\n全部 ${n} 个用例通过`)
