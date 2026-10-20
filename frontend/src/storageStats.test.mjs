// `storageStats.js` 的行为契约（无框架，node 直接跑）：
//   node frontend/src/storageStats.test.mjs
//
// 守的是两条会把「体检报告」变成误导的东西：
//   1) 「读不到」显示成 0 —— 后端刻意用 null 区分故障与健康值，界面抹平它就是伪装健康；
//   2) 判读缺失 —— `wal_bytes > main_bytes`、`integrity_ok: null` 这些数不带说明就是天书，
//      而这台服务器历史上真出过 WAL 丢数据的事。
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { formatBytes, formatDuration, storageRows, warnCount, degradedText, LLM_CALL_MODES } from './storageStats.js'
import { getHealth } from './api.js'

import { runCases } from './testRunner.mjs'
const cases = []
const t = (name, fn) => cases.push([name, fn])
const byLabel = (rows, prefix) => rows.find((r) => r.label.startsWith(prefix))

t('formatBytes：0 与量级切换都按人类读法', () => {
  assert.equal(formatBytes(0), '0 B')
  assert.equal(formatBytes(1023), '1023 B')
  assert.equal(formatBytes(1024), '1.00 KB')
  assert.equal(formatBytes(1536), '1.50 KB')
  assert.equal(formatBytes(10 * 1024 * 1024), '10.0 MB')
  assert.equal(formatBytes(1048576 * 1024), '1.00 GB')
})

t('formatBytes：不可用值一律 — 而不是 0 B（故障不得伪装成健康）', () => {
  for (const bad of [null, undefined, NaN, -1, '1024', {}, Infinity, -Infinity]) {
    assert.equal(formatBytes(bad), '—', `输入 ${String(bad)}`)
  }
})

t('formatDuration：秒 / 分 / 时 / 天四档', () => {
  assert.equal(formatDuration(45), '45秒')
  assert.equal(formatDuration(120), '2分')
  assert.equal(formatDuration(125), '2分5秒')
  assert.equal(formatDuration(3600 * 3 + 60 * 12), '3小时12分')
  assert.equal(formatDuration(3600 * 26), '1天2小时')
  assert.equal(formatDuration(null), '—')
})

t('真实载荷：每行的值都取自对应读数', () => {
  const rows = storageRows({
    status: 'degraded',
    uptime_secs: 560,
    rss_bytes: 26963968,
    db: { main_bytes: 172032, wal_bytes: 1137152, shm_bytes: 32768, wal_dominant: true, integrity_ok: true },
    messages: { total: 1, superseded: 0, bytes: 22851, images_bytes: 0 },
    snapshots: { count: 3, bytes: 1024 },
    runs: { active_entries: 0, queued_total: 0 },
    mcp: { connected: 3, failed: 1, idle: 1, total: 5 },
    plugins: { connected: 0, failed: 0 },
  })
  assert.equal(byLabel(rows, '总体状态').value, 'degraded')
  assert.equal(byLabel(rows, '总体状态').warn, true)
  assert.equal(byLabel(rows, '数据库（主库').value, '168.0 KB / 1.08 MB / 32.0 KB')
  assert.equal(byLabel(rows, '数据库（主库').warn, true, 'WAL 显著大于主库必须标出来')
  assert.ok(byLabel(rows, '数据库（主库').hint.includes('WAL'))
  assert.equal(byLabel(rows, '可撤销的文件快照').value, '3 项 / 1.00 KB')
  assert.equal(byLabel(rows, 'MCP').value, '3 / 1')
  assert.equal(byLabel(rows, 'MCP').warn, true)
  assert.ok(warnCount(rows) >= 3)
})

t('空对象 / null 也不能崩：所有行照常出现，值全是 —', () => {
  for (const input of [null, undefined, {}, 42]) {
    const rows = storageRows(input)
    assert.ok(rows.length >= 10, '行数不得因缺字段而减少（少一行就是悄悄骗人）')
    for (const r of rows) {
      assert.ok(typeof r.value === 'string' && r.value.length > 0, `${r.label} 必须有值`)
      assert.ok(typeof r.hint === 'string' && r.hint.length > 0, `${r.label} 必须带判读`)
    }
    assert.equal(byLabel(rows, '数据库（主库').value, '— / — / —')
    assert.equal(byLabel(rows, '总体状态').value, '—')
  }
})

