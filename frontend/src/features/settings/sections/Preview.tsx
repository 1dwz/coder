/** 设置 → 提示词：主 agent 实际收到的 system 与首轮上下文（只读，与真实运行同源）。 */
import { useMemo, useState } from 'react'

import { api } from '../../../api/client'
import { usePoll } from '../../../state/hooks'
import { Badge, Button, Spinner } from '../../../components/kit'

const SOURCE_LABEL: Record<string, string> = {
  session_override: '会话指定',
  default: '默认模型',
  first_available: '首个可用模型',
}

export function Preview({ cwd, sessionId }: { cwd: string | null; sessionId: string | null }) {
  const enabled = Boolean(cwd || sessionId)
  const prompt = usePoll(
    async () => {
      if (!enabled) return null
      return await api.prompt(cwd, sessionId)
    },
    [cwd, sessionId],
    0,
    enabled,
  )
  const settings = usePoll(() => api.settings(), [], 0)
  const [showContext, setShowContext] = useState(false)
  const data = prompt.data
  const system = data?.system ?? ''
  const lines = useMemo(() => system.split('\n').length, [system])
  const problems = data?.model_problems ?? []
  const chatPurpose = settings.data?.model_purposes?.find((p) => p.kind === 'chat')

  return (
    <>
      <h3 className="set__h2">系统提示词</h3>
      <p className="set__desc">主 agent 实际收到的 system 与首轮上下文（与运行同源：同一个装配实现）。</p>
      {!enabled ? (
        <section className="set__section">
          <p>还没有打开的会话，就没有可渲染的工作区：system 里的规则、记忆与 AGENTS.md 都按会话所在目录渲染。</p>
        </section>
      ) : (
        <>
          {prompt.error ? (
            <>
              <p className="notice notice--err">读取系统提示词失败：{prompt.error}</p>
              <Button size="sm" onClick={prompt.reload}>
                重新读取
              </Button>
            </>
          ) : !data ? (
            <Spinner label="读取系统提示词" />
          ) : (
            <>
              <section className="set__section">
                <div className="set__row" style={{ flexWrap: 'wrap' }}>
                  <Badge>{system.length} 字符</Badge>
                  <Badge>{lines} 行</Badge>
                  <Badge tone={data.role_source ? 'ok' : 'dim'}>身份来源：{data.role_source || '未知'}</Badge>
                  <Badge tone={problems.length > 0 ? 'err' : 'dim'}>
                    生效模型：
                    {data.model_source
                      ? SOURCE_LABEL[data.model_source] ?? data.model_source
                      : '无可用模型'}
                  </Badge>
                  <span className="app__grow" />
                  <Button size="sm" tone="ghost" onClick={prompt.reload}>
                    刷新
                  </Button>
                </div>
                {problems.length > 0 ? (
                  <p className="notice notice--warn">
                    {problems.join('；')}
                    <br />
                    下面 system 里写的是回落之后真正会用的模型；上面这些绑定没有生效。
                  </p>
                ) : null}
                {settings.data && chatPurpose ? (
                  <p className="set__rowhint">
                    当前生效模型：{chatPurpose.effective || '（无可用模型）'}
                    {settings.data.thinking.degraded.length > 0
                      ? ` · 思考参数被上游拒绝过：${settings.data.thinking.degraded.join('、')}`
                      : ''}
                  </p>
                ) : null}
                <pre className="inv__preview" style={{ maxHeight: '48vh', overflow: 'auto' }}>
                  {system || '（空：装配返回了空串）'}
                </pre>
              </section>

              <section className="set__section">
                <div className="set__row">
                  <div className="set__rowmain">
                    <div className="set__rowtitle">首轮上下文</div>
                    <div className="set__rowhint">
                      附在第一轮 user 消息前：可用技能、按需加载的 MCP server、可用命令。
                    </div>
                  </div>
                  <Button size="sm" tone="ghost" onClick={() => setShowContext((v) => !v)}>
                    {showContext ? '收起' : '展开'}
                  </Button>
                </div>
                {showContext ? (
                  <pre className="inv__preview" style={{ maxHeight: '32vh', overflow: 'auto' }}>
                    {data.context || '（本次没有首轮上下文）'}
                  </pre>
                ) : (
                  <p className="set__rowhint">默认收起：它是给模型看的清单，不是需要逐行核对的配置。</p>
                )}
              </section>
            </>
          )}
        </>
      )}
    </>
  )
}
