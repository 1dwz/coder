import { Fragment, useLayoutEffect, useEffect, useRef, useState } from 'react'

import { type SettingsTab } from '@/app/routes'
import { Bar, Button, Field } from '@/ui'
import {
  RANGES,
  SETTINGS_NAV_GROUPS,
  digitsOnly,
  parseNum,
  settingsTabInfo,
} from '@/features/settings/settingsModel'
import { isImeComposing } from '@/text/keyboard'

/**
 * 设置弹窗的**框架件**：导航、搜索、标题、以及各分区共用的表单行。
 *
 * 为什么单独一个文件：六个分区都建立在同一组小件上（`Section` / `NumField` /
 * `SelectField` / `Toggle` / `ReadOnlyTable`）。散在各分区里各写一遍的结果是
 * 「模型分区的数字框超范围会被拦、运行分区不会」——旧树就有过这种不对称。
 */

/**
 * 分区内容块：标题 + 说明 + 内容。
 *
 * `ico` 是**分区自己的图标**（与导航项同一个字形，来源是 `settingsTabInfo(key).ico`）。
 * 为什么让调用方传而不是这里按 title 去查：`Section` 不知道自己在哪个分区（同一分区里
 * 有好几张卡片，例如「通用」下的外观 / 提示音 / 提问），在这里查就得再写一份「title →
 * 分区」的映射表——那正是两份会漂移的清单。
 *
 * 不传就不渲染图标（空串与 undefined 同处理）：`Section` 也被不属任何分区的空白态用。
 */
export function Section({
  title,
  desc,
  ico,
  children,
  actions,
}: {
  title: string
  desc?: string
  ico?: string
  children: React.ReactNode
  actions?: React.ReactNode
}) {
  return (
    <section className="f-set__section" aria-label={title}>
      <header className="f-set__sec-head">
        {ico ? (
          <span className="f-set__sec-ico" aria-hidden="true">
            {ico}
          </span>
        ) : null}
        <div className="f-set__sec-title">
          <h3>{title}</h3>
          {desc ? <p className="f-set__sec-desc">{desc}</p> : null}
        </div>
        {actions ? <div className="f-set__sec-actions">{actions}</div> : null}
      </header>
      <div className="f-set__sec-body">{children}</div>
    </section>
  )
}

/**
 * 数字输入行。
 *
 * 五条行为（都对应真实的失效形态）：
 * 1. **失焦才落盘**：每敲一位都 PUT 会造出一串无意义写入，而中间值（「1」）还没敲完；
 * 2. **越界给提示而不是静默改值**：`parseNum` 会钳到边界，但用户输入的原文必须
 *    被指出「超范围」——否则他输入 5000 得到 500，界面上看不出自己被改过；
 * 3. **空串不提交**：清空的瞬间不应该把 0 写进库；
 * 4. **单位住在输入框里**（`suffix`），不进标签：`提问超时 秒` 会让标签长度随单位变化，
 *    同一栅格里的输入框左缘看起来对不齐，且单位会与真正决定语义的词争夺注意力；
 * 5. **有步进与滚轮**：`轮数 1 → 50` 这类改动靠手输既慢又容易敲错位（2026-11 操作者要求）。
 *    步进按钮与滚轮都走**同一条提交路径**（`commit`），所以钳制与提示不会分叉。
 *
 * 滚轮为什么只在**聚焦时**生效：输入框在长表单中间，不聚焦时用户在滚动页面，
 * 顺手改掉一个「轮数上限」是纯粹的误操作（而且表单是即时落盘的，改了就写库）。
 */
