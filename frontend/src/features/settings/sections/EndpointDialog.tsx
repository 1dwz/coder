/**
 * 端点表单（新建与修改共用一张）+ 它的字段小件。
 *
 * # 为什么单独一个文件
 *
 * `Models.tsx` 已经贴着 1200 行棘轮（`frontend/gates/fileSize.test.mjs`）。这里装的是
 * 「一张弹窗怎么画、怎么校验、怎么提交」这一个关心点——与「模型库列表怎么排、怎么删、
 * 怎么分组」不共用任何状态。**切分只搬位置，语义一行未改**（回归用例
 * `Models.edit.test.tsx` 的用例数与断言全部不变）。
 *
 * # 三条不可退让的行为（都有回归测试）
 *
 * 1. **改动只活在表单自己的 state 里**，点「保存」才 PUT；取消（或 ✕/Esc）等于没发生。
 * 2. **只有编辑已有模型时才有「设为默认」**：新建时那条配置还不存在，
 *    `llm_active` 指向一个不存在的名字会让所有用途静默回落到「无可用模型」。
 * 3. **数字框可清空**（`NumDraftInput`）：清空是改值的第一步，见它的注释。
 */
import { useEffect, useRef, useState } from 'react'

import type { LlmModel, Settings } from '@/api/types'
import { Badge, Button, Field, Modal } from '@/ui'
import { Grid } from '@/features/settings/ui'
import {
  buildThinkingMap,
  capabilityLevels,
  digitsOnly,
  endpointPreview,
  modelProblems,
  upstreamHost,
} from '@/features/settings/settingsModel'

/**
 * 端点表单（新建与修改**共用这一张**，参考 Cline 的 Edit endpoint）。
 *
 * ## 为什么并成一个（2026-11 改版）
 *
 * 旧形态是「新建走两步向导 `ModelWizard`、修改走单页 `ModelDialog`」两个组件。
 * 两个组件带来的不只是重复代码，而是三类**只有两套表单才会出现**的不一致：
 * ① 校验各判一遍 → 「新建拦住了、修改没拦住」就能存进一条名字为空的卡（旧实现
 *    靠调用方手工传 `selfName` 规避，属于靠记性）；② 字段顺序不同 → 用户改一个模型时
 *    找不到新建时见过的字段；③ 新建第 2 步把上游字段以 `compact` 重画一遍（少 API Key），
 *    于是「第 2 步看不见 Key」这件事只能靠注释解释。
 *
 * 单页用**字段分组**承担原来第 1 步的分隔作用（连哪个上游 / 能做什么 / 怎么思考），
 * 三组各自是一块 `fieldset`：读起来有段落感，而校验只有一处、保存只有一条路。
 *
 * ## 三条不可退让的行为（都有回归测试）
 *
 * 1. **改动只活在表单自己的 state 里**，点「保存」才 PUT；取消（或 ✕/Esc）等于没发生。
 * 2. **只有编辑已有模型时才有「设为默认」**：新建时那条配置还不存在，
 *    `llm_active` 指向一个不存在的名字会让所有用途静默回落到「无可用模型」。
 * 3. **数字框可清空**（`NumDraftInput`）：清空是改值的第一步，见它的注释。
 */
