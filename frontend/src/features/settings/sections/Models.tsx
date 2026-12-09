import { useEffect, useMemo, useRef, useState } from 'react'

import type { LlmModel, ModelPurpose, Settings, SettingsPatch } from '@/api/types'
import { useSettingsActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Badge, Button, Field, Modal } from '@/ui'
import { Grid, LoadError, Loading, Section, errText } from '@/features/settings/ui'
import { DiscoverModelsButton } from '@/features/settings/sections/DiscoverModelsButton'
import {
  UPSTREAM_PROTOCOL,
  buildThinkingMap,
  capabilityLevels,
  clearModelRefs,
  danglingRefs,
  digitsOnly,
  duplicateModelIds,
  emptyModel,
  endpointPreview,
  groupModelsByEndpoint,
  isLocalGatewayModel,
  isModelNameDegraded,
  isThinkingDegraded,
  modelCaps,
  modelOptionLabel,
  migrateModelName,
  modelProblems,
  refsOf,
  removeModelAt,
  upstreamHost,
  upsertModel,
  settingsTabInfo,
} from '@/features/settings/settingsModel'

/**
 * 「模型」分区：模型库（按端点分组、标出来源）+ 用途绑定 + 失效引用。
 *
 * ## 三条纪律（每一条都对应一类静默失效）
 *
 * 1. **`llm_models` 是整份覆盖**：后端 `save_models` 收到什么就存什么。所以任何一次
 *    改动（新建/修改/删除/设为默认）都必须基于**当前全量列表**算新数组，不能只发改的那条。
 * 2. **派生读数不自己算**：`model_purposes`（每用途实际生效谁、值从哪层来）由后端解析链
 *    给出。前端再推一遍必然与执行期分叉，而分叉的表现是「界面说 A、实际用 B」。
 * 3. **删一个还在用的模型必须说出影响**：`model_references` 给出「谁在用它」。
 *    不提示就删，那几处绑定会静默变成失效引用（任务照跑，但用的是回落值）。
 *
 * ## 与「用途绑定」的关系
 *
 * ## 与「用途绑定」的关系
 *
 * 用途绑定有三处：主对话（`llm_active`）、会话标题生成（`llm_title_model`）与
 * 「优化指令」（`llm_polish_model`）。三者都是**独立的一条库值**，不互相推导——
 * 后两项留空就是「跟随默认模型」。后两个都是短输出辅助调用，不该被迫跑在主对话那个
 * 最大最慢的模型上。
 */
export function ModelsSection({
  settings,
  isLoading,
  error,
  refetch,
}: {
  settings: Settings | undefined
  isLoading: boolean
  error: unknown
  refetch: () => void
}) {
  const notify = useNotice((s) => s.notifyInfo)
  if (isLoading) return <Loading what="模型设置" />
  if (error || !settings) return <LoadError what="模型设置" error={errText(error)} onRetry={refetch} />

  return (
    <>
      <PurposeSection settings={settings} />
      <ModelLibrarySection settings={settings} onSaved={notify} />
      <DanglingSection settings={settings} />
    </>
  )
}


// ---------------------------------------------------------------------------
// 用途绑定
// ---------------------------------------------------------------------------

/**
 * 一行用途绑定的显示名。
 *
 * 已知 kind：`chat`（主对话）/ `title`（会话标题）/ `polish`（指令优化）。**未知 kind 原样回显**，
 * 不猜分类——猜法在字段改名后会静默走错分支。
 *
 * 为什么要在前端写这张表：`kind` 是后端给的稳定标识（存不进库、也不参与解析），
 * 而显示名是界面文案，属于本层。后端加一个新用途时，这里会因为它自动回显为同一个词
 * （`foo`），一眼就能看出漏翻译——比猜成「主对话」安全得多。
 */
function purposeLabel(p: ModelPurpose): string {
  if (p.kind === 'chat') return '主对话'
  if (p.kind === 'title') return '会话标题'
  if (p.kind === 'polish') return '指令优化'
  return p.kind
}

