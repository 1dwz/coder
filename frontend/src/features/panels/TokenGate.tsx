import { useState } from 'react'

import { Button } from '@/ui'

/**
 * 局域网口令门：未鉴权时盖住整个界面，只留一个输入框。
 *
 * ## 为什么必须盖住整个界面，而不是在每处显示「加载失败」
 *
 * 后端 `auth::gate` 对非回环来源一律 401，于是会话列表 / 设置 / 工具全是空的。
 * 若照常渲染，用户看到的是七八处「加载失败」（每处措辞还不一样），而真相只有一个：
 * **没输口令**。同一个故障被表达成十几种样子，就没法给出可操作的下一步。
 *
 * ## 为什么从二维码失败进来时给两段文案
 *
 * 那时最常见的原因不是打错字，而是**二维码是口令轮换之前截的图**——只写「口令不正确」
 * 会让人对着一个空表单反复试。两段话各自指向下一步：重扫 / 手输。
 *
 * 提交成功后由调用方整页重载：首屏那批请求全部失败过，只拆掉门口那一层会留下空白。
 */
export function TokenGate({
  onPass,
  initialError,
  submit,
}: {
  /** 校验通过后的动作（调用方接整页重载） */
  onPass: () => void
  /** 扫码失败的原因 */
  initialError?: string
  /** 提交口令；失败时抛错（文案由 API 层给可读原因） */
  submit: (token: string) => Promise<void>
}) {
  const [token, setToken] = useState('')
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState(initialError ?? '')

  const onSubmit = async (e: React.FormEvent) => {
    e.preventDefault()
    const t = token.trim()
    if (!t || busy) return
    setBusy(true)
    setErr('')
    try {
      await submit(t)
      onPass()
    } catch (error) {
      // 不上抛：这里就是错误的终点，把原因留在表单上比弹一条横幅更有用
      setErr(error instanceof Error ? error.message : String(error))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="app__gate" role="dialog" aria-modal="true" aria-label="需要访问口令">
      <form className="app__gate-card" onSubmit={(e) => void onSubmit(e)}>
        <h2>需要访问口令</h2>
        <p className="f-set__hint">
          这台 coder 正通过局域网对外提供服务。口令在<b>设置 → 通用 → 局域网访问</b>里可查看与复制。
        </p>
        <input
          className="u-input"
          type="password"
          value={token}
          autoComplete="off"
          aria-label="访问口令"
          placeholder="粘贴 32 位访问口令"
          onChange={(e) => setToken(e.target.value)}
        />
        {err ? (
          <p className="f-set__err" role="alert">
            {err}
          </p>
        ) : null}
        {initialError ? (
          <p className="f-set__hint">
            扫码链接里的口令已失效（多半是口令被「重新生成」过）。请在电脑上重新扫一次码，
            或把当前口令复制过来粘贴在这里。
          </p>
        ) : null}
        <div>
          <Button type="submit" tone="primary" disabled={busy || !token.trim()}>
            {busy ? '校验中…' : '进入'}
          </Button>
        </div>
      </form>
    </div>
  )
}
