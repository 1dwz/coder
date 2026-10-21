// 设置页「模型」分区的展示组件（纯受控，无状态、无请求）。
//
// 与 `settingsModel.js` 的分工：那里是纯逻辑（用途行、引用计数、payload 组装、思考强度语义、
// 向导校验），这里只负责画。这样「哪个用途该用哪个模型」这类容易出错的判断可以脱离浏览器单测。
//
// 界面形态对齐参考实现（设置页「配置模型能力」）：
//   • 强度是一排**按钮**，不是下拉；
//   • 能力（视觉 / 思考模式）是两个开关按钮；
//   • 连接类字段（Base URL / API Key）先填，模型与能力其次，格式类细节收进「高级」。
// 两条本仓库的硬约束（与参考实现不同，不能省）：
//   • 强度多出「不指定」与「关闭」两档 —— 前者是历史默认行为（不发任何思考参数），
//     后者是实测唯一真正能关掉思考的做法；
//   • 文案里**不出现内部术语**：只说「会发什么」，不说「做了什么处理」
//     （曾经的「等级将收敛」就是反例，用户看不出到底会发什么）。

import {
  FOLLOW_VALUE,
  KIND_CHAT,
  KIND_SUBAGENT,
  duplicateModelIds,
  modelOptions,
  purposeRows,
  sourceLabel,
  strengthButtons,
  applyStrength,
  CAPABILITIES,
  capabilityState,
  applyCapability,
  thinkingFormats,
  thinkingEffortModes,
  thinkingModel,
  CONTEXT_PRESETS,
  contextWindowChoice,
  MAX_OUTPUT_PRESETS,
  maxOutputChoice,
  catalogSummary,
  httpWarning,
  upstreamHost,
  wizardProblems,
  stepProblems,
  usageByModel,
  danglingBindings,
  modelSummary,
} from './settingsModel.js'

/// 单个用途行：一个下拉 + 右侧「实际生效」回显。
///
/// 「实际生效」必须显示——这是本区最核心的信息。没有它，用户看到四个下拉
/// 却不知道改完到底谁在用哪个模型，只能靠保存后跑一次任务去试。
function PurposeRow({ row, models, onChange }) {
  const opts = modelOptions(models)
  const known = opts.some((o) => o.value === row.bound)
  return (
    <div className={`purpose-row ${row.bound ? '' : 'follow'}`}>
      <div className="purpose-head">
        <span className="purpose-title">{row.title}</span>
        <span className={`purpose-eff ${row.effective ? '' : 'none'}`}>
          {row.effective ? `→ ${row.effective}` : '→ 无可用模型'}
        </span>
        {row.source && <span className="purpose-src">{sourceLabel(row.source)}</span>}
      </div>
      <select
        className="purpose-select"
        value={row.bound}
        onChange={(e) => onChange(row, e.target.value)}
      >
        <option value={FOLLOW_VALUE}>
          {row.key === 'chat' ? '（未指定，用列表首个可用模型）' : '跟随上一层'}
        </option>
        {opts.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
            {o.usable ? '' : '（未启用）'}
          </option>
        ))}
        {/* 绑定的名字已不在列表里：仍然显示出来，否则下拉会静默跳到「跟随上一层」，
            用户以为自己的绑定丢了，实际只是模型被改名/删了。 */}
        {row.bound && !known && <option value={row.bound}>{row.bound}（已不存在）</option>}
      </select>
      <div className="purpose-hint">{row.hint}</div>
      {row.problems.length > 0 && (
        <div className="purpose-problem">
          {row.problems.map((p) => (
            <div key={p}>⚠ {p}</div>
          ))}
        </div>
      )}
    </div>
  )
}

/// 用途绑定区（默认模型 / 子代理默认 / 每个子代理类型）。
export function PurposeSection({ purposes, models, draft, onPick }) {
  const rows = purposeRows(purposes, models, draft)
  const chat = rows.filter((r) => r.key === 'chat')
  const subs = rows.filter((r) => r.key !== 'chat')
  return (
    <div className="settings-block purpose-block">
      <div className="mf-title">用途绑定</div>
      <p className="hint">
        每个用途都能单独指定模型；留空即「跟随上一层」。右侧显示的是<strong>当前会实际用的模型</strong>。
      </p>
      {chat.map((r) => (
        <PurposeRow key={r.key} row={r} models={models} onChange={onPick} />
      ))}
      {subs.map((r) => (
        <PurposeRow key={r.key} row={r} models={models} onChange={onPick} />
      ))}
    </div>
  )
}

