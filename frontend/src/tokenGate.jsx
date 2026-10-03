// 局域网访问口令门：未鉴权时挡住整个界面，只留一个输入框。
//
// 为什么要挡住：后端 gate 对非本机来源一律返回 401，会话列表 / 设置 / 工具全是空的。
// 若前端照常渲染，用户看到的是一堆「加载失败」，而不是「请输入口令」——
// 同一个故障被表达成十几种样子，就没法给出可操作的下一步。

import React, { useState } from 'react'
import { submitLanToken } from './api.js'

export function TokenGate({ onPass, initialError }) {
  const [token, setToken] = useState('')
  const [busy, setBusy] = useState(false)
  // 扫码进来的那次失败原因要显示出来：否则用户对着一个空表单只会想「我明明扫了」，
  // 而最常见的原因恰恰是——二维码是口令轮换**之前**截的图。
  const [err, setErr] = useState(initialError || '')

  const submit = async (e) => {
    e.preventDefault()
    if (!token.trim() || busy) return
    setBusy(true)
    setErr('')
    try {
      await submitLanToken(token.trim())
      onPass()
    } catch (error) {
      // `submitLanToken` 已把 401 翻成「口令不正确」，这里不再二次映射
      setErr(error.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="token-gate">
      <form className="token-card" onSubmit={submit}>
        <h2>需要访问口令</h2>
        <p>
          这台 coder 服务器正通过局域网对外提供服务。口令在本机的
          <b> 设置 → 通用 → 启用局域网访问 </b>
          里可查看与复制。
        </p>
        <input
          type="password"
          value={token}
          autoComplete="off"
          placeholder="粘贴 32 位访问口令"
          onChange={(e) => setToken(e.target.value)}
        />
        {err && <div className="token-err">{err}</div>}
        {!!initialError && (
          <p>
            扫码链接里的口令已失效（多半是口令被「重新生成」过）。请在电脑上重新扫一次码，
            或把当前口令复制过来粘贴在这里。
          </p>
        )}
        <button type="submit" disabled={busy || !token.trim()}>
          {busy ? '校验中…' : '进入'}
        </button>
      </form>
    </div>
  )
}
