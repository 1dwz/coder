// `/api/health` 容量读数的**显示投影**（纯函数，可单测）。
//
// 为什么要单独成模块：这些数字是这台风在跑的服务器上「唯一的体检报告」，而它此前只能
// 靠 curl 看。搬到界面上时最容易犯两件事——
//   1) 把「读不到」显示成 0（后端刻意用 null 区分两者，`Db::active_run_count` 一类查询
//      失败时返回 null；显示成 0 等于把故障伪装成健康）；
//   2) 堆一串数字却不给判读（`wal_bytes > main_bytes` 到底是正常还是危险，
//      只有当事人知道判据的人才会看第二眼）。
// 因此每一行都带 `hint`，且 null 一律走 `UNKNOWN`。

const UNKNOWN = '—'

/** 人性化字节数。`null`/`undefined`/非数字 → `—`（不得显示成 0 B）。 */
export function formatBytes(n) {
  if (typeof n !== 'number' || !Number.isFinite(n) || n < 0) return UNKNOWN
  if (n < 1024) return `${n} B`
  const units = ['KB', 'MB', 'GB', 'TB']
  let v = n / 1024
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  // 一位小数足够看出量级；<10 时多给一位，避免「1.0 MB」被读成「正好 1 MB」
  return `${v.toFixed(v < 10 ? 2 : 1)} ${units[i]}`
}