/// 失效引用提示区：列出引用了「已不在模型列表里」的名字，逐条可清除。
///
/// 现状最缺的一块可管理性：`llm_active` 指向已删模型时界面完全无感，
/// 运行时静默回落，用户只会说「我配了却不生效」。
export function DanglingSection({ rows, models, onClear }) {
  const bad = danglingBindings(rows, models)
  if (bad.length === 0) return null
  return (
    <div className="settings-block dangling-block">
      <div className="mf-title">失效引用（{bad.length}）</div>
      <p className="hint">
        下面这些用途绑定了一个已不在模型列表里的模型名。运行时会自动跳过它并回落，
        因此<strong>不会报错</strong>——但也因此很难自己发现。
      </p>
      {bad.map((b) => (
        <div key={b.key} className="dangling-row">
          <span className="dangling-who">{b.title}</span>
          <code>{b.bound}</code>
          <span className="spacer" />
          <button className="btn small" onClick={() => onClear(b)}>
            清除该绑定
          </button>
        </div>
      ))}
    </div>
  )
}

/// 思考强度：一排按钮（对齐参考实现的「思考强度」）。
///
/// 灰显的是「该模型未声明支持这一档」。它**仍然可点**：点了就把这一档加进声明
/// （见 `applyStrength`）——用户点「极高」的意思就是「我要用极高」，让他先去别的
/// 输入框里改一行字再回来点，属于把内部模型漏到界面上。
function StrengthButtons({ model, options, onChange }) {
  const th = thinkingModel(model, options)
  const btns = strengthButtons(model, options)
  return (
    <div className="mf-group">
      <div className="mf-title">思考强度</div>
      <div className="strength-row">
        {btns.map((b) => (
          <button
            key={b.value || 'none'}
            type="button"
            className={`strength-btn ${b.active ? 'active' : ''} ${b.supported ? '' : 'unsupported'}`}
            title={b.supported ? '' : '该模型未声明支持这一档；点它会把它加入支持列表'}
            onClick={() => onChange(applyStrength(model, b.value))}
          >
            {b.label}
          </button>
        ))}
      </div>
      <p className="hint thinking-note">{th.effect}</p>
    </div>
  )
}

/// 能力开关：视觉 / 思考模式（对齐参考实现的「能力」两个按钮）。
///
/// 「思考模式」只表达**能力**（这个模型是不是推理模型），不表达「这一轮想不想思考」：
/// 关掉只是声明「不需要思考」，因此不发送任何思考参数。想让一个会思考的模型这一轮不思考，
/// 用强度里的「关闭」——两个控件各只有一个含义，不会出现「两处都关才真的关掉」。
function CapabilityToggles({ model, onChange }) {
  const st = capabilityState(model)
  return (
    <div className="mf-group">
      <div className="mf-title">能力</div>
      <div className="cap-row">
        {CAPABILITIES.map((c) => {
          const on = st[c.key]
          return (
            <button
              key={c.key}
              type="button"
              className={`cap-btn ${on ? 'on' : ''}`}
              title={c.title}
              onClick={() => onChange(applyCapability(c.key, !on))}
            >
              <span className="cap-ico">{c.ico}</span>
              <span>{c.label}</span>
            </button>
          )
        })}
      </div>
    </div>
  )
}

