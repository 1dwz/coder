// 设置页「模型」分区的展示组件（纯受控，无状态、无请求）。
//
// 与 `settingsModel.js` 的分工：那里是纯逻辑（用途行、引用计数、payload 组装、思考语义），
// 这里只负责画。这样「哪个用途该用哪个模型」这类容易出错的判断可以脱离浏览器单测。
//
// 为什么单开一个文件而不是继续堆在 App.jsx：App.jsx 已近 3800 行，
// 模型分区重构后有三块（用途绑定 / 模型库 / 失效引用），全部内联会让设置页那段
// 再也读不动。拆出来后 App.jsx 只保留状态与保存调用。

import { IcoChevron } from './icons.jsx'
import {
  FOLLOW_VALUE,
  KIND_CHAT,
  KIND_SUBAGENT,
  modelOptions,
  purposeRows,
  sourceLabel,
  thinkingEffortModes,
  thinkingFormats,
  thinkingLevels,
  thinkingModel,
  usageByModel,
  danglingBindings,
  modelSummary,
} from './settingsModel.js'

/// 单个用途行：一个下拉 + 右侧「实际生效」回显。
///
/// 「实际生效」必须显示——这是本区最核心的信息。没有它，用户看到四个下拉
/// 却不知道改完到底谁在用哪个模型，只能靠保存后跑一次任务去试。
export function PurposeRow({ row, models, onChange }) {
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

/// 单个模型的思考配置（等级 + 能力声明 + 发送格式 + effort）。
///
/// 文案是本组件的**主要职责**：等级会被收敛到什么、关闭在某格式下到底发不发关闭形态
/// ——这些必须写清楚，否则界面就是在承诺一件做不到的事。
/// 实际取值不在前端硬编码：等级表与格式表都来自 `GET /api/settings`。
export function ThinkingFields({ model, options, onChange }) {
  const th = thinkingModel(model, options)
  const levels = thinkingLevels(options)
  return (
    <div className="mf-group">
      <div className="mf-title">思考</div>
      <label>
        思考等级
        <select
          value={th.level}
          onChange={(e) => onChange({ thinking_level: e.target.value })}
        >
          {levels.map((l) => (
            <option key={l.value || 'none'} value={l.value}>
              {l.label}
            </option>
          ))}
        </select>
      </label>
      <label title="留空 = 默认支持除 xhigh / max 外的全部等级。可写 low,high=high1,max；用 - 表示不支持该等级（例如只写 off = 这个模型不做推理）。">
        该模型支持的等级
        <input
          value={model.thinking_map || ''}
          placeholder="留空 = 默认；如 low,high,max；只写 off = 不支持思考"
          onChange={(e) => onChange({ thinking_map: e.target.value })}
        />
      </label>
      <div className="model-row">
        <label>
          发送格式
          <select
            value={th.format}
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
            value={th.effort}
            onChange={(e) => onChange({ effort_mode: e.target.value })}
          >
            {thinkingEffortModes(options).map((m) => (
              <option key={m.value} value={m.value}>
                {m.label}
              </option>
            ))}
          </select>
        </label>
      </div>
      <p className="hint thinking-note">{th.note}</p>
      <p className="hint thinking-caveat">
        「不指定」不发送任何参数（不干预上游默认）；等级会先按「该模型支持的等级」收敛，
        再按发送格式写对应的字段。宿主不发任何思考预算（`budget_tokens` 那套是旧玩法）。
        上游若因此拒绝整个请求，宿主会自动去掉思考参数重试一次，不会让任务失败。
      </p>
    </div>
  )
}

/// 一个模型卡（折叠时一行摘要，展开后是完整表单）。
export function ModelCard({
  model,
  index,
  open,
  isDefault,
  usage,
  thinking,
  onToggle,
  onChange,
  onDelete,
  onSetDefault,
}) {
  const sum = modelSummary(model, usage, thinking)
  const refs = sum.refs
  return (
    <div className={`model-card ${isDefault ? 'active' : ''} ${sum.usable ? '' : 'disabled'}`}>
      <div className="model-head" onClick={onToggle}>
        <span className={`chev ${open ? 'open' : ''}`}>
          <IcoChevron size={12} />
        </span>
        <span className="mh-name">{sum.name}</span>
        <span className="mh-model" title={model.model || ''}>
          {sum.id}
        </span>
        {isDefault && <span className="active-tag">默认</span>}
        {refs.length > 0 && (
          <span className="mh-refs" title={refs.join('、')}>
            被 {refs.length} 处引用
          </span>
        )}
        {sum.thinkingOff && <span className="mh-flag">思考已关</span>}
        {sum.thinkingClamped && (
          <span className="mh-flag" title="所选等级未被该模型声明支持，已收敛到最近的可用等级">
            等级将收敛
          </span>
        )}
        {sum.thinkingDegraded && (
          <span className="mh-flag warn" title="上游拒绝过思考参数，宿主已自动降级为不发送">
            思考降级
          </span>
        )}
        <span
          className={`mh-dot ${sum.usable ? 'ok' : ''}`}
          title={sum.usable ? '已启用' : '未启用（Base URL 为空时不参与调用）'}
        />
      </div>
      {open && (
        <div className="model-body">
          <div className="mf-group">
            <div className="mf-title">连接</div>
            <label>
              Base URL
              <input
                value={model.base_url}
                placeholder="https://api.example.com/v1（留空该模型不启用）"
                onChange={(e) => onChange(index, { base_url: e.target.value })}
              />
            </label>
            <label>
              API Key
              <input
                type="password"
                value={model.api_key}
                placeholder="API Key"
                onChange={(e) => onChange(index, { api_key: e.target.value })}
              />
            </label>
          </div>
          <div className="mf-group">
            <div className="mf-title">模型参数</div>
            <label>
              显示名称
              <input
                className="model-name"
                value={model.name}
                placeholder="如：DeepSeek V4"
                onChange={(e) => onChange(index, { name: e.target.value })}
              />
            </label>
            <label>
              模型 ID
              <input
                value={model.model}
                placeholder="如 gpt-4o / claude-opus-4-6-thinking"
                onChange={(e) => onChange(index, { model: e.target.value })}
              />
            </label>
            <div className="model-row">
              <label className="num">
                上下文窗口
                <input
                  type="number"
                  min="0"
                  step="1000"
                  value={model.context_window || ''}
                  placeholder="如 128000"
                  onChange={(e) => onChange(index, { context_window: Number(e.target.value) || 0 })}
                />
              </label>
              <label className="num">
                最大输出
                <input
                  type="number"
                  min="0"
                  step="1000"
                  value={model.max_tokens || ''}
                  placeholder="如 8192（0=默认）"
                  onChange={(e) => onChange(index, { max_tokens: Number(e.target.value) || 0 })}
                />
              </label>
            </div>
            <label className="chk" style={{ marginTop: 6 }} title="该模型是否支持图片输入">
              <input
                type="checkbox"
                checked={!!model.vision}
                onChange={(e) => onChange(index, { vision: e.target.checked })}
              />
              支持图片输入
            </label>
          </div>
          <ThinkingFields
            model={model}
            options={thinking}
            onChange={(patch) => onChange(index, patch)}
          />
          <div className="model-row model-foot">
            {isDefault ? (
              <span className="active-tag">默认模型</span>
            ) : (
              <button className="btn small" onClick={() => onSetDefault(model.name)}>
                设为默认
              </button>
            )}
            <span className="spacer" />
            <button
              className="btn small danger"
              title={refs.length ? `仍有引用：${refs.join('、')}` : '删除该模型'}
              onClick={() => onDelete(index)}
            >
              {refs.length ? `删除（${refs.length} 处引用）` : '删除'}
            </button>
          </div>
        </div>
      )}
    </div>
  )
}

/// 模型库（含引用徽标）。`rows` 由调用方用 `purposeRows` 算好（与用途区同源）。
///
/// 同源是硬要求：两处各算一份引用关系时，会出现「用途区说没人用它、模型卡上却写着
/// 被 2 处引用」这类互相矛盾的屏幕。
export function ModelLibraryList({ models, rows, expanded, thinking, onToggle, onChange, onDelete, onSetDefault, onAdd }) {
  const usage = usageByModel(rows)
  const chatRow = rows.find((r) => r.key === KIND_CHAT)
  const isDefault = (name) => !!chatRow && chatRow.bound === name
  return (
    <>
      <div className="settings-block">
        <div className="settings-panel-head">
          <span>模型库</span>
          <span className="spacer" />
          <button className="btn small" onClick={onAdd}>
            ＋ 添加模型
          </button>
        </div>
        {(models || []).length === 0 && <p className="hint">（还没有模型，点右上角添加）</p>}
        {(models || []).map((m, i) => (
          <ModelCard
            key={i}
            model={m}
            index={i}
            open={expanded[i] ?? false}
            isDefault={isDefault(m.name)}
            usage={usage}
            thinking={thinking}
            onToggle={() => onToggle(i)}
            onChange={onChange}
            onDelete={onDelete}
            onSetDefault={onSetDefault}
          />
        ))}
      </div>
    </>
  )
}

export { KIND_CHAT, KIND_SUBAGENT }
