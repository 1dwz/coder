import { useMemo, useState } from 'react'

import type { Settings } from '@/api/types'
import { navigate } from '@/app/routes'
import { usePromptPreview } from '@/state/query'
import { Badge, Button, Row } from '@/ui'
import { LoadError, Loading, Section, errText } from '@/features/settings/ui'
import { settingsTabInfo } from '@/features/settings/settingsModel'

/**
 * 「预览」分区：主 agent 的 system 全文 + 身份来源 + 首轮上下文。
 *
 * 三件必须做对的事：
 *
 * 1. **必须带 cwd（与 session_id）**：`/api/prompt` 按工作区渲染规则/记忆/AGENTS.md；
 *    没有会话时要如实说「先打开一个会话」，而不是拿空串去请求一份看起来通用、
 *    实际与真实运行不同的 system。
 * 2. **`role_source` 要说出来**：生效来源（角色文件 `Agents/<id>.md`，或
 *    内置 Coder）。
 *    换了角色却发现没生效时，第一个要回答的就是「到底读了哪个」。
 *    注意它是**恒为字符串**的：旧接口给 `null`，现在 `null` 已不存在，别再写成
 *    `data?.role_source ?? '内置 Coder'`——那样默认档会显示成空白。
 * 3. **不截断隐藏**：全文可读、可选中复制。折叠只用于「首轮上下文」那一段
 *    （它是注入给模型的另一份东西，与 system 本体不同）。
 * 4. **`model_problems` 要说出来**：它是「我配的模型为什么没生效」的唯一答案
 *    （会话绑定的模型已删 / 已停用）。后端一直在算它，但本页面曾整份丢掉，
 *    于是「预览说一切正常、设置页说绑定失效」成为常驻矛盾。**有就显示，没有就不显示**
 *    ——不要写成「有绑定就报」，判据在后端。
 */
const SOURCE_LABEL: Record<string, string> = {
  session_override: '会话指定',
  default: '默认模型',
  first_available: '首个可用模型',
}

