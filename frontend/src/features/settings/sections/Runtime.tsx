import { useState } from 'react'

import type { Health, RunListRow } from '@/api/types'
import { navigate } from '@/app/routes'
import { useSettingsActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { useBackgroundTasks, useHealth, useRuns } from '@/state/query'
import { Badge, Button, Row } from '@/ui'
import { KV, LoadError, Loading, Section, errText } from '@/features/settings/ui'
import { settingsTabInfo } from '@/features/settings/settingsModel'

/**
 * 「运行」分区：健康读数、后台任务、任务历史、存储占用。
 *
 * 这一分区**全部只读**，唯一的写动作是「终止后台任务」与「重试/停止 run」。
 * 为什么值得放进设置：这些读数是排查「服务活着但不可用」的唯一界面入口
 * （`/api/health` 的 `degraded_because`、后台任务表）。
 * 旧树把它们拆在「任务监控」与「存储」两个分区里，用户要回答一个
 * 「为什么我的任务卡住了」得来回两个入口各看一眼。
 *
 * 「读不到 ≠ 0」在这整个分区是硬纪律：任一项拿不到时显示 `—`，
 * 绝不显示 0（0 会被读成「确实没有」）。
 */
export function RuntimeSection({ sessionId }: { sessionId: string | null }) {
  return (
    <>
      <HealthSection />
      <ResidentsSection />
      <TasksSection />
      <RunsSection sessionId={sessionId} />
    </>
  )
}


function fmtUptime(secs: number | undefined): string {
  if (typeof secs !== 'number' || !Number.isFinite(secs)) return '—'
  const d = Math.floor(secs / 86400)
  const h = Math.floor((secs % 86400) / 3600)
  const m = Math.floor((secs % 3600) / 60)
  return d ? `${d}d${h}h` : h ? `${h}h${m}m` : `${m}m`
}

function mb(bytes: number | null | undefined): string {
  return typeof bytes === 'number' ? `${Math.round(bytes / 1024 / 1024)} MB` : '—'
}

/**
 * 健康 + 存储。
 *
 * `status !== 'ok'` 时**必须**把 `degraded_because` 原样列出来：一句「降级」不带
 * 原因等于让人去翻日志。这里说的降级就是 7x24 标准里「活着但不可用」的那一档。
 */
function HealthSection() {
  const { data, isLoading, error, refetch } = useHealth()
  if (isLoading) return <Loading what="健康读数" />
  if (error || !data) return <LoadError what="健康读数" error={errText(error)} onRetry={() => void refetch()} />
  return (
    <Section
      ico={settingsTabInfo('runtime').ico}
      title="服务状态与存储"
      desc="来自 /api/health 的真实读数（不是常量）。"
    >
      <KV rows={healthRows(data)} />
      {data.status !== 'ok' ? (
        <p className="f-set__err">
          服务降级：{data.degraded_because.length > 0 ? data.degraded_because.join(' / ') : '后端未给出原因'}
        </p>
      ) : null}
      <p className="f-set__hint">
        版本：<code>{data.version ?? '（后端未提供）'}</code>
        {' · '}
        构建：<code>{data.frontend_build ?? '（后端未提供）'}</code>
      </p>
    </Section>
  )
}

function healthRows(h: Health): { k: string; v: React.ReactNode }[] {
  return [
    {
      k: '连接',
      v: h.status === 'ok' ? <Badge tone="ok">正常</Badge> : <Badge tone="warn">降级</Badge>,
    },
    { k: '运行时长', v: fmtUptime(h.uptime_secs) },
    { k: '内存', v: mb(h.rss_bytes ?? null) },
    {
      k: '主库',
      v: h.db ? `${mb(h.db.total_bytes)} · ${h.db.integrity_ok === true ? '完整性通过' : h.db.integrity_ok === false ? '完整性失败' : '未校验'}` : '—',
    },
    {
      k: '消息',
      // 四个字段都可能为 `null`（DB 读失败时后端发 null 而不是 0，见 `Health` 的类型注释）。
      // 直接插值会渲染成「null 条（已压缩 null）」—— 读不到被写成了看起来像合法读数的一句话。
      v: h.messages
        ? `${h.messages.total ?? '—'} 条（已压缩 ${h.messages.superseded ?? '—'}）· ${mb(h.messages.bytes)} 正文 / ${mb(h.messages.images_bytes)} 图片`
        : '—',
    },
    {
      k: '任务',
      v: h.runs ? `执行中 ${h.runs.active_entries} · 排队 ${h.runs.queued_total}` : '—',
    },
    { k: 'MCP', v: h.mcp ? `${h.mcp.connected}/${h.mcp.total} 已连${h.mcp.failed ? ` · ${h.mcp.failed} 失败` : ''}` : '—' },
    { k: '插件', v: h.plugins ? `${h.plugins.connected}/${h.plugins.total} 已连${h.plugins.failed ? ` · ${h.plugins.failed} 失败` : ''}` : '—' },
    { k: '后台任务', v: h.tasks ? `运行中 ${h.tasks.running} / 共 ${h.tasks.total}` : '—' },
  ]
}

/**
 * 常驻后台任务（周期维护 / MCP 热重载 / 插件热重载 / 局域网监听 / 模型周期同步）。
 *
 * 为什么单独成块而不是并进「服务状态」那张 KV 表：一条 KV 行只能回答「正常 / 降级」，
 * 而这里真正有用的问题是「**哪个**停了、停了多久、panic 了几次、最后一次是什么错」。
 * 后端已经把停摆放进 `degraded_because`（`resident_stalled`），但一个判据码指不出人名。
 *
 * 「读不到 ≠ 0」同样适用：`residents` 缺失（旧后端）时整块显示 `—`，不显示「0 个任务正常」。
 */
function ResidentsSection() {
  const { data, isLoading, error, refetch } = useHealth()
  if (isLoading) return <Loading what="常驻任务" />
  if (error || !data) return <LoadError what="常驻任务" error={errText(error)} onRetry={() => void refetch()} />
  const r = data.residents
  if (!r) {
    return (
      <Section
        ico={settingsTabInfo('runtime').ico}
        title="常驻后台任务"
        desc="周期维护 / 定时任务到点检查 / MCP 热重载 / 插件热重载 / 局域网监听的心跳。"
      >
        <p className="f-set__hint">后端未提供这个读数（旧版本）。</p>
      </Section>
    )
  }
  const stalled = r.list.filter((x) => x.stalled)
  return (
    <Section
      ico={settingsTabInfo('runtime').ico}
      title="常驻后台任务"
      desc="每项按各自间隔跑一轮；「停摆」= 连续三倍间隔没有成功完成（会被汇总成 resident_stalled 降级）。"
      actions={
        <Button size="sm" tone="ghost" onClick={() => void refetch()}>
          刷新
        </Button>
      }
    >
      <Row wrap>
        <Badge tone={stalled.length > 0 ? 'err' : 'ok'}>共 {r.total} 个</Badge>
        {stalled.length > 0 ? <Badge tone="err">停摆 {stalled.length}</Badge> : null}
        {r.omitted > 0 ? <Badge tone="warn">另有 {r.omitted} 个未列出</Badge> : null}
      </Row>
      <ul className="f-set__list">
        {r.list.map((x) => (
          <li key={x.name} className="f-set__row f-set__row--wrap">
            <Badge tone={x.stalled ? 'err' : 'ok'}>{x.stalled ? '停摆' : '正常'}</Badge>
            <code className="f-set__mono-clip" title={x.name}>
              {x.name}
            </code>
            <span className="f-set__dim">
              间隔 {x.interval_secs}s · 距上次成功 {x.age_secs}s ·{' '}
              上次一轮{' '}
              {/* “读不到 ≠ 0”：旧后端没这个字段时显示 —（0 会被读成“一眨眼就跑完了”） */}
              {x.last_round_ms === undefined ? '—' : `${x.last_round_ms}ms`}
              {x.panics > 0 ? ` · panic ${x.panics} 次（已自愈）` : ''}
            </span>
            {x.last_panic ? <span className="f-set__err">{x.last_panic}</span> : null}
          </li>
        ))}
      </ul>
    </Section>
  )
}

/**
 * 后台任务表。
 *
 * 两条来自后端的事实必须**说给用户听**，否则会误判：
 * - 任务注册表是**纯内存**的（`durable: false`）：进程重启后这张表就是空的，
 *   那不是「任务跑完了」；
 * - 终止是**整个进程树**（含子进程），不是只杀父进程。
 */
function TasksSection() {
  const { data, isLoading, error, refetch } = useBackgroundTasks()
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const [busy, setBusy] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<string | null>(null)

  const kill = async (id: string) => {
    if (confirm !== id) {
      setConfirm(id)
      return
    }
    setConfirm(null)
    setBusy(id)
    try {
      const r = await actions.cancelTask(id)
      notifyInfo(r.message || `已终止 ${id}`)
      await refetch()
    } catch (e) {
      notifyError(e, '终止后台任务失败')
    } finally {
      setBusy(null)
    }
  }

  const running = data?.stats.running ?? 0
  return (
    <Section
      ico={settingsTabInfo('runtime').ico}
      title="后台任务"
      desc="run_background 启动的 shell 进程。列表只反映本次进程启动以来的任务（重启即清空）。"
      actions={
        <Button size="sm" tone="ghost" onClick={() => void refetch()}>
          刷新
        </Button>
      }
    >
      {isLoading ? (
        <Loading what="后台任务" />
      ) : error ? (
        <LoadError what="后台任务" error={errText(error)} onRetry={() => void refetch()} />
      ) : (
        <>
          <Row wrap>
            <Badge tone={running > 0 ? 'warn' : 'dim'}>运行中 {running}</Badge>
            <Badge tone="dim">共 {data?.stats.total ?? 0}</Badge>
            {data ? <span className="f-set__hint">终止会结束整个进程树（含子进程）</span> : null}
          </Row>
          {(data?.tasks.length ?? 0) === 0 ? (
            <p className="f-set__hint">当前没有后台任务。注意：它们只存在于内存，服务重启后就查不到了。</p>
          ) : (
            <ul className="f-set__list">
              {(data?.tasks ?? []).map((t) => (
                <li key={t.id} className="f-set__row f-set__row--wrap">
                  <Badge tone={t.status === 'running' ? 'warn' : t.status === 'failed' ? 'err' : 'dim'}>{t.status}</Badge>
                  <code className="f-set__mono-clip" title={t.command}>
                    {t.command ?? t.id}
                  </code>
                  <span className="f-set__dim">
                    {typeof t.duration_ms === 'number' ? fmtDuration(t.duration_ms) : ''}
                    {typeof t.stdout_bytes === 'number' || typeof t.stderr_bytes === 'number'
                      ? ` · 输出 ${fmtBytes((t.stdout_bytes ?? 0) + (t.stderr_bytes ?? 0))}`
                      : ''}
                    {t.output_truncated ? '（已截断）' : ''}
                    {t.status !== 'running' && typeof t.exit_code === 'number' ? ` · 退出码 ${t.exit_code}` : ''}
                  </span>
                  <span className="f-set__spacer" />
                  {t.status === 'running' ? (
                    <Button
                      size="sm"
                      tone={confirm === t.id ? 'danger' : 'ghost'}
                      disabled={busy === t.id}
                      onClick={() => void kill(t.id)}
                    >
                      {busy === t.id ? '终止中…' : confirm === t.id ? '确认终止' : '终止'}
                    </Button>
                  ) : null}
                  {/*
                    输出尾巴：**两条流都要显示**。
                    只给 stdout 时，「stdout 为空、错误全在 stderr」这一类失败（cargo build
                    2>&1 >/dev/null、git 报错、PowerShell Write-Error）在面板上就只剩一个
                    「失败」徽标，运维读不出原因。stderr 单独成块并标注，避免与正常输出混淆。
                  */}
                  {t.stdout_tail?.trim() ? (
                    <pre className="f-set__out" aria-label="标准输出">{t.stdout_tail}</pre>
                  ) : null}
                  {t.stderr_tail?.trim() ? (
                    <pre className="f-set__out f-set__out--err" aria-label="标准错误">{t.stderr_tail}</pre>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
        </>
      )}
    </Section>
  )
}

/**
 * 任务历史。
 *
 * 只给统计与「改过几个文件」，**不给撤销按钮**：撤销一条旧任务会把它之后的新任务
 * 所做的合法编辑一起覆盖掉，那是比不撤销更糟的默认能力（后端注释里已写明这条取舍）。
 */
function RunsSection({ sessionId }: { sessionId: string | null }) {
  const { data, isLoading, error, refetch } = useRuns(sessionId)
  return (
    <Section
      ico={settingsTabInfo('runtime').ico}
      title="任务历史"
      desc={sessionId ? '当前会话的任务（最近 50 条）' : '全部会话的任务（最近 50 条）'}
      actions={
        <Button size="sm" tone="ghost" onClick={() => void refetch()}>
          刷新
        </Button>
      }
    >
      {isLoading ? (
        <Loading what="任务历史" />
      ) : error ? (
        <LoadError what="任务历史" error={errText(error)} onRetry={() => void refetch()} />
      ) : (
        <>
          <Row wrap>
            <Badge tone="dim">执行中 {data?.stats.active_entries ?? '—'}</Badge>
            <Badge tone="dim">排队 {data?.stats.queued ?? '—'}</Badge>
            <Badge tone="dim">活跃 run {data?.stats.active ?? '—'}</Badge>
          </Row>
          {(data?.runs.length ?? 0) === 0 ? (
            <p className="f-set__hint">没有任务记录。</p>
          ) : (
            <ul className="f-set__list">
              {(data?.runs ?? []).map((r) => (
                <RunRow key={r.id} r={r} />
              ))}
            </ul>
          )}
        </>
      )}
    </Section>
  )
}

function RunRow({ r }: { r: RunListRow }) {
  const terminal = ['done', 'error', 'cancelled', 'interrupted'].includes(r.status)
  return (
    <li className="f-set__row f-set__row--wrap">
      <Badge tone={r.status === 'error' ? 'err' : r.status === 'running' ? 'warn' : terminal ? 'dim' : 'ok'}>
        {r.status}
      </Badge>
      <button
        type="button"
        className="f-set__link"
        title="打开这个任务所在的会话"
        onClick={() => navigate({ view: 'thread', sessionId: r.session_id })}
      >
        {r.user_content.trim().slice(0, 60) || r.id.slice(0, 8)}
      </button>
      <span className="f-set__dim">{r.created_at.replace('T', ' ').slice(0, 16)}</span>
      {r.error ? <span className="f-set__err">{r.error.slice(0, 120)}</span> : null}
    </li>
  )
}

/**
 * 耗时：秒级就写秒，分钟级写 `Xm Ys`，小时级写 `Xh Ym`。
 *
 * 不统一成毫秒数：这些读数出现在**列表行**里，`12345ms` 要人去心算，
 * 而「它卡了多久」正是这一列要回答的问题。
 */
function fmtDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return '—'
  const s = Math.round(ms / 1000)
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m ${s % 60}s`
  return `${Math.floor(m / 60)}h ${m % 60}m`
}

/** 输出体积：>1MB 用 MB（后台任务跑构建时很常见），否则 KB。 */
function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return '—'
  if (n < 1024) return `${n}B`
  if (n < 1024 * 1024) return `${Math.round(n / 1024)}KB`
  return `${(n / 1024 / 1024).toFixed(1)}MB`
}
