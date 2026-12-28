/** 设置 → 扩展 → Tavily 密钥：多 API 密钥（一行一个），保存后服务端立即重建密钥池。 */
import { useEffect, useState } from 'react'

import { api } from '../../../api/client'
import { describeError, usePoll } from '../../../state/hooks'
import { Button, Field, Spinner } from '../../../components/kit'

export function TavilyKeys() {
  const { data, error, reload } = usePoll(() => api.settings(), [], 0)
  const [err, setErr] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [text, setText] = useState('')
  const [loaded, setLoaded] = useState(false)

  // 数据到达后填一次（之后用户编辑不被轮询覆盖）；保存成功时同样回填。
  useEffect(() => {
    if (!data || loaded) return
    setText((data.tavily_api_keys ?? []).join('\n'))
    setLoaded(true)
  }, [data, loaded])

  const say = (t: string) => {
    setNotice(t)
    window.setTimeout(() => setNotice(null), 3000)
  }

  const save = async () => {
    setBusy(true)
    setErr(null)
    try {
      const keys = text
        .split('\n')
        .map((s) => s.trim())
        .filter((s) => s.length > 0)
      await api.saveSettings({ tavily_api_keys: keys })
      reload()
      setText(keys.join('\n'))
      say(keys.length ? `已保存 ${keys.length} 个密钥` : '已清空设置层密钥')
    } catch (e) {
      setErr(describeError(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <section className="set__section">
      <h3>Tavily 密钥（网络工具）</h3>
      <p>
        多 API 密钥（一行一个，保存后立即重建密钥池：轮询 + 可重试错误换密钥 + 冷却）。留空 =
        清掉设置层，回退到环境变量 TAVILY_API_KEYS 或 &lt;数据目录&gt;/tavily-keys/*.txt。
      </p>
      {error ? (
        <>
          <p className="notice notice--err">读取设置失败：{error}</p>
          <Button size="sm" tone="ghost" onClick={reload}>
            重新读取
          </Button>
        </>
      ) : !data ? (
        <Spinner label="读取 Tavily 密钥" />
      ) : (
        <>
          {err ? <p className="notice notice--err">{err}</p> : null}
          {notice ? <p className="notice">{notice}</p> : null}
          <Field label="密钥列表（一行一个）">
            <textarea
              aria-label="Tavily API 密钥（一行一个）"
              rows={4}
              value={text}
              disabled={busy}
              spellCheck={false}
              onChange={(e) => setText(e.target.value)}
            />
          </Field>
          <div className="set__actions" style={{ marginTop: 8 }}>
            <Button size="sm" disabled={busy} onClick={() => void save()}>
              保存
            </Button>
            <span className="set__rowhint">当前 {data.tavily_api_keys?.length ?? 0} 个密钥</span>
          </div>
        </>
      )}
    </section>
  )
}