t('子代理并发：占用/排队/上限三读数，且三种状态说三种话', () => {
  // ① 正常空闲：给出三读数与「单批与全进程是两个数」的解释
  const idle = byLabel(
    storageRows({ subagents: { limit: 8, in_use: 2, waiting: 0, per_batch_limit: 5 } }),
    '子代理并发',
  )
  assert.equal(idle.value, '2 / 0 / 8', '格式必须是 占用 / 排队 / 上限')
  assert.match(idle.hint, /单批并发是另一个数（5）/, '必须点明单批与全进程是两个数')
  assert.equal(idle.warn, false, '空闲不是异常')

  // ② 有排队：必须说明「这是正常忙态」并指出该去哪调大上限。
  //    为什么这条重要：排队看起来像故障，若不说清，用户会以为进程卡住了。
  const busy = byLabel(
    storageRows({ subagents: { limit: 4, in_use: 4, waiting: 7, per_batch_limit: 5 } }),
    '子代理并发',
  )
  assert.equal(busy.value, '4 / 7 / 4')
  assert.match(busy.hint, /正常忙态/, '排队必须明说是正常忙态，否则用户会把忙态当故障')
  assert.match(busy.hint, /提问与目标/, '必须指出上限在哪调（否则用户只能去猜）')
  assert.equal(busy.warn, false, '排队不报警：见红就麻木，而忙态不是故障')

  // ③ 读不到（旧服务器 / 字段缺失）：显 — 且明说读不到，不得伪装成 0
  for (const h of [{}, { subagents: null }, { subagents: {} }, null]) {
    const r = byLabel(storageRows(h), '子代理并发')
    assert.equal(r.value, '—', '读不到 ≠ 0')
    assert.match(r.hint, /读不到|旧版本/, `${JSON.stringify(h)} 的 hint 必须说明读不到`)
  }
})

t('integrity_ok 为 null 是「尚未校验」，不算异常', () => {
  const rows = storageRows({ db: { integrity_ok: null } })
  const r = byLabel(rows, '数据库完整性')
  assert.equal(r.value, '—')
  assert.equal(r.warn, false, '未知不等于坏')
  assert.ok(r.hint.includes('尚未校验'))
})

t('健康载荷：一个红色都不许有（避免见红就麻木）', () => {
  const rows = storageRows({
    status: 'ok',
    db: { main_bytes: 100, wal_bytes: 10, shm_bytes: 0, wal_dominant: false, integrity_ok: true },
    messages: { total: 10, superseded: 1, bytes: 100, images_bytes: 0 },
    snapshots: { count: 0, bytes: 0 },
    runs: { active_entries: 1, queued_total: 2 },
    mcp: { connected: 4, failed: 0 },
    plugins: { connected: 1, failed: 0 },
  })
  assert.equal(warnCount(rows), 0, JSON.stringify(rows.filter((r) => r.warn)))
})

t('degradedText：把判据码翻译成人话，并保留「该做什么不同」的区分', () => {
  assert.match(degradedText(['db_probe_failed']), /立刻处理/)
  assert.match(degradedText(['mcp_failed']), /进程本身正常/)
  // 常驻任务停摆 = 进程活着但后台不再干活，属「必须处理」那一类
  assert.match(degradedText(['resident_stalled']), /停摆/)
  assert.match(degradedText(['resident_stalled']), /重启/)
  // 多条同时触发时要全部列出，不能只报第一个
  const both = degradedText(['integrity_check_failed', 'plugins_failed'])
  assert.match(both, /完整性/)
  assert.match(both, /插件/)
  assert.equal(degradedText([]), '没有判据触发（与 status=ok 一致）')
})

t('degradedText：未知判据原样报出、缺字段回退 null（不得假装认识）', () => {
  assert.match(degradedText(['brand_new_rule']), /未知判据：brand_new_rule/)
  assert.equal(degradedText(undefined), null)
  assert.equal(degradedText(null), null)
  assert.equal(degradedText('mcp_failed'), null, '非数组按缺失处理，不能把字符串逐字符当成列表')
})

t('总体状态行的 hint 会用判据文案替掉「自己看标红的行」', () => {
  const rows = storageRows({ status: 'degraded', degraded_because: ['mcp_failed'], mcp: { failed: 1, total: 3 } })
  const st = byLabel(rows, '总体状态')
  assert.equal(st.warn, true)
  assert.match(st.hint, /MCP/)
  // 旧服务器没有该字段 → 退回原来的指路文案，而不是显示 undefined
  const legacy = byLabel(storageRows({ status: 'degraded' }), '总体状态')
  assert.match(legacy.hint, /看下面标红的行/)
})

