import { useState } from 'react'

import { describeError } from '@/live/finalize'
import { useModels } from '@/state/query'
import { useRoleActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Badge, Button, Row } from '@/ui'
import { LoadError, Loading, Section } from '@/features/settings/ui'

/**
 * 「角色」分区：选**新会话**用哪套人格（`<数据目录>/Models/<id>/`）。
 *
 * # 这个分区回答的问题
 *
 * 默认的内置身份只有一句「你是谁」。真正决定「把话当待办还是当讨论」的是本工作区的
 * `AGENTS.md` 与 `.coder/rules/`（每轮随 `<rules>` 注入），而角色决定**人格与技能层**：
 * 换一个预设就是换一份 `system.md` 正文 + 它自带的技能。
 *
 * （2026-11-20 起内置行为契约已整段删除，所以「默认角色背着执行型契约」这句话不再成立。）
 *
 * # 它改的是「新会话的默认值」，不是「所有会话」
 *
 * 角色是**会话级**的：每个会话在第一条消息落库时把当时的全局值快照进自己，
 * 之后各自独立。而这个分区改的正是那个全局值——所以：
 * - 已经开始的会话**不受影响**（它们绑的是自己的快照）；
 * - 还没开始的会话、以及以后新建的会话会用它。
 *
 * 「已开始的会话不许换角色」是硬规则：system 是请求第一个 token，而历史里那些轮次
 * 是在另一个身份下产生的。换角色要换会话。
 *
 * # 三条必须说清的事
 *
 * 1. **`selected === null` 不是「没配置」，是一个合法状态**：内置默认。
 *    所以「默认（内置）」必须**始终可选**，而不是一个空下拉框的占位。
 * 2. **这一页的效果有延迟**：它只影响「还没说话」的会话。不说清的话，
 *    用户在会话里怎么切都没反应（输入区那个下拉那时已经置灰了），会以为功能坏了。
 * 3. **工作区里的 `.coder/system.md` 会盖过这里的选择**。这条不说清，用户选了预设
 *    却发现没生效，会一直在这个页面里换着试。文案里直接点名。
 */
export function RoleSection() {
  const { data, isLoading, error, refetch } = useModels()
  const roleActions = useRoleActions()
  const notifyError = useNotice((s) => s.notifyError)
  const [saving, setSaving] = useState<string | null>(null)
  const [peek, setPeek] = useState<string | null>(null)
  const [peekBody, setPeekBody] = useState<string>('')

  /** 切换并失效重拉：权威值在后端（目录被删时 `selected` 会回落，那是本地算不出来的）。 */
  async function commit(id: string) {
    if (saving) return
    setSaving(id || '__default__')
    try {
      // 失效（`models` + `prompt`）在 action 内部做：权威值在后端，
      // 目录被删时 `selected` 会回落，那是本地算不出来的。
      await roleActions.select(id)
    } catch (e) {
      // 失败必须可见：否则用户以为切了，实际下一轮仍在用旧角色。
      notifyError(`切换角色失败：${describeError(e)}`)
    } finally {
      setSaving(null)
    }
  }

  async function openPeek(id: string) {
    if (peek === id) {
      setPeek(null)
      return
    }
    setPeek(id)
    setPeekBody('读取中…')
    try {
      const body = await roleActions.body(id)
      setPeekBody(body)
    } catch (e) {
      setPeekBody(`读取失败：${describeError(e)}`)
    }
  }

  if (isLoading) {
    return (
      <Section title="角色" desc="主 agent 现在是谁。">
        <Loading what="角色预设" />
      </Section>
    )
  }
  if (error) {
    return (
      <Section title="角色" desc="主 agent 现在是谁。">
        <LoadError what="角色预设" error={describeError(error)} onRetry={() => void refetch()} />
      </Section>
    )
  }

  const presets = data?.presets ?? []
  const selected = data?.selected ?? null

  return (
    <Section
      title="角色"
      desc="新会话用哪套人格：换一个预设就换一整套身份与技能。"
      actions={
        <Button size="sm" tone="ghost" onClick={() => void refetch()}>
          刷新
        </Button>
      }
    >
      <p className="f-set__hint">
        预设在 <code>{data?.root ?? '（数据目录）/Models'}</code> 下，一个目录一个角色：
        <code>system.md</code> 写身份，<code>skills/</code> 放只属于它的技能。
        改完不必重启，但只对<strong>还没开始说话的会话</strong>与<strong>新建会话</strong>生效。
      </p>
      <p className="f-set__hint">
        角色是<strong>会话级</strong>的：会话一旦发出第一条消息就锁定，不能中途换
        （历史里那些轮次是在另一个身份下产生的）。想在已有对话里换个角色，
        <strong>新建一个会话</strong>，或在输入区把角色选好再开口。
      </p>
      <p className="f-set__hint">
        工作区里若存在 <code>.coder/system.md</code>，<strong>它会盖过这里的选择</strong>——项目级比全局选中项更具体。
        这种情况下预设只贡献它的技能层。
      </p>

      {/* 内置默认：一个显式选项，而不是「什么都没选」的空档。 */}
      <Row wrap>
        <Button
          size="sm"
          tone={selected === null ? 'primary' : 'ghost'}
          aria-busy={saving === '__default__'}
          disabled={saving !== null && saving !== '__default__'}
          onClick={() => void commit('')}
        >
          {selected === null ? '✓ ' : ''}默认（内置）
        </Button>
        <span className="f-set__dim">
          内置身份（一句「你是谁」）。所有角色共用同一套规则、记忆与环境段。
        </span>
      </Row>

      {presets.length === 0 ? (
        <p className="f-set__hint">
          还没有自定义预设。在 <code>{data?.root ?? '（数据目录）/Models'}</code> 下新建一个目录，
          放一份 <code>system.md</code>（首行写 <code># 名字</code>）即可出现在这里。
        </p>
      ) : null}

      {presets.map((p) => {
        const active = selected === p.id
        return (
          <div key={p.id} className="f-set__role">
            <Row wrap>
              <Button
                size="sm"
                tone={active ? 'primary' : 'ghost'}
                aria-busy={saving === p.id}
                disabled={saving !== null && saving !== p.id}
                onClick={() => void commit(p.id)}
              >
                {active ? '✓ ' : ''}
                {p.name}
              </Button>
              <Badge tone="dim">{p.skill_count} 个技能</Badge>
              {p.skill_count > 0 ? <Badge tone="dim">自带 {p.skill_count} 个技能</Badge> : null}
              <Button size="sm" tone="ghost" onClick={() => void openPeek(p.id)}>
                {peek === p.id ? '收起正文' : '看正文'}
              </Button>
              <span className="f-set__dim">{p.description || p.id}</span>
            </Row>
            {peek === p.id ? <pre className="f-set__pre">{peekBody}</pre> : null}
          </div>
        )
      })}

    </Section>
  )
}
