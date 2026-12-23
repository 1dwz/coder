/**
 * `usePoll` 的纯判据：读数的键必须与当前 deps 一致才允许展示。
 *
 * 为什么单独抽出来：`usePoll` 以前用组件级 `useState` 存 data，deps（如会话 id）变化时
 * 只重排 effect 不清旧 data，于是切会话后上一个会话的消息 / 队列 / 目标 / token 读数会
 * 短暂（或在请求失败时一直）画在新会话下。键不匹配立即返回 undefined，由纯函数门禁把守。
 */
export type KeyedData<T> = { key: string; data: T }
export type KeyedError = { key: string; error: string }

export function pollKey(enabled: boolean, deps: readonly unknown[]): string {
  let body: string
  try {
    body = JSON.stringify(deps) ?? 'undefined'
  } catch {
    body = deps.map((d) => String(d)).join('|')
  }
  return `${enabled ? '1' : '0'}:${body}`
}

export function freshData<T>(entry: KeyedData<T> | null, key: string): T | undefined {
  return entry && entry.key === key ? entry.data : undefined
}

export function freshError(entry: KeyedError | null, key: string): string | null {
  return entry && entry.key === key ? entry.error : null
}
