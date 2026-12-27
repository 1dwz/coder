/** 设置 → 能力 → 技能：`GET /api/skills` 的只读投影（按会话/工作区解析两层目录）。 */
import { api } from '../../../api/client'
import { usePoll } from '../../../state/hooks'
import { Badge, Button, Spinner } from '../../../components/kit'

const LAYER_LABEL: Record<string, string> = {
  workspace: '项目',
  global: '全局',
}

export function Skills({ sessionId }: { sessionId: string | null }) {
  const { data, error, reload } = usePoll(() => api.skills(sessionId), [sessionId], 0)
  const rows = data?.skills ?? []
  const dirs = (data?.dirs ?? []).filter((d) => d.exists)

  return (
    <section className="set__section">
      <div className="set__row" style={{ borderTop: 0, paddingTop: 0 }}>
        <div className="set__rowmain">
          <h3>技能</h3>
          <p>
            技能用 use_skill 按需加载正文；项目层 .coder/skills 优先于全局目录。
            {sessionId ? '' : '未打开会话时只列全局层。'}
          </p>
        </div>
        <Button size="sm" tone="ghost" onClick={reload}>
          刷新
        </Button>
      </div>
      {error ? (
        <>
          <p className="notice notice--err">读取技能失败：{error}</p>
          <Button size="sm" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : !data ? (
        <Spinner label="读取技能" />
      ) : (
        <>
          {rows.length === 0 ? <p className="set__rowhint">技能目录下没有任何 SKILL.md</p> : null}
          {rows.map((s) => (
            <div className="set__row" key={s.path || s.name}>
              <div className="set__rowmain">
                <div className="set__rowtitle">
                  {s.name}
                  {s.globs.length > 0 ? <span className="set__rowhint"> · 命中文件触发：{s.globs.join(' ')}</span> : null}
                </div>
                {s.description ? <div className="set__rowhint">{s.description}</div> : null}
                {s.path ? <div className="set__rowhint mono">{s.path}</div> : null}
              </div>
              <Badge tone="dim">{LAYER_LABEL[s.layer] ?? s.layer}</Badge>
            </div>
          ))}
          {dirs.length > 0 ? (
            <div className="list" style={{ marginTop: 8 }}>
              {dirs.map((d) => (
                <div key={d.layer + d.path} className="list__row">
                  <Badge tone="dim">{LAYER_LABEL[d.layer] ?? d.layer}</Badge>
                  <span className="mono" style={{ overflowWrap: 'anywhere' }}>{d.path}</span>
                </div>
              ))}
            </div>
          ) : null}
        </>
      )}
    </section>
  )
}