/// 高级：发送格式、是否发 `reasoning_effort`、该模型支持的强度。
///
/// 为什么收进折叠区：这三项都是「上游选错了才需要动」的细节，日常配置不该看见它们
/// ——但**必须有**，因为它们是「字段名发错被静默忽略」这类问题的唯一出口。
function AdvancedFields({ model, options, onChange }) {
  return (
    <details className="adv">
      <summary>高级（发送格式与支持的强度）</summary>
      <div className="adv-body">
        <label title="思考参数写进请求体的哪种字段。发错字段名不会被报错，只会被静默忽略。">
          发送格式
          <select
            value={thinkingModel(model, options).format}
            onChange={(e) => onChange({ thinking_format: e.target.value })}
          >
            {thinkingFormats(options).map((f) => (
              <option key={f.value} value={f.value}>
                {f.label}
              </option>
            ))}
          </select>
        </label>
        <label title="是否发送 reasoning_effort。多数国产网关不认这个字段，自动探测会避开它们。">
          发送 reasoning_effort
          <select
            value={thinkingModel(model, options).effort}
            onChange={(e) => onChange({ effort_mode: e.target.value })}
          >
            {thinkingEffortModes(options).map((m) => (
              <option key={m.value} value={m.value}>
                {m.label}
              </option>
            ))}
          </select>
        </label>
        <label title="留空 = 默认支持除极高/最大外全部档位。可写 low,high=high1,max；用 - 表示不支持（例如只写 off = 这个模型不做推理）。">
          该模型支持的思考强度
          <input
            value={model.thinking_map || ''}
            placeholder="留空 = 默认；如 low,high,max"
            onChange={(e) => onChange({ thinking_map: e.target.value })}
          />
        </label>
        <p className="hint">
          上游若不认这些参数而拒绝整个请求，宿主会自动去掉思考参数重试一次，不会让任务失败。
          宿主不发任何思考预算（<code>budget_tokens</code> 那套是旧玩法，新款上游只用强度）。
        </p>
      </div>
    </details>
  )
}

/// 上下文窗口：常用档位下拉 + 数字输入（两者同源，都写 `context_window` 这一个字段）。
///
/// 下拉只是**快捷填入**，所以在它下面同时保留数字框：改完下拉能立刻看到写进去的数字，
/// 想填 150K 这种非标准值也能直接改。这样不会出现「选了自定义之后值存在哪」的问题。
function ContextWindowField({ model, onChange }) {
  const ctx = contextWindowChoice(model.context_window)
  return (
    <div className="mf-group">
      <div className="mf-title">上下文窗口</div>
      <div className="model-row">
        <label className="num">
          常用档位
          <select
            value={ctx.preset}
            onChange={(e) =>
              e.target.value !== 'custom' && onChange({ context_window: Number(e.target.value) })
            }
          >
            {CONTEXT_PRESETS.map((p) => (
              <option key={p.value} value={p.value}>
                {p.label}
              </option>
            ))}
            {ctx.custom && <option value="custom">自定义（{ctx.value || 0}）</option>}
          </select>
        </label>
        <label className="num">
          实际值（tokens）
          <input
            type="number"
            min="0"
            step="1000"
            value={model.context_window || ''}
            placeholder="0 = 不限制"
            onChange={(e) => onChange({ context_window: Number(e.target.value) || 0 })}
          />
        </label>
      </div>
      <p className="hint">用于自动压缩与裁剪历史；0 = 不限制（不裁剪、不触发自动压缩）。</p>
    </div>
  )
}

/// 最大输出：常用档位下拉 + 数字输入（与 [`ContextWindowField`] 同一形态与理由）。
///
/// 为什么值得单独一个字段：`max_tokens` 直接决定「一次回答能有多长」，而它此前**只在
/// JSON 里可改**——界面上完全没有入口，用户只能看到「最大输出为 0 时使用上游默认」这句
/// 说明却无处设置。目录自动填充也会写它（`output`），因此这里必须有一个可见的落点。
function MaxOutputField({ model, onChange }) {
  const mo = maxOutputChoice(model.max_tokens)
  return (
    <div className="mf-group">
      <div className="mf-title">最大输出</div>
      <div className="model-row">
        <label className="num">
          常用档位
          <select
            value={mo.preset}
            onChange={(e) =>
              e.target.value !== 'custom' && onChange({ max_tokens: Number(e.target.value) })
            }
          >
            {MAX_OUTPUT_PRESETS.map((p) => (
              <option key={p.value} value={p.value}>
                {p.label}
              </option>
            ))}
            {mo.custom && <option value="custom">自定义（{mo.value || 0}）</option>}
          </select>
        </label>
        <label className="num">
          实际值（tokens）
          <input
            type="number"
            min="0"
            step="1000"
            value={model.max_tokens || ''}
            placeholder="0 = 上游默认"
            onChange={(e) => onChange({ max_tokens: Number(e.target.value) || 0 })}
          />
        </label>
      </div>
      <p className="hint">0 = 不发送该字段，由上游决定（多数上游有自己的默认上限）。</p>
    </div>
  )
}

