/** 会话模型选择：chip 触发器 + 下拉菜单（从 Composer 切出，行为未改）。
 *
 * 为什么是 hook 而不是组件：chip 与菜单在 **DOM 里不在一处**——chip 在 `.composer__row`
 * 内，而菜单是 `.composer` 的直接子节点、在 `.composer__box` 之后（`position: absolute`
 * 相对 `.composer` 定位）。若把两者包进同一个组件，菜单随之落进 `.composer__box`，
 * `.composer__box:focus-within` 就会被菜单按钮点亮（焦点进菜单时整个输入框边框变 accent），
 * Tab 顺序与两个 `.composer__menu` 的层叠顺序也会跟着变。
 *
 * 所以本模块只产出一对 JSX 片段，由 Composer 各自摆回原位。
 */
import { useEffect, useState } from 'react'

import { api } from '../../api/client'
import { describeError } from '../../state/hooks'
import type { ModelCfg, SessionRow } from '../../api/types'

export function useModelMenu(session: SessionRow, onSessions: () => void) {
  const [models, setModels] = useState<ModelCfg[] | null>(null)
  const [loadErr, setLoadErr] = useState<string | null>(null)
  const [actErr, setActErr] = useState<string | null>(null)
  const [retryTick, setRetryTick] = useState(0)
  const [modelMenu, setModelMenu] = useState(false)

  useEffect(() => {
    if (!modelMenu || models !== null) return
    let alive = true
    setLoadErr(null)
    void api
      .settings()
      .then((s) => {
        if (alive) setModels(s.llm_models ?? [])
      })
      .catch((e) => {
        if (alive) setLoadErr(describeError(e))
      })
    return () => {
      alive = false
    }
  }, [modelMenu, models, retryTick])

  const pick = async (name: string) => {
    setActErr(null)
    try {
      await api.setSessionModel(session.id, name)
      setModelMenu(false)
      onSessions()
    } catch (e) {
      setActErr(describeError(e))
    }
  }

  const chip = (
    <button
      type="button"
      className="composer__chip"
      title="会话模型（跟随设置为空）"
      onClick={() => {
        setActErr(null)
        setModelMenu((v) => !v)
      }}
    >
      {session.model ?? '跟随默认'}
    </button>
  )

  const menu = modelMenu ? (
    <div className="composer__menu" role="listbox" aria-label="会话模型">
      <button
        type="button"
        role="option"
        aria-selected={!session.model}
        onClick={() => void pick('')}
      >
        跟随默认
      </button>
      {(models ?? []).map((m) => (
        <button
          key={m.name}
          type="button"
          role="option"
          aria-selected={session.model === m.name}
          onClick={() => void pick(m.name)}
        >
          {m.name}
          <small>{m.model || ''}</small>
        </button>
      ))}
      {loadErr ? <p className="notice notice--err">读取模型列表失败：{loadErr}</p> : null}
      {loadErr ? (
        <button type="button" onClick={() => setRetryTick((t) => t + 1)}>
          重试读取模型
        </button>
      ) : null}
      {actErr ? <p className="notice notice--err">切换模型失败：{actErr}</p> : null}
      {!models && !loadErr ? (
        <button type="button" disabled>
          （读取模型中…）
        </button>
      ) : null}
      {models && models.length === 0 ? (
        <button type="button" disabled>
          （未配置模型）
        </button>
      ) : null}
    </div>
  ) : null

  return { chip, menu }
}
