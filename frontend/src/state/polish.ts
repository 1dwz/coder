import { useMutation } from '@tanstack/react-query'

import { api, isAborted } from '@/api/client'
/**
 * 输入区「优化指令」的写操作。
 *
 * 为什么放在 `state/` 而不是 `features/composer/`：`features/**` 不得直接 import
 * `api/**` 的运行期值（ARCHITECTURE §5 的依赖方向，`gates/archBoundary.test.mjs` 把守）。
 * 这条规则的意义在这里很具体：优化是一次**网络写操作**，它需要错误归一化与超时口径，
 * 那是 `api/` 层的职责，不是组件的。
 *
 * 不失效任何 query：后端**不改库**（不写消息、不建 run、不动目标），缓存里没有任何东西
 * 因为这次调用而变旧。加一次 `invalidateQueries` 只会白白重拉一遍消息列表。
 *
 * 参数是**对象**而不是裸字符串：`signal` 是可选的中止通道（切会话 / 卸载 / 用户取消），
 * 做成第二个位置参数会让所有调用点都要记得传 `undefined` 占位。
 *
 * `sessionId` 是 `string` 而不是 `string | null`：唯一调用方（`Composer`）的
 * `sessionId` 本身就是非空 string，而带 null 的签名 + `sessionId!` 会在**将来**某个
 * 调用点传 null 时静默把 `/api/sessions/null/polish` 发出去（后端回「会话不存在」，
 * 用户看到的一句与本意无关的错）。类型收紧后这种调用编译期就过不去。
 */
export function usePolishAction(sessionId: string) {
  return useMutation({
    mutationFn: (args: {
      instruction: string
      images?: { mime: string; data: string }[]
      signal?: AbortSignal
    }) => api.polish(sessionId, args.instruction, args.images, args.signal),
  })
}

/**
 * 「这次失败是用户自己取消的」判据——**转出**给 `features/**` 用的门面。
 *
 * 为什么不直接在组件里 `import { isAborted } from '@/api/client'`：那会让
 * `features/composer/Composer.tsx` 持有 `api/**` 的运行期值，破坏依赖方向
 * （本轮实测被 `gates/archBoundary.test.mjs` 抓到）。而「取消不是错误」这条语义属于
 * 这一层——它是错误归一化的一部分，与 `describeError` / `notifyError` 同一层。
 *
 * 与 `state/notify.ts::notifyError` 里的 `isAborted` 判据**同源**（都调 api 层那一个），
 * 不是各写一份「code === 'aborted'」。
 */
export function isPolishAborted(e: unknown): boolean {
  return isAborted(e)
}