t('失败项要点名：计数只说坏了几个，名字才让人能动手', () => {
  const rows = storageRows({
    status: 'degraded',
    degraded_because: ['mcp_failed', 'plugins_failed'],
    mcp: { connected: 3, failed: 2, failed_detail: [{ name: 'zzz', error: '握手失败' }, { name: 'aaa', error: '端口被占用' }] },
    plugins: { connected: 1, failed: 1, failed_detail: [{ name: 'p1', error: 'x' }] },
  })
  // 顺序按**后端给来的顺序**原样显示（排序是后端的职责，前端再排一次就是第二份判据）
  assert.match(byLabel(rows, 'MCP').hint, /失败的是：zzz、aaa/)
  assert.match(byLabel(rows, '插件').hint, /失败的是：p1/)

  // 有计数没有名字（旧服务器）：退回笼统说法，**不许**暗示「没有失败项」
  const legacy = storageRows({ mcp: { connected: 3, failed: 1 } })
  const lrow = byLabel(legacy, 'MCP')
  assert.equal(lrow.warn, true, '旧读数仍要标红')
  assert.doesNotMatch(lrow.hint, /失败的是/, '点不出名字时不许编一个')
  assert.doesNotMatch(lrow.hint, /没有失败|均正常/, '读不到名字不等于没有失败')

  // 脏数据（空数组 / 缺 name）不得留下「（失败的是：）」这种空壳
  const dirty = storageRows({ mcp: { failed: 1, failed_detail: [{ error: '没有名字' }, null] } })
  assert.doesNotMatch(byLabel(dirty, 'MCP').hint, /失败的是：/)
})

t('getHealth：降级时的 503 仍要交出读数（体检报告的正文才是产品）', async () => {
  const calls = []
  globalThis.fetch = async (path) => {
    calls.push(path)
    return {
      status: 503,
      ok: false,
      json: async () => ({ status: 'degraded', mcp: { connected: 3, failed: 1 } }),
    }
  }
  const h = await getHealth()
  assert.equal(calls[0], '/api/health')
  assert.equal(h.status, 'degraded', '非 2xx 但响应体可读 → 必须当成取到了')
  // 两处都要标：总体状态本身 + 造成降级的那一项（只标一个都不够指路）
  assert.equal(warnCount(storageRows(h)), 2)

  // 拿不到可解析响应体时才算失败（网络断了 / 返回 HTML）
  globalThis.fetch = async () => ({ status: 502, ok: false, json: async () => { throw new Error('no json') } })
  await assert.rejects(() => getHealth(), /502/)
})


// —— 「常驻后台任务」这一行 ——
// 周期维护 / MCP 热重载 / 插件热重载 / 局域网监听停摆时，HTTP 仍正常响应、
// uptime 照样增长；这一行是唯一能回答「后台还在干活吗」的读数。最怕两种伪装：
// 读不到时显示成「没停摆」，以及有任务在 panic 却与一切正常长得一样。
t('常驻任务：停摆要点名并进告警，panic 计数要合计', () => {
  const rows = storageRows({
    status: 'degraded',
    degraded_because: ['resident_stalled'],
    residents: {
      total: 4,
      omitted: 0,
      list: [
        { name: 'maintenance', interval_secs: 3600, age_secs: 14400, panics: 2, last_panic: '磁盘忙', stalled: true },
        { name: 'mcp_watch', interval_secs: 5, age_secs: 1, panics: 0, stalled: false },
        { name: 'plugin_watch', interval_secs: 5, age_secs: 1, panics: 0, stalled: false },
        { name: 'lan_supervisor', interval_secs: 2, age_secs: 1, panics: 0, stalled: false },
      ],
    },
  })
  const row = byLabel(rows, '常驻后台任务')
  assert.ok(row, '这一行必须存在')
  assert.equal(row.value, '4 / 2', '总数与 panic 合计要分开报')
  assert.equal(row.warn, true)
  assert.match(row.hint, /maintenance/, '点名是哪一个停摆（计数只说坏了几个）')
  assert.ok(warnCount(rows) >= 2, '总体状态行 + 这一行都要标')
  // 全部正常时不许留红（避免见红就麻木）
  const okRows = storageRows({
    status: 'ok',
    residents: { total: 1, omitted: 0, list: [{ name: 'maintenance', interval_secs: 3600, age_secs: 10, panics: 0, stalled: false }] },
  })
  assert.equal(byLabel(okRows, '常驻后台任务').warn, false)
  assert.equal(byLabel(okRows, '常驻后台任务').value, '1 / 0')
})