export function PreviewSection({
  cwd,
  sessionId,
  settings,
}: {
  cwd: string | null
  sessionId: string | null
  settings: Settings | undefined
}) {
  const { data, isLoading, error, refetch } = usePromptPreview(cwd, sessionId)
  const [showContext, setShowContext] = useState(false)
  const text = data?.system ?? ''
  // 「我配的模型为什么没生效」：后端的 `Resolution.problems` 原样带出来。
  const modelProblems = data?.model_problems ?? []
  const sourceLabel = data?.model_source ? SOURCE_LABEL[data.model_source] ?? data.model_source : ''

  const lines = useMemo(() => text.split('\n').length, [text])
  const chars = text.length

  if (!cwd) {
    return (
      <Section
        ico={settingsTabInfo('preview').ico}
        title="系统提示词"
        desc="与真实运行同源（同一个装配实现）。"
      >
        {/*
          空态必须给一个出口。修前这里只有一段说明，页面到此为止 ——
          用户唯一能做的是按 Esc，而他想知道的是「那我要怎么才能看到它」。
          出口就是回会话界面建一个（会话一打开，本分区就有东西可渲染）。
        */}
        <div className="f-set__empty">
          <p className="f-set__hint f-set__empty-text">
            还没有打开的会话，就没有可渲染的工作区：system 里的规则、记忆与 AGENTS.md 都按会话所在的
            目录渲染。拿一份通用的来显示会和真实发出的那一份对不上，所以这里不显示。
          </p>
          <Button onClick={() => navigate({ view: 'thread', sessionId: null })}>返回会话界面</Button>
        </div>
      </Section>
    )
  }

  return (
    <>
      <Section
        ico={settingsTabInfo('preview').ico}
        title="系统提示词"
        desc="主 agent 实际收到的 system（与运行同源：同一个装配实现，不另写一份）。"
        actions={
          <Button size="sm" tone="ghost" onClick={() => void refetch()}>
            刷新
          </Button>
        }
      >
        {isLoading ? (
          <Loading what="系统提示词" />
        ) : error ? (
          <LoadError what="系统提示词" error={errText(error)} onRetry={() => void refetch()} />
        ) : (
          <>
            <Row wrap>
              <Badge tone="dim">{chars} 字符</Badge>
              <Badge tone="dim">{lines} 行</Badge>
              <Badge tone={data?.role_source ? 'ok' : 'dim'}>
                身份来源：{data?.role_source || '未知'}
              </Badge>
              <Badge tone={modelProblems.length > 0 ? 'err' : 'dim'}>
                生效模型：{sourceLabel || '无可用模型'}
              </Badge>
            </Row>
            {/*
              失效的绑定必须在这里说出来。system 全文里写的是**回落之后**真正会用的模型，
              所以只看下面那段正文永远看不出「你配的那条没生效」。
            */}
            {modelProblems.length > 0 && (
              <p className="f-set__hint">
                {modelProblems.join('；')}
                <br />
                下面 system 里写的是 <strong>回落之后</strong> 真正会用的模型；上面这些绑定没有生效。
              </p>
            )}
            <p className="f-set__hint">
              优先级：会话绑定角色（<code>Agents/&lt;id&gt;.md</code>）&gt; 全局默认角色 &gt; 内置
              Coder。项目只能追加 <code>.coder/append_system.md</code>；换身份请用角色。
              system 开头的内置基础规则任何角色都在场，角色文件改不了它。
            </p>
            <pre className="f-set__pre f-set__pre--tall">{text || '（空：装配返回了空串，这是缺陷，不是配置问题）'}</pre>
          </>
        )}
      </Section>

      <Section
        ico={settingsTabInfo('preview').ico}
        title="首轮上下文"
        desc="会话第一轮附在 user 消息前的那一段：可用技能、按需加载的 MCP server、可用命令。"
        actions={
          <Button size="sm" tone="ghost" onClick={() => setShowContext((v) => !v)}>
            {showContext ? '收起' : '展开'}
          </Button>
        }
      >
        {/*
          失败时**不许**说「本次没有首轮上下文」：上方已经显示了 LoadError，
          这里再断言「没有」是两个互相矛盾的结论（一个是「读失败」，一个是「确实为空」）。
        */}
        {error ? (
          <p className="f-set__hint">读取失败，无法显示首轮上下文（原因见上一节的错误提示）。</p>
        ) : isLoading ? (
          <p className="f-set__hint">读取中…</p>
        ) : showContext ? (
          <pre className="f-set__pre">{data?.context || '（本次没有首轮上下文）'}</pre>
        ) : (
          <p className="f-set__hint">默认收起：它是给模型看的清单，不是需要逐行核对的配置。</p>
        )}
      </Section>

      <Section
        ico={settingsTabInfo('preview').ico}
        title="当前生效的模型"
        desc="主对话实际使用的那一个（与「模型」分区同源）。"
      >
        {/*
          "无可用模型" 是个**结论**，而 `settings` 还没读到 / 读失败时根本没有依据。
          旧实现把两种情况都渲染成绿色 `tone="ok"` 的「无可用模型」——用户会跑去
          模型分区排查一个不存在的配置问题。三态分开：未就绪 / 读取失败 / 真的没有。
        */}
        <Row wrap>
          {renderEffectiveModel(settings)}
          {settings?.llm_active ? <span className="f-set__dim">绑定：{settings.llm_active}</span> : null}
        </Row>
        {settings?.thinking.degraded.length ? (
          <p className="f-set__warn">
            思考参数被上游拒绝过的模型：{settings.thinking.degraded.join('、')}
            （已自动降级为不发送思考参数，任务照常跑）
          </p>
        ) : null}
      </Section>
    </>
  )
}

/** 当前生效模型的三种状态（见调用处注释：结论与「还没读到」必须分开）。 */
function renderEffectiveModel(settings: Settings | undefined) {
  if (!settings) return <Badge tone="dim">设置读取中…</Badge>
  const effective = settings.model_purposes.find((p) => p.kind === 'chat')?.effective
  if (!effective) {
    return <Badge tone="warn">无可用模型（去「模型」分区配置一个）</Badge>
  }
  return <Badge tone="ok">{effective}</Badge>
}

