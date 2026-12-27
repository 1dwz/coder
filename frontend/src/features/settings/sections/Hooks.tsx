/**
 * 设置 → 扩展 → 生命周期钩子：`GET /api/hooks` 的只读投影。
 *
 * 为什么要有它：hook 的失败形态几乎全是静默的（落点不对、matcher 拼错、脚本路径不存在、
 * 插件装了未启用）。这里不重算任何判据，只把服务端 `HookSet::describe()` 的读数摊开；
 * `plugins` 与 `sources` 是两份读数（停用插件只在 `plugins` 里），两边都必须显示。
 * 只读展示，不执行任何 hook。
 */
import { api } from '../../../api/client'
import { usePoll } from '../../../state/hooks'
import type { HookItemRow, HookMatcherRow, HookPluginRow, HookSourceRow } from '../../../api/types'
import { Badge, Button, Spinner } from '../../../components/kit'

function matcherLabel(matcher: string | null): string {
  return matcher && matcher.length > 0 ? matcher : '（任意）'
}

function ItemLine({ it }: { it: HookItemRow }) {
  // args 非空 = 直接执行形态（不经 shell）：把参数拼在命令后展示，
  // 否则界面只显示裸程序路径，看不出「参数有没有被带上」。
  const full = it.args && it.args.length > 0 ? `${it.command} ${it.args.join(' ')}` : it.command
  return (
    <div className="set__row">
      <div className="set__rowmain">
        <div className="set__rowtitle mono">{full}</div>
        <div className="set__rowhint">
          {it.layer} · <span className="mono">{it.source}</span> · 超时 {it.timeout_ms}ms
          {it.args && it.args.length > 0 ? ' · 直接执行（不经 shell）' : ''}
        </div>
      </div>
      {it.async ? <Badge tone="warn">异步</Badge> : null}
      <Badge tone={it.onFailure === 'block' ? 'warn' : 'dim'}>
        {it.onFailure === 'block' ? '失败阻塞' : '失败放行'}
      </Badge>
    </div>
  )
}

function MatcherGroup({ group }: { group: HookMatcherRow }) {
  return (
    <div className="invg">
      <div className="invg__head">
        <span className="invg__name">matcher：{matcherLabel(group.matcher)}</span>
        <span className="card__meta">{group.items.length} 条</span>
      </div>
      {group.items.map((it, i) => (
        <ItemLine key={`${it.command}:${i}`} it={it} />
      ))}
    </div>
  )
}

function SourceLine({ s }: { s: HookSourceRow }) {
  return (
    <div className="set__row">
      <div className="set__rowmain">
        <div className="set__rowtitle mono">{s.path}</div>
        <div className="set__rowhint">
          {s.layer} · {s.handlers} 个 handler · disableAllHooks：
          {s.disableAllHooks === null ? '未设置' : String(s.disableAllHooks)}
        </div>
        {s.disableAllHooks === true ? (
          <p className="notice notice--warn">disableAllHooks=true：这一层的 hook 全部停用。</p>
        ) : null}
        {s.errors.map((e, i) => (
          <p className="notice notice--err" key={`err-${i}`}>
            读取失败：{e}
          </p>
        ))}
        {s.unsupported.map((u, i) => (
          <p className="notice notice--warn" key={`uns-${i}`}>
            未生效：{u}
          </p>
        ))}
      </div>
      {s.disableAllHooks === true ? <Badge tone="err">本层已关闭</Badge> : null}
      {s.errors.length > 0 ? <Badge tone="err">{s.errors.length} 个错误</Badge> : null}
      {s.unsupported.length > 0 ? <Badge tone="warn">{s.unsupported.length} 项未生效</Badge> : null}
    </div>
  )
}