export function EndpointDialog({
  form,
  onClose,
  onSave,
  all,
  thinking,
  isDefault,
  onSetDefault,
}: {
  /** 非空：调用方只在打开时渲染本组件（关闭即卸载，本地草稿随之丢弃） */
  form: { draft: LlmModel; selfName?: string }
  onClose: () => void
  onSave: (m: LlmModel) => Promise<void>
  all: LlmModel[]
  thinking: Settings['thinking']
  isDefault: boolean
  /** 新建时不传（见上面第 2 条） */
  onSetDefault?: () => Promise<void>
}) {
  /**
   * 草稿的初始值直接取自 `form.draft`，**不用 effect 回填**。
   *
   * 这一点是刻意的：effect 在首次绘制之后才跑，于是「点开编辑」的第一帧会画出
   * 一份空草稿（`emptyModel()`），用户看到字段先空一下再被填上。旧实现正是
   * `useState(draft ?? emptyModel()) + useEffect(() => setLocal(draft))`，
   * 而它在真实浏览器里表现为「输入框闪一下」——`render-clean` 类测试抓不到，
   * 只有人眼会注意到。改成「打开即挂载」后，第一帧就是正确的值。
   */
  const [local, setLocal] = useState<LlmModel>(form.draft)
  const [saving, setSaving] = useState(false)
  const [settingDefault, setSettingDefault] = useState(false)
  /**
   * 只在**提交时**才能发现的问题（目前就一种：显示名留空、兜底值撞上了另一条配置）。
   *
   * 为什要在渲染期之外另算一遍：为了让「空显示名」不被拦下，`problems` 把那一档过滤掉了
   * （见它上面的注释）。而兜底值本身可能重名——两条同名配置会让「删除」变得不可靠
   * （按名字删会连带删掉另一条）。这个判断只有拿到兜底后的草稿才做得了。
   */
  const [submitProblems, setSubmitProblems] = useState<string[]>([])
  /**
   * 是否已经点过「添加 / 保存修改」。
   *
   * 空表单刚打开就在字段旁铺满红字，是「先把用户骂一顿」而不是帮忙；旧实现正是这样
   * （实测截图：三个必填项全是红的）。校验本身一条没少，只是**提交后才显形**：
   * 点保存时若有问题，第一次点击负责把它们亮出来，第二次点击才可能真正保存。
   */
  const [attempted, setAttempted] = useState(false)
  const isEdit = form.selfName !== undefined
  /**
   * 保存前的守卫 = 共用校验（`modelProblems`，新建与修改同一份）**减掉「空显示名」**——
   * 但只在 Model ID 已填时减掉。
   *
   * 理由：提交时会把**空显示名兜底成 Model ID**（见下面保存按钮里那一行），
   * 所以「名字空着」在这个前提下并不是一个会写坏配置的问题。
   */
  const guardProblems = modelProblems(local, all, form.selfName).filter(
    (p) => !(local.model.trim() && /^显示名称不能为空/.test(p)),
  )
  /** 字段旁展示用：未提交过就保持空白。 */
  const problems = attempted ? guardProblems : []

  return (
    <Modal
      open
      title={
        isEdit
          ? `编辑模型 · ${form.selfName ?? ''}${
              upstreamHost(form.draft.base_url) ? ` · ${upstreamHost(form.draft.base_url)}` : ''
            }`
          : '添加模型'
      }
      onClose={onClose}
      size="md"
      footer={
        <>
          <Button onClick={onClose}>取消</Button>
          {isEdit ? (
            isDefault ? (
              <Badge tone="ok">当前默认</Badge>
            ) : (
              <Button
                disabled={saving || settingDefault || !onSetDefault}
                onClick={async () => {
                  if (!onSetDefault) return
                  setSettingDefault(true)
                  try {
                    await onSetDefault()
                  } finally {
                    setSettingDefault(false)
                  }
                }}
              >
                {settingDefault ? '切换中…' : '设为默认'}
              </Button>
            )
          ) : null}
          <Button
            tone="primary"
            disabled={saving}
            onClick={async () => {
              setAttempted(true)
              setSaving(true)
              setSubmitProblems([])
              try {
                // 第一次点击先把问题亮出来（按钮不再预先禁用：否则用户面对一个灰按钮，
                // 还得自己猜哪一项没填）。问题存在就直接停在这里；列表已由 `guardProblems`
                // 渲染，不再重复塞进 `submitProblems`（那会同一句话出现两遍）。
                if (guardProblems.length > 0) return
                // 没填显示名时用 Model ID 兜底：一个空名字会变成列表里一行没有标题的卡。
                const draft = local.name.trim() ? local : { ...local, name: local.model.trim() }
                // 兜底值要再过一次校验：它可能撞上另一条配置的显示名。重名不只是看着难看
                // ——「删除」曾按名字定位，两条同名时会把两条一起删掉（2026-12 审查发现）。
                const extra = modelProblems(draft, all, form.selfName)
                if (extra.length > 0) {
                  setSubmitProblems(extra)
                  return
                }
                await onSave(draft)
              } finally {
                setSaving(false)
              }
            }}
          >
            {saving ? '保存中…' : isEdit ? '保存修改' : '添加'}
          </Button>
        </>
      }
    >
      <div className="f-set__form">
        <FormGroup title="连哪个上游" desc="上游地址与凭据。Base URL 指向网关根地址（不含 /chat/completions）。">
          <ModelUpstreamFields draft={local} setDraft={setLocal} problems={problems} idPrefix="dlg" />
        </FormGroup>
        <FormGroup title="能做什么" desc="上下文窗口与输出上限决定自动压缩与请求体里的 max_tokens；0 = 未知 / 由上游决定。">
          <ModelAbilityFields draft={local} setDraft={setLocal} idPrefix="dlg" thinking={thinking} />
        </FormGroup>
        {attempted && (guardProblems.length > 0 || submitProblems.length > 0) ? (
          <ProblemsList problems={[...guardProblems, ...submitProblems]} />
        ) : null}
      </div>
    </Modal>
  )
}

