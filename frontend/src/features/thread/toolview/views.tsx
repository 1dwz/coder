import type { CodeLine, Entry, MatchRow, TodoItem } from '@/features/thread/toolview/types'
import { fmtBytes } from '@/features/thread/toolview/types'

/**
 * 工具展开体的**哑组件**：只接受 `ToolBody` 已解析好的结构，不再碰字符串。
 *
 * 为什么全部住在一个文件：它们都极小（10~30 行），且共享同一套行/列布局；
 * 拆成七个文件会让「水平对齐」这件唯一要紧的事分散到七处，而它必须一致
 * （行号列宽、缩进、限高滚动都要一样，否则一屏里七种字号七种缩进）。
 *
 * **都不折叠**：展开体已经在用户点开的卡片里，再套一层开关就是二次隐藏。
 * 超长内容用 `max-height + overflow:auto`（单一滚动区，见各自 CSS）。
 */

/** 行号列：右对齐、不可选中（复制正文时不该带上行号）。 */
function Gutter({ no }: { no: number }) {
  return <span className="f-tv__no">{no}</span>
}

/** diff 的一行：`+` / `−` 双色 + 左侧色条。 */
export function DiffView({
  rows,
  anchor,
}: {
  rows: Array<{ t: 'add' | 'del' | 'ctx'; text: string; no?: number }>
  anchor?: number
}) {
  return (
    <div className="f-tv f-tv--diff">
      {anchor === undefined ? (
        <div className="f-tv__hint">
          行号为本片段内的相对序号（结果里没有 <code>→ line N</code> 锚点）
        </div>
      ) : null}
      {rows.map((r, i) => (
        <div key={i} className={`f-tv__row f-tv__row--${r.t}`}>
          <Gutter no={r.no ?? 0} />
          <span className="f-tv__sign">{r.t === 'add' ? '+' : r.t === 'del' ? '−' : ' '}</span>
          <span className="f-tv__code">{r.text}</span>
        </div>
      ))}
      {rows.length === 0 ? <div className="f-tv__empty">（没有可显示的差异）</div> : null}
    </div>
  )
}

/** 带行号的代码视图（`read_file` / `write_file`）。 */
export function CodeView({ lines, truncated }: { lines: CodeLine[]; truncated?: string }) {
  return (
    <div className="f-tv f-tv--code">
      {lines.map((l, i) => (
        <div key={i} className={`f-tv__row${l.hit ? ' f-tv__row--hit' : ''}`}>
          <Gutter no={l.no} />
          <span className="f-tv__line">{l.text}</span>
        </div>
      ))}
      {lines.length === 0 ? <div className="f-tv__empty">{truncated || '（空）'}</div> : null}
    </div>
  )
}

/** 终端视图：命令 / stdout / stderr 三段分明。 */
export function TerminalView({
  command,
  stdout,
  stderr,
  exit,
}: {
  command?: string
  stdout: string
  stderr?: string
  exit?: number
}) {
  return (
    <div className="f-tv f-tv--term">
      {command ? <div className="f-tv__cmd">{command}</div> : null}
      {stdout.trim() ? (
        <>
          {stderr?.trim() ? <div className="f-tv__label">stdout</div> : null}
          <div className="f-tv__out">{stdout}</div>
        </>
      ) : null}
      {stderr?.trim() ? (
        <>
          <div className="f-tv__label">stderr</div>
          <div className="f-tv__out f-tv__out--err">{stderr}</div>
        </>
      ) : null}
      {!stdout.trim() && !stderr?.trim() ? <div className="f-tv__empty">（无输出）</div> : null}
      {exit !== undefined && exit !== 0 ? <div className="f-tv__exit">退出码 {exit}</div> : null}
    </div>
  )
}

/** 目录项：图标 + 名字 + 大小。 */
export function EntriesView({ entries, note }: { entries: Entry[]; note?: string }) {
  return (
    <div className="f-tv f-tv--list">
      {entries.map((e, i) => (
        <div key={i} className="f-tv__entry">
          <span className={`f-tv__ic f-tv__ic--${e.type}`}>
            {e.type === 'dir' ? '▸' : e.type === 'link' ? '↳' : '·'}
          </span>
          <span className={`f-tv__name${e.type === 'dir' ? ' f-tv__name--dir' : ''}`}>{e.name}</span>
          <span className="f-tv__size">{fmtBytes(e.size)}</span>
          <span className="f-tv__type">
            {e.type === 'link' ? `链接 → ${e.target ?? '?'}` : e.type === 'dir' ? '目录' : '文件'}
          </span>
        </div>
      ))}
      {entries.length === 0 ? <div className="f-tv__empty">（空目录）</div> : null}
      {note ? <div className="f-tv__note">{note}</div> : null}
    </div>
  )
}