function PluginLine({ p }: { p: HookPluginRow }) {
  return (
    <div className="set__row">
      <div className="set__rowmain">
        <div className="set__rowtitle">
          {p.name || p.id}
          {p.name && p.name !== p.id ? <span className="set__rowhint"> · id：{p.id}</span> : null}
        </div>
        <div className="set__rowhint">{p.reason || (p.enabled ? '已启用' : '已停用')}</div>
        <div className="set__rowhint">
          {p.handlers} 个 handler
          {p.sources.length > 0 ? ` · 来源：${p.sources.join('；')}` : ' · 没有来源文件'}
        </div>
        <div className="set__rowhint mono">{p.root}</div>
        {p.unsupported.map((u, i) => (
          <p className="notice notice--warn" key={`puns-${i}`}>
            未生效：{u}
          </p>
        ))}
      </div>
      <Badge tone={p.enabled ? 'ok' : 'err'}>{p.enabled ? '已启用' : '已停用'}</Badge>
    </div>
  )
}

export function Hooks({ sessionId }: { sessionId: string | null }) {
  const { data, error, reload } = usePoll(() => api.hooks(sessionId), [sessionId], 10000)
  const eventsWithHandlers = (data?.events ?? []).filter((ev) => ev.handlers.length > 0)

  return (
    <section className="set__section">
      <div className="sched__head">
        <h3>生命周期钩子 / Hooks</h3>
        <Button size="sm" tone="ghost" onClick={reload}>
          重新读取
        </Button>
      </div>
      <p>
        {sessionId
          ? '按当前会话的工作区解析项目层；只读展示装配结果，不执行任何 hook。'
          : '未打开会话：读数按服务端进程工作目录降级计算（响应里的 warning 会照实显示）；只读，不执行任何 hook。'}
      </p>
      {error ? <p className="notice notice--err">{error}</p> : null}
      {!data && !error ? <Spinner label="读取 hook 装配" /> : null}
      {data ? (
        <>
          {data.warning ? <p className="notice notice--warn">{data.warning}</p> : null}
          <dl className="kv">
            <dt>状态</dt>
            <dd>
              {data.enabled ? <Badge tone="ok">已启用</Badge> : <Badge tone="err">已停用</Badge>}
            </dd>
            <dt>shell</dt>
            <dd className="mono">{data.shell || '—'}</dd>
            <dt>handler 数</dt>
            <dd>{data.handlers}</dd>
            <dt>工作目录</dt>
            <dd className="mono">{data.cwd || '—'}</dd>
            <dt>支持事件</dt>
            <dd className="mono">{data.supported_events.join(' / ')}</dd>
          </dl>

          <div className="invg">
            <div className="invg__head">
              <span className="invg__name">按事件装配</span>
              <span className="card__meta">{data.handlers}</span>
            </div>
            {eventsWithHandlers.length === 0 ? (
              <p className="set__rowhint">没有装配任何 handler</p>
            ) : (
              eventsWithHandlers.map((ev) => (
                <div className="invg" key={ev.event}>
                  <div className="invg__head">
                    <span className="invg__name mono">{ev.event}</span>
                    <span className="card__meta">
                      {ev.handlers.reduce((n, g) => n + g.items.length, 0)} 条
                    </span>
                  </div>
                  {ev.handlers.map((g, i) => (
                    <MatcherGroup key={`${g.matcher ?? ''}:${i}`} group={g} />
                  ))}
                </div>
              ))
            )}
          </div>

          <div className="invg">
            <div className="invg__head">
              <span className="invg__name">配置来源（sources）</span>
              <span className="card__meta">{data.sources.length}</span>
            </div>
            {data.sources.length === 0 ? (
              <p className="set__rowhint">没有读到任何 hook 配置文件</p>
            ) : (
              data.sources.map((s, i) => <SourceLine key={`${s.layer}:${s.path}:${i}`} s={s} />)
            )}
          </div>

          <div className="invg">
            <div className="invg__head">
              <span className="invg__name">插件（plugins）</span>
              <span className="card__meta">{data.plugins.length}</span>
            </div>
            <p className="set__rowhint">
              sources 只含已启用插件的文件；停用插件只在这里出现。
            </p>
            {data.plugins.length === 0 ? (
              <p className="set__rowhint">没有发现 hook 插件</p>
            ) : (
              data.plugins.map((p, i) => <PluginLine key={`${p.id}:${i}`} p={p} />)
            )}
          </div>
        </>
      ) : null}
    </section>
  )
}