/** 秒 → 「3小时12分」/「45秒」。null → `—`。 */
export function formatDuration(secs) {
  if (typeof secs !== 'number' || !Number.isFinite(secs) || secs < 0) return UNKNOWN
  const s = Math.floor(secs)
  if (s < 60) return `${s}秒`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}分${s % 60 ? `${s % 60}秒` : ''}`
  const h = Math.floor(m / 60)
  if (h < 24) return `${h}小时${m % 60}分`
  return `${Math.floor(h / 24)}天${h % 24}小时`
}

const num = (v) => (typeof v === 'number' && Number.isFinite(v) ? v : null)
const txt = (v) => (v == null ? UNKNOWN : String(v))

/**
 * 给失败行的 hint 加上「坏的是哪一个」。后端 `failed_detail` 给名称与原因，
 * 而计数只回答「坏了几个」——后者触发告警，前者才让人能动手。
 *
 * 旧版服务器没有这个字段（或没有失败项）时返回空串，调用方退回笼统说法；
 * **不得**返回「没有失败项」之类的话：那与「读不到」是两件事。
 */
function withNames(sec) {
  const list = Array.isArray(sec?.failed_detail) ? sec.failed_detail : []
  const names = list.map((d) => String(d?.name || '').trim()).filter(Boolean).join('、')
  return names ? `（失败的是：${names}）` : ''
}

/**
 * 后端 `CallMode::as_str()` 的取值 → 说法。
 *
 * 逐值映射而不是「非 stream_setup 就当整次成功」：后端加一种新模式时，这里漏改会
 * 把没把握的结论写成「成功」。宁可落到未知兜底。
 */
const LLM_MODE = {
  chat: {
    word: '成功',
    note: (n) => `非流式调用拿到了正文；含重试共 ${n} 次请求`,
  },
  stream_setup: {
    word: '已连通',
    note: (n) => `流式请求建立成功，正文失败不记在这里；含重试共 ${n} 次请求`,
  },
}

/** 前端映射覆盖到的后端 `CallMode` 取值（跨语言契约测试拿它比对）。 */
export const LLM_CALL_MODES = Object.keys(LLM_MODE)

/**
 * 「最近一次 LLM 调用」这一行的读数（后端 `health.llm`）。
 *
 * 三个决定各自挡掉一种假信号：
 * 1. **没有读数就是 `—`**，不得显示成「成功」：本次进程还没调用过 LLM，
 *    把「没数据」渲染成好消息是这类面板最常见的假绿灯。
 * 2. 说法按 [`LLM_MODE`] 逐值映射：流式的正文失败发生在返回通道里，
 *    「建立成功」不等于「整轮成功」。
 * 3. 失败时把原因搬进 hint。这行不主动探测上游 —— 实测上游 chat 连续报错时
 *    `GET /v1/models` 仍返回 200，探测只会把红说成绿；这里只报告「上次真的发生了什么」。
 */
function llmCall(llm) {
  const c = llm && llm.last_call
  if (!c) {
    return { value: UNKNOWN, hint: '本次进程还没调用过 LLM —— 没有读数不等于正常', warn: false }
  }
  const age = formatDuration(num(llm.age_secs))
  const n = txt(num(c.attempts))
  if (c.ok === true) {
    const m = LLM_MODE[c.mode]
    if (!m) {
      return {
        value: `已结束 · ${age}`,
        hint: `未知的调用模式 ${txt(c.mode)}（后端新增、前端未映射），不猜结论；含重试共 ${n} 次请求`,
        warn: false,
      }
    }
    return { value: `${m.word} · ${age}`, hint: m.note(n), warn: false }
  }
  return {
    value: `失败 · ${age}`,
    hint: `${txt(c.error)}｜退避重试用尽后停在这里，下一次成功会盖掉它`,
    warn: true,
  }
}

/**
 * 后端 `degraded_because` 的判据码 → 人话。
 *
 * 之所以值得单独翻译而不是把 JSON 里的码直接贴出来：这几件事**该做的事完全不同** ——
 * DB 探针失败意味着数据路径坏了要立刻处理，而「某个外部 MCP 没连上」只是少一批工具，
 * 进程本身好好的（配置里指向一个本机不存在的可执行文件时，它会永远停在 degraded）。
 * 一句「有子项异常，看下面标红的行」把判断成本全推给读者，等于没说。
 *
 * 未认识的码原样列出（后端新增判据时不假装认识，也不静默吞掉）。
 */
export function degradedText(reasons) {
  const LIST = {
    db_probe_failed: '数据库探针失败（数据路径不可用，需立刻处理）',
    integrity_check_failed: '数据库完整性校验未通过（数据可能已损坏）',
    mcp_failed: '有 MCP 服务器连接失败（少一批外部工具，进程本身正常）',
    plugins_failed: '有插件连接失败（少一批插件工具，进程本身正常）',
    // 常驻任务停摆：进程还在响应，但周期维护/配置热重载已经不再干活。
    // 与“DB 探针失败”同理属于「必须处理」那一类——它不会自愈。
    resident_stalled: '有常驻后台任务停摆（磁盘回收或配置热重载已停止生效，需重启进程）',
  }
  const list = Array.isArray(reasons) ? reasons : null
  if (!list) return null                      // 旧版服务器没这个字段 → 让调用方回退
  if (!list.length) return '没有判据触发（与 status=ok 一致）'
  return list.map((r) => LIST[r] || `未知判据：${r}`).join('；')
}

/**
 * 把 `/api/health` 的 JSON 摊平成一张可读的表。
 *
 * 缺字段（旧版服务器、或某项查询失败）时**整行照常出现**，值为 `—`——
 * 「这一项现在看不到」本身就是需要看到的信息，悄悄少一行最容易骗人。
 */
export function storageRows(h) {
  const health = h && typeof h === 'object' ? h : {}
  const db = health.db || {}
  const msgs = health.messages || {}
  const snap = health.snapshots || {}
  const runs = health.runs || {}
  const mcp = health.mcp || {}
  const plugins = health.plugins || {}
  const llm = health.llm || {}
  // 常驻任务：`list` 缺失（旧版服务器）时整组读数为 null → 行内显 —，且**不**报警。
  // 不给 `?? []`：空数组会被读成「一个都没停摆」，而实际是「读不到」——那正是把故障
  // 伪装成健康的经典形态（与 `active_run_count: null` 同一条纪律）。
  const residents = health.residents || {}
  const resList = Array.isArray(residents.list) ? residents.list : null
  const stalledNames = resList
    ? resList.filter((r) => r?.stalled).map((r) => String(r?.name || '')).filter(Boolean).join('、')
    : ''
  const stalled = Boolean(stalledNames)
  const panics = resList ? resList.reduce((n, r) => n + (Number(r?.panics) || 0), 0) : null

  const rows = [
    {
      label: '总体状态',
      value: txt(health.status),
      hint: health.status === 'degraded'
        // 先说清是哪条判据触发的；旧服务器没有该字段时才退回「自己看标红的行」。
        ? (degradedText(health.degraded_because) || '有子项异常，看下面标红的行')
        : 'HTTP / 数据库 / 外部工具均正常',
      warn: health.status === 'degraded',
    },
    { label: '本次运行时长', value: formatDuration(num(health.uptime_secs)), hint: '重启会归零' },
    { label: '进程内存 RSS', value: formatBytes(num(health.rss_bytes)), hint: '不可测时显示 — 而非 0' },
    {
      label: '数据库（主库 / WAL / SHM）',
      value: `${formatBytes(num(db.main_bytes))} / ${formatBytes(num(db.wal_bytes))} / ${formatBytes(num(db.shm_bytes))}`,
      // WAL 大于主库 = 已提交数据主要停在未合并的 WAL 里；本机历史上真丢过数据，
      // 这一行必须自己说清楚它是「可自愈的瞬态」还是要当心的暴露面。
      hint: db.wal_dominant === true
        ? 'WAL 显著大于主库：已提交数据多在 WAL 里，等下一轮维护压回'
        : '每轮维护会截断 WAL 并交还空闲页',
      warn: db.wal_dominant === true,
    },
    {
      label: '数据库完整性（quick_check）',
      value: db.integrity_ok === true ? '通过' : db.integrity_ok === false ? '未通过' : UNKNOWN,
      hint: 'null = 尚未校验过，不等于坏',
      warn: db.integrity_ok === false,
    },
    {
      label: '消息行（总 / 已被压缩取代）',
      value: `${txt(num(msgs.total))} / ${txt(num(msgs.superseded))}`,
      hint: '压缩是替换语义，被取代的行留着供审计，因此只增不减',
    },
    { label: '消息正文体积', value: formatBytes(num(msgs.bytes)), hint: '不含图片' },
    {
      label: '图片 base64 体积',
      value: formatBytes(num(msgs.images_bytes)),
      // 与上一行分开看才有意义：曾经两次截图就把库从 160 KB 撑到 10.4 MB，
      // 而当时的读数完全看不出来。
      hint: '与正文分列：工具图片每会话只保留最近几张',
    },
    {
      label: '可撤销的文件快照',
      value: `${txt(num(snap.count))} 项 / ${formatBytes(num(snap.bytes))}`,
      hint: '预算 512 MB，超出静默淘汰最旧的（所以必须看得见还剩多少）',
    },
    {
      label: '任务（活跃订阅 / 待执行队列）',
      value: `${txt(num(runs.active_entries))} / ${txt(num(runs.queued_total))}`,
      // 队列 >0 是正常用法（一次提交多条），只有明显堆积才值得标红——
      // 见谁排队就报警等于教用户忽略所有红色。
      hint: '队列深度长期不归零 = 推进卡住了',
      warn: num(runs.queued_total) != null && runs.queued_total > 10,
    },
    {
      label: '最近一次 LLM 调用',
      ...llmCall(llm),
    },
    {
      label: 'MCP 服务器（连接 / 失败）',
      value: `${txt(num(mcp.connected))} / ${txt(num(mcp.failed))}`,
      hint: `有失败项即整体降级：工具集残缺且不会自愈${withNames(mcp)}`,
      warn: num(mcp.failed) != null && mcp.failed > 0,
    },
    {
      label: '插件（连接 / 失败）',
      value: `${txt(num(plugins.connected))} / ${txt(num(plugins.failed))}`,
      hint: `同上${withNames(plugins)}`,
      warn: num(plugins.failed) != null && plugins.failed > 0,
    },
    {
      label: '常驻后台任务（总数 / 有 panic）',
      value: `${txt(num(residents.total))} / ${txt(num(panics))}`,
      // 这一行回答的是「后台还在干活吗」——周期维护、MCP 热重载、插件热重载、
      // 局域网监听停摆时，HTTP 仍正常响应、uptime 照样增长，只有这里看得出来。
      // 旧服务器没这个字段 → 显 —（而不是 0），且不停摆告警：读不到 ≠ 没有停摆。
      hint: stalled
        ? `停摆的是：${stalledNames}；进程活着但已不再回收磁盘/感知配置变化`
        : '有 panic 说明该任务至少有一轮没干成事（已被自愈接住，要看原因就查日志）',
      warn: stalled,
    },
    {
      label: '子代理并发（占用 / 排队 / 上限）',
      value: subagentValue(health.subagents),
      // 为什么必须看得见：单批的并发上限（另一个数）只约束「一次派发」，
      // N 个任务各派一批就是 5×N —— 没有全局上限时全进程无界。
      // 这一行是「当前到底跑着多少个子代理」的唯一入口；调大上限前先看它。
      hint: subagentHint(health.subagents),
      // 排队 >0 **不是**故障（上限内排满就是正常忙态），只有长时间顶到上限才值得看。
      // 因此不设 warn：一旦报警，一台正常的忙服务器会长期标红，
      // 而那正好会训练出「这个红可以忽略」的习惯（与队列深度同一条纪律）。
      warn: false,
    },
  ]
  return rows
}

/** 子代理并发读数行：占用 / 排队 / 上限。缺字段显示 —（读不到 ≠ 0）。 */
function subagentValue(sub) {
  if (!sub || typeof sub !== 'object' || sub.limit == null) return UNKNOWN
  return `${txt(num(sub.in_use))} / ${txt(num(sub.waiting))} / ${txt(num(sub.limit))}`
}

/**
 * 子代理那一行的判读说明。
 *
 * 三种状态必须**说不同的话**，否则用户看不出该做什么：
 *  - 读不到（旧服务器 / 字段缺失）→ 明说读不到，不猜；
 *  - 有排队 → 说明「上限内排满」是正常忙态，想更快可以调大上限（并指出去哪调）；
 *  - 都空闲 → 说明这一栏在看什么。
 */
function subagentHint(sub) {
  if (!sub || typeof sub !== 'object' || sub.limit == null) {
    return '当前服务没有这项读数（旧版本？）——不是 0，是读不到'
  }
  const waiting = num(sub.waiting)
  const inUse = num(sub.in_use)
  const limit = num(sub.limit)
  if (waiting != null && waiting > 0) {
    return `占用已满 ${txt(inUse)}/${txt(limit)}，有 ${txt(waiting)} 个在排队；` +
      '排队是正常忙态（不是故障），想更快可在「提问与目标」里调大上限'
  }
  return `单批并发是另一个数（${txt(num(sub.per_batch_limit))}），两者相乘才是负载；` +
    '全进程同时跑多少由这里的「上限」决定'
}

/** 汇总一句「有几项要当心」，供卡片标题旁显示。 */
export function warnCount(rows) {
  return (Array.isArray(rows) ? rows : []).filter((r) => r && r.warn).length
}