/** 表单分组：一块 `fieldset` + 图例 + 一句话说明。 */
function FormGroup({
  title,
  desc,
  children,
}: {
  title: string
  desc?: string
  children: React.ReactNode
}) {
  return (
    <fieldset className="f-set__group">
      <legend className="f-set__group-legend">{title}</legend>
      {desc ? <p className="f-set__group-desc">{desc}</p> : null}
      <div className="f-set__group-body">{children}</div>
    </fieldset>
  )
}

function ProblemsList({ problems }: { problems: string[] }) {
  return (
    <ul className="f-set__problems" role="status">
      {problems.map((p) => (
        <li key={p}>{p}</li>
      ))}
    </ul>
  )
}

/**
 * 上游三件套 + 端点预览。
 *
 * **端点预览**（`endpointPreview`）显示的是**实际会被请求的地址**
 * `<base_url>/chat/completions`，与 `llm/http.rs::endpoint` 逐字同源。
 * 加它的理由：「Base URL 该不该带 `/v1`」是本仓最高频的配置疑问，而两种写法的
 * 差别只有拼出来的完整地址能一眼看出——解释十句话不如直接显示。
 */
function ModelUpstreamFields({
  draft,
  setDraft,
  problems,
  idPrefix,
}: {
  draft: LlmModel
  setDraft: (fn: (m: LlmModel) => LlmModel) => void
  problems: string[]
  idPrefix: string
}) {
  const endpoint = endpointPreview(draft.base_url)
  return (
    <>
      {/*
        两列都用 `cols={2}`（固定列数）而不是 `min="240px"`（auto-fit）：
        auto-fit 在 900px 以上窗口里刚好放得下 3 列，于是「显示名称 / Model ID」
        与下面的 Base URL 各自占不同的栅格宽度——同一张表单里两套列宽，读起来就是
        错位的（实测 1440px 下 `358px 358px` 而下一行是整宽）。
        固定 2 列后，两个输入框**同宽**，右端对齐。
      */}
      <Grid cols={2}>
        <Field
          label="显示名称"
          id={`${idPrefix}-name`}
          hint="用途绑定与模型选择器里显示的名字（可以随意起，不必等于上游 id）"
          error={problems.find((p) => /显示名称/.test(p))}
          control={
            <input
              className="u-input"
              id={`${idPrefix}-name`}
              value={draft.name}
              placeholder={draft.model || 'deepseek-v4.1-flash'}
              onChange={(e) => setDraft((m) => ({ ...m, name: e.target.value }))}
            />
          }
        />
        <Field
          label="Model ID"
          id={`${idPrefix}-model`}
          hint="上游认识的那个 id（大小写敏感）。本机网关的可用 id 可直接用「同步本机网关」导入"
          error={problems.find((p) => /Model ID/.test(p))}
          control={
            <input
              className="u-input"
              id={`${idPrefix}-model`}
              value={draft.model}
              placeholder="deepseek-v4.1-flash"
              onChange={(e) => setDraft((m) => ({ ...m, model: e.target.value }))}
            />
          }
        />
      </Grid>
      <Field
        label="Base URL"
        id={`${idPrefix}-base`}
        hint="含协议与端口；指向 OpenAI 兼容网关的**根地址**（如 http://127.0.0.1:3099/v1）"
        error={problems.find((p) => /Base URL/.test(p))}
        control={
          <input
            className="u-input"
            id={`${idPrefix}-base`}
            value={draft.base_url}
            placeholder="http://127.0.0.1:3099/v1"
            onChange={(e) => setDraft((m) => ({ ...m, base_url: e.target.value }))}
          />
        }
      />
      {/*
        端点预览：显示拼出来的**完整请求地址**。读屏也给一份（`role="status"` 会太吵，
        用普通文本 + `aria-describedby` 已经由 Field 的 hint 承担），所以这里只是文本。
        空 Base URL 时给一句「先填 Base URL」，而不是画一条假地址。
      */}
      <p className="f-set__endpoint">
        <span className="f-set__endpoint-label">POST</span>
        {endpoint ? (
          <code className="f-set__endpoint-url">{endpoint}</code>
        ) : (
          <span className="f-set__dim">填了 Base URL 之后这里显示实际请求地址</span>
        )}
        {draft.api_key.trim() ? null : <span className="f-set__dim">· 未填 Key（上游不需要鉴权可留空）</span>}
      </p>
      <Field
        label="API Key"
        id={`${idPrefix}-key`}
        hint="只存在本机数据库，不会进提示词。留空 = 上游不需要鉴权"
        control={
          <input
            className="u-input"
            id={`${idPrefix}-key`}
            type="password"
            value={draft.api_key}
            placeholder={draft.api_key ? '（已设置，留空表示不改）' : 'sk-…'}
            onChange={(e) => setDraft((m) => ({ ...m, api_key: e.target.value }))}
          />
        }
      />
    </>
  )
}