/**
 * 每个用途绑定的**写入字段**（`SettingsPatch` 的键）。
 *
 * 为什么要有这张表而不是在 `pick` 里写 `if`：主对话与两个辅助用途是三条互不相干的链
 * （`llm_active` / `llm_title_model` / `llm_polish_model`），而写错字段名的后果是
 * **PUT 422 或静默无效**（后者更糟：界面提示「已保存」，刷新又回去）。一张表让「新增一个
 * 用途要同时改哪两处」变成一件看得见的事：这里 + `purposeLabel`。未知 kind 返回 `undefined`，
 * 导入器据此把下拉置灰（而不是猜一个字段去写）。
 */
function purposeField(
  kind: string,
): 'llm_active' | 'llm_title_model' | 'llm_polish_model' | undefined {
  if (kind === 'chat') return 'llm_active'
  if (kind === 'title') return 'llm_title_model'
  if (kind === 'polish') return 'llm_polish_model'
  return undefined
}

/** 值来自哪一层的说明（`source` 由后端给出，可能缺席）。 */
function sourceLabel(p: ModelPurpose): string {
  const src = p.source ?? ''
  if (!src) return ''
  const map: Record<string, string> = {
    session_override: '会话指定',
    purpose_binding: '用途绑定',
    default: '默认模型',
    first_available: '首个可用模型',
    none: '无可用模型',
  }
  return map[src] ?? src
}

