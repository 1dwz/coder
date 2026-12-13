import { useEffect, useMemo, useState } from 'react'

import type { LlmModel, ModelPurpose, ModelRef, Settings, SettingsPatch } from '@/api/types'
import { useSettingsActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Badge, Button } from '@/ui'
import { Grid, LoadError, Loading, Section, SelectField, errText } from '@/features/settings/ui'
import { DiscoverModelsButton } from '@/features/settings/sections/DiscoverModelsButton'
import { ModelSyncPanel } from '@/features/settings/sections/ModelSyncPanel'
import { EndpointDialog } from '@/features/settings/sections/EndpointDialog'
import {
  UPSTREAM_PROTOCOL,
  clearModelRefs,
  danglingRefs,
  duplicateModelIds,
  emptyModel,
  groupModelsByEndpoint,
  isLocalGatewayModel,
  isModelNameDegraded,
  isThinkingDegraded,
  modelCaps,
  modelOptionLabel,
  migrateModelName,
  refsOf,
  removeModelAt,
  upstreamHost,
  upsertModel,
  settingsTabInfo,
} from '@/features/settings/settingsModel'

/**
 * 全局默认思考等级：一条设置，对所有「未单独指定等级」的模型生效。
 *
 * ## 为何必须有这一块（一个真实的静默失效）
 *
 * 思考等级原本只能进模型行的手改：`ModelCfg.thinking_level` 缺省是空串 = **不发送任何
 * 思考参数**。而模型库通常是一整批导入的（「发现本机网关」一次 40+ 条），于是：
 * 后端那套 7 档等级 / 9 种发送格式 / 能力收敛一个字也没用上，请求体里一个思考字段都没有，
 * 而界面上看不出任何异常——用户只会觉得「思考设了却完全不起作用」。
 *
 * 设一次这一项，所有没有单独指定等级的模型立刻跟随，不必点开 40 次。
 *
 * ## 为什么只能改全局与「哪个模型带什么格式」分开
 *
 * 这一项只决定**等级**（想多用力）；它不碰模型的 `thinking_map` / `thinking_format` /
 * `effort_mode`——那三项是「这个上游怎么认字段」的适配事实，逐模型不同。把全局值盖过去
 * 会把另一家网关的配置带进请求，发出去的字段被上游静默忽略（比不发更难排查）。
 */