/// Model ID 输入框 + 模型目录候选列表（自动填充的唯一入口）。
///
/// 三条硬约定：
/// - **候选列表只是建议，不自动改草稿**：点一条才写入。目录里同一模型有 103 家供应商、
///   参数并不一致，自动挑一条等于替用户做了他不知道的选择；
/// - **只填空字段**（`catalogFill` 的判据）：用户手改过的值不被覆盖——「为空自动填、
///   填过就不动」是需求原话；
/// - **`ready=false` 与「查不到」分开说**：目录还没就绪时说「还没就绪」，而不是让用户
///   以为上游没有这个模型。
///
/// **候选列表必须可收起，且默认收着**（2026-10-21 实测）：目录里一个 id 常匹配 5~6 条
/// （`deepseek-v4.1-flash` 实测 6 条），`.cat-list` 最高 220px，而弹窗首屏只有约 830px。
/// 打开「修改」时控件会按已填 Model ID 预查一次目录，于是**用户一进来先看到一长串候选，
/// 真正要改的上下文窗口 / 最大输出 / 能力 / 思考强度全被推到折叠线以下**
/// （实测 modal scrollHeight 1368 / clientHeight 831）。收起状态下这里只留一行摘要，
/// 而「刷新目录」「候选 N 条」仍在头部可见，不会有「有候选却不知道」的情况。
function ModelIdField({
  model,
  catalog,
  catalogOpen,
  onCatalogToggle,
  onCatalogQuery,
  onCatalogPick,
  onCatalogReload,
}) {
  const c = catalog || {}
  const results = Array.isArray(c.results) ? c.results : []
  const q = String(model.model || '').trim()
  return (
    <div className="mf-group">
      <label>
        Model ID
        <input
          className="model-id"
          value={model.model}
          placeholder="如 glm-5.3 / deepseek-v4.1-flash（可从目录选）"
          onChange={(e) => {
            onCatalogQuery(e.target.value)
          }}
        />
      </label>
      <div className="cat-head">
        <span className="cat-title">模型目录</span>
        {c.loading && <span className="cat-note">查询中…</span>}
        {!c.loading && c.error && <span className="cat-note err">读取失败：{c.error}</span>}
        {!c.loading && !c.error && c.ready === false && (
          <span className="cat-note">还没就绪（首次拉取未完成）</span>
        )}
        {!c.loading && !c.error && c.ready !== false && c.updatedAt && (
          <span className="cat-note">更新于 {c.updatedAt}</span>
        )}
        <span className="spacer" />
        {results.length > 0 && (
          <button
            type="button"
            className="btn small"
            title={catalogOpen ? '收起候选，腾出空间给下面的字段' : '展开候选列表'}
            onClick={onCatalogToggle}
          >
            {catalogOpen ? `收起候选（${results.length}）` : `候选 ${results.length} 条`}
          </button>
        )}
        <button type="button" className="btn small" onClick={onCatalogReload} disabled={!!c.loading}>
          刷新目录
        </button>
      </div>
      {q.length >= 2 && !c.loading && c.ready !== false && results.length === 0 && (
        <p className="hint">
          目录里没有与「{q}」匹配的条目。可以照原样手填（目录只覆盖常见模型，自建/中转
          网关的私有 id 不在其中）。
        </p>
      )}
      {results.length > 0 && catalogOpen && (
        <div className="cat-list">
          {results.map((e) => (
            <button
              key={`${e.provider}:${e.id}`}
              type="button"
              className="cat-row"
              title={`点它填入：${e.id}${e.api ? `（官方地址 ${e.api}）` : ''}`}
              onClick={() => onCatalogPick(e)}
            >
              <span className="cat-id">{e.id}</span>
              {e.name && e.name !== e.id && <span className="cat-name">{e.name}</span>}
              <span className="cat-sum">{catalogSummary(e)}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  )
}

/// 接口地址输入 + 明文 HTTP 警告（两处模型表单共用：编辑卡与新建/编辑弹窗）。
///
/// 抽出来的理由不是省那几行，而是 `httpWarning` 的**判据必须两处一致**：
/// 分叉的表现是「一处提示明文风险、另一处静默」——而那是一条安全提示
/// （Key 与对话内容会以明文经过该连接），不该取决于用户点的是哪个入口。
/// 两处原本只差 `placeholder`，故把它做成入参。
function BaseUrlField({ value, placeholder, onChange }) {
  const warn = httpWarning(value)
  return (
    <>
      <label>
        接口地址（Base URL）
        <input value={value} placeholder={placeholder} onChange={(e) => onChange(e.target.value)} />
      </label>
      {warn && <p className="http-warn">⚠ {warn}</p>}
    </>
  )
}


/// 一个模型卡（折叠时一行摘要；点它打开编辑弹窗）。
///
/// 卡里**不再有可展开的表单**：编辑与新建共用同一个弹窗（见 `ModelDialog`）。
/// 一屏里同时存在「内联展开的编辑表单」与「弹窗里的新建向导」时，同一个字段
/// 在两处排布不同、按钮位置也不同 —— 用户得记住两套。
///
/// `dupIds` 是「在列表里出现多次的 Model ID」（`duplicateModelIds`）。命中时卡头多画一段
/// 上游主机——本机实测有两个 `deepseek-v4.1-flash`，只差网关端口，不画出地址时两行一模一样，
/// 用户点「修改」前无法确认改的是哪一个。
function ModelCard({
  model,
  index,
  isDefault,
  usage,
  thinking,
  dupIds,
  onEdit,
  onDelete,
}) {
  const sum = modelSummary(model, usage, thinking)
  const refs = sum.refs
  const host = dupIds?.has?.(String(model?.model || '').trim()) ? upstreamHost(model?.base_url) : ''
  return (
    <div className={`model-card ${isDefault ? 'active' : ''} ${sum.usable ? '' : 'disabled'}`}>
      <div className="model-head">
        <span className="mh-name">{sum.name}</span>
        <span className="mh-model" title={model.model || ''}>
          {sum.id}
        </span>
        {host && (
          <span className="mh-host" title={`上游地址：${model.base_url}`}>
            {host}
          </span>
        )}
        {isDefault && <span className="active-tag">默认</span>}
        {refs.length > 0 && (
          <span className="mh-refs" title={refs.join('、')}>
            被 {refs.length} 处引用
          </span>
        )}
        {sum.badges.map((b) => (
          <span key={b.text} className={`mh-flag ${b.kind}`} title={b.title}>
            {b.text}
          </span>
        ))}
        <span
          className={`mh-dot ${sum.usable ? 'ok' : ''}`}
          title={sum.usable ? '已启用' : '未启用（Base URL 为空时不参与调用）'}
        />
        {/* 整行**不用作**点击目标：行里有「删除」这个破坏性动作，而误点的后果不对称
            （多打开一个弹窗没什么，错删一个模型就得重填）。修改只走这个显式按钮。 */}
        <button className="btn small" onClick={() => onEdit(index)} title="修改这个模型的连接与能力">
          修改
        </button>
        <button
          className="btn small danger"
          title={refs.length ? `仍有引用：${refs.join('、')}` : '删除该模型'}
          onClick={() => onDelete(index)}
        >
          {refs.length ? `删除（${refs.length} 处引用）` : '删除'}
        </button>
      </div>
    </div>
  )
}

/// 模型编辑弹窗。
///
/// 与新建向导（`ModelWizard`）分工：改一个已有模型时上游已经知道，不需要再问一遍
/// 「连哪个上游」；因此这里只给**一张能改的表单**（对齐参考实现的「配置模型能力」），
/// 而新建仍走两步向导（先连上游、再配能力）。两者共用同一批字段组件与同一份校验
/// （`wizardProblems`，见下）。
///
/// 三条硬要求：
/// • 校验走**同一份** `wizardProblems`：重名与空 Model ID 是同一类问题，两处各判一遍必然分叉；
/// • 所有输入都改**弹窗自己的草稿**，点「保存修改」才写回——中途关掉等于没发生；
/// • 「设为默认」放在弹窗底部：它改的是用途绑定（`llm_active`），而弹窗正好知道「这个模型是谁」。
///   **删除不放这里**：模型卡上已有「删除」（带引用数），再给一个入口只会让人挑一个点。
///
/// `catalogOpen` 是候选列表的展开态（由调用方持有，两个弹窗共用）。
export function ModelDialog({
  draft,
  index,
  models,
  options,
  isDefault,
  refs,
  catalog,
  catalogOpen,
  onCatalogToggle,
  onChange,
  onCatalogQuery,
  onCatalogPick,
  onCatalogReload,
  onCancel,
  onSave,
  onSetDefault,
}) {
  const problems = wizardProblems(draft, models, index)
  const blocking = problems.length > 0
  const issue = (field) => problems.find((p) => p.field === field)
  const patch = (p) => onChange(p)
  return (
    <div className="modal-mask" onClick={onCancel}>
      <div className="modal wizard" onClick={(e) => e.stopPropagation()}>
        <div className="wizard-top">
          <h3>修改模型：{draft.name || draft.model || '未命名'}</h3>
          <button className="settings-x" title="关闭" onClick={onCancel}>
            ✕
          </button>
        </div>

        <div className="wizard-body">
          <div className="mf-group">
            <div className="mf-title">连接</div>
            <BaseUrlField
              value={draft.base_url}
              placeholder="https://api.example.com/v1（留空该模型不参与调用）"
              onChange={(v) => patch({ base_url: v })}
            />
            <label>
              API Key
              <input
                type="password"
                value={draft.api_key}
                placeholder="API Key"
                onChange={(e) => patch({ api_key: e.target.value })}
              />
            </label>
          </div>

          <div className="mf-group">
            <div className="mf-title">模型</div>
            <label>
              显示名称
              <input
                className="model-name"
                value={draft.name}
                placeholder="用途绑定按它引用模型，改名会打断已有引用"
                onChange={(e) => patch({ name: e.target.value })}
              />
            </label>
            {issue('name') && <p className="wizard-problem">⚠ {issue('name').message}</p>}
            <ModelIdField
              model={draft}
              catalog={catalog}
              catalogOpen={catalogOpen}
              onCatalogToggle={onCatalogToggle}
              onCatalogQuery={onCatalogQuery}
              onCatalogPick={onCatalogPick}
              onCatalogReload={onCatalogReload}
            />
            {issue('model') && <p className="wizard-problem">⚠ {issue('model').message}</p>}
          </div>

          <ContextWindowField model={draft} onChange={patch} />
          <MaxOutputField model={draft} onChange={patch} />
          <CapabilityToggles model={draft} onChange={patch} />
          <StrengthButtons model={draft} options={options} onChange={patch} />
          <AdvancedFields model={draft} options={options} onChange={patch} />

          {refs.length > 0 && (
            <p className="hint">
              当前有 {refs.length} 处用途绑定了它（{refs.join('、')}）：改「显示名称」会打断这些引用，
              它们会变成「失效引用」并回落到下一个可用模型。
            </p>
          )}
        </div>

        <div className="wizard-foot">
          <button className="btn" onClick={onCancel}>
            取消
          </button>
          {isDefault ? (
            <span className="active-tag">默认模型</span>
          ) : (
            <button
              className="btn"
              title="把「默认模型」这一用途指向它（立即落盘）"
              onClick={() => onSetDefault(draft.name)}
            >
              设为默认
            </button>
          )}
          <span className="spacer" />
          <button type="button" className="btn primary" disabled={blocking} onClick={onSave}>
            保存修改
          </button>
        </div>
      </div>
    </div>
  )
}

/// 添加模型向导（两步，对齐参考实现）。
///
/// 第 1 步只问「连哪个上游」——地址、Key、Model ID；第 2 步问「这个模型能做什么」——
/// 名称、上下文窗口、能力、强度。为什么分两步而不是一张长表单：模型列表的新增卡
/// 一旦把所有字段铺开，用户在一屏里面对 11 个输入框，其中「思考强度」「发送格式」
/// 这两项在填完 Model ID 之前根本没有意义（还被能力开关决定可不可用）。
export function ModelWizard({
  draft,
  step,
  index,
  models,
  options,
  catalog,
  onChange,
  catalogOpen,
  onCatalogToggle,
  onCatalogQuery,
  onCatalogPick,
  onCatalogReload,
  onStep,
  onCancel,
  onSubmit,
}) {
  const problems = wizardProblems(draft, models, index)
  const shown = stepProblems(problems, step)
  const blocking = shown.length > 0
  const issue = (field) => shown.find((p) => p.field === field)
  const patch = (p) => onChange(p)
  return (
    <div className="modal-mask" onClick={onCancel}>
      <div className="modal wizard" onClick={(e) => e.stopPropagation()}>
        <div className="wizard-top">
          <h3>{step === 1 ? '添加模型' : '配置模型能力'}</h3>
          <button className="settings-x" title="关闭" onClick={onCancel}>
            ✕
          </button>
        </div>

        {step === 1 ? (
          <div className="wizard-body">
            {/* 供应商与 API 类型：本服务只实现了 OpenAI 兼容的 chat/completions，
                因此这两个下拉**只有一项**。保持禁用并写明原因，而不是删掉它们——
                用户需要知道「这里没有别的选项」是产品事实，不是界面少画了。 */}
            <label className="dim">
              供应商
              <select value="openai-compatible" disabled>
                <option value="openai-compatible">OpenAI Compatible</option>
              </select>
            </label>
            <label className="dim">
              API 类型
              <select value="chat-completions" disabled>
                <option value="chat-completions">Chat Completions API</option>
              </select>
            </label>

            <BaseUrlField
              value={draft.base_url}
              placeholder="https://api.example.com/v1"
              onChange={(v) => patch({ base_url: v })}
            />

            <label>
              API Key
              <input
                type="password"
                value={draft.api_key}
                placeholder="API Key"
                onChange={(e) => patch({ api_key: e.target.value })}
              />
            </label>

            <ModelIdField
              model={draft}
              catalog={catalog}
              catalogOpen={catalogOpen}
              onCatalogToggle={onCatalogToggle}
              onCatalogQuery={onCatalogQuery}
              onCatalogPick={onCatalogPick}
              onCatalogReload={onCatalogReload}
            />
            {issue('model') && <p className="wizard-problem">⚠ {issue('model').message}</p>}
          </div>
        ) : (
          <div className="wizard-body">
            <div className="wizard-picked">
              <span className="wp-model">{draft.model || '（未填 Model ID）'}</span>
              <span className="wp-url">{draft.base_url || '（未填地址，保存后该模型不参与调用）'}</span>
            </div>

            <label>
              显示名称
              <input
                value={draft.name}
                placeholder="用途绑定按它引用模型"
                onChange={(e) => patch({ name: e.target.value })}
              />
            </label>
            {issue('name') && <p className="wizard-problem">⚠ {issue('name').message}</p>}

            <label className="dim">
              Model ID
              <input value={draft.model} disabled />
            </label>

            <ContextWindowField model={draft} onChange={patch} />
            <MaxOutputField model={draft} onChange={patch} />
            <CapabilityToggles model={draft} onChange={patch} />
            <StrengthButtons model={draft} options={options} onChange={patch} />
            <AdvancedFields model={draft} options={options} onChange={patch} />
          </div>
        )}

        <div className="wizard-foot">
          <button className="btn" onClick={step === 1 ? onCancel : () => onStep(1)}>
            {step === 1 ? '取消' : '返回'}
          </button>
          {step === 1 ? (
            <button className="btn primary" disabled={blocking} onClick={() => onStep(2)}>
              下一步
            </button>
          ) : (
            <button className="btn primary" disabled={blocking} onClick={onSubmit}>
              校验并添加模型
            </button>
          )}
        </div>
      </div>
    </div>
  )
}

/// 模型库（含引用徽标）。`rows` 由调用方用 `purposeRows` 算好（与用途区同源）。
///
/// 同源是硬要求：两处各算一份引用关系时，会出现「用途区说没人用它、模型卡上却写着
/// 被 2 处引用」这类互相矛盾的屏幕。
///
/// 卡片本身不展开：点「修改」弹 `ModelDialog`。列表因此只是一份**清单**，
/// 一屏能并排看到全部模型的名称、Model ID、引用数与思考徽标。
export function ModelLibraryList({ models, rows, thinking, defaultName, onEdit, onDelete }) {
  const usage = usageByModel(rows)
  const dupIds = duplicateModelIds(models)
  if ((models || []).length === 0) {
    return <p className="hint">（还没有模型。点右上角「＋ 添加模型」开始。）</p>
  }
  return (
    <div className="model-list">
      {(models || []).map((m, i) => (
        <ModelCard
          key={i}
          model={m}
          index={i}
          isDefault={m.name === defaultName}
          usage={usage}
          thinking={thinking}
          dupIds={dupIds}
          onEdit={onEdit}
          onDelete={onDelete}
        />
      ))}
    </div>
  )
}

export { KIND_CHAT, KIND_SUBAGENT }