function PurposeSection({ settings }: { settings: Settings }) {
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const names = settings.llm_models.map((m) => m.name)
  const [busy, setBusy] = useState<string | null>(null)

  /** 设一个用途的模型。字段由 `purposeField` 决定（主对话 `llm_active` / 标题 `llm_title_model`）。 */
  const pick = async (p: ModelPurpose, model: string) => {
    const key = p.kind
    const field = purposeField(p.kind)
    if (!field) return
    setBusy(key)
    try {
      await actions.save({ [field]: model })
      notifyInfo(`${purposeLabel(p)}的模型已保存`)
    } catch (e) {
      notifyError(e, `${purposeLabel(p)}保存失败`)
    } finally {
      setBusy(null)
    }
  }

  const optionsFor = (p: ModelPurpose) => {
    const opts = [{ value: '', label: '（跟随上一层）' }]
    // 选项一律带端点：显示名是用户可改的标签，不同端点上的两个模型可能同名/同 id，
    // 只写名字时用户无法判断「这条绑的是哪个上游」。
    for (const m of settings.llm_models) {
      opts.push({ value: m.name, label: modelOptionLabel(m) })
    }
    // 已绑定但已不在库里的名字必须**保留成一项**，否则下拉会显示成第一条
    // （看起来像「跟随上一层」），用户保存一次就把原绑定改成别的了。
    if (p.bound && !names.includes(p.bound)) opts.push({ value: p.bound, label: `${p.bound}（已不存在）` })
    return opts
  }

  return (
    <Section
      ico={settingsTabInfo('models').ico}
      title="用途绑定"
      desc="每个用途实际用哪个模型。空 = 跟随上一层；右侧是后端的解析结论（与执行期同源）。"
    >
      {names.length === 0 ? (
        <p className="f-set__hint">模型库还是空的：先在下面添加至少一个模型，否则所有用途都无可用模型。</p>
      ) : null}
      {/*
        为什么用**一个**栅格装所有行（`display: contents`，而不是每行各自一个栅格）：
        每行独立成栅格时，`auto` 列按**该行自己的内容**算宽度——实测四列在各行分别是
        290 / 451 / 387 / 22 与另一行的一组不同值，于是「绑定」下拉的左右缘逐行不同，
        这正是操作者看到的「不对称」。所有单元格直接参与外层同一套列定义后，
        列的宽度由列定义唯一决定，行与行必然对齐。
      */}
      <div className="f-set__purposes" role="table" aria-label="用途绑定">
        <div className="f-set__purpose f-set__purpose--head" role="row">
          <span className="f-set__purpose-name" role="columnheader">
            用途
          </span>
          <span className="f-set__purpose-bind" role="columnheader">
            绑定
          </span>
          <span className="f-set__purpose-eff" role="columnheader">
            实际生效
          </span>
          <span className="f-set__purpose-flags" role="columnheader">
            状态
          </span>
        </div>
        {settings.model_purposes.map((p) => {
          const key = p.kind
          const src = sourceLabel(p)
          const degraded = isModelNameDegraded(settings.llm_models, p.effective, settings.thinking.degraded)
          const problems = p.problems ?? []
          return (
            <div key={key} className="f-set__purpose" role="row">
              <span className="f-set__purpose-name" role="rowheader">
                {purposeLabel(p)}
              </span>
              <span className="f-set__purpose-bind">
                <select
                  className="u-input f-set__select"
                  aria-label={`${purposeLabel(p)}使用的模型`}
                  value={p.bound}
                  disabled={busy === key || names.length === 0 || purposeField(p.kind) === undefined}
                  onChange={(e) => void pick(p, e.target.value)}
                >
                  {optionsFor(p).map((o) => (
                    <option key={o.value || '__inherit'} value={o.value}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </span>
              <span className="f-set__purpose-eff">
                {p.effective ? (
                  <>
                    <code className="f-set__eff-name">{p.effective}</code>
                    {src ? <span className="f-set__dim">（{src}）</span> : null}
                  </>
                ) : (
                  <span className="f-set__warn">当前无可用模型</span>
                )}
              </span>
              <span className="f-set__purpose-flags">
                {p.configured ? null : <Badge tone="dim">跟随</Badge>}
                {problems.length > 0 ? (
                  <Badge tone="err" title={problems.join('\n')}>
                    {problems.length} 处失效
                  </Badge>
                ) : null}
                {degraded ? (
                  <Badge tone="warn" title="该模型的思考参数被上游 4xx 拒绝过，已自动降级为不发送思考参数">
                    思考降级
                  </Badge>
                ) : null}
              </span>
            </div>
          )
        })}
      </div>
      {settings.model_purposes.some((p) => (p.problems ?? []).length > 0) ? (
        <ul className="f-set__problems">
          {settings.model_purposes
            .filter((p) => (p.problems ?? []).length > 0)
            .flatMap((p) => (p.problems ?? []).map((prob: string) => `${purposeLabel(p)}：${prob}`))
            .map((t) => (
              <li key={t}>{t}</li>
            ))}
        </ul>
      ) : null}
    </Section>
  )
}

// ---------------------------------------------------------------------------
// 模型库
// ---------------------------------------------------------------------------

function ModelLibrarySection({ settings, onSaved }: { settings: Settings; onSaved: (msg: string) => void }) {
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)
  /**
   * 打开的端点表单：`null` = 关闭；否则 `{ draft, selfName }`。
   *
   * `selfName === undefined` = 新建（`upsertModel` 走追加）；否则 = 修改那一条
   * （按**原名**定位后替换）。整张表单只有这一个状态对象——新建与修改共用一个
   * 组件、一份校验、一条提交路径，分叉不可能发生。
   *
   * **为什么把旧的两步向导并进来**（2026-11 改版，参考 Cline 的 Edit endpoint）：
   * 旧形态是「新建走两步（先问连哪个上游，再问能做什么）+ 修改走单页」两个组件。
   * 当时的前提是「新建时上游信息完全未知，一次铺开是十来个空框」；但 Base URL
   * 在本机实践里几乎恒为同一个网关，两步只换来
   * 「多一次点击 + 一次焦点迁移 + 一半字段在第二屏才看见」，
   * 而且两套表单长相不同，用户改一个模型时找不到新建时见过的字段。
   * 单页用**分组**承担原来的分隔作用：连哪个上游 / 能做什么 / 怎么思考。
   */
  const [form, setForm] = useState<{ draft: LlmModel; selfName?: string } | null>(null)
  /**
   * 正在等二次确认的**那一条**（存下标，不存名字）。
   *
   * 存名字的旧写法在重名时会把两条的按钮一起变成「确认删除」，而删除本身也是按名字
   * 走的——点一下会把两条都删掉（2026-12 审查发现）。下标才是「这一条」的身份。
   */
  const [confirmDel, setConfirmDel] = useState<number | null>(null)
  /**
   * 确认态要**自己过期**（与侧栏删会话同一手法）。
   *
   * 没有计时器时那一行会一直停在「确认删除」上，几分钟后的误点照样把模型删掉，
   * 并连带把三处用途绑定静默降级。判据是「第二次点击与第一次相隔多久」，
   * 不是「用户还记不记得」。
   */
  useEffect(() => {
    if (confirmDel === null) return
    const t = window.setTimeout(() => setConfirmDel(null), 3000)
    return () => window.clearTimeout(t)
  }, [confirmDel])
  const [busy, setBusy] = useState(false)
  /** 按名称 / Model ID / 地址筛选。模型库可能有几十条（本机网关一次发现 50 条）。 */
  const [filter, setFilter] = useState('')
  const visible = useMemo(() => {
    const term = filter.trim().toLowerCase()
    if (!term) return settings.llm_models
    return settings.llm_models.filter((m) =>
      [m.name, m.model, m.base_url].some((v) => String(v ?? '').toLowerCase().includes(term)),
    )
  }, [settings.llm_models, filter])
  /** 同一端点的模型归到一组：组头只说一次地址，组内按来源计数区分自动/手工。 */
  const groups = useMemo(() => groupModelsByEndpoint(visible), [visible])
  /** 同名上游 id 才需要靠主机区分（判据见 `duplicateModelIds` 用法）。 */
  const dupIds = useMemo(() => duplicateModelIds(settings.llm_models), [settings.llm_models])

  /**
   * 保存模型库。
   *
   * `extra` 用来把**同一次改动里的关联字段**并进同一个补丁：改名时「引用它的用途」
   * 必须一起写。分成两次 PUT 会真实存在一个中间态（名字已改、引用还指旧名），
   * 第二次失败时库就永久停在半成品上，而界面上只剩一行很小的「失效引用」
   * （2026-12 审查 P2）。
   */
  const saveList = async (next: LlmModel[], msg: string, extra?: SettingsPatch) => {
    setBusy(true)
    try {
      await actions.save({ llm_models: next, ...extra })
      onSaved(msg)
    } catch (e) {
      notifyError(e, '模型库保存失败')
      throw e
    } finally {
      setBusy(false)
    }
  }

  /**
   * 把默认模型切成**库里真实存在的那个名字**。
   *
   * 入口一律传已保存的名字（列表行传 `m.name`，弹窗传 `form.selfName`），
   * 不传表单草稿名：草稿是用户正在编辑的值，可能已改名未保存，也可能被编辑到一半，
   * 写进 `llm_active` 就是一个**不存在的模型**——所有「跟随默认」的会话执行时静默回落，
   * 界面上只显示一个失效引用（2026-12 审查 P2）。
   */
  const setDefault = async (name: string) => {
    setBusy(true)
    try {
      await actions.save({ llm_active: name })
      onSaved(`默认模型已切到 ${name}`)
    } catch (e) {
      notifyError(e, '切换默认模型失败')
    } finally {
      setBusy(false)
    }
  }

  /**
   * 删除一个模型。
   *
   * **二次确认**（与侧栏删除会话同一手法）：删模型会让绑在它上面的用途静默回落，
   * 而那几处配置在界面上会变成「已不存在」的失效引用——代价不对称。
   */
  const del = async (m: LlmModel, index: number) => {
    if (confirmDel !== index) {
      setConfirmDel(index)
      return
    }
    setConfirmDel(null)
    const refs = refsOf(settings, m.name)
    try {
      await saveList(removeModelAt(settings.llm_models, index), `已删除模型 ${m.name}`)
      if (refs.length > 0) {
        // 说出后果：不提示的话用户不会知道那几处绑定已经失效
        useNotice.getState().notify(`删除 ${m.name} 后，这些用途会回落到上一层：${refs.join('、')}`)
      }
    } catch {
      /* notifyError 已在 saveList 里报过 */
    }
  }

  return (
    <Section
      ico={settingsTabInfo('models').ico}
      title="模型库"
      desc="按端点分组；「自动发现」由本机网关同步而来，与手工添加分开标记。用途绑定只能选这里的模型。"
      actions={
        <>
          {/*
            「同步本机网关」：读 `{base}/models`，只把**有真实元数据**的条目只补不覆盖地
            并进来，并打上 `local_gateway` 来源标记。服务端做这件事，key 不进前端
            （见 `crates/app/src/settings/discovery/mod.rs` 的模块文档）。

            列表非空时也留这个按钮：用户新增一个网关后想「补齐这个网关的模型」就靠它；
            落库规则保证已有条目一个字段都不会被动，手工条目的来源也不会被改写。
          */}
          <DiscoverModelsButton
            settings={settings}
            disabled={busy}
            onSaved={onSaved}
            onBusy={setBusy}
          />
          <Button size="sm" disabled={busy} onClick={() => setForm({ draft: emptyModel() })}>
            ＋ 添加模型
          </Button>
        </>
      }
    >
      {settings.llm_models.length === 0 ? (
        <p className="f-set__hint">
          还没有配置任何模型。点右上「同步本机网关」自动导入（会标记来源），或「＋ 添加模型」手工配置。
        </p>
      ) : null}
      {/*
        筛选框只在「多到需要找」时出现（> 5 条）：本机网关一次会导入几十条。
        注意它只过滤视图，**不改变** `settings.llm_models`——所有保存仍基于全量列表。
      */}
      {settings.llm_models.length > 5 ? (
        <div className="f-set__model-toolbar">
          <input
            className="u-input f-set__model-filter"
            type="search"
            value={filter}
            placeholder="按名称 / Model ID / 地址筛选"
            aria-label="筛选模型"
            onChange={(e) => setFilter(e.target.value)}
          />
          <span className="f-set__dim">
            显示 {visible.length} / {settings.llm_models.length}
          </span>
        </div>
      ) : null}
      {settings.llm_models.length > 0 && visible.length === 0 ? (
        <p className="f-set__hint">没有匹配「{filter}」的模型。</p>
      ) : null}
      {groups.map((g) => (
        <div key={g.key || '__no-base'} className="f-set__endpoint-group">
          {/*
            组头 = 端点身份。同一地址下的几十个模型不再各自重复「协议 · 主机」，
            而那正是「自动采集没有区分」的来源：每条看起来都像一份独立配置。
          */}
          <div className="f-set__endpoint-head">
            <span className="f-set__endpoint-host" title={g.baseUrl || undefined}>
              {upstreamHost(g.baseUrl) || '未填 Base URL'}
            </span>
            <span className="f-set__model-proto">{UPSTREAM_PROTOCOL}</span>
            {g.auto > 0 ? (
              <Badge tone="ok" title="由「同步本机网关」自动导入">
                自动发现 {g.auto}
              </Badge>
            ) : null}
            {g.manual > 0 ? <Badge tone="dim">手动 {g.manual}</Badge> : null}
            <span className="f-set__spacer" />
            {g.baseUrl ? (
              <span className="f-set__endpoint-url" title={g.baseUrl}>
                {g.baseUrl}
              </span>
            ) : null}
          </div>
          <ul className="f-set__models">
            {g.models.map((m) => {
              const index = settings.llm_models.indexOf(m)
              const refs = refsOf(settings, m.name)
              const isDefault = m.name === settings.llm_active
              const caps = modelCaps(m)
              const sharedId = dupIds.has(String(m.model ?? '').trim())
              const degraded = isThinkingDegraded(m, settings.thinking.degraded)
              // 纯自动发现组由组头统一说明；只有混合组才需要逐行标出哪条是自动的，
              // 否则 50 行会重复 50 个「自动发现」徽标，反而盖住真正的状态项。
              const mixed = g.auto > 0 && g.manual > 0
              return (
                // key 不能用名字：重名时两条的 key 撞车，React 会复用错节点（展开态、
                // 二次确认态都会跟着串）。下标 + 名字既稳定又能区分。
                <li key={`${m.name}-${index}`} className="f-set__model">
                  <div className="f-set__model-main">
                    <span className="f-set__model-name" title={m.name}>
                      {m.name}
                    </span>
                    {isDefault ? <Badge tone="ok">默认</Badge> : null}
                    {mixed && isLocalGatewayModel(m) ? (
                      <Badge
                        tone="dim"
                        title="由「同步本机网关」自动导入；删除后下次同步会重新加入"
                      >
                        自动发现
                      </Badge>
                    ) : null}
                    {degraded ? (
                      <Badge tone="warn" title="该模型的思考参数被上游 4xx 拒绝过，已自动降级为不发送思考参数">
                        思考降级
                      </Badge>
                    ) : null}
                    <span className="f-set__spacer" />
                    <Button
                      size="sm"
                      tone="ghost"
                      disabled={busy}
                      onClick={() => setForm({ draft: m, selfName: m.name })}
                    >
                      编辑
                    </Button>
                    <Button
                      size="sm"
                      tone={confirmDel === index ? 'danger' : 'ghost'}
                      disabled={busy}
                      title={
                        confirmDel === index
                          ? '再点一次确认删除（绑定到它的用途会回落到上一层）'
                          : refs.length > 0
                            ? `被 ${refs.length} 处引用：${refs.join('、')}`
                            : '删除这个模型'
                      }
                      onClick={() => void del(m, index)}
                    >
                      {confirmDel === index ? '确认删除' : '删除'}
                    </Button>
                  </div>
                  <p className="f-set__model-sub">
                    <code
                      className="f-set__model-upstream"
                      title={
                        sharedId
                          ? `上游 Model ID（与另一条配置相同，按端点区分）：${m.model}`
                          : `上游 Model ID：${m.model}`
                      }
                    >
                      {m.model || '（未配置 Model ID）'}
                    </code>
                    {sharedId ? (
                      <>
                        <span className="f-set__model-dot" aria-hidden="true">
                          ·
                        </span>
                        <span className="f-set__model-host" title={m.base_url}>
                          {upstreamHost(m.base_url) || '未填地址'}
                        </span>
                        <span className="f-set__dim">与另一条配置同 ID</span>
                      </>
                    ) : null}
                  </p>
                  {caps.length > 0 ? (
                    <p className="f-set__model-caps">
                      {caps.map((c) => (
                        <Badge key={c.key} tone={c.tone} title={c.title}>
                          {c.label}
                        </Badge>
                      ))}
                    </p>
                  ) : null}
                  {refs.length > 0 ? <p className="f-set__model-refs">被引用：{refs.join('、')}</p> : null}
                  {m.base_url ? null : <p className="f-set__warn">Base URL 为空：这个模型无法发起请求</p>}
                </li>
              )
            })}
          </ul>
        </div>
      ))}

      {form ? (
        <EndpointDialog
          form={form}
          onClose={() => setForm(null)}
          all={settings.llm_models}
          thinking={settings.thinking}
          isDefault={Boolean(form.selfName) && form.selfName === settings.llm_active}
          onSetDefault={
            form.selfName
              ? async () => {
                  // `selfName` 是**库里已存在的名字**；`form.draft.name` 是编辑中的草稿，
                  // 拿它写 `llm_active` 会把默认模型指到一个不存在的名字上。
                  await setDefault(form.selfName!)
                }
              : undefined
          }
          onSave={async (draft) => {
            const selfName = form.selfName
            if (selfName === undefined) {
              await saveList(upsertModel(settings.llm_models, draft), `已添加模型 ${draft.name}`)
              // 第一个模型顺手设为默认：否则「添加了模型但所有用途还是无可用」，
              // 而那一步在另一个分区段里，用户很容易漏掉。
              if (settings.llm_models.length === 0) await actions.save({ llm_active: draft.name })
            } else {
              // 改名与「引用它的用途」必须在**同一个补丁**里（见 `saveList` 的 `extra`）：
              // 「哪几个字段算引用」的判据只在 `migrateModelName` 一处，新增用途时改那一处。
              const newName = draft.name.trim()
              const patch = newName !== selfName ? migrateModelName(settings, selfName, newName) : {}
              // 会话级指定（`session_models` 按**名字**存）不在这个补丁里：改名后它们会
              // 静默回落到全局默认——用户看到的是「我明明指定过，怎么变回默认了」。
              // 后端没法自己判断「这是一次改名」（同时增删改没法区分），所以只能在这里说。
              // 文案取自后端 `model_references`（形如 `3 个会话指定`），不在这里另算一遍。
              const sessionRefs =
                newName !== selfName ? refsOf(settings, selfName).filter((r) => r.endsWith('个会话指定')) : []
              await saveList(
                upsertModel(settings.llm_models, draft, selfName),
                sessionRefs.length > 0
                  ? `已保存模型 ${draft.name}；${sessionRefs.join('、')}的会话会回落到上一层`
                  : `已保存模型 ${draft.name}`,
                patch,
              )
            }
            setForm(null)
          }}
        />
      ) : null}
    </Section>
  )
}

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
function EndpointDialog({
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
function NumDraftInput({ id, value, onCommit }: { id: string; value: number; onCommit: (v: number) => void }) {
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

// ---------------------------------------------------------------------------
// 失效引用
// ---------------------------------------------------------------------------

/**
 * 失效引用：绑了但模型库里没有的名字。
 *
 * 为什么单独一块而不是只在删除时提示：绑定的来源有三层（会话指定 / 默认 /
 * 首个可用），手改库或删模型都会造出失效项，而执行期会**静默跳过**它们并
 * 回落上一层——任务照跑，界面上完全看不出「你配的那个模型一个字段都没用上」。
 */
function DanglingSection({ settings }: { settings: Settings }) {
  const actions = useSettingsActions()
  const notifyError = useNotice((s) => s.notifyError)
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const dangling = useMemo(() => danglingRefs(settings), [settings])
  if (dangling.length === 0) return null

  const clear = async (name: string) => {
    try {
      // 清掉**所有**指向这个名字的绑定；字段清单与改名迁移共用 `clearModelRefs` 一处，
      // 新增用途时不会漏掉这个入口。
      await actions.save(clearModelRefs(settings, name))
      notifyInfo(`已清除指向 ${name} 的失效引用`)
    } catch (e) {
      notifyError(e, '清除失效引用失败')
    }
  }

  return (
    <Section
      ico={settingsTabInfo('models').ico}
      title="失效引用"
      desc="这些名字被绑定了，但模型库里没有它——执行期会静默跳过并回落上一层。"
    >
      <ul className="f-set__list">
        {dangling.map((d) => (
          <li key={d.name} className="f-set__row">
            <span className="f-panels__mono">{d.name}</span>
            <span className="f-set__dim">被 {d.who.join('、')} 引用</span>
            <span className="f-set__spacer" />
            <Button size="sm" tone="ghost" onClick={() => void clear(d.name)}>
              清除这些引用
            </Button>
          </li>
        ))}
      </ul>
    </Section>
  )
}