function ThinkingLevelSection({ settings }: { settings: Settings }) {
  const actions = useSettingsActions()
  const notifyInfo = useNotice((s) => s.notifyInfo)
  const notifyError = useNotice((s) => s.notifyError)
  const value = String(settings.thinking_level ?? '')
  const levels = settings.thinking.levels
  /** 跟随全局默认的模型数（模型行内等级为空即跟随）。 */
  const following = settings.llm_models.filter(
    (m) => !String(m.thinking_level ?? '').trim(),
  ).length

  const save = async (v: string) => {
    try {
      await actions.save({ thinking_level: v })
      notifyInfo(
        v ? `默认思考等级已设为 ${v}` : '默认思考等级已清除：不再发送任何思考参数',
      )
    } catch (e) {
      // 不改本地读数（服务端没写成，界面就不能说已生效）。
      notifyError(e, '默认思考等级保存失败')
    }
  }

  return (
    <Section
      ico={settingsTabInfo('models').ico}
      // 标题不能取「思考等级」：`Section` 的 `aria-label` 就是标题，而模型弹窗里那个
      // 等级下拉的 label 文本正是「思考等级」——两者的 `getByLabelText` 会撞车
      // （实测：7 条既有用例报 “Found multiple elements”）。
      title="思考默认值"
      desc="对没有单独指定等级的模型生效；模型行里的等级非空时覆盖这一条。"
    >
      <Grid cols={1}>
        <SelectField
          id="set-thinking-level"
          label="默认思考等级"
          value={value}
          options={[
            { value: '', label: '不指定（请求体里不发任何思考字段）' },
            ...levels.map((l) => ({ value: l, label: l })),
          ]}
          onChange={(v) => void save(v)}
          hint={`当前 ${following} 个模型跟随这一条。「不指定」= 完全跟随上游默认（推理模型通常默认就思考）；选具体等级后才会真正写字段，具体写哪个字段由每个模型自己的格式（auto 时按地址与模型名探测）与能力声明决定。`}
        />
      </Grid>
    </Section>
  )
}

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
  /**
   * 「某个模型写入正在路上」——**模型库与自动同步面板共用一份**。
   *
   * `llm_models` 是整份覆盖：面板里的「按上游 / 全部按上游」发的也是整份列表。
   * 两块各自持有一份 busy 时，一边保存期间另一边照样可点，后落地的那个胜出、
   * 前一次改动被静默盖掉，而界面上两次都显示成功。
   */
  const [busy, setBusy] = useState(false)
  if (isLoading) return <Loading what="模型设置" />
  if (error || !settings) return <LoadError what="模型设置" error={errText(error)} onRetry={refetch} />

  return (
    <>
      <ThinkingLevelSection settings={settings} />
      <PurposeSection settings={settings} />
      <ModelLibrarySection settings={settings} onSaved={notify} busy={busy} onBusy={setBusy} />
      {/*
        自动同步面板排在模型库**之后**：它回答的是「列表里的参数与上游对不对得上」、
        「我删的为什么没回来」，那都是在看过列表之后才会问的问题。
        它自带自己的隔间与忽略清单，与列表只共用上面那份 busy。
      */}
      <ModelSyncPanel settings={settings} onSaved={notify} busy={busy} onBusy={setBusy} />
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

/** 一条模型配置在忽略清单里的身份（与后端 `ModelRef::new` 同口径）。 */
function modelRefOf(m: LlmModel): ModelRef {
  return {
    base_url: String(m.base_url ?? '')
      .trim()
      .replace(/\/+$/, '')
      .toLowerCase(),
    model: String(m.model ?? '').trim().toLowerCase(),
  }
}

function ModelLibrarySection({
  settings,
  onSaved,
  busy,
  onBusy,
}: {
  settings: Settings
  onSaved: (msg: string) => void
  /** 由 `ModelsSection` 持有，与自动同步面板共用（见那里的注释）。 */
  busy: boolean
  onBusy: (busy: boolean) => void
}) {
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
   *
   * `removed` = 本次被删掉的那些条目。
   *
   * 为什么要显式传而不是让服务端看差集：差集分不清「用户删了这条（以后别再同步回来）」
   * 与「这条名字被改了」——而两者在差集里长得一模一样。前者的后果是「改了名，结果下次同步
   * 把旧名字的条目又加回来了」。整份提交里只有**这条自动发现条目真的不在了**才算删除。
   */
  const saveList = async (
    next: LlmModel[],
    msg: string,
    extra?: SettingsPatch,
    removed?: LlmModel[],
  ) => {
    onBusy(true)
    try {
      await actions.save({ llm_models: next, ...extra, ...(removed && removed.length > 0 ? { model_sync_removed: removed.map(modelRefOf) } : {}) })
      onSaved(msg)
      if (removed && removed.length > 0) {
        // 告知后果（不删的话下次同步会加回来）：一字不提就会变成「我删了，怎么又出现了」。
        const auto = removed.filter((m) => isLocalGatewayModel(m))
        if (auto.length > 0) {
          useNotice.getState().notify(
            `已删除 ${auto.length} 个自动发现条目，后续同步不会再把它们加回来（面板里可一键恢复）`,
          )
        }
      }
    } catch (e) {
      notifyError(e, '模型库保存失败')
      throw e
    } finally {
      onBusy(false)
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
    onBusy(true)
    try {
      await actions.save({ llm_active: name })
      onSaved(`默认模型已切到 ${name}`)
    } catch (e) {
      notifyError(e, '切换默认模型失败')
    } finally {
      onBusy(false)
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
      await saveList(
        removeModelAt(settings.llm_models, index),
        `已删除模型 ${m.name}`,
        undefined,
        // 显式指出「删的是这一条」：服务端据此把它记进忽略清单（见 `saveList` 的 `removed`）。
        [m],
      )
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
            onBusy={onBusy}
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
              const caps = modelCaps(m, settings.thinking_level)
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