export function NumField({
  label,
  hint,
  value,
  range,
  onCommit,
  id,
  suffix,
}: {
  label: string
  hint?: string
  value: number | ''
  range: { min: number; max: number; step?: number; fallback: number }
  /**
   * 提交一个值。
   *
   * 允许返回 `false`（或解析为 `false` 的 Promise）表示**未落盘**：那时输入框会退回
   * 服务端读数。不返回任何东西的调用方（比如弹窗内的本地草稿）保持原样。
   */
  onCommit: (v: number) => void | boolean | Promise<void | boolean>
  id: string
  suffix?: string
}) {
  const [text, setText] = useState(String(value ?? ''))
  const [error, setError] = useState<string | null>(null)
  const step = range.step && range.step > 0 ? range.step : 1
  /**
   * 提交并把「没存上」退回来。
   *
   * 旧实现只 `setText(新值)` 就完事：保存失败时框里留着那个**库里根本不存在**的数字，
   * 而提示条一闪而过——下次重渲染才被服务端读数掰回去。而 `onCommit` 现在会告诉
   * 我们成没成（`useSaveWithNotice` 返回 `boolean`），退回去不必等重渲染。
   *
   * 只接受 `false` 当失败：`undefined` / `void` 是「本地草稿，无需落盘」，不能当错报。
   */
  const commitValue = (next: number) => {
    if (next === value) return
    const res = onCommit(next) as unknown
    if (res && typeof (res as Promise<unknown>).then === 'function') {
      void (res as Promise<unknown>).then((ok) => {
        if (ok === false) setText(String(value ?? ''))
      })
    }
  }
  /** 聚焦标记：聚焦期间外部读数（保存后的重读）不能改写用户正在敲的这一位。 */
  const focused = useRef(false)
  /**
   * 上一次**越界**提交落盘的钳制值（未越界时是 null）。
   *
   * 越界提示是「你被改过」的唯一说明，而它偏偏会被那次保存自己的重读擦掉：
   * `commit` 先 `setError`，随后 PUT → invalidate → GET 把 `value` 换成钳制值，
   * effect 若无条件清错，用户只看到数字从 900 变成 500、没有任何解释。
   * 记住这个钳制值，让紧随其后的那一轮同步认得出「这是我刚写的」并保留提示；
   * 值不等于它（真正的外部改动）才清。
   */
  const clampedCommit = useRef<number | null>(null)

  // 服务端读数变化（保存后重读、或从别处改了）时同步显示值。
  // 只在**未聚焦**时同步：否则用户正在输入的这一位会被外部读数打断（实测过）。
  useEffect(() => {
    if (focused.current) return
    setText(String(value ?? ''))
    if (clampedCommit.current !== null && value === clampedCommit.current) {
      // 这次变化正是越界提交的回流，提示要留着（它标的是「原文超范围、已钳到边界」）
      clampedCommit.current = null
      return
    }
    // 外部读数不是那次钳制值 → 这条提示已经与当前值无关，可以清掉；
    // 标记也一并作废，免得它日后在另一个值上误保留提示。
    clampedCommit.current = null
    setError(null)
  }, [value])

  const commit = (raw: string) => {
    const parsed = parseNum(raw, range)
    if (parsed === undefined) {
      setError(null)
      clampedCommit.current = null
      setText(String(value ?? ''))
      return
    }
    const n = Number(raw)
    if (Number.isFinite(n) && (n < range.min || n > range.max)) {
      setError(`超出范围 ${range.min}–${range.max}，已按边界保存`)
      clampedCommit.current = parsed
    } else {
      setError(null)
      clampedCommit.current = null
    }
    setText(String(parsed))
    commitValue(parsed)
  }

  /** 步进 / 滚轮共用的入口：在当前值（或已输入但未提交的文本）上加减一档。 */
  const nudge = (dir: 1 | -1) => {
    const base = parseNum(text, range) ?? Number(value) ?? range.fallback
    const next = Math.min(range.max, Math.max(range.min, base + dir * step))
    setError(null)
    // 步进产生的一定是范围内的值：上一次越界提示的「待展示」标记随之作废，
    // 否则它会在下一次外部重读时把一条已经不成立的提示留下来。
    clampedCommit.current = null
    setText(String(next))
    commitValue(next)
  }

  return (
    <Field
      label={label}
      id={id}
      hint={hint}
      error={error}
      suffix={suffix}
      aside={
        <div className="f-set__stepper">
          <Button
            size="sm"
            tone="ghost"
            className="u-btn--icon"
            aria-label={`减少${label}`}
            title={`减 ${step}`}
            tabIndex={-1}
            onClick={() => nudge(-1)}
          >
            −
          </Button>
          <Button
            size="sm"
            tone="ghost"
            className="u-btn--icon"
            aria-label={`增加${label}`}
            title={`加 ${step}`}
            tabIndex={-1}
            onClick={() => nudge(1)}
          >
            +
          </Button>
        </div>
      }
      control={
        <input
          className="u-input f-set__num"
          id={id}
          inputMode="numeric"
          value={text}
          min={range.min}
          max={range.max}
          step={step}
          aria-invalid={error ? true : undefined}
          onFocus={() => {
            focused.current = true
          }}
          onChange={(e) => setText(digitsOnly(e.target.value))}
          onBlur={(e) => {
            focused.current = false
            commit(e.target.value)
          }}
          onWheel={(e) => {
            // 只在聚焦时接管：不聚焦时用户是在滚页面，不该改值（表单是即时落盘的）
            if (document.activeElement !== e.currentTarget) return
            e.preventDefault()
            nudge(e.deltaY < 0 ? 1 : -1)
          }}
          onKeyDown={(e) => {
            // 输入法组字期间不接管：数字框里用中文输入法打数字时 Enter 是「上屏」，
            // 不拦就会当场提交一个半完成的值（表单是即时落盘的，提交就是写库）。
            if (isImeComposing(e)) return
            if (e.key === 'Enter') {
              e.preventDefault()
              commit((e.target as HTMLInputElement).value)
              return
            }
            // ↑ / ↓ 与原生 number 输入框同口径：一档，且**立即落盘**（不等到失焦）
            if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
              e.preventDefault()
              nudge(e.key === 'ArrowUp' ? 1 : -1)
            }
          }}
        />
      }
    />
  )
}

