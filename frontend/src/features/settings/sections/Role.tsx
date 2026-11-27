import { useState } from 'react'

import { describeError } from '@/live/finalize'
import { useAgents } from '@/state/query'
import { useAgentActions } from '@/state/actions'
import { useNotice } from '@/state/notify'
import { Badge, Button, Row } from '@/ui'
import { LoadError, Loading, Section } from '@/features/settings/ui'

/**
 * 「角色」分区：选**新会话**用哪个角色，并说明每个角色何时使用。
 *
 * 三个内置角色住在代码里（`crates/app/src/roles/*.rs`，一个角色一个文件）：
 * - Worker：新会话默认；直接完成或被委派后实现；
 * - Orchestrator：分析 → 计划 → Worker 实现 → Task-Acceptance 验收；
 * - Task-Acceptance：只验收，不可作为主代理。
 *
 * 需要更多专家时，在 `<数据目录>/Agents/` 下放一份带 frontmatter 的 `.md`
 * （`when-use` 描述何时选用，`agent-option` 决定能否成为主代理）。
 *
 * # 它改的是「新会话的默认值」
 *
 * 会话一旦发出第一条消息就锁定角色：system 是请求的第一个 token，
 * 历史里那些轮次是在另一个身份下产生的。换角色要新建会话。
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
      <Section title="角色" desc="主代理现在是谁。">
        <Loading what="角色" />
      </Section>
    )
  }
  if (error) {
    return (
      <Section title="角色" desc="主代理现在是谁。">
        <LoadError what="角色" error={describeError(error)} onRetry={() => void refetch()} />
      </Section>
    )
  }

  const agents = data?.agents ?? []
  const selected = data?.selected ?? 'worker'
  const selectable = agents.filter((a) => a.selectable)
  const delegated = agents.filter((a) => !a.selectable)

  const card = (a: (typeof agents)[number]) => {
    const active = selected === a.id
    return (
      <div key={a.id} className="f-set__role">
        <Row wrap>
          <Button
            size="sm"
            tone={active ? 'primary' : 'ghost'}
            aria-busy={saving === a.id}
            disabled={!a.selectable || (saving !== null && saving !== a.id)}
            onClick={() => void commit(a.id)}
          >
            {active ? '✓ ' : ''}
            {a.name}
          </Button>
          <code>{a.id}</code>
          {a.builtin ? <Badge tone="dim">内置</Badge> : <Badge tone="ok">外部</Badge>}
          {a.default ? <Badge tone="dim">默认</Badge> : null}
          {!a.selectable ? <Badge tone="warn">仅由编排者调用</Badge> : null}
          <Button size="sm" tone="ghost" onClick={() => void openPeek(a.id)}>
            {peek === a.id ? '收起正文' : '看正文'}
          </Button>
        </Row>
        <p className="f-set__hint">{a.description || a.when_use || '（没有说明）'}</p>
        {a.when_use ? (
          <p className="f-set__dim">
            <strong>何时使用：</strong>
            {a.when_use}
          </p>
        ) : null}
        {a.source ? <p className="f-set__dim">来源：<code>{a.source}</code></p> : null}
        {peek === a.id ? <pre className="f-set__pre">{peekBody}</pre> : null}
      </div>
    )
  }

  return (
    <Section
      title="角色"
      desc="新会话用哪个角色：Worker 直接执行，Orchestrator 负责分析、规划、派发与验收。"
      actions={
        <Button size="sm" tone="ghost" onClick={() => void refetch()}>
          刷新
        </Button>
      }
    >
      <p className="f-set__hint">
        内置角色写在代码里。外部子代理放在 <code>{data?.root ?? '（数据目录）/Agents'}</code>，
        一个 <code>.md</code> 一个角色；顶部 frontmatter 的 <code>when-use</code> 说明何时选用，
        <code>agent-option: false</code> 表示只能被编排者委派。
      </p>
      <p className="f-set__hint">
        角色是<strong>会话级</strong>的：发出第一条消息后锁定。想让已有对话换角色，请新建会话。
        工作区里若存在 <code>.coder/system.md</code>，它会盖过这里的选择。
      </p>
      <h4 className="f-set__subhead">可作为主代理</h4>
      {selectable.length === 0 ? <p className="f-set__hint">没有可选角色（后端未返回清单）。</p> : null}
      {selectable.map(card)}
      {delegated.length > 0 ? (
        <>
          <h4 className="f-set__subhead">仅供编排者委派</h4>
          {delegated.map(card)}
        </>
      ) : null}
    </Section>
  )
}