/** 搜索结果：按文件分组，命中词高亮。 */
export function MatchesView({
  groups,
  note,
  needles,
}: {
  groups: Array<{ path: string; rows: MatchRow[] }>
  note?: string
  needles?: string[]
}) {
  const marks = (text: string) => highlight(text, needles ?? [])
  return (
    <div className="f-tv f-tv--search">
      {groups.map((g, gi) => (
        <div key={gi} className="f-tv__group">
          <div className="f-tv__file">
            <span>{g.path}</span>
            <span className="f-tv__count">{g.rows.filter((r) => r.hit).length}</span>
          </div>
          {g.rows.map((r, i) => (
            <div key={i} className={`f-tv__row${r.hit ? '' : ' f-tv__row--ctx'}`}>
              <Gutter no={r.no} />
              <span className="f-tv__line">{marks(r.text)}</span>
            </div>
          ))}
        </div>
      ))}
      {groups.length === 0 ? <div className="f-tv__empty">没有匹配</div> : null}
      {note ? <div className="f-tv__note">{note}</div> : null}
    </div>
  )
}

/**
 * 把命中词包成 `<mark>`。
 *
 * **不用 `dangerouslySetInnerHTML`**：搜索词来自工具参数（模型可写任意字符），
 * 拼进 HTML 就是一条注入面。这里返回 React 节点，文本永远是文本。
 */
function highlight(text: string, needles: string[]) {
  const keys = needles.filter((n) => n.length > 0)
  if (keys.length === 0) return text
  // 逐字符扫描：命中任一 needle 就切一段（不做正则——needle 是字面子串，
  // 且 `(` `[` 这类字符在正则里有意义，转义漏一处就会抛）
  const lower = text.toLowerCase()
  const out: Array<string | { k: number; v: string }> = []
  let i = 0
  let buf = ''
  while (i < text.length) {
    let hitLen = 0
    for (const k of keys) {
      if (lower.startsWith(k.toLowerCase(), i)) {
        hitLen = k.length
        break
      }
    }
    if (hitLen > 0) {
      if (buf) {
        out.push(buf)
        buf = ''
      }
      out.push({ k: i, v: text.slice(i, i + hitLen) })
      i += hitLen
    } else {
      buf += text[i]
      i++
    }
  }
  if (buf) out.push(buf)
  return (
    <>
      {out.map((x, i) => (typeof x === 'string' ? <span key={i}>{x}</span> : <mark key={i}>{x.v}</mark>))}
    </>
  )
}

/** 待办清单：状态图标 + 进度条。 */
export function TodoView({ items, completed, total }: { items: TodoItem[]; completed: number; total: number }) {
  const pct = total > 0 ? Math.round((completed / total) * 100) : 0
  return (
    <div className="f-tv f-tv--todo">
      {items.map((t) => (
        <div key={t.id} className="f-tv__todo">
          <span className={`f-tv__ic f-tv__ic--${t.status}`}>
            {t.status === 'completed' ? '✓' : t.status === 'in_progress' ? '▸' : t.status === 'cancelled' ? '✕' : '·'}
          </span>
          <span className={`f-tv__todo-text${t.status === 'completed' ? ' f-tv__todo-text--done' : ''}${t.status === 'in_progress' ? ' f-tv__todo-text--doing' : ''}`}>
            {t.content}
          </span>
          <span className="f-tv__todo-state">{t.status}</span>
        </div>
      ))}
      <div className="f-tv__bar" role="progressbar" aria-valuenow={completed} aria-valuemin={0} aria-valuemax={total}>
        <div className="f-tv__bar-fill" style={{ width: `${pct}%` }} />
      </div>
    </div>
  )
}

/** 键值表 + 可选尾段（外部工具与未知工具的兜底形态）。 */
export function KvView({
  items,
  tail,
}: {
  items: Array<{ k: string; v: string; pre?: boolean }>
  tail?: { label: string; text: string }
}) {
  return (
    <div className="f-tv f-tv--kv">
      {items.length > 0 ? (
        <dl className="f-tv__kv">
          {items.map((it, i) => (
            <div key={i} className="f-tv__kv-row">
              <dt>{it.k}</dt>
              <dd className={it.pre ? 'f-tv__kv-pre' : undefined}>{it.v}</dd>
            </div>
          ))}
        </dl>
      ) : null}
      {tail ? (
        <>
          <div className="f-tv__label">{tail.label}</div>
          <div className="f-tv__out">{tail.text}</div>
        </>
      ) : null}
    </div>
  )
}

/** 纯文本（兜底中的兜底：技能正文、命令说明、MCP 回执）。 */
export function TextView({ text }: { text: string }) {
  return (
    <div className="f-tv f-tv--text">
      <div className="f-tv__out">{text || '（无输出）'}</div>
    </div>
  )
}