/** 下拉行（原生 `<select>`：界面里只有一种下拉长相，与旧树的结论一致）。 */
export function SelectField<T extends string>({
  label,
  hint,
  value,
  options,
  onChange,
  id,
  disabled,
}: {
  label: string
  hint?: string
  value: T
  options: readonly { value: T; label: string }[]
  onChange: (v: T) => void
  id: string
  disabled?: boolean
}) {
  return (
    <Field
      label={label}
      id={id}
      hint={hint}
      control={
        <select
          className="u-input f-set__select"
          id={id}
          value={value}
          disabled={disabled}
          onChange={(e) => onChange(e.target.value as T)}
        >
          {options.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
      }
    />
  )
}

/**
 * 开关行（`role="switch"`）。
 *
 * 为什么不用 `<input type=checkbox>` 包在 `<label>` 里：旧树那么写，导致读屏在
 * 「提示音 / 桌面通知」两项上读到的都是复选框而没有开关语义（这两个默认值方向相反，
 * 是最需要准确播报的地方）。`aria-checked` + 显式按钮语义一并给出。
 */
export function Toggle({
  label,
  hint,
  checked,
  onChange,
  id,
  disabled,
}: {
  label: string
  hint?: string
  checked: boolean
  onChange: (v: boolean) => void
  id: string
  disabled?: boolean
}) {
  return (
    <div className="f-set__toggle" id={`${id}-row`}>
      <div className="f-set__toggle-text">
        <span className="f-set__toggle-label" id={`${id}-label`}>
          {label}
        </span>
        {hint ? <span className="f-set__toggle-hint">{hint}</span> : null}
      </div>
      <button
        type="button"
        id={id}
        role="switch"
        className={`f-set__switch${checked ? ' f-set__switch--on' : ''}`}
        aria-checked={checked}
        aria-labelledby={`${id}-label`}
        aria-describedby={hint ? `${id}-hint` : undefined}
        disabled={disabled}
        onClick={() => onChange(!checked)}
      >
        <span className="f-set__knob" aria-hidden="true" />
      </button>
      {hint ? (
        <span id={`${id}-hint`} className="sr-only">
          {hint}
        </span>
      ) : null}
    </div>
  )
}

/**
 * 只读键值表。
 *
 * 「读不到 ≠ 0」是这里的核心纪律：任何一项拿不到数据时显示 `—`，
 * 不显示 0 或空列表（那会被读成「真的是 0」）。
 *
 * **不能带 `.f-panels__kv`**：那个类是「`<dl>` 直接装 `dt`/`dd`」的两列网格
 * （`grid-template-columns: auto 1fr`），而这里的 `<dl>` 中间多了一层
 * `div.f-set__kv-row`。两者叠上去的后果不是样式轻微偏差，是**每行宽度踏成 0**：
 * 行 div 变成网格项后落进第一列 `auto`（内容宽度为 0），第二列 `1fr` 分走全部宽度，
 * 所以 `dt`/`dd` 实测都是 `width: 0`，文字全部竖排溢出——390px 与 901px 下
 * 都复现（`dom-check` 报 `scroll=380 client=330`，且整页 `overflow-x` 多出 50px）。
 * 列的划分已由 `.f-set__kv-row` 自己做，`<dl>` 只需要 `.f-set__kv` 的堆叠网格。
 */
export function KV({ rows }: { rows: { k: string; v: React.ReactNode }[] }) {
  return (
    <dl className="f-set__kv">
      {rows.map((r) => (
        <div key={r.k} className="f-set__kv-row">
          <dt>{r.k}</dt>
          <dd>{r.v}</dd>
        </div>
      ))}
    </dl>
  )
}

/**
 * 长文本的**可展开收窄**（清单行里的技能 / 规则说明）。
 *
 * 为什么需要它（2026-11 截图实测）：扩展分区的技能清单里，每个 `SKILL.md` 的
 * description 都是一整段（本机最长那条有 8 行），而清单是**逐条并列**的——
 * 六条技能就把 2742px 的正文里 1800px 占满，用户要找「我加的技能在不在」得逐行读。
 *
 * 为什么不是 CSS `line-clamp` 一句话解决：那样收起后就再也没有展开路径
 * （`title` 只在悬停时出现，触屏与键盘用户拿不到），而这段文字是用户自己写在
 * SKILL.md 里的内容——「藏起来且拿不回」比「长」更糟。
 *
 * 三个容易做错的地方：
 * 1. **「是否需要展开」必须实测**（`scrollHeight > clientHeight`），不能按字符数猜：
 *    同一个说明在 1200px 里是一行、在 280px 的栅格列里是五行，字符数阈值必错一半。
 *    实测的时机是 `useLayoutEffect`（绘制前，不会闪一下「展开」按钮），
 *    并且要在 `ResizeObserver` 里重测（改窗口宽度、切分区都会改变可用宽度）。
 * 2. 展开后**不撤掉按钮**：它是「收起」的唯一入口，撤掉就变成一条再也收不回去的长文。
 * 3. 全文始终在 DOM 里（只换 class，不换内容）：复制与读屏不受影响。
 */
export function Clamp({ text, lines = 2 }: { text: string; lines?: number }) {
  const [open, setOpen] = useState(false)
  const [overflowing, setOverflowing] = useState(false)
  const ref = useRef<HTMLSpanElement | null>(null)

  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return undefined
    const measure = () => {
      // 展开态下量不出「原本是否溢出」（此时 scrollHeight == clientHeight），
      // 所以只在收起态更新；展开过就说明它溢出过。
      if (open) return
      setOverflowing(el.scrollHeight > el.clientHeight + 1)
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return undefined
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [text, open, lines])

  if (!text) return null
  return (
    <span className="f-set__clamp-wrap">
      <span
        ref={ref}
        className={`f-set__clamp${open ? ' f-set__clamp--open' : ''}`}
        style={{ ['--f-set-clamp-lines' as string]: String(lines) }}
      >
        {text}
      </span>
      {overflowing || open ? (
        <button
          type="button"
          className="f-set__clamp-btn"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
        >
          {open ? '收起' : '展开全文'}
        </button>
      ) : null}
    </span>
  )
}

/**
 * 异常 → 一行可读文案（**唯一实现**）。
 *
 * 六个设置分区曾各持一份逐字相同的副本（`General` / `Integrations` / `Models` /
 * `Preview` / `Runtime` / `Extensions`）。重复的漂移不报错：一处把 `未知原因` 改掉、
 * 另一处没改，同一个故障在不同分区就显示成两种说法——而故障文案正是用户唯一能照抄
 * 去搜索的那句话。
 *
 * 判据：`Error` 取 `message`；`null`/`undefined`（react-query 的 `error` 可能是假值）
 * 给「未知原因」而不是 `"null"`；其余 `String(e)`，不丢内容。
 */
export function errText(e: unknown): string {
  if (!e) return '未知原因'
  return e instanceof Error ? e.message : String(e)
}

/** 分区级读取失败：说明原因 + 给一个重试入口（不给重试等于让人只能 F5）。 */
export function LoadError({ what, error, onRetry }: { what: string; error: string; onRetry?: () => void }) {
  return (
    <Bar
      tone="err"
      role="alert"
      action={
        onRetry ? (
          <Button size="sm" tone="ghost" onClick={onRetry}>
            重试
          </Button>
        ) : undefined
      }
    >
      {what}读取失败：{error}
    </Bar>
  )
}

/** 分区级加载中。文案统一，避免各分区各写一套（旧树有 6 种写法）。 */
export function Loading({ what }: { what: string }) {
  return <p className="f-set__hint">{what}读取中…</p>
}

/**
 * 搜索无结果时给的三个**常用入口**。
 *
 * 不是从注册表里随机取：这三个是「搜索失败后最可能想去的地方」——改行为参数、
 * 换模型、连 MCP。用注册表的 label/ico（不在这里另写一份），只在 ui.tsx 里
 * 声明「取哪三个 key」。
 */
const SUGGEST_KEYS: readonly SettingsTab[] = ['general', 'models', 'integrations']

const SUGGEST_TABS = SUGGEST_KEYS.map((k) => settingsTabInfo(k))

/**
 * 弹窗左栏导航 + 顶部搜索。
 *
 * 搜索是**弹窗必需**的一件东西：六个分区里任一项的具体位置不直观（「重连 MCP」在集成、
 * 「技能目录」在扩展），没有搜索就只能逐个点进去找。
 * 空结果必须显式说出来（「没有匹配」），不能只是列表变空。
 */
export function SettingsNav({
  active,
  groups,
  query,
  setQuery,
  onPick,
}: {
  active: SettingsTab
  groups: { key: SettingsTab; ico: string; label: string }[]
  query: string
  setQuery: (v: string) => void
  onPick: (k: SettingsTab) => void
}) {
  /*
   * 分组标题的插入点：**每个分组里第一个当前可见的项**。
   *
   * 为什么不能直接按 `SETTINGS_NAV_GROUPS` 全量渲染：搜索会把分区过滤掉（甚至整组
   * 滤空）。按全量渲染会在「该组一个项都不剩」时留下一条悬空的组名（下面什么都没有），
   * 也会在「组内第一个项被滤掉」时把标题放在第二个项前面——两者都是看起来就对不上的状态。
   * 所以插入点必须与**当前可见列表**求交，不能假设全部可见。
   */
  const visible = new Set(groups.map((g) => g.key))
  const headOf = new Map<SettingsTab, string>()
  for (const g of SETTINGS_NAV_GROUPS) {
    const first = g.keys.find((k) => visible.has(k))
    if (first) headOf.set(first, g.title)
  }

  return (
    <div className="f-set__side">
      <div className="f-set__search">
        <span className="f-set__search-ico" aria-hidden="true">
          ⌕
        </span>
        <input
          className="u-input f-set__search-input"
          value={query}
          placeholder="搜索设置…"
          aria-label="搜索设置"
          onChange={(e) => setQuery(e.target.value)}
        />
        {query ? (
          <button type="button" className="f-set__search-x" aria-label="清空搜索" onClick={() => setQuery('')}>
            ✕
          </button>
        ) : null}
      </div>
      <nav className="f-set__nav" aria-label="设置分区">
        {groups.map((g) => (
          <Fragment key={g.key}>
            {/*
              分组标题：`aria-hidden` + `div`，**绝不能**是 `.f-set__nav-item`——
              那个类名是「一个分区」的唯一定义，`dom-check` 会拿它的数量与顺序
              与 `SETTINGS_TAB_INFO` 逐项比对，多一个就全错位。标题也不绞进键盘与读屏
              序（分区名已经逐条读到了，再说一遍「常用 / 能力 / 运行」是噪音）。
            */}
            {headOf.has(g.key) ? (
              <div className="f-set__nav-group" aria-hidden="true">
                {headOf.get(g.key)}
              </div>
            ) : null}
            <button
              type="button"
              className={`f-set__nav-item${g.key === active ? ' f-set__nav-item--active' : ''}`}
              onClick={() => onPick(g.key)}
              aria-current={g.key === active ? 'page' : undefined}
            >
              <span className="f-set__nav-ico" aria-hidden="true">
                {g.ico}
              </span>
              <span className="f-set__nav-label">{g.label}</span>
            </button>
          </Fragment>
        ))}
        {groups.length === 0 ? (
          <div className="f-set__nav-empty">
            <p className="f-set__hint">没有匹配「{query}」的分区。</p>
            {/* 空结果必须给出**下一步**：搜索只匹配分区级 label/key/keywords，而用户
                最容易输入的是具体**项**名（「步进」「白名单」）——两者对不上时只说
                「没有匹配」等于把人挡在门外。给三个最常用的入口。 */}
            <p className="f-set__hint">试试分区名，或直接去：</p>
            <div className="f-set__nav-suggests">
              {SUGGEST_TABS.map((s) => (
                <button
                  key={s.key}
                  type="button"
                  className="f-set__nav-suggest"
                  onClick={() => {
                    // 点建议入口 = 「我要离开这次搜索」：不清空 query 的话，用户已经站在
                    // 目标分区里了，左栏却还写着「没有匹配」——两处结论互相矛盾。
                    setQuery('')
                    onPick(s.key)
                  }}
                >
                  <span aria-hidden="true">{s.ico}</span> {s.label}
                </button>
              ))}
            </div>
          </div>
        ) : null}
      </nav>
    </div>
  )
}

/**
 * 分区标题栏（右上角的全局动作）。
 *
 * `overview` 是「这个分区整体是什么」的一句话（与导航标签同源：都由
 * `settingsModel.ts::SETTINGS_TAB_INFO` 提供），不在这里另写一份。
 */
export function SettingsHead({
  label,
  desc,
  actions,
}: {
  label: string
  desc: string
  actions?: React.ReactNode
}) {
  return (
    <header className="f-set__head">
      <div className="f-set__head-text">
        <h2>{label}</h2>
        <p className="f-set__head-desc">{desc}</p>
      </div>
      <span className="f-set__head-grow" />
      {actions}
    </header>
  )
}

/**
 * 分区内的栅格。两种模式，**不要混用**：
 *
 * - `cols` 给定 → **固定列数**（`repeat(cols, minmax(0, 1fr))`），窄屏退化成单列。
 *   表单字段用它：`auto-fit` 会让同一批字段在宽窗口里排成 4 列、在窄窗口排成 2 列，
 *   而**同一个分区里两次打开弹窗看到的列数可能不同**——操作者截图里「强行挤 4 列」
 *   就是这么来的（1440px 宽弹窗下 260px 下限刚好放得下 4 列）。
 * - `cols` 省略 → `auto-fit` + 260px 下限（卡片列表用：卡片宽度一致，列数随容器变是对的）。
 */
export function Grid({
  children,
  min = '260px',
  cols,
}: {
  children: React.ReactNode
  min?: string
  cols?: 1 | 2 | 3
}) {
  return (
    <div
      className={`f-set__grid${cols ? ' f-set__grid--fixed' : ''}`}
      style={{
        ['--f-set-grid-min' as string]: min,
        ...(cols ? { ['--f-set-grid-cols' as string]: String(cols) } : {}),
      }}
    >
      {children}
    </div>
  )
}

export { RANGES }
