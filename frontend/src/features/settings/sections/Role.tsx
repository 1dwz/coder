import { useState } from 'react'

import { describeError } from '@/live/finalize'
import { useAgents } from '@/state/query'
import { useAgentActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Badge, Button, Row } from '@/ui'
import { LoadError, Loading, Section } from '@/features/settings/ui'
import { settingsTabInfo } from '@/features/settings/settingsModel'

/**
 * 「角色」分区：选**新会话**用哪个角色，并说明每个角色是什么、来自哪个文件。
 *
 * 角色 = 一份 Markdown，整份替换 system 的 `role` 段。内置默认 `coder` 随二进制走；
 * 其余的放在 `<数据目录>/Agents/`，一个 `.md` 一个角色，文件名即 id。
 *
 * 清单一律由后端回答（`GET /api/agents`）：加一份 md 不需要改前端。
 *
 * # 它改的是「新会话的默认值」
 *
 * 会话一旦发出第一条消息就锁定角色：system 是请求的第一个 token，历史里那些轮次是在
 * 另一个身份下产生的。换角色要新建会话。**角色是身份的唯一来源**。
 */
export function RoleSection() {
  const { data, isLoading, error, refetch } = useAgents()
  const actions = useAgentActions()
  const notifyError = useNotice((s) => s.notifyError)
  const [saving, setSaving] = useState<string | null>(null)
  const [peek, setPeek] = useState<string | null>(null)
  const [peekBody, setPeekBody] = useState<string>('')

  async function commit(id: string) {
    if (saving) return
    setSaving(id)
    try {
      await actions.select(id)
    } catch (e) {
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
      const b = await actions.body(id)
      setPeekBody(b.body)
    } catch (e) {
      setPeekBody(`读取失败：${describeError(e)}`)
    }
  }

  if (isLoading) {
    return (
      <Section
        ico={settingsTabInfo('role').ico}
        title="角色"
        desc="主代理现在是谁。"
      >
        <Loading what="角色" />
      </Section>
    )
  }
  if (error) {
    return (
      <Section
        ico={settingsTabInfo('role').ico}
        title="角色"
        desc="主代理现在是谁。"
      >
        <LoadError what="角色" error={describeError(error)} onRetry={() => void refetch()} />
      </Section>
    )
  }

  const agents = data?.agents ?? []
  const selected = data?.selected ?? 'coder'

  return (
    <Section
      ico={settingsTabInfo('role').ico}
      title="角色"
      desc="新会话用哪个角色。角色是一份 Markdown，整份替换 system 的 role 段。"
      actions={
        <Button size="sm" tone="ghost" onClick={() => void refetch()}>
          刷新
        </Button>
      }
    >
      <p className="f-set__hint">
        角色放在 <code>{data?.root ?? '（数据目录）/Agents'}</code>：一个 <code>.md</code> 一个角色，
        文件名即 id；<code>.yaml</code> / <code>.yml</code> 直接吃 Zoo-Code 的{' '}
        <code>customModes</code> 导出格式。顶部 frontmatter 的 <code>name</code> /{' '}
        <code>description</code> 只影响展示，<code>groups</code> 决定工作区能力，正文整份替换身份。
      </p>
      <p className="f-set__hint">
        角色是<strong>会话级</strong>的：发出第一条消息后锁定。想让已有对话换角色，请新建会话。
        换身份只有这一条路。
      </p>
      {agents.length === 0 ? <p className="f-set__hint">没有可选角色（后端未返回清单）。</p> : null}
      {agents.map((a) => {
        const active = selected === a.id
        return (
          <div key={a.id} className={`f-set__role${active ? ' f-set__role--active' : ''}`}>
            <Row wrap>
              <Button
                size="sm"
                tone={active ? 'primary' : 'ghost'}
                aria-busy={saving === a.id}
                disabled={saving !== null && saving !== a.id}
                onClick={() => void commit(a.id)}
              >
                {active ? '✓ ' : ''}
                {a.name}
              </Button>
              <code>{a.id}</code>
              {a.builtin ? <Badge tone="dim">内置</Badge> : <Badge tone="ok">外部</Badge>}
              {a.default ? <Badge tone="dim">默认</Badge> : null}
              {(a.groups ?? []).map((g) => (
                <Badge key={g} tone="dim">
                  {g}
                </Badge>
              ))}
              <Button size="sm" tone="ghost" onClick={() => void openPeek(a.id)}>
                {peek === a.id ? '收起正文' : '看正文'}
              </Button>
            </Row>
            {/*
              说明用 `f-set__role-desc`（11.5px / `--text-dim`）而不是 `f-set__hint`：
              它是这一行的**内容**（「这个角色是什么人」），不是脚注；
              而来源路径才是脚注，继续用 `f-set__dim`。
            */}
            <p className="f-set__role-desc" title={a.when_to_use || a.description}>
              {a.description || '（没有说明）'}
            </p>
            {a.source ? (
              <p className="f-set__dim f-set__role-src">
                来源：<code>{a.source}</code>
              </p>
            ) : null}
            {peek === a.id ? <pre className="f-set__pre">{peekBody}</pre> : null}
          </div>
        )
      })}
    </Section>
  )
}