/**
 * 能力参数。两类控件，各修一种「无形的力量」（2026-10-29 实测缺陷）：
 *
 * 1. **数字框可清空**（`NumDraftInput`：本地文本态，草稿只在有数字时跟进）。
 *    旧实现 `value` 直绑草稿且 `Number(x) || 0`：清空的瞬间弹回 "0"，
 *    用户只能选中覆盖，而清空又是最常见的改值第一步——配合 Modal 焦点抢占，
 *    表现就是「怎么改都是 0」。
 * 2. **思考三字段是下拉**，选项来自后端 `thinking.levels / formats / effort_modes`
 *    （不在这里硬编码：后端加一档只需改一处）。旧实现是自由文本，输入非法值会被
 *    后端 `ModelCfg::normalize` **静默归一**成别的值（未知等级→不指定、
 *    未知格式/强度→auto）——保存成功、重开弹窗值却变回去了。
 */
function ModelAbilityFields({
  draft,
  setDraft,
  idPrefix,
  thinking,
}: {
  draft: LlmModel
  setDraft: (fn: (m: LlmModel) => LlmModel) => void
  idPrefix: string
  thinking: Settings['thinking']
}) {
  /**
   * 该模型**声明支持**的思考等级（`thinking_map` 的勾选组）。
   *
   * 这个字段此前在界面上完全没有入口，只能手改 JSON 里的 `thinking_map`。于是
   * 「这个模型不支持 max」这类能力信息在实践中永远不填，`thinking::plan` 的能力收敛
   * （clamp）就按默认集合走——把一个上游不认的等级发出去，等它 4xx 再降级。
   */
  const supported = capabilityLevels(draft.thinking_map ?? '', thinking?.levels ?? [])
  const levels = thinking?.levels ?? []
  const toggleLevel = (level: string, on: boolean) => {
    const next = new Set(supported)
    if (on) next.add(level)
    else next.delete(level)
    // `off` 恒被勾选：`normalize_map_spec` 在「一项都没解析出来」时回落空串
    // （= 默认集合 = 全都支持），于是「一个都不勾」会被读成「全都支持」——
    // 正好相反。`off` 就是「不思考」这一档，任何模型都表达得出。
    next.add('off')
    setDraft((m) => ({ ...m, thinking_map: buildThinkingMap(next, levels, m.thinking_map ?? '') }))
  }

  return (
    <>
      <Grid min="220px">
        <Field
          label="上下文窗口"
          id={`${idPrefix}-ctx`}
          hint="tokens；0 = 未知（不参与自动压缩判据）。「同步本机网关」会带上这个值"
          control={
            <NumDraftInput
              id={`${idPrefix}-ctx`}
              value={draft.context_window ?? 0}
              onCommit={(v) => setDraft((m) => ({ ...m, context_window: v }))}
            />
          }
        />
        <Field
          label="最大输出"
          id={`${idPrefix}-max`}
          hint="tokens；0 = 不指定（交给上游默认）"
          control={
            <NumDraftInput
              id={`${idPrefix}-max`}
              value={draft.max_tokens ?? 0}
              onCommit={(v) => setDraft((m) => ({ ...m, max_tokens: v }))}
            />
          }
        />
        <Field
          label="视觉输入"
          id={`${idPrefix}-vision`}
          hint="开启后图片会以 image_url 形式发过去；关掉则只发文字描述"
          control={
            <label className="f-set__check">
              <input
                id={`${idPrefix}-vision`}
                type="checkbox"
                checked={Boolean(draft.vision)}
                onChange={(e) => setDraft((m) => ({ ...m, vision: e.target.checked }))}
              />
              <span>这个模型能看图</span>
            </label>
          }
        />
      </Grid>
      <Grid min="220px">
        <Field
          label="思考等级"
          id={`${idPrefix}-level`}
          hint="off 是「最低那一档」；「（不指定）」是另一个语义：连思考参数都不发"
          control={
            <select
              className="u-input f-set__select"
              id={`${idPrefix}-level`}
              value={draft.thinking_level ?? ''}
              onChange={(e) => setDraft((m) => ({ ...m, thinking_level: e.target.value }))}
            >
              <option value="">（不指定）</option>
              {levels.map((l) => (
                <option key={l} value={l}>
                  {l}
                </option>
              ))}
            </select>
          }
        />
        <Field
          label="思考格式"
          id={`${idPrefix}-format`}
          hint="上游用哪个字段收思考参数（auto = 按 base_url 与模型名推断）"
          control={
            <select
              className="u-input f-set__select"
              id={`${idPrefix}-format`}
              value={draft.thinking_format || 'auto'}
              onChange={(e) => setDraft((m) => ({ ...m, thinking_format: e.target.value }))}
            >
              {(thinking?.formats ?? []).map((f) => (
                <option key={f} value={f}>
                  {f}
                </option>
              ))}
            </select>
          }
        />
        <Field
          label="强度模式"
          id={`${idPrefix}-effort`}
          hint="reasoning_effort 三态（auto / on / off）；部分网关忽略它"
          control={
            <select
              className="u-input f-set__select"
              id={`${idPrefix}-effort`}
              value={draft.effort_mode || 'auto'}
              onChange={(e) => setDraft((m) => ({ ...m, effort_mode: e.target.value }))}
            >
              {(thinking?.effort_modes ?? []).map((f) => (
                <option key={f} value={f}>
                  {f}
                </option>
              ))}
            </select>
          }
        />
      </Grid>
      {/*
        能力声明（`thinking_map`）。**勾选式**而不是文本框：这一栏的取值是
        「这个上游认哪些等级」，手写逗号分隔的字符串极容易写成一个合法但语义相反的
        形态（例如写成 `xhigh,max` 表示「只支持这两档」，而用户以为是「加上这两档」）。

        `off` 恒勾选且禁用：见 `toggleLevel` 里的注释——全不勾会被后端读成「全都支持」。
      */}
      <fieldset className="f-set__levels">
        <legend className="f-set__levels-legend">支持的思考等级</legend>
        <p className="f-set__levels-hint">
          留空（默认集合）= 支持除 <code>xhigh</code> / <code>max</code> 外的全部等级；这两个需要显式勾选。
          勾选后，请求的等级会被收敛到这里的范围（先往上找最近的、再往下），不会把上游不认的等级直接发出去。
        </p>
        <div className="f-set__levels-row">
          {levels.length === 0 ? <span className="f-set__hint">后端没下发等级清单（读不到设置？）</span> : null}
          {levels.map((l) => {
            const locked = l === 'off'
            const on = supported.has(l)
            return (
              <label key={l} className={`f-set__level${locked ? ' f-set__level--locked' : ''}`}>
                <input
                  type="checkbox"
                  checked={on}
                  disabled={locked}
                  onChange={(e) => toggleLevel(l, e.target.checked)}
                  aria-label={`支持思考等级 ${l}`}
                />
                <span>{l}</span>
              </label>
            )
          })}
        </div>
        <p className="f-set__levels-meta">
          已声明：<code>{draft.thinking_map?.trim() || '（未声明，按默认集合）'}</code>
        </p>
      </fieldset>
    </>
  )
}

/**
 * 草稿数字输入：文本态本地持有，清空是合法中间态（不弹回 0）。
 *
 * 三条行为：
 * 1. 输入时只留数字（`digitsOnly`），同步把解析值写进草稿（空 = 0，
 *    0 在这两个字段里是合法语义：未知 / 不指定）；
 * 2. 草稿被**外部**改值时同步显示值——但只在未聚焦时，
 *    否则用户正在敲的这一位会被覆盖（与 `ui.tsx::NumField` 同一口径）；
 * 3. 失焦时把文本归一成草稿值的标准写法（去前导零等）。
 */
export function NumDraftInput({ id, value, onCommit }: { id: string; value: number; onCommit: (v: number) => void }) {
  const [text, setText] = useState(String(value))
  const focused = useRef(false)
  useEffect(() => {
    if (!focused.current) setText(String(value))
  }, [value])
  return (
    <input
      className="u-input"
      id={id}
      inputMode="numeric"
      value={text}
      onFocus={() => {
        focused.current = true
      }}
      onChange={(e) => {
        const t = digitsOnly(e.target.value)
        setText(t)
        onCommit(Number(t) || 0)
      }}
      onBlur={() => {
        focused.current = false
        setText(String(value))
      }}
    />
  )
}