t('常驻任务：读不到时显 — 而非 0 / 空数组（不得把读不到伪装成没停摆）', () => {
  for (const h of [{}, { residents: {} }, { residents: { list: null } }, 42]) {
    const row = byLabel(storageRows(h), '常驻后台任务')
    assert.ok(row, '这一行必须存在（少一行就是悄悄骗人）')
    assert.equal(row.value, '— / —', `缺字段时不得显成 0：${JSON.stringify(h)}`)
    assert.equal(row.warn, false, '读不到不等于停摆')
    assert.doesNotMatch(row.hint, /停摆的是/, '点不出名字时不许编一个')
  }
})

// —— 「最近一次 LLM 调用」这一行 ——
// 这一行的全部价值是回答「上次上游到底怎么了」，所以最怕两种伪装：
// 没数据时给出结论、以及把流式「只建立了连接」说成整轮成功。
t('没有 LLM 读数时显示 —，不得伪装成成功或失败', () => {
  for (const h of [{}, { llm: {} }, { llm: { last_call: null } }]) {
    const row = byLabel(storageRows(h), '最近一次 LLM 调用')
    assert.ok(row, '这一行必须存在')
    assert.equal(row.value, '—', `空读数必须是 —：${JSON.stringify(h)}`)
    assert.ok(!/成功|失败|已连通/.test(row.value + row.hint), `空读数不能带结论：${row.hint}`)
    assert.equal(row.warn, false, '没调用过不是告警')
  }
})

t('LLM 成功按模式给不同说法（流式建立 ≠ 整轮成功）', () => {
  const chat = byLabel(
    storageRows({ llm: { last_call: { ok: true, mode: 'chat', attempts: 1 }, age_secs: 42 } }),
    '最近一次 LLM 调用',
  )
  assert.equal(chat.value, '成功 · 42秒')
  assert.match(chat.hint, /含重试共 1 次请求/)
  const s = byLabel(
    storageRows({ llm: { last_call: { ok: true, mode: 'stream_setup', attempts: 3 }, age_secs: 180 } }),
    '最近一次 LLM 调用',
  )
  assert.equal(s.value, '已连通 · 3分', '流式建立成功不得写成整轮成功')
  assert.match(s.hint, /正文失败/)
  assert.equal(s.warn, false)
})

t('LLM 最终失败：原因进 hint 并计入需留意', () => {
  const rows = storageRows({
    llm: {
      last_call: {
        ok: false, mode: 'chat', attempts: 4,
        error: '上游服务错误: 200 内嵌 api_error/api_error: api_error',
      },
      age_secs: 60,
    },
  })
  const row = byLabel(rows, '最近一次 LLM 调用')
  assert.equal(row.value, '失败 · 1分')
  assert.match(row.hint, /api_error/, '只说「失败」等于没报告，原因必须带上来')
  assert.equal(row.warn, true)
  assert.ok(warnCount(rows) >= 1, '失败要进入「N 项需留意」计数')
})

t('后端 CallMode 字面量与前端映射不脱节（跨语言契约）', () => {
  const rs = readFileSync(new URL('../../crates/app/src/llm/mod.rs', import.meta.url), 'utf8')
  const at = rs.indexOf('impl CallMode')
  assert.ok(at >= 0, '没找到 impl CallMode —— 生产侧改名了，先确认守卫还守得住')
  const lits = [...rs.slice(at).matchAll(/=> "([a-z_]+)"/g)].map((m) => m[1]).slice(0, 4)
  assert.ok(lits.length >= 2, `没解析到 mode 字面量集合，正则失配=假护栏：${lits}`)
  assert.deepEqual(
    [...LLM_CALL_MODES].sort(),
    [...lits].sort(),
    '前端映射与后端 CallMode 取值必须一一对应：多出来的模式会被写成错误的结论，' +
      '少掉的那侧则说明有人在无映射地兜底',
  )
})

await runCases(cases)
