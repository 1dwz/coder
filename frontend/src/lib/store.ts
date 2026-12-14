/**
 * 极小 store（不引 zustand）：一个可变快照 + 订阅集合 + `useSyncExternalStore`。
 *
 * 为什么要自己写：全仓只有三处需要跨组件共享的可变状态（连接态、UI 偏好、口令门），
 * 引一个状态库等于为三个值加一条依赖与一套心智模型。这里 40 行，行为可预测。
 */
import { useSyncExternalStore } from 'react'

export type Store<T> = {
  get: () => T
  set: (patch: Partial<T> | ((s: T) => Partial<T>)) => void
  subscribe: (fn: () => void) => () => void
}

export function createStore<T extends object>(init: T): Store<T> {
  let state = init
  const subs = new Set<() => void>()
  return {
    get: () => state,
    set: (patch) => {
      const next = typeof patch === 'function' ? patch(state) : patch
      state = { ...state, ...next }
      for (const fn of subs) fn()
    },
    subscribe: (fn) => {
      subs.add(fn)
      return () => subs.delete(fn)
    },
  }
}

/** 选择器式订阅：只有选中的切片变化时才重渲染。 */
export function useStore<T extends object, S>(store: Store<T>, select: (s: T) => S): S {
  return useSyncExternalStore(
    store.subscribe,
    () => select(store.get()),
    () => select(store.get()),
  )
}
