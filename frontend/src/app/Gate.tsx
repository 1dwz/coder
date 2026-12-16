/** 局域网口令门：覆盖在一切之上（此刻背后每一块都是 401）。 */
import { useState } from 'react'

import { api } from '../api/client'
import { Button } from '../components/kit'

export function Gate({ onPass }: { onPass: () => void }) {
  const [token, setToken] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  return (
    <div className="gate">
      <form
        className="gate__card"
        onSubmit={async (e) => {
          e.preventDefault()
          setBusy(true)
          setErr(null)
          try {
            await api.login(token.trim())
            onPass()
            window.location.reload()
          } catch (e2) {
            setErr(e2 instanceof Error ? e2.message : String(e2))
          } finally {
            setBusy(false)
          }
        }}
      >
        <h1>需要口令</h1>
        <p>这台设备通过局域网访问，请输入服务端「设置 → 通用」里显示的访问口令。</p>
        <input
          type="password"
          value={token}
          autoFocus
          placeholder="访问口令"
          onChange={(e) => setToken(e.target.value)}
          style={{
            padding: '10px 14px',
            borderRadius: 12,
            border: '1px solid var(--line)',
            background: 'var(--bg)',
            color: 'var(--text)',
          }}
        />
        {err ? <p className="gate__err">{err}</p> : null}
        <Button tone="primary" type="submit" disabled={busy || !token.trim()}>
          {busy ? '验证中…' : '进入'}
        </Button>
      </form>
    </div>
  )
}
